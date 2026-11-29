//! The key-holding side of `aish ssh`: a tiny HTTP/1.1 proxy on a unix socket
//! that the server reaches through an ssh remote forward. A request to
//! `/p/<provider>/<rest>` with the session token goes to `<origin>/<rest>` of
//! that configured provider with the real key; the answer is copied back as it
//! arrives (SSE streams). `PUT /put/<name>` stores a file from the server under
//! `~/Downloads/aish/<host>/`. Nothing else is served.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::config::Config;

const MAX_BODY: u64 = 64 << 20;
/// The biggest file `aish put` may send.
pub const PUT_MAX: u64 = 512 << 20;
const MAX_LINE: u64 = 8192;
const MAX_HEADERS: usize = 100;
/// Request headers that are not the client's to pass on: ours to set, or hop-by-hop.
const OWN: &[&str] = &[
    "host",
    "authorization",
    "connection",
    "content-length",
    "transfer-encoding",
    "te",
    "expect",
    "upgrade",
    "keep-alive",
];

pub struct Upstream {
    id: String,
    origin: String,
    key: Option<String>,
}

pub struct Gateway {
    token: String,
    providers: Vec<Upstream>,
    /// Where `PUT /put/<name>` files go.
    put_dir: PathBuf,
}

impl Gateway {
    /// Every provider of the config, keyed by id; the keys are resolved here.
    pub fn new(token: String, cfg: &Config, put_dir: PathBuf) -> Gateway {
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
        Gateway {
            token,
            providers,
            put_dir,
        }
    }

    fn authorized(&self, req: &Req) -> bool {
        req.header("authorization") == Some(format!("Bearer {}", self.token).as_str())
    }

    /// Where a request goes (the provider and the url), or the status to refuse it with.
    fn route(&self, req: &Req) -> Result<(String, &Upstream), u16> {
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

/// A name that is one plain file name.
fn plain_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 255
        && n != "."
        && n != ".."
        && !n.contains('/')
        && !n.chars().any(char::is_control)
}

/// `name` for `n == 0`, else `name (n)` with the number before the extension.
fn numbered(name: &str, n: u32) -> String {
    let p = Path::new(name);
    if n == 0 {
        return name.to_owned();
    }
    let (Some(stem), Some(ext)) = (p.file_stem(), p.extension()) else {
        return format!("{name} ({n})");
    };
    format!("{} ({n}).{}", stem.to_string_lossy(), ext.to_string_lossy())
}

/// `path` with the home dir written as `~`.
fn tilde(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home.as_deref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

impl Gateway {
    /// `PUT /put/<name>`: the body goes to a temp file in the put dir and is
    /// renamed to `name` there (a taken name gets ` (1)`, ...). The answer is the path.
    fn put(&self, req: &Req, body: &mut impl Read, s: &UnixStream) -> io::Result<()> {
        let name = percent_encoding::percent_decode_str(&req.path["/put/".len()..])
            .decode_utf8()
            .ok()
            .filter(|n| plain_name(n));
        let Some(name) = name else {
            return status(s, 400, "bad file name");
        };
        let Some(len) = req.header("content-length").and_then(|v| v.parse().ok()) else {
            return status(s, 411, "Content-Length needed");
        };
        if len > PUT_MAX {
            return status(s, 413, "file too big");
        }
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.put_dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.put_dir)?;
        if io::copy(&mut body.take(len), &mut tmp)? != len {
            return Err(bad("body cut short"));
        }
        for n in 0..1000 {
            let path = self.put_dir.join(numbered(&name, n));
            match tmp.persist_noclobber(&path) {
                Ok(_) => return status(s, 200, &tilde(&path)),
                Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => tmp = e.file,
                Err(e) => return Err(e.error),
            }
        }
        status(s, 409, "too many copies")
    }
}

/// Answer connections on `l`, one thread each, until the process ends.
pub fn serve(l: UnixListener, gw: Arc<Gateway>) {
    std::thread::spawn(move || loop {
        match l.accept() {
            Ok((c, _)) => {
                let gw = gw.clone();
                std::thread::spawn(move || {
                    let _ = handle(c, &gw);
                });
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    });
}

struct Req {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
}

impl Req {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

/// One line, at most `MAX_LINE` bytes.
fn line(r: &mut impl BufRead) -> io::Result<String> {
    let mut l = String::new();
    r.take(MAX_LINE).read_line(&mut l)?;
    if l.len() as u64 == MAX_LINE && !l.ends_with('\n') {
        return Err(bad("line too long"));
    }
    Ok(l)
}

/// The request line and the headers (the body is left in `r`).
fn read_head(r: &mut impl BufRead) -> io::Result<Req> {
    let first = line(r)?;
    let mut first = first.split_whitespace();
    let method = first.next().ok_or_else(|| bad("request line"))?.to_owned();
    let path = first.next().ok_or_else(|| bad("request line"))?.to_owned();
    let mut headers = Vec::new();
    loop {
        let l = line(r)?;
        let Some((k, v)) = l.split_once(':') else {
            break;
        };
        headers.push((k.trim().to_owned(), v.trim().to_owned()));
        if headers.len() > MAX_HEADERS {
            return Err(bad("too many headers"));
        }
    }
    Ok(Req {
        method,
        path,
        headers,
    })
}

fn status(mut s: &UnixStream, code: u16, msg: &str) -> io::Result<()> {
    write!(
        s,
        "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{msg}",
        msg.len()
    )
}

fn handle(mut s: UnixStream, gw: &Gateway) -> io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut r = BufReader::new(&s);
    let req = read_head(&mut r)?;
    if !gw.authorized(&req) {
        return status(&s, 403, "");
    }
    if req.method == "PUT" && req.path.starts_with("/put/") {
        return gw.put(&req, &mut r, &s);
    }
    let (url, up) = match gw.route(&req) {
        Ok(v) => v,
        Err(code) => return status(&s, code, ""),
    };
    let len: u64 = req
        .header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = Vec::new();
    r.take(len.min(MAX_BODY)).read_to_end(&mut body)?;
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(600))
        .redirects(0)
        .build();
    let mut call = agent.request(&req.method, &url);
    for (k, v) in &req.headers {
        let k = k.to_lowercase();
        if !OWN.contains(&k.as_str()) && !k.starts_with("proxy-") {
            call = call.set(&k, v);
        }
    }
    if let Some(k) = &up.key {
        call = call.set("Authorization", &format!("Bearer {k}"));
    }
    let resp = match call.send_bytes(&body) {
        Ok(r) | Err(ureq::Error::Status(_, r)) => r,
        Err(e) => return status(&s, 502, &e.to_string()),
    };
    let ctype = resp
        .header("content-type")
        .unwrap_or("application/octet-stream")
        .to_owned();
    let code = resp.status();
    if code >= 400 {
        // an error text may quote the key back: it does not leave this machine
        let mut text = String::new();
        resp.into_reader().take(1 << 16).read_to_string(&mut text)?;
        let text = match up.key.as_deref() {
            Some(k) if !k.is_empty() => text.replace(k, "***"),
            _ => text,
        };
        return write!(
            s,
            "HTTP/1.1 {code} X\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
            text.len()
        );
    }
    write!(
        s,
        "HTTP/1.1 {code} {}\r\nContent-Type: {ctype}\r\nConnection: close\r\n\r\n",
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
            Arc::new(Gateway::new("tok".into(), &cfg, d.path().join("put/nas"))),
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

    #[test]
    fn the_key_is_not_echoed_back_in_errors() {
        let m = Mock::start(|r, c| {
            let key = r.header("authorization").unwrap_or("").to_owned();
            mock::json(c, 401, &format!(r#"{{"error":"bad key {key}"}}"#));
        });
        let (_d, sock) = start(&m, "real-key");
        let r = call(&sock, "/p/mock/v1/models", "tok");
        assert!(
            r.contains("bad key Bearer ***") && !r.contains("real-key"),
            "{r}"
        );
    }

    #[test]
    fn oversized_heads_are_dropped() {
        let m = Mock::start(|_, c| mock::json(c, 200, "{}"));
        let (_d, sock) = start(&m, "k");
        let mut s = UnixStream::connect(&sock).unwrap();
        let junk = "x".repeat(10_000);
        let _ = write!(s, "GET /p/mock/v1/models HTTP/1.1\r\nX: {junk}\r\n\r\n");
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        assert!(out.is_empty() && m.requests().is_empty(), "{out}");
    }

    /// PUT `data` (declaring `len`) as `name` (already encoded) and read the answer.
    fn put(sock: &Path, name: &str, auth: &str, len: usize, data: &[u8]) -> String {
        let mut s = UnixStream::connect(sock).unwrap();
        let head = format!("PUT /put/{name} HTTP/1.1\r\nAuthorization: Bearer {auth}\r\nContent-Length: {len}\r\n\r\n");
        let _ = s.write_all(head.as_bytes());
        let _ = s.write_all(data);
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    }

    fn put_dir(sock: &Path) -> PathBuf {
        sock.parent().unwrap().join("put/nas")
    }

    fn files(sock: &Path) -> Vec<String> {
        let mut v: Vec<_> = std::fs::read_dir(put_dir(sock))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn put_writes_the_file_under_the_host_dir_and_returns_its_path() {
        let m = Mock::start(|_, c| mock::json(c, 200, "{}"));
        let (_d, sock) = start(&m, "k");
        let r = put(&sock, "a%20b.txt", "tok", 5, b"hello");
        let path = put_dir(&sock).join("a b.txt");
        assert!(
            r.starts_with("HTTP/1.1 200") && r.ends_with(&path.display().to_string()),
            "{r}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");
        let mode = std::fs::metadata(put_dir(&sock)).unwrap();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode.permissions()) & 0o777,
            0o700
        );
        assert_eq!(files(&sock), ["a b.txt"], "no temp file is left");
    }

    #[test]
    fn put_with_a_wrong_token_writes_nothing() {
        let m = Mock::start(|_, c| mock::json(c, 200, "{}"));
        let (_d, sock) = start(&m, "k");
        assert!(put(&sock, "a.txt", "bad", 1, b"x").starts_with("HTTP/1.1 403"));
        assert!(files(&sock).is_empty());
    }

    #[test]
    fn put_refuses_names_that_are_not_plain() {
        let m = Mock::start(|_, c| mock::json(c, 200, "{}"));
        let (_d, sock) = start(&m, "k");
        for n in [
            "a%2Fb",
            "..",
            "%2E%2E",
            ".",
            "",
            "a%00b",
            "a%0Ab",
            "%2Fetc%2Fpasswd",
            "%FF",
        ] {
            assert!(
                put(&sock, n, "tok", 1, b"x").starts_with("HTTP/1.1 400"),
                "{n}"
            );
        }
        assert!(files(&sock).is_empty());
    }

    #[test]
    fn put_does_not_overwrite_a_taken_name() {
        let m = Mock::start(|_, c| mock::json(c, 200, "{}"));
        let (_d, sock) = start(&m, "k");
        for (name, data) in [
            ("a.tar.gz", "1"),
            ("a.tar.gz", "2"),
            ("a.tar.gz", "3"),
            ("r", "4"),
            ("r", "5"),
        ] {
            put(&sock, name, "tok", 1, data.as_bytes());
        }
        assert_eq!(
            files(&sock),
            ["a.tar (1).gz", "a.tar (2).gz", "a.tar.gz", "r", "r (1)"]
        );
        assert_eq!(
            std::fs::read(put_dir(&sock).join("a.tar.gz")).unwrap(),
            b"1"
        );
    }

    #[test]
    fn put_over_the_cap_is_refused_before_the_body() {
        let m = Mock::start(|_, c| mock::json(c, 200, "{}"));
        let (_d, sock) = start(&m, "k");
        let r = put(&sock, "big", "tok", PUT_MAX as usize + 1, b"");
        assert!(r.starts_with("HTTP/1.1 413"), "{r}");
        assert!(files(&sock).is_empty());
        assert!(
            put(&sock, "ok", "tok", 0, b"").starts_with("HTTP/1.1 200"),
            "an empty file is fine"
        );
    }
}
