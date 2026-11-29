//! `aish put` against a fake laptop gateway on a loopback port.

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;

use common::aish_cmd;

/// `aish put <files>` with `AISH_CONFIG_DIR` in `cfg`; (stdout, stderr, exit code).
fn put(home: &std::path::Path, cfg: &std::path::Path, files: &[&str]) -> (String, String, i32) {
    let o = aish_cmd(home, "")
        .env("AISH_CONFIG_DIR", cfg)
        .current_dir(home)
        .arg("put")
        .args(files)
        .output()
        .unwrap();
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
        o.status.code().unwrap(),
    )
}

#[test]
fn put_sends_files_and_prints_where_they_went() {
    let home = tempfile::tempdir().unwrap();
    let cfg = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("my file.txt"), "hello").unwrap();
    std::fs::create_dir(home.path().join("d")).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    std::fs::create_dir(cfg.path().join("gw")).unwrap();
    std::fs::write(
        cfg.path().join("gw/1"),
        format!("{} TOK\n", l.local_addr().unwrap().port()),
    )
    .unwrap();
    let fake = std::thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        c.set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 1024];
        while !String::from_utf8_lossy(&got).ends_with("hello") {
            let n = c.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        let path = "~/Downloads/aish/nas/my file.txt";
        write!(
            c,
            "HTTP/1.1 200 X\r\nContent-Length: {}\r\n\r\n{path}",
            path.len()
        )
        .unwrap();
        String::from_utf8(got).unwrap()
    });
    let (out, err, code) = put(home.path(), cfg.path(), &["my file.txt", "d"]);
    let req = fake.join().unwrap().to_lowercase();
    assert!(
        req.starts_with("put /put/my%20file%2etxt http/1.1"),
        "{req}"
    );
    assert!(req.contains("authorization: bearer tok"), "{req}");
    assert!(req.contains("content-length: 5"), "{req}");
    assert_eq!(
        out,
        "sent my file.txt → laptop:~/Downloads/aish/nas/my file.txt\n"
    );
    assert!(err.contains("d: not a regular file"), "{err}");
    assert_eq!(code, 1, "a refused directory fails the run");
}

#[test]
fn put_without_a_gateway_says_so_and_fails() {
    let home = tempfile::tempdir().unwrap();
    let cfg = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("f"), "x").unwrap();
    let (out, err, code) = put(home.path(), cfg.path(), &["f"]);
    assert_eq!(out, "");
    assert_eq!(
        err,
        "aish put: not in an aish ssh session with the laptop (aish ssh --local)\n"
    );
    assert_eq!(code, 1);
}

#[test]
fn put_with_no_files_prints_usage_and_exits_2() {
    let home = tempfile::tempdir().unwrap();
    let (_, err, code) = put(home.path(), home.path(), &[]);
    assert!(err.starts_with("usage: aish put"), "{err}");
    assert_eq!(code, 2);
}

#[test]
fn put_sends_the_content_of_a_file_whose_size_is_reported_as_0() {
    let home = tempfile::tempdir().unwrap();
    let cfg = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    std::fs::create_dir(cfg.path().join("gw")).unwrap();
    std::fs::write(
        cfg.path().join("gw/1"),
        format!("{} TOK\n", l.local_addr().unwrap().port()),
    )
    .unwrap();
    let fake = std::thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        c.set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        let mut want = usize::MAX;
        loop {
            let text = String::from_utf8_lossy(&got).to_lowercase();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let n = head.split("content-length: ").nth(1).unwrap();
                want = n.split("\r\n").next().unwrap().parse().unwrap();
                if body.len() >= want {
                    break;
                }
            }
            let n = c.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        write!(c, "HTTP/1.1 200 X\r\nContent-Length: 1\r\n\r\nx").unwrap();
        want
    });
    let (_, _, code) = put(home.path(), cfg.path(), &["/proc/version"]);
    assert_eq!(code, 0);
    assert!(fake.join().unwrap() > 0, "the real content was sent");
}
