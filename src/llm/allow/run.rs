//! Running an allowed plan: a pipeline without a shell, in a clean environment.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{resolve_program, safe_path_dirs, Plan};
use crate::llm::Locked;

pub(crate) const RUN_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) const OUT_CAP: usize = 16 * 1024;

/// Environment of an auto-run command: nothing inherited but the basics
/// (no BASH_ENV, no hooks, no credentials); git is told not to run anything
/// from configuration.
pub(crate) fn clean_env(is_git: bool, cwd: &str) -> Vec<(String, String)> {
    let var = |k: &str| std::env::var(k).ok();
    let mut e: Vec<(String, String)> = vec![
        (
            "PATH".into(),
            std::env::join_paths(safe_path_dirs(
                &std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.into()),
            ))
            .ok()
            .and_then(|p| p.into_string().ok())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into()),
        ),
        ("HOME".into(), var("HOME").unwrap_or_default()),
        ("TERM".into(), "dumb".into()),
        ("NO_COLOR".into(), "1".into()),
        ("PAGER".into(), "cat".into()),
        ("SYSTEMD_PAGER".into(), "cat".into()),
    ];
    for k in ["LANG", "LC_ALL", "USER", "LOGNAME", "TZ"] {
        if let Some(v) = var(k) {
            e.push((k.into(), v));
        }
    }
    if is_git {
        for (k, v) in [
            ("GIT_PAGER", "cat"),
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_COUNT", "4"),
            ("GIT_CONFIG_KEY_0", "core.fsmonitor"),
            ("GIT_CONFIG_VALUE_0", "false"),
            ("GIT_CONFIG_KEY_1", "core.pager"),
            ("GIT_CONFIG_VALUE_1", "cat"),
            ("GIT_CONFIG_KEY_2", "diff.external"),
            ("GIT_CONFIG_VALUE_2", ""),
            ("GIT_CONFIG_KEY_3", "core.hooksPath"),
            ("GIT_CONFIG_VALUE_3", "/dev/null"),
        ] {
            e.push((k.into(), v.into()));
        }
    }
    e
}

/// Run a plan (a pipeline, no shell) in `cwd`; stdout and stderr of every
/// stage are merged. (text, exit code of the last stage, timed out)
pub(crate) fn run_plan(plan: &Plan, cwd: &str, cancel: &AtomicBool) -> (String, Option<i32>, bool) {
    use std::os::unix::process::CommandExt;
    let Ok((mut rd, wr)) = std::io::pipe() else {
        return ("cannot run: pipe".into(), None, false);
    };
    let mut children: Vec<std::process::Child> = Vec::new();
    let mut prev: Option<std::process::ChildStdout> = None;
    let mut pgid = 0i32;
    let last = plan.stages.len().saturating_sub(1);
    let kill_all = |children: &mut Vec<std::process::Child>, pgid: i32| {
        if pgid > 0 {
            let pg = nix::unistd::Pid::from_raw(-pgid);
            let _ = nix::sys::signal::kill(pg, nix::sys::signal::Signal::SIGKILL);
        }
        for c in children.iter_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    };
    for (i, argv) in plan.stages.iter().enumerate() {
        let (Some(prog), Ok(err), Ok(outw)) = (argv.first(), wr.try_clone(), wr.try_clone()) else {
            kill_all(&mut children, pgid);
            return ("cannot run".into(), None, false);
        };
        let Some(exe) = resolve_program(prog, cwd) else {
            kill_all(&mut children, pgid);
            return (
                format!("cannot run {prog}: not found in a trusted PATH directory"),
                None,
                false,
            );
        };
        let mut c = Command::new(exe);
        c.args(&argv[1..])
            .current_dir(cwd)
            .env_clear()
            .envs(clean_env(prog == "git", cwd))
            .stdin(prev.take().map_or(Stdio::null(), Stdio::from))
            .stderr(Stdio::from(err))
            .process_group(pgid);
        if i == last {
            c.stdout(Stdio::from(outw));
        } else {
            c.stdout(Stdio::piped());
        }
        match c.spawn() {
            Ok(mut ch) => {
                if i == 0 {
                    pgid = ch.id() as i32;
                }
                prev = ch.stdout.take();
                children.push(ch);
            }
            Err(e) => {
                kill_all(&mut children, pgid);
                return (format!("cannot run {prog}: {e}"), None, false);
            }
        }
    }
    drop(wr);
    let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let b2 = buf.clone();
    let reader = std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = rd.read(&mut chunk) {
            if n == 0 {
                break;
            }
            let mut b = b2.locked();
            // keep memory bounded: the head and the tail are all that is shown
            b.extend_from_slice(&chunk[..n]);
            if b.len() > 4 * OUT_CAP {
                let cut = b.len() - 2 * OUT_CAP;
                let tail = b.split_off(cut);
                b.truncate(OUT_CAP);
                b.extend_from_slice(b"\n[... output omitted ...]\n");
                b.extend_from_slice(&tail);
            }
        }
    });
    let start = Instant::now();
    let mut code = None;
    let mut timed_out = false;
    loop {
        let done = children
            .iter_mut()
            .all(|c| matches!(c.try_wait(), Ok(Some(_))));
        if done {
            code = children
                .last_mut()
                .and_then(|c| c.try_wait().ok().flatten())
                .and_then(|s| s.code());
            break;
        }
        let stop = cancel.load(Ordering::Relaxed);
        if stop || start.elapsed() >= RUN_TIMEOUT {
            kill_all(&mut children, pgid);
            timed_out = !stop;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // a backgrounded grandchild could keep the pipe open: do not wait for it
    let t0 = Instant::now();
    while !reader.is_finished() && t0.elapsed() < Duration::from_millis(300) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let text = String::from_utf8_lossy(&buf.locked()).into_owned();
    (text, code, timed_out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::allow::plan;

    #[test]
    fn readonly_runner_captures_output_and_times_out() {
        let c = AtomicBool::new(false);
        let pl = |c: &str| plan(c, &[], "/tmp").unwrap();
        let (o, code, t) = run_plan(&pl("ls /nonexistent-x"), "/", &c);
        assert!(!t && code != Some(0), "{o}");
        assert!(o.contains("nonexistent-x"), "stderr merged: {o}");
        let (o, code, _) = run_plan(&pl("pwd"), "/tmp", &c);
        assert_eq!((o.trim(), code), ("/tmp", Some(0)));
        let (o, code, _) = run_plan(&pl("ls / | head -1"), "/", &c);
        assert_eq!((o.lines().count(), code), (1, Some(0)));
        // no inherited environment
        std::env::set_var("AISH_SECRET_X", "1");
        let (o, _, _) = run_plan(
            &Plan {
                stages: vec![vec!["env".into()]],
            },
            "/",
            &c,
        );
        assert!(
            !o.contains("AISH_SECRET_X") && o.contains("TERM=dumb"),
            "{o}"
        );
        let stop = AtomicBool::new(true);
        let t0 = Instant::now();
        let (_, code, _) = run_plan(
            &Plan {
                stages: vec![vec!["sleep".into(), "5".into()]],
            },
            "/",
            &stop,
        );
        assert!(code.is_none() && t0.elapsed() < Duration::from_secs(2));
    }
}
