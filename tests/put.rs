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
        let mut got = Vec::new();
        let mut buf = [0u8; 1024];
        while !String::from_utf8_lossy(&got).ends_with("hello") {
            let n = c.read(&mut buf).unwrap();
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
