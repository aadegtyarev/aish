//! `aish put FILE... host:[dir]`: files to a server, by scp. An `aish ssh` to that
//! host that is open here lends its connection, so there is no second login.

use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{parse, sock_dir, sock_path, MUX};

/// `host:path`, as scp reads it; a file of that name is a file.
fn target(arg: &str) -> Option<(&str, &str)> {
    let (host, path) = arg.split_once(':')?;
    let remote = !host.is_empty() && !host.starts_with('-') && !host.contains('/');
    (remote && !Path::new(arg).exists()).then_some((host, path))
}

/// `host` names the session to `dest`: as typed there, or without its `user@`.
fn same_host(host: &str, dest: &str) -> bool {
    host == dest || dest.rsplit('@').next() == Some(host)
}

/// The destination of the running `aish ssh` with this pid, from its command line.
fn destination(pid: u32) -> Option<String> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let words: Vec<String> = raw
        .split(|b| *b == 0)
        .map(|w| String::from_utf8_lossy(w).into_owned())
        .collect();
    let at = words.iter().position(|w| w == "ssh")?;
    parse(words.get(at + 1..words.len() - 1)?).dest
}

/// The open connection to `host`: its socket and destination. The socket may be
/// in /tmp, so only one of this user's processes and files counts.
fn connection(host: &str) -> Option<(PathBuf, String)> {
    let me = std::fs::metadata("/proc/self").ok()?.uid();
    let mine = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.uid() == me);
    let pids = std::fs::read_dir(sock_dir())
        .ok()?
        .flatten()
        .filter_map(|f| {
            let name = f.file_name().to_string_lossy().into_owned();
            name.strip_prefix("aish-ssh-")?.parse::<u32>().ok()
        });
    pids.filter(|p| mine(&sock_path(*p)) && mine(Path::new(&format!("/proc/{p}"))))
        .filter_map(|p| Some((sock_path(p), destination(p)?)))
        .find(|(_, dest)| same_host(host, dest))
}

/// Replaced by scp when the last argument is `host:[dir]`; the exit code if scp
/// cannot run, None if the arguments are only files.
pub fn run(args: &[OsString]) -> Option<i32> {
    let (last, files) = args.split_last().filter(|(_, f)| !f.is_empty())?;
    let last = last.to_str()?;
    let (host, path) = target(last)?;
    let mut scp = Command::new("scp");
    scp.arg("-r");
    let to = match connection(host) {
        Some((sock, dest)) => {
            scp.arg("-o").arg(format!("ControlPath={}", sock.display()));
            scp.args(["-o", "ControlMaster=no"]).args(MUX);
            format!("{dest}:{path}")
        }
        None => last.to_owned(),
    };
    eprintln!(
        "aish: exec scp: {}",
        scp.arg("--").args(files).arg(to).exec()
    );
    Some(127)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets() {
        assert_eq!(target("nas:"), Some(("nas", "")));
        assert_eq!(target("me@nas:/srv/a:b"), Some(("me@nas", "/srv/a:b")));
        for f in ["nas", ":x", "./a:b", "-oProxyCommand=x:"] {
            assert_eq!(target(f), None, "{f}");
        }
    }

    #[test]
    fn hosts() {
        assert!(same_host("nas", "nas") && same_host("nas", "me@nas"));
        assert!(same_host("me@nas", "me@nas"));
        assert!(!same_host("bob@nas", "me@nas") && !same_host("me@nas", "nas"));
    }
}
