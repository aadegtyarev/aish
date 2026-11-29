//! The key-holding side of `aish ssh`: a tiny HTTP/1.1 proxy on a unix socket
//! that the server reaches through an ssh remote forward. A request to
//! `/p/<provider>/<rest>` with the session token goes to `<origin>/<rest>` of
//! that configured provider with the real key; the answer is copied back as it
//! arrives (SSE streams). Nothing else is proxied.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::time::Duration;

use crate::config::Config;

const MAX_BODY: u64 = 64 << 20;
/// Request headers that are ours to set, not the client's.
const OWN: &[&str] = &["host", "authorization", "connection", "content-length"];

pub struct Upstream {
    id: String,
    origin: String,
    key: Option<String>,
}

pub struct Gateway {
    token: String,
    providers: Vec<Upstream>,
}

impl Gateway {
    /// Every provider of the config, keyed by id; the keys are resolved here.
    pub fn new(token: String, cfg: &Config) -> Gateway {
        let providers = cfg
            .providers
            .iter()
            .filter_map(|p| {
                Some(Upstream {
                    id: p.id.clone(),
                    origin: url::Url::parse(&p.url).ok()?.origin().ascii_serialization(),
                    key: p.api_key(),
                })
            })
            .collect();
        Gateway { token, providers }
    }

    /// Where a request goes, or the status to refuse it with.
    fn route(&self, req: &Req) -> Result<(String, &Upstream), u16> {
        let want = format!("Bearer {}", self.token);
        if req.header("authorization") != Some(want.as_str()) {
            return Err(403);
        }
        let (id, rest) = req
            .path
            .strip_prefix("/p/")
            .and_then(|p| p.split_once('/'))
            .ok_or(404u16)?;
        let id = percent_encoding::percent_decode_str(id).decode_utf8_lossy();
        let up = self.providers.iter().find(|p| p.id == id).ok_or(404u16)?;
        Ok((format!("{}/{rest}", up.origin), up))
    }
}

/// Answer connections on `l`, one thread each, until the process ends.
pub fn serve(l: UnixListener, gw: Arc<Gateway>) {
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let gw = gw.clone();
            std::thread::spawn(move || {
                let _ = handle(c, &gw);
            });
        }
    });
}

struct Req {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Req {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn read_req(s: &UnixStream) -> io::Result<Req> {
    let mut r = BufReader::new(s);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let mut first = line.split_whitespace();
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "bad request line");
    let method = first.next().ok_or_else(bad)?.to_owned();
    let path = first.next().ok_or_else(bad)?.to_owned();
    let mut headers = Vec::new();
    loop {
        line.clear();
        r.read_line(&mut line)?;
        let Some((k, v)) = line.split_once(':') else {
            break;
        };
        headers.push((k.trim().to_owned(), v.trim().to_owned()));
    }
    let mut req = Req {
        method,
        path,
        headers,
        body: Vec::new(),
    };
    let len: u64 = req
        .header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    r.take(len.min(MAX_BODY)).read_to_end(&mut req.body)?;
    Ok(req)
}

fn status(mut s: &UnixStream, code: u16, msg: &str) -> io::Result<()> {
    write!(
        s,
        "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{msg}",
        msg.len()
    )
}

fn handle(mut s: UnixStream, gw: &Gateway) -> io::Result<()> {
    let req = read_req(&s)?;
    let (url, up) = match gw.route(&req) {
        Ok(v) => v,
        Err(code) => return status(&s, code, ""),
    };
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(600))
        .redirects(0)
        .build();
    let mut call = agent.request(&req.method, &url);
    for (k, v) in req
        .headers
        .iter()
        .filter(|(k, _)| !OWN.contains(&k.to_lowercase().as_str()))
    {
        call = call.set(k, v);
    }
    if let Some(k) = &up.key {
        call = call.set("Authorization", &format!("Bearer {k}"));
    }
    let resp = match call.send_bytes(&req.body) {
        Ok(r) | Err(ureq::Error::Status(_, r)) => r,
        Err(e) => return status(&s, 502, &e.to_string()),
    };
    let ctype = resp
        .header("content-type")
        .unwrap_or("application/octet-stream");
    write!(
        s,
        "HTTP/1.1 {} {}\r\nContent-Type: {ctype}\r\nConnection: close\r\n\r\n",
        resp.status(),
        resp.status_text()
    )?;
    io::copy(&mut resp.into_reader(), &mut s).map(|_| ())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use aish_llm::mock::{self, Mock};

    use super::*;

    /// A gateway on a temp socket in front of `mock`; returns the socket path.
    fn start(mock: &Mock, key: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let cfg = Config::parse(&format!(
            "providers:\n  - id: mock\n    url: {}\n    type: chat\n    key: {key}\n",
            mock.url()
        ))
        .unwrap();
        let d = tempfile::tempdir().unwrap();
        let sock = d.path().join("gw");
        serve(
            UnixListener::bind(&sock).unwrap(),
            Arc::new(Gateway::new("tok".into(), &cfg)),
        );
        (d, sock)
    }

    /// Send one request and read the whole answer.
    fn call(sock: &std::path::Path, path: &str, auth: &str) -> String {
        let mut s = UnixStream::connect(sock).unwrap();
        let body = r#"{"q":1}"#;
        write!(s, "POST {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {auth}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn forwards_with_the_real_key_and_streams() {
        let m =
            Mock::start(|_, c| mock::chat_stream(c, &["he", "llo"], Duration::from_millis(300)));
        let (_d, sock) = start(&m, "real-key");
        // the first chunk is on the wire long before the stream ends
        let t = Instant::now();
        let mut s = UnixStream::connect(&sock).unwrap();
        write!(s, "POST /p/mock/v1/chat/completions?x=1 HTTP/1.1\r\nAuthorization: Bearer tok\r\nContent-Length: 7\r\n\r\n{{\"q\":1}}").unwrap();
        let mut buf = [0u8; 4096];
        let mut got = String::new();
        while !got.contains("he") {
            let n = s.read(&mut buf).unwrap();
            assert!(n > 0, "closed early: {got}");
            got.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        assert!(
            t.elapsed() < Duration::from_millis(550),
            "not streamed: {:?}",
            t.elapsed()
        );
        s.read_to_string(&mut got).unwrap();
        assert!(
            got.starts_with("HTTP/1.1 200") && got.contains("llo") && got.contains("[DONE]"),
            "{got}"
        );
        let r = &m.requests()[0];
        assert_eq!(r.path, "/v1/chat/completions?x=1");
        assert_eq!(r.header("authorization"), Some("Bearer real-key"));
        assert_eq!(r.body, r#"{"q":1}"#);
    }

    #[test]
    fn refuses_a_wrong_token_and_an_unknown_provider() {
        let m = Mock::start(|_, c| mock::json(c, 200, "{}"));
        let (_d, sock) = start(&m, "real-key");
        assert!(call(&sock, "/p/mock/v1/models", "bad").starts_with("HTTP/1.1 403"));
        assert!(call(&sock, "/p/other/v1/models", "tok").starts_with("HTTP/1.1 404"));
        assert!(call(&sock, "/v1/models", "tok").starts_with("HTTP/1.1 404"));
        assert!(m.requests().is_empty(), "nothing reaches the upstream");
        assert!(call(&sock, "/p/mock/v1/models", "tok").starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn upstream_errors_pass_through() {
        let m = Mock::start(|_, c| mock::json(c, 401, r#"{"error":"no"}"#));
        let (_d, sock) = start(&m, "k");
        let r = call(&sock, "/p/mock/v1/models", "tok");
        assert!(
            r.starts_with("HTTP/1.1 401") && r.ends_with(r#"{"error":"no"}"#),
            "{r}"
        );
    }
}
