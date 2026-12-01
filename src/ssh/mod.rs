//! `aish ssh [ssh options] host`: an interactive ssh session with aish running
//! on the server, while the models, memory and skills stay on this machine
//! (docs/UX.md, "aish ssh"). One ssh ControlMaster carries everything; the
//! server reaches the models through a remote forward to a key-holding proxy
//! here ([`gateway`]), so API keys never leave this machine.

mod gateway;
pub mod put;
mod send;
mod sync;

use std::ffi::OsString;
use std::io::{IsTerminal, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use crate::config::{self, Config};
use crate::config_edit;
use crate::fsio::{sha256_hex, write_atomic};
use crate::llm::help;
use crate::shell::quote;
use crate::update;

const VER: &str = env!("CARGO_PKG_VERSION");
/// ssh options that take a value.
const WITH_VALUE: &str = "BbcDEeFIiJLlmOoPpQRSWw";
/// ssh options that mean "not an interactive login": plain ssh.
const NOT_LOGIN: &str = "NTWfOGVQns";
/// The master leaves by itself this long after its last client (a killed aish
/// leaves no authenticated ssh behind).
const PERSIST: &str = "120s";
/// For the clients of the master: the master already holds the forwards.
const MUX: [&str; 2] = ["-o", "ClearAllForwardings=yes"];

/// `aish ssh` arguments: our own flags, the ssh arguments without them, and
/// the destination when they ask for an interactive login (no remote command,
/// no option that makes it something else).
#[derive(Debug, Default, PartialEq)]
struct Parsed {
    install: bool,
    local: bool,
    keep: bool,
    ssh: Vec<String>,
    dest: Option<String>,
}

/// Our flags count anywhere before the destination; after it the words belong to the remote command.
fn parse(args: &[String]) -> Parsed {
    let mut p = Parsed::default();
    let mut login = true;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--install" => p.install = true,
            "--local" => p.local = true,
            "--keep" => p.keep = true,
            _ => {
                p.ssh.push(a.clone());
                let flags = match a.strip_prefix('-') {
                    Some("-") => {
                        p.dest = it.next().cloned();
                        p.ssh.extend(p.dest.clone());
                        break;
                    }
                    Some(f) if !f.is_empty() => f,
                    _ => {
                        p.dest = Some(a.clone());
                        break;
                    }
                };
                for (i, c) in flags.char_indices() {
                    login &= !NOT_LOGIN.contains(c);
                    if WITH_VALUE.contains(c) {
                        if i + 1 == flags.len() {
                            p.ssh.extend(it.next().cloned());
                        }
                        break;
                    }
                }
            }
        }
    }
    login &= it.len() == 0;
    p.ssh.extend(it.cloned());
    p.dest = p.dest.filter(|_| login);
    p
}

fn rand_hex(n: usize) -> Result<String, String> {
    let mut b = vec![0u8; n];
    let mut f = std::fs::File::open("/dev/urandom").map_err(|e| e.to_string())?;
    f.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn exit_code(st: std::io::Result<std::process::ExitStatus>) -> i32 {
    st.ok().and_then(|s| s.code()).unwrap_or(255)
}

/// Where the sockets of the running `aish ssh` are: `aish-ssh-<pid>`.
fn sock_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map_or_else(|| "/tmp".into(), PathBuf::from)
}

fn sock_path(pid: u32) -> PathBuf {
    sock_dir().join(format!("aish-ssh-{pid}"))
}

/// The ssh ControlMaster of this run; closed (and its sockets removed) on drop.
pub struct Master {
    sock: PathBuf,
    gw_sock: PathBuf,
    host: String,
    /// The user's ssh arguments (they end with the host).
    args: Vec<String>,
}

impl Master {
    /// Log in with the user's own ssh and arguments (the password prompt, if
    /// any, is the normal one); `Err` is ssh's exit code.
    fn start(args: &[String], host: &str) -> Result<Master, i32> {
        let base = sock_path(std::process::id());
        let m = Master {
            sock: base.clone(),
            gw_sock: base.with_extension("gw"),
            host: host.to_owned(),
            args: args.to_vec(),
        };
        let st = Command::new("ssh")
            .args(["-o", "ControlMaster=yes", "-o"])
            .arg(format!("ControlPath={}", m.sock.display()))
            .arg("-o")
            .arg(format!("ControlPersist={PERSIST}"))
            .arg("-fN")
            .args(args)
            .status();
        match exit_code(st) {
            0 => Ok(m),
            c => Err(c),
        }
    }

    fn ssh(&self) -> Command {
        let mut c = Command::new("ssh");
        c.arg("-S").arg(&self.sock);
        c
    }

    /// The host without `user@`.
    fn short(&self) -> &str {
        self.host.rsplit('@').next().unwrap_or(&self.host)
    }

    /// Run `script` (POSIX sh, whatever the login shell is) on the server with
    /// `input` on stdin, no terminal and no prompts; its stdout, or the error text.
    fn run_bytes(&self, script: &str, input: &[u8]) -> Result<Vec<u8>, String> {
        let mut ch = self
            .ssh()
            .args(["-T", "-o", "BatchMode=yes"])
            .arg(&self.host)
            .arg(format!("sh -c {}", quote(script)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ssh: {e}"))?;
        let mut stdin = ch.stdin.take().ok_or("ssh: no stdin")?;
        let w = input.to_vec();
        let feeder = std::thread::spawn(move || stdin.write_all(&w));
        let out = ch.wait_with_output().map_err(|e| format!("ssh: {e}"))?;
        let _ = feeder.join();
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("{}: {}", self.host, err.trim()));
        }
        Ok(out.stdout)
    }

    fn run(&self, script: &str, input: &[u8]) -> Result<String, String> {
        let out = self.run_bytes(script, input)?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    /// An interactive `script` on the server over the master, with the user's
    /// own client options (`-A`, `-X`, `-e`, ...); its exit code.
    fn tty(&self, script: &str) -> i32 {
        let st = self
            .ssh()
            .arg("-t")
            .args(MUX)
            .args(&self.args)
            .arg(format!("sh -c {}", quote(script)))
            .status();
        exit_code(st)
    }

    /// Plain ssh with the user's arguments over the master.
    fn plain(&self) -> i32 {
        exit_code(self.ssh().args(MUX).args(&self.args).status())
    }

    /// Forward a port on the server's loopback to the gateway socket; the port.
    fn forward(&self) -> Result<u16, String> {
        let out = self
            .ssh()
            .args(["-O", "forward", "-R"])
            .arg(format!("127.0.0.1:0:{}", self.gw_sock.display()))
            .arg(&self.host)
            .output()
            .map_err(|e| format!("ssh: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout);
        text.split_whitespace()
            .last()
            .and_then(|p| p.parse().ok())
            .ok_or_else(|| {
                format!(
                    "no remote port: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )
            })
    }
}

impl Drop for Master {
    fn drop(&mut self) {
        let _ = self
            .ssh()
            .args(["-O", "exit"])
            .arg(&self.host)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = std::fs::remove_file(&self.sock);
        let _ = std::fs::remove_file(&self.gw_sock);
    }
}

/// `uname -m` as a release arch name.
fn release_arch(uname: &str) -> Option<&'static str> {
    match uname {
        "x86_64" => Some("x86_64"),
        "aarch64" | "arm64" => Some("aarch64"),
        "armv7l" | "armv7" | "armhf" => Some("armv7"),
        _ => None,
    }
}

/// bash 4.4 or newer (what aish needs), from `$BASH_VERSION`.
fn bash_ok(v: &str) -> bool {
    let mut n = v.split(['.', '(']).map(|x| x.parse::<u32>().unwrap_or(0));
    (n.next().unwrap_or(0), n.next().unwrap_or(0)) >= (4, 4)
}

/// The cached release binary in `dir`, if it still matches the sha256 kept next to it.
fn cached(dir: &Path) -> Option<Vec<u8>> {
    let b = std::fs::read(dir.join("aish")).ok()?;
    let sum = std::fs::read_to_string(dir.join("aish.sha256")).ok()?;
    (sum.trim() == sha256_hex(&b)).then_some(b)
}

/// This aish for `arch`: the running binary, or that arch's release. The
/// release is downloaded (and checked against SHA256SUMS) once; the copy in
/// the cache is trusted only while its own sha256, kept next to it, matches.
fn binary(arch: &str) -> Result<Vec<u8>, String> {
    if arch == std::env::consts::ARCH {
        return std::fs::read("/proc/self/exe").map_err(|e| format!("cannot read myself: {e}"));
    }
    let dir = crate::fsio::xdg("XDG_CACHE_HOME", ".cache")
        .ok_or("no HOME")?
        .join(format!("aish/remote/{VER}-{arch}"));
    if let Some(b) = cached(&dir) {
        return Ok(b);
    }
    let bin = update::binary_for(VER, arch)?;
    let _ = std::fs::create_dir_all(&dir);
    let _ = write_atomic(&dir.join("aish"), &bin, None)
        .and_then(|()| write_atomic(&dir.join("aish.sha256"), sha256_hex(&bin), None));
    Ok(bin)
}

/// Check the server and make sure `dest` (a path with `~`) holds this aish:
/// copied over ssh unless the sha256 there already matches, then run once.
fn install_binary(m: &Master, dest: &str, prune: bool) -> Result<(), String> {
    let probe = m.run(
        &format!("echo \"$(uname -m)\"; echo \"$(bash -c 'echo $BASH_VERSION' 2>/dev/null)\"; sha256sum {dest} 2>/dev/null | cut -d' ' -f1"),
        b"",
    )?;
    let mut l = probe.lines();
    let (uname, bash, sha) = (
        l.next().unwrap_or(""),
        l.next().unwrap_or(""),
        l.next().unwrap_or(""),
    );
    let arch = release_arch(uname).ok_or(format!("unsupported architecture {uname}"))?;
    if !bash_ok(bash) {
        return Err(if bash.is_empty() {
            "no bash on the server".into()
        } else {
            format!("bash {bash} is too old (need 4.4)")
        });
    }
    let bin = binary(arch)?;
    if sha != sha256_hex(&bin) {
        let put = format!("d={dest}; mkdir -p \"$(dirname \"$d\")\" && cat > \"$d.new\" && chmod 700 \"$d.new\" && mv \"$d.new\" \"$d\"");
        m.run(&put, &bin).map_err(|e| format!("copy failed: {e}"))?;
        if prune {
            m.run(&format!("cd ~/.cache/aish && for f in aish-*; do [ \"$f\" = aish-{VER} ] || rm -rf \"$f\"; done"), b"")?;
        }
    }
    m.run(&format!("{dest} --version"), b"")
        .map(|_| ())
        .map_err(|e| format!("cannot run aish there: {e}"))
}

/// This laptop's id (random, made once, kept in the state dir): it names the
/// laptop's dir on every server.
fn laptop_id() -> Result<String, String> {
    let path = crate::shell::state_dir().ok_or("no HOME")?.join("ssh-id");
    if let Ok(id) = std::fs::read_to_string(&path) {
        if id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(id);
        }
    }
    let id = rand_hex(6)?;
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(|e| e.to_string())?;
    std::fs::write(&path, &id).map_err(|e| e.to_string())?;
    Ok(id)
}

/// The private mark tells a local aish not to take keys until the command ends.
fn passthrough_mark() {
    print!("\x1b]1337;aish;ssh\x07");
    let _ = std::io::stdout().flush();
}

/// `host` (as typed, or without `user@`) is in `ssh: {local: [...]}` or `keep`.
fn in_list(list: &[String], host: &str) -> bool {
    let short = host.rsplit('@').next().unwrap_or(host);
    list.iter().any(|h| h == host || h == short)
}

/// The one dim line on connect: whose resources the session uses.
fn mode_line(host: &str, own: bool) -> String {
    if own {
        format!("aish ssh · {host}: its own aish · --local for the laptop's models")
    } else {
        format!("aish ssh · {host}: the laptop's models")
    }
}

/// The server's own working aish (`~/.local/bin/aish`, else on its PATH, not
/// our cached copy): it runs and the server has a config.
fn own_aish(m: &Master) -> Result<Option<String>, String> {
    let script = "for p in ~/.local/bin/aish \"$(command -v aish)\"; do [ -x \"$p\" ] && \"$p\" --version >/dev/null 2>&1 && [ -f ~/.config/aish/config.yaml ] && { echo \"$p\"; break; }; done; true";
    let out = m.run(script, b"")?;
    Ok(out.lines().next().map(str::to_owned))
}

/// The server's own aish takes the session (`Some(exit code)`) unless
/// `force_local` or the host is in `ssh: {local}`.
fn own_session(
    m: &Master,
    force_local: bool,
    cfg: &Result<Option<Config>, String>,
) -> Result<Option<i32>, String> {
    let listed = cfg
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .is_some_and(|c| in_list(&c.ssh.local, &m.host));
    if force_local || listed {
        return Ok(None);
    }
    let Some(path) = own_aish(m)? else {
        return Ok(None);
    };
    crate::term::note(&mode_line(m.short(), true));
    passthrough_mark();
    Ok(Some(m.tty(&format!("AISH_LOGIN=1 exec {}", quote(&path)))))
}

/// `--keep`: the host goes to `ssh: {keep: [...]}` unless it is there already.
fn keep_host(path: &Path, cfg: &Config, m: &Master) {
    if in_list(&cfg.ssh.keep, &m.host) {
        return;
    }
    let host = m.short();
    let mut list = cfg.ssh.keep.clone();
    list.push(host.to_owned());
    let saved = config_edit::save(
        path,
        |s| config_edit::set_nested_list(s, "ssh", "keep", &list),
        |c| c.ssh.keep == list,
    );
    crate::term::note(&if saved {
        format!("{host} added to ssh: keep")
    } else {
        format!("cannot add {host} to ssh: keep · add it by hand")
    });
}

/// The gateway the server's aish reaches the laptop's models through: the
/// forwarded port and its token.
fn start_gateway(m: &Master, cfg: &Config) -> Result<(u16, String), String> {
    let token = rand_hex(32)?;
    let _ = std::fs::remove_file(&m.gw_sock);
    let l = std::os::unix::net::UnixListener::bind(&m.gw_sock).map_err(|e| e.to_string())?;
    let _ = std::fs::set_permissions(
        &m.gw_sock,
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    );
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("no HOME")?);
    let put_dir = gateway::put_dir(&home, m.short());
    gateway::serve(
        l,
        Arc::new(gateway::Gateway::new(token.clone(), cfg, put_dir)),
    );
    Ok((m.forward()?, token))
}

/// The interactive session; `Err` means plain ssh instead (nothing started).
/// The server's own aish is used when it has one, unless `--local` is given
/// or the host is in `ssh: {local}`; else the laptop's models,
/// memory and skills. The remote aish is a login shell, like a real ssh login.
fn session(m: &Master, p: &Parsed) -> Result<i32, String> {
    let cfg_path = config::config_path().ok_or("no HOME")?;
    let src = std::fs::read_to_string(&cfg_path).ok();
    let cfg = src
        .as_deref()
        .map(Config::parse)
        .transpose()
        .map_err(|e| e.to_string());
    if let Some(code) = own_session(m, p.local, &cfg)? {
        return Ok(code);
    }
    let (src, cfg) = src.zip(cfg?).ok_or("no aish config to share")?;
    let cfg_dir = cfg_path.parent().unwrap_or(Path::new("."));
    let memory = cfg.ssh.memory_on();
    let keep = p.keep || !cfg.ssh.clean_on() || in_list(&cfg.ssh.keep, &m.host);
    if p.keep {
        keep_host(&cfg_path, &cfg, m);
    }
    let bin = format!("~/.cache/aish/aish-{VER}");
    install_binary(m, &bin, true)?;
    // `aish` on the PATH of the session (and of a tmux started in it)
    m.run(
        &format!("mkdir -p ~/.cache/aish/bin && ln -sfn ../aish-{VER} ~/.cache/aish/bin/aish"),
        b"",
    )?;
    let dir = format!("$HOME/.cache/aish/s-{}", laptop_id()?);
    sync::pull(m, &dir, cfg_dir, memory)?;
    sync::drop_dead_gw(m, &dir)?;

    let (port, token) = start_gateway(m, &cfg)?;
    let files = sync::collect(cfg_dir, memory);
    let config = sync::rewrite_config(&src)?;
    sync::push(m, &dir, &config, &format!("{port} {token}"), &files)?;

    crate::term::note(&mode_line(m.short(), false));
    passthrough_mark();
    let code = m.tty(&format!(
        "export AISH_LOGIN=1 AISH_CONFIG_DIR={dir} AISH_BIN=$HOME/.cache/aish/bin; exec \"$AISH_BIN/aish\""
    ));
    let pulled = sync::pull(m, &dir, cfg_dir, memory);
    let left = sync::leave(m, &dir);
    let done = pulled.and_then(|all| {
        left?;
        if all {
            sync::clean(m, &dir, keep)?;
        }
        Ok(())
    });
    if let Err(e) = done {
        crate::term::note(&format!("aish ssh: {e} · synced next time"));
    }
    Ok(code)
}

/// `aish ssh --install host`: aish into `~/.local/bin` there, then its `init` on the server.
fn install(m: &Master) -> i32 {
    let dest = "~/.local/bin/aish";
    match install_binary(m, dest, false) {
        Ok(()) => m.tty(&format!("{dest} init")),
        Err(e) => {
            eprintln!("aish ssh --install: {e}");
            1
        }
    }
}

/// Plain ssh with these arguments (no master yet: this process becomes ssh).
fn exec_plain(args: &[String]) -> i32 {
    eprintln!("aish: exec ssh: {}", Command::new("ssh").args(args).exec());
    127
}

/// `aish ssh ...`; the exit code.
pub fn run(args: &[OsString]) -> i32 {
    let args: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let p = parse(&args);
    if p.ssh.is_empty() {
        println!("{}", help::text("ssh"));
        return 2;
    }
    let tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let Some(host) = p.dest.as_deref().filter(|_| tty) else {
        if p.install {
            eprintln!("aish ssh --install: needs a host and a terminal · aish ssh --help");
            return 2;
        }
        return exec_plain(&p.ssh);
    };
    let m = match Master::start(&p.ssh, host) {
        Ok(m) => m,
        Err(c) => return c,
    };
    if p.install {
        return install(&m);
    }
    match session(&m, &p) {
        Ok(c) => c,
        Err(e) => {
            crate::term::note(&format!("aish ssh: {e} · plain ssh"));
            m.plain()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(Into::into).collect()
    }

    fn dest(s: &str) -> Option<String> {
        parse(&args(s)).dest
    }

    #[test]
    fn interactive_logins() {
        assert_eq!(dest("host"), Some("host".into()));
        assert_eq!(dest("user@host"), Some("user@host".into()));
        assert_eq!(
            dest("-p 2222 -i key -o StrictHostKeyChecking=no host"),
            Some("host".into())
        );
        assert_eq!(dest("-p2222 -tt -A host"), Some("host".into()));
        assert_eq!(dest("-Aqp 22 host"), Some("host".into()));
        assert_eq!(dest("-J jump -L 80:x:80 host"), Some("host".into()));
        assert_eq!(dest("-- host"), Some("host".into()));
        assert_eq!(dest("-l bob host"), Some("host".into()));
        assert_eq!(dest("-B eth0 -P tag host"), Some("host".into()));
    }

    #[test]
    fn everything_else_is_plain_ssh() {
        assert_eq!(dest("host ls -l"), None, "a remote command");
        assert_eq!(dest("-p 22 host uptime"), None);
        assert_eq!(
            dest("host -p 2222"),
            None,
            "options after the host: plain ssh"
        );
        for o in [
            "-N",
            "-T",
            "-f",
            "-G",
            "-V",
            "-n",
            "-s",
            "-W h:1",
            "-O check",
            "-Q cipher",
            "-NT",
            "-fN",
        ] {
            assert_eq!(dest(&format!("{o} host")), None, "{o}");
        }
        assert_eq!(dest("-p 22"), None, "no host");
        assert_eq!(dest("-o N host"), Some("host".into()), "N is a value here");
        assert_eq!(dest(""), None);
    }

    #[test]
    fn own_flags_count_anywhere_before_the_destination() {
        let p = parse(&args("--local -p 22 host"));
        assert_eq!(
            (p.install, p.local, p.dest.as_deref()),
            (false, true, Some("host"))
        );
        assert_eq!(p.ssh, args("-p 22 host"));
        let p = parse(&args("-F cfg --local host"));
        assert_eq!((p.local, p.dest.as_deref()), (true, Some("host")));
        assert_eq!(p.ssh, args("-F cfg host"), "--local does not reach ssh");
        let p = parse(&args("--keep -A host"));
        assert!(p.keep && p.ssh == args("-A host"));
        let p = parse(&args("-p 22 --install -A host"));
        assert!(p.install);
        assert_eq!(p.ssh, args("-p 22 -A host"));
        let p = parse(&args("-p 22 host --local"));
        assert_eq!(
            (p.local, p.dest),
            (false, None),
            "after the host it is the remote command's"
        );
        assert_eq!(p.ssh, args("-p 22 host --local"));
    }

    #[test]
    fn host_list_matches_host_or_user_at_host() {
        let l = vec!["nas".to_string(), "bob@web1".to_string()];
        assert!(in_list(&l, "nas") && in_list(&l, "root@nas"));
        assert!(in_list(&l, "bob@web1") && !in_list(&l, "web1"));
        assert!(!in_list(&l, "nas2") && !in_list(&[], "nas"));
    }

    #[test]
    fn connect_line_says_whose_resources() {
        assert_eq!(
            mode_line("nas", true),
            "aish ssh · nas: its own aish · --local for the laptop's models"
        );
        assert_eq!(
            mode_line("nas", false),
            "aish ssh · nas: the laptop's models"
        );
    }

    #[test]
    fn server_checks() {
        assert_eq!(release_arch("x86_64"), Some("x86_64"));
        assert_eq!(release_arch("arm64"), Some("aarch64"));
        assert_eq!(release_arch("armv7l"), Some("armv7"));
        assert_eq!(release_arch("armhf"), Some("armv7"));
        assert_eq!(release_arch("armv6l"), None);
        assert!(bash_ok("5.2.15(1)-release") && bash_ok("4.4.20(1)-release") && bash_ok("4.4.0"));
        assert!(!bash_ok("4.3.48(1)-release") && !bash_ok("3.2.57(1)-release") && !bash_ok(""));
    }

    #[test]
    fn a_cached_release_binary_must_match_its_sum() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(cached(d.path()), None);
        write_atomic(&d.path().join("aish"), b"bin", None).unwrap();
        write_atomic(&d.path().join("aish.sha256"), sha256_hex(b"bin"), None).unwrap();
        assert_eq!(cached(d.path()).as_deref(), Some(&b"bin"[..]));
        std::fs::write(d.path().join("aish"), "tampered").unwrap();
        assert_eq!(cached(d.path()), None, "a changed file is not trusted");
    }
}
