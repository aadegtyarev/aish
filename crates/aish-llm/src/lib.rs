//! Streaming clients for OpenAI-compatible APIs: Chat Completions (`chat`)
//! and Responses (`responses`).
//!
//! Blocking HTTP (`ureq`) runs on a worker thread; the caller consumes events
//! from a channel with short waits, so cancellation (a shared flag) and the
//! first-token timeout are honoured even while the server is silent.

mod chat;
mod gateway;
#[cfg(feature = "mock")]
pub mod mock;
mod responses;
mod server;
pub use server::{embed, fetch_n_ctx, model_loading};

use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
pub const FIRST_TOKEN_CHAT: Duration = Duration::from_secs(30);
pub const FIRST_TOKEN_COMPLETE: Duration = Duration::from_millis(1500);
/// Silence after the first token before the stream is considered dead.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// Output-token floor when reasoning effort is set (thinking uses the budget too).
pub(crate) const REASONING_MIN_TOKENS: u32 = 8192;
const TICK: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Chat,
    Responses,
}

/// Where and how to talk: one provider + model.
#[derive(Debug, Clone)]
pub struct Endpoint {
    pub kind: Kind,
    /// Base URL, e.g. `https://api.openai.com/v1`.
    pub url: String,
    /// Where requests really go instead of `url` (`aish ssh`'s gateway); `url`
    /// stays what every check about the provider looks at.
    pub via: Option<String>,
    /// `aish ssh` laptop mode: the dir of the gateway files. With a `via` on
    /// 127.0.0.1 the port and the key are picked from it at every send.
    pub gw: Option<std::path::PathBuf>,
    pub key: Option<String>,
    pub model: String,
    pub effort: Option<String>,
}

impl Endpoint {
    /// The base URL and key of the next request: `via` and `key`, or, in laptop
    /// mode, the newest live gateway (checked now: see [`gateway`]). With none
    /// the laptop is not connected and nothing may be sent.
    pub fn route(&self) -> Result<(String, Option<String>), Error> {
        let local = self.via.as_deref().and_then(|v| url::Url::parse(v).ok());
        let local = local.filter(|u| u.host_str() == Some("127.0.0.1"));
        let (Some(dir), Some(mut via)) = (&self.gw, local) else {
            let base = self.via.as_deref().unwrap_or(&self.url);
            return Ok((base.to_owned(), self.key.clone()));
        };
        let (port, token) = live_gateway(dir).ok_or(Error::NotConnected)?;
        let _ = via.set_port(Some(port));
        Ok((via.into(), Some(token)))
    }
}

/// The newest live gateway of the `gw` dir `dir` now: (port, token).
pub fn live_gateway(dir: &std::path::Path) -> Option<(u16, String)> {
    let tcp = std::fs::read_to_string("/proc/net/tcp").unwrap_or_default();
    gateway::live(dir, &tcp, nix::unistd::geteuid().as_raw())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

/// A function tool offered to the model.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments object.
    pub parameters: serde_json::Value,
}

/// A tool call requested by the model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Text(String),
    /// Assistant message: a call of a tool (always `Role::Assistant`).
    ToolCall(ToolCall),
    /// The result of a call (always `Role::User`), matched by `id`.
    ToolResult {
        id: String,
        content: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub role: Role,
    pub parts: Vec<Part>,
}

impl Message {
    pub fn user(text: impl Into<String>) -> Self {
        Message {
            role: Role::User,
            parts: vec![Part::Text(text.into())],
        }
    }
    pub fn assistant(text: impl Into<String>) -> Self {
        Message {
            role: Role::Assistant,
            parts: vec![Part::Text(text.into())],
        }
    }
    /// An assistant turn: optional text followed by tool calls.
    pub fn assistant_calls(text: &str, calls: &[ToolCall]) -> Self {
        let mut parts = Vec::new();
        if !text.is_empty() {
            parts.push(Part::Text(text.to_owned()));
        }
        parts.extend(calls.iter().cloned().map(Part::ToolCall));
        Message {
            role: Role::Assistant,
            parts,
        }
    }
    pub fn tool_result(id: impl Into<String>, content: impl Into<String>) -> Self {
        Message {
            role: Role::User,
            parts: vec![Part::ToolResult {
                id: id.into(),
                content: content.into(),
            }],
        }
    }
    /// Concatenated text parts.
    pub fn text(&self) -> String {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub system: String,
    pub messages: Vec<Message>,
    pub max_tokens: u32,
    pub temperature: Option<f32>,
    pub stop: Vec<String>,
    /// Function tools offered to the model (empty = none).
    pub tools: Vec<Tool>,
    /// Give up if nothing at all (not even reasoning) arrives within this time.
    pub first_token_timeout: Duration,
    /// Give up (as cancelled) when this moment passes, whatever arrives.
    pub deadline: Option<Instant>,
    /// Responses API: also offer the provider's built-in web search.
    pub native_search: bool,
    /// GBNF grammar that constrains the answer (llama.cpp style chat servers).
    pub grammar: Option<String>,
}

impl Request {
    pub fn chat(system: impl Into<String>, messages: Vec<Message>) -> Self {
        Request {
            system: system.into(),
            messages,
            max_tokens: 2048,
            temperature: None,
            stop: Vec::new(),
            tools: Vec::new(),
            first_token_timeout: FIRST_TOKEN_CHAT,
            deadline: None,
            native_search: false,
            grammar: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// The answer was cut short (token limit / incomplete response).
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A piece of the answer text (reasoning is never reported).
    Delta(String),
    /// The provider searched the web by itself (the query, may be empty).
    Search(String),
    /// The host was resolved: the request goes out now (progress only).
    Connected,
    /// Only reasoning or keep-alive data has arrived so far (progress only).
    Thinking,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Could not connect / transport failure.
    Connect(String),
    /// HTTP status >= 400 with the message from the error JSON, if any.
    Http {
        status: u16,
        message: String,
    },
    /// Error reported inside the stream.
    Api(String),
    /// No first token (or the stream went silent) in time.
    Timeout,
    Cancelled,
    /// `aish ssh` laptop mode, no live gateway: nothing was sent.
    NotConnected,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Connect(e) => write!(f, "connect: {e}"),
            Error::Http { status, message } => write!(f, "http {status}: {message}"),
            Error::Api(m) => write!(f, "api: {m}"),
            Error::Timeout => write!(f, "timeout"),
            Error::Cancelled => write!(f, "cancelled"),
            Error::NotConnected => {
                write!(f, "the laptop is not connected: reconnect with aish ssh")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Worker -> consumer.
enum Msg {
    /// Something arrived (reasoning, keep-alive): resets the timeouts.
    Alive,
    /// The host was resolved, the connection is being made.
    Connected,
    Delta(String),
    Search(String),
    Tools(Vec<ToolCall>),
    Done(Usage),
    Err(Error),
}

/// Stream bookkeeping shared by the parsers.
#[derive(Default)]
pub(crate) struct State {
    pub usage: Usage,
    /// A finish reason was seen (chat); `[DONE]`/completed end the stream anyway.
    pub finished: bool,
    /// Tool calls being assembled from argument deltas.
    pub calls: Vec<ToolCall>,
    /// Responses API: item id of each entry of `calls`.
    pub item_ids: Vec<String>,
}

impl State {
    /// Calls with a name, in order; argument text defaults to `{}`.
    pub(crate) fn take_calls(&mut self) -> Vec<ToolCall> {
        self.item_ids.clear();
        std::mem::take(&mut self.calls)
            .into_iter()
            .filter(|c| !c.name.is_empty())
            .enumerate()
            .map(|(i, mut c)| {
                if c.id.is_empty() {
                    c.id = format!("call_{i}");
                }
                if c.arguments.trim().is_empty() {
                    c.arguments = "{}".into();
                }
                c
            })
            .collect()
    }
}

/// One parsed SSE payload, API independent.
pub(crate) enum Item {
    Alive,
    Delta(String),
    Search(String),
    Done(Usage),
    Err(Error),
    Skip,
}

/// `read` is the socket read timeout: it bounds the wait for response headers
/// (the first token) and doubles as the poll interval of the body reader,
/// which re-checks the cancel flag whenever a read times out.
/// Resolves like the system and tells the caller the request goes out now.
struct Notify(mpsc::Sender<Msg>);

impl ureq::Resolver for Notify {
    fn resolve(&self, netloc: &str) -> std::io::Result<Vec<std::net::SocketAddr>> {
        use std::net::ToSocketAddrs;
        let a: Vec<_> = netloc.to_socket_addrs()?.collect();
        let _ = self.0.send(Msg::Connected);
        Ok(a)
    }
}

fn agent(read: Duration, tx: Option<mpsc::Sender<Msg>>) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new();
    if let Some(tx) = tx {
        b = b.resolver(Notify(tx));
    }
    b.timeout_connect(CONNECT_TIMEOUT)
        .timeout_read(read)
        .build()
}

fn authorize(r: ureq::Request, key: &Option<String>) -> ureq::Request {
    match key {
        Some(k) => r.set("Authorization", &format!("Bearer {k}")),
        None => r,
    }
}

fn error_message(body: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    v["error"]["message"]
        .as_str()
        .or_else(|| v["error"].as_str())
        .or_else(|| v["message"].as_str())
        .map_or_else(|| body.chars().take(200).collect(), str::to_owned)
}

fn map_err(e: ureq::Error) -> Error {
    match e {
        ureq::Error::Status(status, resp) => {
            let mut body = String::new();
            let _ = resp.into_reader().take(16 * 1024).read_to_string(&mut body);
            Error::Http {
                status,
                message: error_message(&body),
            }
        }
        ureq::Error::Transport(t) => Error::Connect(t.to_string()),
    }
}

/// Run a streaming request. `on_event` is called on the calling thread.
/// `cancel` is polled every few milliseconds, also while the server is silent.
pub fn stream(
    ep: &Endpoint,
    req: &Request,
    cancel: &AtomicBool,
    on_event: impl FnMut(Event),
) -> Result<Usage, Error> {
    stream_tools(ep, req, cancel, on_event).map(|(u, _)| u)
}

/// Like [`stream`], also returning the tool calls the model made (their
/// argument deltas are assembled; complete calls arrive with the end).
pub fn stream_tools(
    ep: &Endpoint,
    req: &Request,
    cancel: &AtomicBool,
    mut on_event: impl FnMut(Event),
) -> Result<(Usage, Vec<ToolCall>), Error> {
    let (path, body) = match ep.kind {
        Kind::Chat => ("chat/completions", chat::body(ep, req)),
        Kind::Responses => ("responses", responses::body(ep, req)),
    };
    let (base, key) = ep.route()?;
    let url = format!("{}/{path}", base.trim_end_matches('/'));
    let (tx, rx) = mpsc::channel::<Msg>();
    let closed = Arc::new(AtomicBool::new(false));
    {
        let (kind, closed) = (ep.kind, closed.clone());
        let read = req.first_token_timeout;
        std::thread::spawn(move || worker(&url, key, kind, body, read, tx, &closed));
    }
    let start = Instant::now();
    let mut last = start;
    let mut first = true;
    let mut calls = Vec::new();
    let out = loop {
        if cancel.load(Ordering::Relaxed) || req.deadline.is_some_and(|d| Instant::now() >= d) {
            break Err(Error::Cancelled);
        }
        let limit = if first {
            req.first_token_timeout
        } else {
            IDLE_TIMEOUT
        };
        if last.elapsed() >= limit {
            break Err(Error::Timeout);
        }
        match rx.recv_timeout(TICK.min(limit - last.elapsed())) {
            Ok(Msg::Alive) => {
                first = false;
                last = Instant::now();
                on_event(Event::Thinking);
            }
            Ok(Msg::Connected) => on_event(Event::Connected),
            Ok(Msg::Delta(s)) => {
                first = false;
                last = Instant::now();
                on_event(Event::Delta(s));
            }
            Ok(Msg::Search(q)) => {
                first = false;
                last = Instant::now();
                on_event(Event::Search(q));
            }
            Ok(Msg::Tools(c)) => {
                first = false;
                last = Instant::now();
                calls = c;
            }
            Ok(Msg::Done(u)) => break Ok(u),
            Ok(Msg::Err(e)) => break Err(e),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break Err(Error::Api("stream closed".into())),
        }
    };
    // Tells the reader thread to drop the connection at its next line.
    closed.store(true, Ordering::Relaxed);
    out.map(|u| (u, calls))
}

/// Convenience: collect the whole answer.
pub fn complete(ep: &Endpoint, req: &Request, cancel: &AtomicBool) -> Result<String, Error> {
    let mut s = String::new();
    stream(ep, req, cancel, |e| {
        if let Event::Delta(d) = e {
            s.push_str(&d)
        }
    })?;
    Ok(s)
}

fn worker(
    url: &str,
    key: Option<String>,
    kind: Kind,
    body: String,
    read_timeout: Duration,
    tx: mpsc::Sender<Msg>,
    closed: &AtomicBool,
) {
    let r = authorize(agent(read_timeout, Some(tx.clone())).post(url), &key)
        .set("Content-Type", "application/json")
        .set("Accept", "text/event-stream")
        .send_string(&body);
    let resp = match r {
        Ok(r) => r,
        Err(e) => {
            let _ = tx.send(Msg::Err(map_err(e)));
            return;
        }
    };
    let mut rd = BufReader::new(resp.into_reader());
    let mut line = Vec::with_capacity(512);
    let mut st = State::default();
    let mut partial = false;
    loop {
        if closed.load(Ordering::Relaxed) {
            return; // dropping `rd` closes the connection
        }
        if !partial {
            line.clear();
        }
        match rd.read_until(b'\n', &mut line) {
            Ok(0) => {
                // EOF: only a stream that announced its end is complete.
                if st.finished {
                    send_end(&tx, &mut st, None);
                } else {
                    let _ = tx.send(Msg::Err(Error::Api("stream ended early".into())));
                }
                return;
            }
            Ok(_) => partial = false,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                // Quiet server: keep what was read, look at `closed`, wait on.
                partial = true;
                continue;
            }
            Err(e) => {
                let _ = tx.send(Msg::Err(Error::Connect(e.to_string())));
                return;
            }
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        let Some(data) = text.strip_prefix("data:") else {
            continue; // `event:`, comments, blank separators
        };
        let data = data.trim_start();
        if data == "[DONE]" {
            send_end(&tx, &mut st, None);
            return;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        let item = match kind {
            Kind::Chat => chat::parse(&v, &mut st),
            Kind::Responses => responses::parse(&v, &mut st),
        };
        let m = match item {
            Item::Skip => continue,
            Item::Alive => Msg::Alive,
            Item::Delta(s) => Msg::Delta(s),
            Item::Search(q) => Msg::Search(q),
            Item::Done(u) => {
                send_end(&tx, &mut st, Some(u));
                return;
            }
            Item::Err(e) => {
                let _ = tx.send(Msg::Err(e));
                return;
            }
        };
        if tx.send(m).is_err() {
            return;
        }
    }
}

/// The tool calls (if any), then the end of the stream.
fn send_end(tx: &mpsc::Sender<Msg>, st: &mut State, usage: Option<Usage>) {
    let calls = st.take_calls();
    if !calls.is_empty() {
        let _ = tx.send(Msg::Tools(calls));
    }
    let _ = tx.send(Msg::Done(usage.unwrap_or(st.usage)));
}

/// `GET {url}/models`: the model ids the server offers.
pub fn list_models(
    url: &str,
    key: &Option<String>,
    timeout: Duration,
) -> Result<Vec<String>, Error> {
    let ag = ureq::AgentBuilder::new().timeout(timeout).build();
    let r = authorize(
        ag.get(&format!("{}/models", url.trim_end_matches('/'))),
        key,
    )
    .call()
    .map_err(map_err)?;
    let mut s = String::new();
    r.into_reader()
        .take(4 * 1024 * 1024)
        .read_to_string(&mut s)
        .map_err(|e| Error::Connect(e.to_string()))?;
    let v: serde_json::Value = serde_json::from_str(&s).map_err(|e| Error::Api(e.to_string()))?;
    Ok(v["data"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m["id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default())
}

#[cfg(all(test, feature = "mock"))]
mod tests;
