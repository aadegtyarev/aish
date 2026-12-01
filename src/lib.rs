//! aish: transparent PTY proxy around bash with command blocks.

mod blocks;
mod cli;
mod complete;
mod config;
mod config_edit;
mod editor;
mod fsio;
mod init;
mod jobs;
mod llm;
mod module;
mod modules;
mod osc;
mod proctitle;
mod pty;
mod resolve;
mod shell;
mod ssh;
mod status;
mod task;
mod term;
mod update;

pub use cli::dispatch;
pub use shell::init_logging;

use std::os::fd::AsRawFd;
use std::os::unix::process::ExitStatusExt;
use std::process::Command;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use anyhow::Result;

/// True for `-aish` style argv[0] (login shell).
pub fn is_login() -> bool {
    std::env::args_os()
        .next()
        .is_some_and(|a| a.to_string_lossy().starts_with('-'))
}

/// Replace this process with plain bash. Only returns on failure.
pub fn exec_bash(args: &[std::ffi::OsString], interactive: bool) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new("bash");
    if is_login() {
        cmd.arg("-l");
    }
    if interactive {
        cmd.arg("-i");
        // The fallback after a failed start: ~/.bashrc must not start aish again.
        cmd.env("AISH_DISABLE", "1");
    }
    cmd.args(args).exec()
}

/// Session nonce: our OSC 133 marks carry it, foreign ones (ssh, nested
/// shells with their own integration) are ignored.
fn session_nonce() -> String {
    format!(
        "{:x}{:x}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    )
}

/// Variables whose exported values the shell reports back: the proxy settings
/// and the `$VAR`s the config's keys refer to.
fn watched_vars(cfg: Option<&config::Config>) -> String {
    let mut v: Vec<String> = ["http_proxy", "https_proxy", "all_proxy", "no_proxy"]
        .iter()
        .flat_map(|n| [n.to_string(), n.to_uppercase()])
        .collect();
    v.extend(cfg.iter().flat_map(|c| c.key_vars()).map(String::from));
    v.retain(|n| n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    v.join(" ")
}

/// The interactive bash that runs under the proxy.
fn bash_command(rc: &std::path::Path, nonce: &str, ssh_alias: bool, vars: &str) -> Command {
    let mut cmd = Command::new("bash");
    cmd.arg("--rcfile")
        .arg(rc)
        .arg("-i")
        .env("AISH", "1")
        .env("AISH_NONCE", nonce)
        .env("AISH_ENV_VARS", vars);
    if is_login() {
        cmd.env("AISH_LOGIN", "1");
    }
    if ssh_alias {
        // the alias runs this very binary
        let exe = std::env::current_exe().unwrap_or_else(|_| "aish".into());
        cmd.env("AISH_SSH_ALIAS", exe);
    }
    cmd
}

/// The line editor and the read end of the pipe that wakes the input thread.
fn start_editor(
    stdout: &std::fs::File,
    tracker: &Arc<Mutex<blocks::BlockTracker>>,
    modules: Option<&[String]>,
    nonce: String,
    llm: Arc<llm::Llm>,
    ask_key: Option<editor::overlay::AskKey>,
) -> Result<(editor::ctl::Shared, task::Waker)> {
    let (r, w) = nix::unistd::pipe()?;
    for fd in [&r, &w] {
        nix::fcntl::fcntl(
            fd.as_raw_fd(),
            nix::fcntl::FcntlArg::F_SETFL(nix::fcntl::OFlag::O_NONBLOCK),
        )?;
    }
    let ctl = editor::ctl::Controller::start(
        stdout.try_clone()?,
        tracker.clone(),
        modules,
        nonce,
        task::Waker::new(std::fs::File::from(w)),
        llm,
        ask_key,
    );
    Ok((ctl, task::Waker::new(std::fs::File::from(r))))
}

/// Follow window resizes and give the screen back if aish is killed.
fn watch_signals(
    signals: term::Signals,
    child: u32,
    m_sig: std::fs::File,
    ed: Option<editor::ctl::Shared>,
    gate: Option<Arc<editor::overlay::Gate>>,
) {
    signals.watch(
        child,
        move || {
            let apply = || term::set_window_size(m_sig.as_raw_fd(), &term::window_size());
            match &ed {
                Some(c) => {
                    editor::ctl::with(c, (), |g| g.resize(apply));
                }
                None => apply(),
            }
        },
        move || {
            if let Some(g) = &gate {
                g.emergency_restore(); // overlay open: give the screen back
            }
        },
    );
}

/// Run the shell under the proxy; returns its exit code.
pub fn run() -> Result<i32> {
    if std::env::var_os("AISH_TEST_FAIL_START").is_some() {
        anyhow::bail!("start failure requested by AISH_TEST_FAIL_START");
    }
    let llm = llm::Llm::new();
    let cfg = llm.config();
    let ask_key = match &cfg {
        Some(c) => {
            tracing::info!(providers = c.providers.len(), "config loaded");
            editor::overlay::AskKey::from_config(&c.keys.ask)
        }
        None => Some(editor::overlay::AskKey::DEFAULT),
    };
    let vars = watched_vars(cfg.as_deref());
    let ssh_alias = cfg.as_ref().is_some_and(|c| c.ssh.alias_on());
    let enabled_modules = cfg.and_then(|c| c.modules.clone());
    llm::firstrun::spawn(llm.clone());
    update::spawn_check(llm.clone());
    pty::clear_nonblock(0);
    pty::clear_nonblock(1);
    let rc = shell::install_rc()?;
    let signals = term::Signals::register()?;
    let nonce = session_nonce();
    let (mut child, master) = pty::spawn(
        bash_command(&rc, &nonce, ssh_alias, &vars),
        &term::window_size(),
    )?;

    let raw = term::RawGuard::enter();
    let tracker = Arc::new(Mutex::new(blocks::BlockTracker::with_nonce(nonce.clone())));
    let setup = (|| -> Result<_> {
        let stdin = pty::dup_std(&std::io::stdin())?;
        let stdout = pty::dup_std(&std::io::stdout())?;
        Ok((stdin, stdout, master.try_clone()?, master.try_clone()?))
    })();
    let (stdin, stdout, m_in, m_sig) = match setup {
        Ok(v) => v,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };
    let is_tty = raw.is_some();
    let (ed, wake_r) = if is_tty && editor::ctl::wanted() {
        let (ctl, r) = start_editor(
            &stdout,
            &tracker,
            enabled_modules.as_deref(),
            nonce,
            llm,
            ask_key,
        )?;
        (Some(ctl), Some(r))
    } else {
        (None, None)
    };
    let gate = ed.as_ref().map(|c| editor::ctl::lock(c).gate());
    watch_signals(signals, child.id(), m_sig, ed.clone(), gate.clone());
    let ed_in = ed.clone().zip(wake_r);
    std::thread::spawn(move || pty::pump_input(stdin, m_in, is_tty, ed_in));
    let (done_tx, done_rx) = mpsc::channel();
    let shell = child.id() as i32;
    std::thread::spawn(move || {
        pty::pump_output(master, stdout, tracker, ed, shell);
        let _ = done_tx.send(());
    });

    let status = child.wait()?;
    if let Some(g) = &gate {
        g.child_gone(); // an open overlay closes and lets the held output through
    }
    // Drain remaining output, but don't hang if a background job holds the pty.
    let _ = done_rx.recv_timeout(Duration::from_millis(300));
    if let Some(g) = gate {
        g.emergency_restore(); // the shell ended with the overlay open
    }
    drop(raw);
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
}
