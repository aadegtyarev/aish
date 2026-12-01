//! Lines of a command's own help that fit the word being typed, for the
//! suggestions: `<command> --help` of the commands in `suggest: {help}`, else
//! (for options) the man page. Nothing typed is ever run: only words the list
//! allows, and `--help`.

use std::collections::HashMap;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use aish_editor::completion::parse;

use crate::modules::paths::command;

/// `name`: `name --help`. `name *`: also `name <word> --help`, so only for
/// programs whose first word is always a subcommand (never `ssh *`: that would
/// run `--help` on the host).
pub const DEFAULT: &[&str] = &[
    "git *",
    "docker *",
    "docker compose *",
    "cargo *",
    "systemctl",
    "journalctl",
    "apt",
    "npm *",
    "pip *",
    "kubectl *",
    "ssh",
    "rsync",
    "curl",
    "tar",
];

const TIMEOUT: Duration = Duration::from_millis(500);
const MAX_OUTPUT: u64 = 512 * 1024;
const LINES: usize = 12;
const LINE_CHARS: usize = 110;

/// Help texts by command line; empty when there is none.
#[derive(Default)]
pub struct Helps(HashMap<String, Vec<String>>);

fn plain(w: &str) -> bool {
    w.starts_with(|c: char| c.is_ascii_lowercase())
        && w.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The words to run with `--help` for the typed `words` (the last one is being
/// typed): the longest entry of `list` they start with.
fn help_words<'a>(words: &'a [String], list: &[String]) -> Option<&'a [String]> {
    list.iter()
        .filter_map(|entry| {
            let mut e: Vec<&str> = entry.split_whitespace().collect();
            let star = e.last() == Some(&"*");
            if star {
                e.pop();
            }
            let n = e.len();
            if n == 0 || words.len() <= n || !words.iter().zip(&e).all(|(w, e)| w == e) {
                return None;
            }
            let sub = star && words.len() > n + 1 && plain(&words[n]);
            Some(&words[..n + usize::from(sub)])
        })
        .max_by_key(|w| w.len())
}

/// Everything `argv` prints, at most [`TIMEOUT`] long; no terminal, no pager.
fn output(argv: &[&str]) -> String {
    let run = || -> Option<String> {
        let (mut r, w) = std::io::pipe().ok()?;
        let mut child = Command::new(argv[0])
            .args(&argv[1..])
            .envs([("LC_ALL", "C.UTF-8"), ("TERM", "dumb"), ("MANWIDTH", "120")])
            .envs(["PAGER", "MANPAGER", "GIT_PAGER"].map(|k| (k, "cat")))
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(w.try_clone().ok()?)
            .stderr(w)
            .process_group(0)
            .spawn()
            .ok()?;
        let reader = std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = (&mut r).take(MAX_OUTPUT).read_to_end(&mut v);
            String::from_utf8_lossy(&v).into_owned()
        });
        let end = Instant::now() + TIMEOUT;
        while !reader.is_finished() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        let done = reader.is_finished();
        let pid = nix::unistd::Pid::from_raw(child.id() as i32);
        let _ = nix::sys::signal::killpg(pid, nix::sys::signal::Signal::SIGKILL);
        let _ = child.wait();
        done.then(|| reader.join().ok())?
    };
    run().unwrap_or_default()
}

/// Does the line start with a name (or have an option in its first column)
/// that starts with `cur`: `-a, --all`, `  build, b  Compile`?
fn fits(line: &str, cur: &str) -> bool {
    let t = line.trim_start();
    let head = t.split("  ").next().unwrap_or(t);
    let mut names = head.split([',', ' ', '|', '[', ']', '=']);
    if cur.starts_with('-') {
        t.starts_with('-') && names.any(|n| n.starts_with(cur))
    } else {
        line.starts_with(' ')
            && names
                .next()
                .is_some_and(|n| n.len() > 1 && n.starts_with(cur))
    }
}

/// The fitting lines, with the description when it is on the next line.
fn pick(help: &[String], cur: &str) -> Vec<String> {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let fitting = (0..help.len()).filter(|&i| fits(&help[i], cur));
    fitting
        .take(LINES)
        .map(|i| {
            let l = help[i].trim();
            let next = help.get(i + 1).filter(|n| {
                !l.contains("  ") && !n.trim().is_empty() && indent(n) > indent(&help[i])
            });
            let all = format!("{l}  {}", next.map_or("", |n| n.trim()));
            all.trim_end().chars().take(LINE_CHARS).collect()
        })
        .collect()
}

impl Helps {
    fn lines(&mut self, argv: &[&str]) -> &[String] {
        self.0
            .entry(argv.join(" "))
            .or_insert_with(|| output(argv).lines().map(str::to_owned).collect())
    }

    /// The lines for the word at the end of `line`; `list`: see [`DEFAULT`].
    pub fn find(&mut self, line: &str, list: &[String]) -> Vec<String> {
        let req = parse(line, line.len());
        let (words, cur) = (command(&req), req.cur());
        if cur.is_empty() || words.len() < 2 || req.redirect || !plain(&words[0]) {
            return Vec::new();
        }
        if let Some(w) = help_words(words, list) {
            let argv = w.iter().map(String::as_str).chain(["--help"]);
            let found = pick(self.lines(&argv.collect::<Vec<_>>()), cur);
            if !found.is_empty() {
                return found;
            }
        }
        if !cur.starts_with('-') {
            return Vec::new();
        }
        let sub = words.get(1).filter(|w| words.len() > 2 && plain(w));
        let pages = sub.map(|s| format!("{}-{s}", words[0]));
        for page in pages.iter().chain([&words[0]]) {
            let found = pick(
                self.lines(&["man", "-s", "1,8", "-P", "cat", "--", page]),
                cur,
            );
            if !found.is_empty() {
                return found;
            }
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> Vec<String> {
        DEFAULT.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn only_listed_words_are_run() {
        let h = |line: &str| {
            let req = parse(line, line.len());
            help_words(command(&req), &list()).map(|w| w.join(" "))
        };
        assert_eq!(h("git com").as_deref(), Some("git"));
        assert_eq!(h("git commit --am").as_deref(), Some("git commit"));
        assert_eq!(
            h("sudo docker run --rm nginx -").as_deref(),
            Some("docker run")
        );
        assert_eq!(
            h("docker compose up -").as_deref(),
            Some("docker compose up")
        );
        assert_eq!(h("ssh host -").as_deref(), Some("ssh"));
        assert_eq!(h("git ./a -").as_deref(), Some("git"));
        assert_eq!(h("rm -"), None);
        assert_eq!(h("git"), None);
    }

    #[test]
    fn fitting_lines() {
        let help: Vec<String> = "Usage: x\n  -a, --all      everything\n      --exclude=PATTERN\n            skip these\n  build, b    Compile\n  bench       Measure\n  text -a is here"
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(pick(&help, "--a"), ["-a, --all      everything"]);
        assert_eq!(pick(&help, "--ex"), ["--exclude=PATTERN  skip these"]);
        assert_eq!(
            pick(&help, "b"),
            ["build, b    Compile", "bench       Measure"]
        );
        assert_eq!(pick(&help, "-a"), ["-a, --all      everything"]);
        assert!(pick(&help, "--zzz").is_empty());
    }

    #[test]
    fn a_silent_or_endless_program_is_stopped() {
        let t = Instant::now();
        assert_eq!(output(&["sleep", "5"]), "");
        assert!(t.elapsed() < Duration::from_secs(2));
        assert_eq!(output(&["no-such-program-x"]), "");
        assert_eq!(
            output(&["sh", "-c", "echo out; echo err >&2"]),
            "out\nerr\n"
        );
    }
}
