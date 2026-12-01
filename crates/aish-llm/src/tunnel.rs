//! https through an http proxy, with the proxy hidden from ureq: ureq 2 never
//! reuses a connection made through a proxy it knows about (it keeps it under
//! another key than it looks for).

use std::io;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::{Arc, OnceLock};

use ureq::{ReadWrite, TlsConnector};

/// The tunnel to one `host:port` through one proxy.
#[derive(Clone)]
pub struct Tunnel {
    proxy: String,
    target: String,
}

impl Tunnel {
    /// For an https `url` and a plain `http://host:port` proxy; the rest is ureq's.
    pub fn new(url: &str, proxy: &str) -> Option<Tunnel> {
        let u = url::Url::parse(url).ok()?;
        let p = match proxy.contains("://") {
            true => url::Url::parse(proxy),
            false => url::Url::parse(&format!("http://{proxy}")),
        };
        let p = p.ok()?;
        let plain = p.scheme() == "http" && p.username().is_empty() && p.password().is_none();
        (u.scheme() == "https" && plain).then_some(())?;
        let at = |u: &url::Url| Some(format!("{}:{}", u.host()?, u.port_or_known_default()?));
        Some(Tunnel {
            proxy: at(&p)?,
            target: at(&u)?,
        })
    }

    /// Where to connect instead of the target.
    pub fn addrs(&self) -> io::Result<Vec<SocketAddr>> {
        Ok(self.proxy.to_socket_addrs()?.collect())
    }
}

/// `CONNECT` and the proxy's answer; nothing after the answer is read.
fn open(io: &mut dyn ReadWrite, target: &str) -> io::Result<()> {
    // in one piece: `write!` would send a packet for every part of it
    let ask = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n");
    io.write_all(ask.as_bytes())?;
    io.flush()?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut b = [0];
        if head.len() > 8192 || io.read(&mut b)? == 0 {
            return Err(io::Error::other("bad answer of the proxy"));
        }
        head.push(b[0]);
    }
    let line = String::from_utf8_lossy(&head);
    let line = line.lines().next().unwrap_or("");
    match line.split(' ').nth(1) {
        Some("200") => Ok(()),
        _ => Err(io::Error::other(format!("proxy: {line}"))),
    }
}

/// TLS as ureq does it by default.
fn tls() -> Arc<rustls::ClientConfig> {
    static TLS: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    let make = || {
        let provider = rustls::crypto::ring::default_provider();
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let versions = rustls::ClientConfig::builder_with_provider(provider.into())
            .with_safe_default_protocol_versions();
        let b = versions.expect("ring knows the default versions");
        Arc::new(b.with_root_certificates(roots).with_no_client_auth())
    };
    TLS.get_or_init(make).clone()
}

impl TlsConnector for Tunnel {
    fn connect(
        &self,
        dns_name: &str,
        mut io: Box<dyn ReadWrite>,
    ) -> Result<Box<dyn ReadWrite>, ureq::Error> {
        open(&mut *io, &self.target)?;
        tls().connect(dns_name, io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};

    #[test]
    fn which_proxies() {
        let t = |u, p| Tunnel::new(u, p).map(|t| (t.proxy, t.target));
        let want = Some(("127.0.0.1:1081".into(), "api.x.com:443".into()));
        assert_eq!(t("https://api.x.com/v1", "http://127.0.0.1:1081"), want);
        assert_eq!(t("https://api.x.com/v1", "127.0.0.1:1081"), want);
        for (u, p) in [
            ("http://api.x.com/v1", "http://p:1"),
            ("https://api.x.com/v1", "socks5://p:1"),
            ("https://api.x.com/v1", "https://p:1"),
            ("https://api.x.com/v1", "http://me:pw@p:1"),
        ] {
            assert_eq!(t(u, p), None, "{u} {p}");
        }
    }

    #[test]
    fn the_proxy_is_asked_and_may_refuse() {
        for (answer, ok) in [
            ("HTTP/1.1 200 Connection established\r\n\r\nTLS", true),
            ("HTTP/1.1 403 Forbidden\r\n\r\n", false),
            ("HTTP/1.1 200", false),
        ] {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let mut c = l.accept().unwrap().0;
                let (mut asked, mut b) = (Vec::new(), [0; 512]);
                while !asked.ends_with(b"\r\n\r\n") {
                    let n = c.read(&mut b).unwrap();
                    assert!(n > 0);
                    asked.extend_from_slice(&b[..n]);
                }
                c.write_all(answer.as_bytes()).unwrap();
                String::from_utf8(asked).unwrap()
            });
            let mut c = TcpStream::connect(addr).unwrap();
            assert_eq!(open(&mut c, "api.x.com:443").is_ok(), ok, "{answer}");
            let asked = server.join().unwrap();
            assert!(asked.starts_with("CONNECT api.x.com:443 HTTP/1.1\r\n"));
            if ok {
                let mut rest = String::new();
                c.read_to_string(&mut rest).unwrap();
                assert_eq!(rest, "TLS", "nothing after the answer was eaten");
            }
        }
    }
}
