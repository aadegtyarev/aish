//! `aish ssh` laptop mode, server side: requests go to a loopback port that
//! sshd forwards to the laptop. After a dropped connection that port is free
//! and another user could bind it, so the owner of the listener is checked.

use std::os::unix::fs::MetadataExt;

/// A loopback port nobody can listen on (non-root users cannot bind below
/// 1024): requests to it are refused.
pub const CLOSED_PORT: u16 = 1;
pub const NOT_CONNECTED: &str = "the laptop is not connected: reconnect with aish ssh";

/// The port of a `via` on 127.0.0.1, in laptop mode (`AISH_CONFIG_DIR` set).
pub fn port(via: &str) -> Option<u16> {
    std::env::var_os("AISH_CONFIG_DIR").filter(|v| !v.is_empty())?;
    let u = url::Url::parse(via).ok()?;
    (u.host_str()? == "127.0.0.1").then(|| u.port_or_known_default())?
}

/// A LISTEN socket on 127.0.0.1:`port` owned by `uid` is in `tcp` (the text of
/// /proc/net/tcp: `sl local rem st tx:rx tr:when retr uid ...`).
pub fn listener_is_ours(tcp: &str, port: u16, uid: u32) -> bool {
    let local = format!("0100007F:{port:04X}");
    let uid = uid.to_string();
    tcp.lines().skip(1).any(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        f.get(1) == Some(&local.as_str())
            && f.get(3) == Some(&"0A")
            && f.get(7) == Some(&uid.as_str())
    })
}

/// `via` to send to: itself, or the closed port when the loopback port in
/// laptop mode has no listener of ours. Without /proc/net/tcp: allowed.
pub fn checked(via: String) -> String {
    let (Some(port), Ok(tcp), Ok(me)) = (
        port(&via),
        std::fs::read_to_string("/proc/net/tcp"),
        std::fs::metadata("/proc/self"),
    ) else {
        return via;
    };
    if listener_is_ours(&tcp, port, me.uid()) {
        via
    } else {
        format!("http://127.0.0.1:{CLOSED_PORT}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TCP: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1092 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 11111 1 0000000000000000 100 0 0 10 0
   1: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 22222 1 0000000000000000 100 0 0 10 0
   2: 0100007F:2000 0100007F:9999 01 00000000:00000000 00:00000000 00000000  1000        0 33333 1 0000000000000000 100 0 0 10 0
   3: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 44444 1 0000000000000000 100 0 0 10 0
";

    #[test]
    fn a_listener_of_ours_on_loopback_passes() {
        assert!(listener_is_ours(TCP, 0x1092, 1000));
    }

    #[test]
    fn a_listener_of_another_user_does_not() {
        assert!(!listener_is_ours(TCP, 0x1F90, 1000));
        assert!(!listener_is_ours(TCP, 0x1092, 1001));
    }

    #[test]
    fn no_listener_means_no() {
        assert!(!listener_is_ours(TCP, 0x1234, 1000), "nothing on the port");
        assert!(!listener_is_ours(TCP, 0x2000, 1000), "not in LISTEN state");
        assert!(!listener_is_ours(TCP, 0x0016, 0), "not on 127.0.0.1");
        assert!(!listener_is_ours("", 0x1092, 1000));
    }
}
