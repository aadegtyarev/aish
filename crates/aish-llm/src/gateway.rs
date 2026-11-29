//! `aish ssh` laptop mode, server side: each session of the laptop writes
//! `gw/<laptop pid>` (`port token`) next to the config, and sshd forwards that
//! loopback port to the laptop. After a dropped connection the port is free
//! and another user of the server could listen on it, so the gateway is
//! picked at every send, and only one whose listener is ours is used.

use std::path::Path;

/// A LISTEN socket on 127.0.0.1:`port` (or 0.0.0.0, `GatewayPorts yes`) in
/// `tcp` (the text of /proc/net/tcp: `sl local rem st tx:rx tr:when retr uid
/// ...`) that belongs to `euid` or root (dropbear forwards as root).
fn ours(tcp: &str, port: u16, euid: u32) -> bool {
    let local = [
        format!("0100007F:{port:04X}"),
        format!("00000000:{port:04X}"),
    ];
    tcp.lines().skip(1).any(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let uid = f.get(7).and_then(|u| u.parse::<u32>().ok());
        f.get(3) == Some(&"0A")
            && f.get(1).is_some_and(|a| local.iter().any(|x| x == a))
            && uid.is_some_and(|u| u == euid || u == 0)
    })
}

/// The newest gw file of `dir` whose port has a listener of ours: (port, token).
pub(crate) fn live(dir: &Path, tcp: &str, euid: u32) -> Option<(u16, String)> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files.into_iter().find_map(|(_, p)| {
        let text = std::fs::read_to_string(p).ok()?;
        let (port, token) = text.split_once(' ')?;
        let port = port.parse().ok()?;
        ours(tcp, port, euid).then(|| (port, token.trim().to_owned()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TCP: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1092 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 11111 1 0000000000000000 100 0 0 10 0
   1: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1001        0 22222 1 0000000000000000 100 0 0 10 0
   2: 0100007F:2000 0100007F:9999 01 00000000:00000000 00:00000000 00000000  1000        0 33333 1 0000000000000000 100 0 0 10 0
   3: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 44444 1 0000000000000000 100 0 0 10 0
   4: 0100007F:3000 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 55555 1 0000000000000000 100 0 0 10 0
   5: 0201A8C0:4000 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 66666 1 0000000000000000 100 0 0 10 0
";

    #[test]
    fn listeners_of_ours_pass_others_do_not() {
        assert!(ours(TCP, 0x1092, 1000), "ours on 127.0.0.1");
        assert!(ours(TCP, 0x0016, 1000), "ours on 0.0.0.0");
        assert!(ours(TCP, 0x3000, 1000), "root's (dropbear)");
        assert!(!ours(TCP, 0x1F90, 1000), "another user's");
        assert!(!ours(TCP, 0x2000, 1000), "not LISTEN");
        assert!(!ours(TCP, 0x4000, 1000), "another address");
        assert!(!ours(TCP, 0x7777, 1000), "no listener");
        assert!(!ours("", 0x1092, 1000));
    }

    /// A gw dir with files written oldest first (mtime 10 s apart).
    fn gw(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let now = std::time::SystemTime::now();
        for (i, (name, text)) in files.iter().enumerate() {
            let f = std::fs::File::create(d.path().join(name)).unwrap();
            std::io::Write::write_all(&mut &f, text.as_bytes()).unwrap();
            f.set_modified(now + std::time::Duration::from_secs(10 * i as u64))
                .unwrap();
        }
        d
    }

    #[test]
    fn the_newest_live_gateway_wins() {
        let d = gw(&[("1", "4242 old"), ("2", "22 new")]);
        assert_eq!(live(d.path(), TCP, 1000), Some((22, "new".into())));
    }

    #[test]
    fn a_dead_gateway_is_skipped() {
        // newest first: no listener, another user's listener, then ours
        let d = gw(&[
            ("1", "4242 ours"),
            ("2", "8080 theirs"),
            ("3", "30000 none"),
        ]);
        assert_eq!(live(d.path(), TCP, 1000), Some((4242, "ours".into())));
    }

    #[test]
    fn no_live_gateway_means_none() {
        let d = gw(&[("1", "8080 theirs"), ("2", "junk")]);
        assert_eq!(live(d.path(), TCP, 1000), None);
        assert_eq!(live(d.path(), "", 1000), None, "no /proc/net/tcp");
        assert_eq!(live(&d.path().join("missing"), TCP, 1000), None);
    }
}
