//! `aish ssh` against a fake `ssh` on PATH that runs the "remote" commands
//! locally with a separate HOME (no real network, no real keys).

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::{aish_cmd, spawn, write_config};
use expectrl::{Eof, Session};
use tempfile::TempDir;

const VER: &str = env!("CARGO_PKG_VERSION");
const KEY: &str = "sk-REAL-KEY-123";
const BRAVE: &str = "BRAVE-REAL-456";

/// The fake ssh: logs its arguments; a master start and `-O` calls just succeed
/// (`-O forward` prints a port, unless ClearAllForwardings cancels it, as in real ssh),
/// anything else runs on the "server".
const FAKE_SSH: &str = r#"#!/bin/sh
echo "$*" >> "$FAKE_LOG"
all=" $* "
case "$all" in *" -fN "*) exit 0 ;; esac
op=
while :; do
  case "$1" in -S|-o|-R|-p|-F) shift 2 ;; -t|-T) shift ;; -O) op=$2; shift 2 ;; *) break ;; esac
done
case "$all" in *ClearAllForwardings=yes*) [ "$op" = forward ] && exit 255 ;; esac
[ "$op" = forward ] && { echo 4242; exit 0; }
[ -n "$op" ] && exit 0
shift
export HOME="$FAKE_REMOTE" XDG_STATE_HOME="$FAKE_REMOTE/state" PATH="$FAKE_REMOTE_BIN:$PATH"
cd "$HOME" || exit 1
[ $# -eq 0 ] && PS1='plain> ' exec sh -i
exec sh -c "$*"
"#;

struct Env {
    laptop: TempDir,
    remote: TempDir,
    bin: TempDir,
    log: PathBuf,
}

impl Env {
    fn new(extra_cfg: &str) -> Env {
        let mut e = Env {
            laptop: tempfile::tempdir().unwrap(),
            remote: tempfile::tempdir().unwrap(),
            bin: tempfile::tempdir().unwrap(),
            log: PathBuf::new(),
        };
        e.log = e.laptop.path().join("fake.log");
        script(&e.bin.path().join("ssh"), FAKE_SSH);
        std::fs::write(e.remote.path().join(".bashrc"), "PS1='R> '\n").unwrap();
        // the remote aish is a login shell: ~/.profile, as a real server's usually reads .bashrc
        std::fs::write(e.remote.path().join(".profile"), ". ~/.bashrc\n").unwrap();
        write_config(
            e.laptop.path(),
            &format!(
                "providers:\n  - id: cloud\n    url: https://api.example.com/v1\n    type: chat\n    key: {KEY}\n    models: {{m: {{id: t}}}}\nroles:\n  chat: {{id: cloud/m}}\nweb: {{brave_key: {BRAVE}}}\n{extra_cfg}"
            ),
        );
        let cfg = e.laptop.path().join(".config/aish");
        std::fs::create_dir_all(cfg.join("skills")).unwrap();
        std::fs::write(cfg.join("memory.md"), "laptop memory\n").unwrap();
        std::fs::write(cfg.join("skills/s1.md"), "when: x\nskill one\n").unwrap();
        e
    }

    fn cache(&self) -> PathBuf {
        self.remote.path().join(".cache/aish")
    }

    fn cfg(&self) -> PathBuf {
        self.laptop.path().join(".config/aish")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// `aish ssh <args>` with the fake ssh first on PATH.
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = aish_cmd(self.laptop.path(), "");
        let path = format!(
            "{}:{}",
            self.bin.path().display(),
            std::env::var("PATH").unwrap()
        );
        c.env("PATH", path)
            .env("FAKE_LOG", &self.log)
            .env("FAKE_REMOTE", self.remote.path())
            .env("FAKE_REMOTE_BIN", self.remote.path().join("bin"))
            .env("XDG_RUNTIME_DIR", self.laptop.path())
            .arg("ssh")
            .args(args);
        c
    }

    fn session(&self, args: &[&str]) -> Session {
        spawn(self.cmd(args))
    }
}

/// Write an executable script.
fn script(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

/// A shell command in the remote aish whose output can be told from its echo.
fn ls_session_dir() -> &'static str {
    "echo cfg=$(ls -A $AISH_CONFIG_DIR | tr '\\n' ' '); grep -rl 'sk-REAL\\|BRAVE-REAL' $AISH_CONFIG_DIR || echo NO\"\"KEY"
}

#[test]
fn session_copies_and_syncs() {
    let e = Env::new("");
    let old = e.cache().join("aish-0.0.1");
    std::fs::create_dir_all(e.cache()).unwrap();
    std::fs::write(&old, "old").unwrap();

    let mut p = e.session(&["box"]);
    p.expect("R> ").unwrap();
    p.send_line(ls_session_dir()).unwrap();
    p.expect("NOKEY").unwrap(); // no key, no brave key anywhere in the session dir
    assert_eq!(
        std::fs::read(e.cache().join(format!("aish-{VER}"))).unwrap(),
        std::fs::read(env!("CARGO_BIN_EXE_aish")).unwrap()
    );
    assert!(!old.exists(), "other versions are removed");
    p.send_line("echo remote >> $AISH_CONFIG_DIR/memory.md; echo ok\"\"1")
        .unwrap();
    p.expect("ok1").unwrap();
    p.send_line("grep -h via: $AISH_CONFIG_DIR/config.yaml")
        .unwrap();
    p.expect("via: http://127.0.0.1:0/p/cloud/v1").unwrap();
    p.send_line("exit").unwrap();
    p.expect(Eof).unwrap();

    assert_eq!(
        std::fs::read_to_string(e.cfg().join("memory.md")).unwrap(),
        "laptop memory\nremote\n"
    );
    assert!(!e.cache().exists(), "nothing is left on the server");
    let log = e.log();
    assert!(log.contains("-O exit"), "the master is closed:\n{log}");
    assert_eq!(log.matches("chmod 700").count(), 1);

    // second run: a change on both sides is a conflict
    let mut p = e.session(&["box"]);
    p.expect("R> ").unwrap();
    std::fs::write(e.cfg().join("memory.md"), "laptop edited\n").unwrap();
    p.send_line("echo server >> $AISH_CONFIG_DIR/memory.md; echo ok\"\"2")
        .unwrap();
    p.expect("ok2").unwrap();
    p.send_line("exit").unwrap();
    p.expect(Eof).unwrap();
    assert_eq!(
        std::fs::read_to_string(e.cfg().join("memory.md")).unwrap(),
        "laptop edited\n"
    );
    assert_eq!(
        std::fs::read_to_string(e.cfg().join("memory.md.box")).unwrap(),
        "laptop memory\nremote\nserver\n"
    );
}

#[test]
fn memory_off_sends_no_memory() {
    let e = Env::new("ssh: {memory: off}\n");
    let mut p = e.session(&["box"]);
    p.expect("R> ").unwrap();
    p.send_line("ls $AISH_CONFIG_DIR/memory.md || echo NO\"\"MEM")
        .unwrap();
    p.expect("NOMEM").unwrap();
    p.send_line("exit").unwrap();
    p.expect(Eof).unwrap();
}

/// Run a laptop-mode session to its prompt, then `body`, then exit.
fn with_session(e: &Env, body: impl FnOnce(&mut Session)) {
    let mut p = e.session(&["box"]);
    p.expect("R> ").unwrap();
    body(&mut p);
    p.send_line("exit").unwrap();
    p.expect(Eof).unwrap();
}

/// In a session: what keeps the server's files, as another live session would.
fn stay(p: &mut Session) {
    let live = std::process::id();
    p.send_line(format!(
        "echo '5555 TOK' > $AISH_CONFIG_DIR/gw/{live}; echo kept\"\"1"
    ))
    .unwrap();
    p.expect("kept1").unwrap();
}

/// The laptop's dir on the server.
fn dir(e: &Env) -> PathBuf {
    let all: Vec<_> = std::fs::read_dir(e.cache())
        .unwrap()
        .flatten()
        .filter(|f| f.file_name().to_string_lossy().starts_with("s-"))
        .collect();
    assert_eq!(all.len(), 1, "one dir for the laptop: {all:?}");
    all[0].path()
}

#[test]
fn the_same_dir_is_reused_and_a_change_in_it_is_pulled_on_connect() {
    let e = Env::new("");
    with_session(&e, stay);
    let d = dir(&e);
    // a tmux pane kept working after the session ended
    std::fs::write(d.join("memory.md"), "laptop memory\nfrom a pane\n").unwrap();
    std::fs::write(d.join("skills/new.md"), "when: y\nnew skill\n").unwrap();
    with_session(&e, |_| {});
    assert_eq!(dir(&e), d, "same dir");
    assert_eq!(
        std::fs::read_to_string(e.cfg().join("memory.md")).unwrap(),
        "laptop memory\nfrom a pane\n"
    );
    assert!(e.cfg().join("skills/new.md").exists());
    assert_eq!(
        std::fs::read_to_string(d.join("memory.md")).unwrap(),
        "laptop memory\nfrom a pane\n",
        "and pushed back as it is now"
    );
    let id = std::fs::read_to_string(e.laptop.path().join("state/aish/ssh-id")).unwrap();
    assert_eq!(d.file_name().unwrap().to_string_lossy(), format!("s-{id}"));
}

#[test]
fn an_aish_left_running_keeps_the_files_and_the_binary() {
    let e = Env::new("");
    let bin = e.cache().join("bin/aish");
    let mut pane = None;
    with_session(&e, |_| {
        let mut aish = Command::new(&bin);
        aish.env("HOME", e.remote.path());
        let mut p = spawn(aish);
        p.expect("R> ").unwrap();
        pane = Some(p);
    });
    assert!(bin.exists() && dir(&e).join("config.yaml").exists());
    let mut p = pane.unwrap();
    p.send_line("exit").unwrap();
    p.expect(Eof).unwrap();
    with_session(&e, |_| {});
    assert!(!e.cache().exists(), "the last one out cleans up");
}

/// After a session with `args`: only the binary is left on the server.
fn only_the_binary_is_left(e: &Env, args: &[&str]) {
    laptop_mode_line(e, args);
    assert!(e.cache().join("bin/aish").exists());
    let dirs = std::fs::read_dir(e.cache()).unwrap().flatten();
    let names: Vec<_> = dirs.map(|f| f.file_name()).collect();
    assert_eq!(names.len(), 2, "the laptop's files are gone: {names:?}");
}

#[test]
fn keep_adds_the_host_and_leaves_the_binary() {
    let e = Env::new("ssh: {memory: on}\n");
    only_the_binary_is_left(&e, &["--keep", "me@box"]);
    let cfg = std::fs::read_to_string(e.cfg().join("config.yaml")).unwrap();
    assert!(cfg.contains("ssh: {memory: on, keep: [box]}"), "{cfg}");
    let copies = e.log().matches("chmod 700").count();
    only_the_binary_is_left(&e, &["box"]);
    assert_eq!(
        e.log().matches("chmod 700").count(),
        copies,
        "not copied again"
    );
    laptop_mode_line(&e, &["other"]);
    assert!(!e.cache().exists(), "other hosts are cleaned");
}

#[test]
fn clean_off_leaves_the_binary_everywhere() {
    only_the_binary_is_left(&Env::new("ssh: {clean: off}\n"), &["box"]);
}

#[test]
fn keep_says_when_the_config_cannot_be_edited() {
    let e = Env::new("ssh:\n  keep:\n    - nas\n");
    let said = laptop_mode_line(&e, &["--keep", "box"]);
    assert!(
        said.contains("cannot add box to ssh: keep · add it by hand"),
        "{said:?}"
    );
}

#[test]
fn what_cannot_be_taken_stays_on_the_server() {
    let e = Env::new("");
    with_session(&e, |p| {
        p.send_line("echo x > $AISH_CONFIG_DIR/skills/notes.txt; echo ok\"\"1")
            .unwrap();
        p.expect("ok1").unwrap();
    });
    assert!(dir(&e).join("skills/notes.txt").exists());
}

#[test]
fn put_to_a_host_uses_the_open_connection() {
    let e = Env::new("");
    let scp = "#!/bin/sh\necho \"scp $*\" >> \"$FAKE_LOG\"\n";
    script(&e.bin.path().join("scp"), scp);
    let put = |to: &str| {
        let mut c = aish_cmd(e.laptop.path(), "");
        let env = e.cmd(&[]);
        c.envs(env.get_envs().filter_map(|(k, v)| Some((k, v?))));
        assert!(c.args(["put", "f", to]).status().unwrap().success());
        e.log().lines().last().unwrap().to_owned()
    };
    assert_eq!(put("box:"), "scp -r -- f box:", "no session: scp logs in");
    let mut p = e.session(&["-p", "22", "me@box"]);
    p.expect("R> ").unwrap();
    let pid = p.get_process().pid();
    let sock = e.laptop.path().join(format!("aish-ssh-{pid}"));
    std::fs::write(&sock, "").unwrap(); // the fake ssh makes none
    let line = put("box:/srv");
    let path = format!("ControlPath={} ", sock.display());
    assert!(line.contains(&path), "{line}");
    assert!(line.ends_with("-- f me@box:/srv"), "{line}");
    assert_eq!(put("bob@box:"), "scp -r -- f bob@box:", "another account");
    p.send_line("exit").unwrap();
    p.expect(Eof).unwrap();
}

#[test]
fn a_session_writes_its_gw_file_and_removes_only_its_own() {
    let e = Env::new("");
    let live = std::process::id(); // another live laptop session
    let dead = 999_999_999; // a dropped one
    with_session(&e, |p| {
        p.send_line(format!(
            "cd $AISH_CONFIG_DIR/gw; echo '5555 TOK' > {live}; echo '6666 OLD' > {dead}; echo ok\"\"1"
        ))
        .unwrap();
        p.expect("ok1").unwrap();
    });
    let gw = dir(&e).join("gw");
    let left: Vec<_> = std::fs::read_dir(&gw).unwrap().flatten().collect();
    assert_eq!(left.len(), 2, "its own file is gone, the others stay");
    // the next connect drops the dead one, keeps the live one
    with_session(&e, |_| {});
    let mut names: Vec<_> = std::fs::read_dir(&gw)
        .unwrap()
        .flatten()
        .map(|f| f.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, [live.to_string()], "dead gw files are dropped");
}

#[test]
fn the_gw_file_holds_the_forwarded_port_and_a_token() {
    let e = Env::new("");
    with_session(&e, |p| {
        p.send_line(
            "cat $AISH_CONFIG_DIR/gw/* | cut -c1-5; ls -l $AISH_CONFIG_DIR/gw | cut -c1-10",
        )
        .unwrap();
        p.expect("4242 ").unwrap();
        p.expect("-rw-------").unwrap();
    });
}

#[test]
fn bad_files_from_the_server_are_skipped_not_fatal() {
    let e = Env::new("");
    with_session(&e, stay);
    let d = dir(&e);
    std::fs::write(d.join("memory.md"), "laptop memory\nfrom a pane\n").unwrap();
    std::fs::write(d.join("skills/bad.md"), [0xff, 0xfe, 0x00]).unwrap();
    std::fs::write(d.join("skills/huge.md"), "x".repeat(300 << 10)).unwrap();
    let mut p = e.session(&["box"]);
    // the order of the two lines follows the server's directory order
    let seen = p.expect("R> ").unwrap(); // laptop mode, not plain ssh
    let seen = String::from_utf8_lossy(seen.before());
    assert!(
        seen.contains("bad.md from the server is not text, skipped"),
        "{seen}"
    );
    assert!(
        seen.contains("huge.md from the server is too big, skipped"),
        "{seen}"
    );
    p.send_line("exit").unwrap();
    p.expect(Eof).unwrap();
    assert_eq!(
        std::fs::read_to_string(e.cfg().join("memory.md")).unwrap(),
        "laptop memory\nfrom a pane\n",
        "the good file still came"
    );
    assert!(!e.cfg().join("skills/bad.md").exists());
}

#[test]
fn aish_is_a_function_that_survives_a_login_shells_path_reset() {
    let e = Env::new("");
    with_session(&e, |p| {
        stay(p);
        // /etc/profile resets PATH in a login shell; the exported function is still there
        p.send_line("echo FN=$(bash -lc 'type -t aish')").unwrap();
        p.expect("FN=function").unwrap();
    });
    assert_eq!(
        std::fs::read_link(e.cache().join("bin/aish")).unwrap(),
        Path::new(&format!("../aish-{VER}"))
    );
    let log = e.log();
    assert!(
        log.contains("AISH_CONFIG_DIR=$HOME/.cache/aish/s-")
            && log.contains("AISH_BIN=$HOME/.cache/aish/bin; exec \"$AISH_BIN/aish\""),
        "the remote command exports both and runs the symlink:\n{log}"
    );
}

#[test]
fn remote_command_runs_plain_ssh() {
    let e = Env::new("");
    let out = e.cmd(&["box", "echo", "hi"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hi\n");
    assert_eq!(
        e.log().trim(),
        "box echo hi",
        "ssh got the arguments unchanged, no master"
    );
}

#[test]
fn unknown_arch_falls_back_to_plain_ssh_over_the_master() {
    let e = Env::new("");
    script(
        &e.remote.path().join("bin/uname"),
        "#!/bin/sh\necho riscv64\n",
    );
    let mut p = e.session(&["box"]);
    p.expect("unsupported architecture riscv64").unwrap();
    p.expect("plain> ").unwrap();
    p.send_line("exit").unwrap();
    p.expect(Eof).unwrap();
    assert!(!e.cache().join(format!("aish-{VER}")).exists());
}

/// A "server aish": a script saying who it is; `config` adds the server's config file.
fn server_aish(e: &Env, config: bool) {
    let body = "#!/bin/sh\n[ \"$1\" = --version ] && { echo aish; exit; }\necho SERVER\"\"AISH\nPS1='S> ' exec sh -i\n";
    script(&e.remote.path().join(".local/bin/aish"), body);
    if config {
        let cfg = e.remote.path().join(".config/aish/config.yaml");
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        std::fs::write(cfg, "roles: {}\n").unwrap();
    }
}

/// Run a laptop-mode session to its prompt and say what the connect line was.
fn laptop_mode_line(e: &Env, args: &[&str]) -> String {
    let mut p = e.session(args);
    let c = p.expect("R> ").unwrap();
    let said = String::from_utf8_lossy(c.before()).into_owned();
    p.send_line("exit").unwrap();
    p.expect(Eof).unwrap();
    said
}

#[test]
fn the_servers_own_aish_is_used_by_default() {
    let e = Env::new("");
    server_aish(&e, true);
    let mut p = e.session(&["box"]);
    let c = p.expect("SERVERAISH").unwrap();
    let said = String::from_utf8_lossy(c.before()).into_owned();
    assert!(
        said.contains("aish ssh · box: its own aish · --local for the laptop's models"),
        "{said:?}"
    );
    p.expect("S> ").unwrap();
    p.send_line("exit").unwrap();
    p.expect(Eof).unwrap();
    let log = e.log();
    assert!(
        !log.contains("-O forward") && !log.contains("chmod 700"),
        "{log}"
    );
    assert!(!e.cache().exists(), "no session dir, no binary");
}

#[test]
fn the_servers_own_aish_works_without_a_laptop_config() {
    let e = Env::new("");
    std::fs::remove_file(e.cfg().join("config.yaml")).unwrap();
    server_aish(&e, true);
    let mut p = e.session(&["box"]);
    p.expect("S> ").unwrap();
    p.send_line("exit").unwrap();
    p.expect(Eof).unwrap();
}

#[test]
fn an_aish_without_a_config_on_the_server_means_laptop_mode() {
    let e = Env::new("");
    server_aish(&e, false);
    let said = laptop_mode_line(&e, &["box"]);
    assert!(
        said.contains("aish ssh · box: the laptop's models"),
        "{said:?}"
    );
    assert!(e.log().contains("chmod 700"), "the binary is copied");
}

#[test]
fn local_flag_and_local_list_mean_laptop_mode() {
    let e = Env::new("");
    server_aish(&e, true);
    let said = laptop_mode_line(&e, &["--local", "box"]);
    assert!(
        said.contains("aish ssh · box: the laptop's models"),
        "{said:?}"
    );
    let e = Env::new("ssh: {local: [box]}\n");
    server_aish(&e, true);
    let said = laptop_mode_line(&e, &["box"]);
    assert!(
        said.contains("aish ssh · box: the laptop's models"),
        "{said:?}"
    );
}

#[test]
fn install_puts_aish_in_local_bin_and_runs_init_there() {
    let e = Env::new("");
    let mut p = e.session(&["--install", "box"]);
    p.expect("Start aish").unwrap(); // init's first question, asked on the server
    drop(p);
    let bin = e.remote.path().join(".local/bin/aish");
    assert_eq!(
        std::fs::read(bin).unwrap(),
        std::fs::read(env!("CARGO_BIN_EXE_aish")).unwrap()
    );
    assert!(!e.cache().exists(), "nothing else is put there");
}

#[test]
fn no_host_prints_usage() {
    let e = Env::new("");
    let out = e.cmd(&[]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("usage: aish ssh"));
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn help_flags_print_the_options() {
    let e = Env::new("");
    for f in ["-h", "--help"] {
        let out = e.cmd(&[f]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            text.contains("--local — ") && text.contains("--install — "),
            "{text}"
        );
        assert_eq!(out.status.code(), Some(0));
    }
}

#[test]
fn init_ssh_writes_the_setting() {
    let home = tempfile::tempdir().unwrap();
    write_config(home.path(), "roles: {}\n");
    let mut c = aish_cmd(home.path(), "");
    c.args(["init", "ssh"]);
    let mut p = spawn(c);
    p.expect("ssh through aish (alias ssh='aish ssh'): y/n")
        .unwrap();
    p.send_line("y").unwrap();
    p.expect(Eof).unwrap();
    let cfg = std::fs::read_to_string(home.path().join(".config/aish/config.yaml")).unwrap();
    assert!(cfg.contains("ssh:") && cfg.contains("alias: on"), "{cfg}");
    // with the setting on, it is the default; --yes keeps it
    let mut c = aish_cmd(home.path(), "");
    c.args(["init", "ssh", "--yes"]);
    assert!(c.status().unwrap().success());
    assert!(
        std::fs::read_to_string(home.path().join(".config/aish/config.yaml"))
            .unwrap()
            .contains("alias: on")
    );
}

#[test]
fn init_without_models_skips_the_alias_question_quietly() {
    let home = tempfile::tempdir().unwrap();
    let none = "http://127.0.0.1:9/v1";
    let run = |args: &[&str]| {
        let mut c = aish_cmd(home.path(), "");
        c.args(args)
            .env("AISH_PROBE_OLLAMA", none)
            .env("AISH_PROBE_LMSTUDIO", none)
            .env("AISH_PROBE_LLAMACPP", none);
        let o = c.output().unwrap();
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let full = run(&["init", "--yes"]);
    assert!(full.contains("config not created"), "{full}");
    assert!(!full.contains("no config yet"), "{full}");
    // asked for on its own, it says why it cannot
    assert!(run(&["init", "ssh", "--yes"]).contains("no config yet: run aish init first"));
}

#[test]
fn rc_defines_the_alias_only_when_on() {
    for (on, cfg) in [(true, "ssh: {alias: on}\n"), (false, "ssh: {alias: off}\n")] {
        let home = tempfile::tempdir().unwrap();
        write_config(home.path(), cfg);
        let mut p = spawn(aish_cmd(home.path(), "PS1='E> '\n"));
        p.expect("E> ").unwrap();
        p.send_line("alias ssh || echo NO\"\"ALIAS").unwrap();
        if on {
            let exe = env!("CARGO_BIN_EXE_aish");
            p.expect(format!("alias ssh='{exe} ssh'").as_str()).unwrap();
        } else {
            p.expect("NOALIAS").unwrap();
        }
    }
}
