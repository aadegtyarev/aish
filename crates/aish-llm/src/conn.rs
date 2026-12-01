//! Connections kept between requests: a new one to an https provider costs a
//! TLS handshake (a quarter of a second) every time.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use crate::proxy::{agent_for, proxy_name};
use crate::tunnel::Tunnel;
use crate::{Msg, CONNECT_TIMEOUT};

/// An idle connection is not used after this long: the server or something on
/// the way may have dropped it silently.
const IDLE: Duration = Duration::from_secs(45);

/// The agents by what they are good for, and when each was last used.
static KEPT: Mutex<Option<HashMap<String, (ureq::Agent, Instant)>>> = Mutex::new(None);

thread_local! {
    /// Who is told that this thread's request goes out (agents are shared).
    static TELL: RefCell<Option<mpsc::Sender<Msg>>> = const { RefCell::new(None) };
}

/// Resolves like the system (through a tunnel: to the proxy) and tells the
/// caller the request goes out now.
struct Notify(Option<Tunnel>);

impl ureq::Resolver for Notify {
    fn resolve(&self, netloc: &str) -> std::io::Result<Vec<std::net::SocketAddr>> {
        use std::net::ToSocketAddrs;
        let a = match &self.0 {
            Some(t) => t.addrs()?,
            None => netloc.to_socket_addrs()?.collect(),
        };
        tell();
        Ok(a)
    }
}

fn tell() {
    TELL.with_borrow(|t| {
        if let Some(tx) = t {
            let _ = tx.send(Msg::Connected);
        }
    });
}

/// Scheme, host, port, proxy and read timeout: what an agent depends on.
fn key(url: &str, read: Duration) -> String {
    let origin = url::Url::parse(url).map(|u| u.origin().ascii_serialization());
    let proxy = proxy_name(url).unwrap_or_default();
    format!("{} {proxy} {read:?}", origin.unwrap_or_default())
}

/// The agent for `url`, a kept one unless `fresh`, and whether it is kept.
fn agent(url: &str, read: Duration, fresh: bool) -> (ureq::Agent, bool) {
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let kept = kept.get_or_insert_with(HashMap::new);
    let now = Instant::now();
    kept.retain(|_, (_, used)| now.duration_since(*used) < IDLE);
    let k = key(url, read);
    if fresh {
        kept.remove(&k);
    }
    if let Some((a, used)) = kept.get_mut(&k) {
        *used = now;
        return (a.clone(), true);
    }
    // `read` is the socket read timeout: it bounds the wait for response headers
    // (the first token) and doubles as the poll interval of the body reader,
    // which re-checks the cancel flag whenever a read times out.
    let tunnel = proxy_name(url).and_then(|p| Tunnel::new(url, &p));
    let b = ureq::AgentBuilder::new();
    let b = match &tunnel {
        Some(t) => b.tls_connector(std::sync::Arc::new(t.clone())),
        None => agent_for(b, url),
    };
    let a = b
        .resolver(Notify(tunnel))
        .timeout_connect(CONNECT_TIMEOUT)
        .timeout_read(read)
        .build();
    kept.insert(k, (a.clone(), now));
    (a, false)
}

/// The connection was closed under the request (not: refused or timed out).
fn broken(e: &ureq::Error) -> bool {
    use std::io::ErrorKind::*;
    let ureq::Error::Transport(t) = e else {
        return false;
    };
    let source = std::error::Error::source(t);
    let io = source.and_then(|s| s.downcast_ref::<std::io::Error>());
    io.is_some_and(|e| {
        matches!(
            e.kind(),
            ConnectionReset | ConnectionAborted | BrokenPipe | UnexpectedEof
        )
    })
}

/// `send` on a kept connection, once more on a new one if that had died.
pub(crate) fn request(
    url: &str,
    read: Duration,
    tx: &mpsc::Sender<Msg>,
    send: impl Fn(ureq::Request) -> Result<ureq::Response, Box<ureq::Error>>,
) -> Result<ureq::Response, Box<ureq::Error>> {
    TELL.set(Some(tx.clone()));
    let (a, kept) = agent(url, read, false);
    if kept {
        tell();
    }
    match send(a.post(url)) {
        Err(e) if kept && broken(&e) => send(agent(url, read, true).0.post(url)),
        r => r,
    }
}
