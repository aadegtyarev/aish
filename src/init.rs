//! `aish init`: set aish up without editing rc files by hand. Up to three
//! questions (where to start it, which models, apply?), idempotent marked
//! blocks in ~/.bashrc (and ~/.tmux.conf), a backup of each file once.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use crate::llm::firstrun::{self, Detected};

pub const START: &str = "# >>> aish >>>";
pub const END: &str = "# <<< aish <<<";

/// The `.bashrc` block. AISH is set while aish's own rc sources ~/.bashrc, so
/// there is no exec loop; `AISH_DISABLE=1` is the escape hatch. It goes at the
/// top of the file and names the binary by absolute path: the outer bash then
/// runs nothing (no banner printed twice, no PATH set-up needed) before aish
/// takes over and reads ~/.bashrc itself.
pub fn bashrc_block(exe: &str) -> String {
    let q = crate::shell::quote(exe);
    format!(
        "[[ $- == *i* && -t 0 && -z ${{AISH-}} && -z ${{AISH_DISABLE-}} && -x {q} ]] && exec {q}"
    )
}

/// The installed binary to exec from `.bashrc`.
fn aish_path() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned))
        .unwrap_or_else(|| "/usr/bin/aish".into())
}

fn block(body: &str) -> String {
    format!("{START}\n{body}\n{END}\n")
}

/// `text` without any aish block (and the blank line before it).
pub fn without_block(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut skipping = false;
    for l in text.lines() {
        if l.trim_end() == START {
            skipping = true;
            if out.last().is_some_and(|p| p.trim().is_empty()) {
                out.pop(); // the blank line `with_block` put before it
            }
        } else if skipping {
            if l.trim_end() == END {
                skipping = false;
            }
        } else if !(out.is_empty() && l.trim().is_empty()) {
            out.push(l); // (blank lines at the top: the ones after a top block)
        }
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    if out.is_empty() {
        String::new()
    } else {
        format!("{}\n", out.join("\n"))
    }
}

/// `text` with the block (moved, if it was elsewhere) at the very top.
pub fn with_block_top(text: &str, body: &str) -> String {
    let w = without_block(text);
    let base = w.trim_start_matches('\n');
    if base.is_empty() {
        block(body)
    } else {
        format!("{}\n{base}", block(body))
    }
}

/// `text` with the block replaced by (or, without one, ended with) `body`.
pub fn with_block(text: &str, body: &str) -> String {
    let base = without_block(text);
    if base.is_empty() {
        block(body)
    } else {
        format!("{base}\n{}", block(body))
    }
}

pub fn has_block(text: &str) -> bool {
    text.lines().any(|l| l.trim_end() == START)
}

/// What a run would do to one file.
pub struct FileChange {
    pub path: PathBuf,
    pub new: String,
    /// Lines the block adds.
    pub added: usize,
}

pub(crate) fn tilde(p: &Path) -> String {
    let h = std::env::var("HOME").unwrap_or_default();
    let s = p.display().to_string();
    match s.strip_prefix(&h) {
        Some(r) if !h.is_empty() && r.starts_with('/') => format!("~{r}"),
        _ => s,
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

fn tmux_installed() -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("tmux").is_file()))
}

/// Write `path` (backing the original up once as `<name>.aish-bak`).
fn write_with_backup(path: &Path, content: &str) -> std::io::Result<()> {
    if path.exists() {
        let mut bak = path.as_os_str().to_owned();
        bak.push(".aish-bak");
        let bak = PathBuf::from(bak);
        if !bak.exists() {
            std::fs::copy(path, &bak)?;
        }
    }
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    crate::fsio::write_atomic(path, content, None)
}

pub struct Style {
    pub dim: &'static str,
    pub off: &'static str,
}

pub fn style() -> Style {
    if std::env::var_os("NO_COLOR").is_some() || !std::io::stdout().is_terminal() {
        Style { dim: "", off: "" }
    } else {
        Style {
            dim: "\x1b[2m",
            off: "\x1b[0m",
        }
    }
}

fn ask(prompt: &str, default: &str) -> Option<String> {
    let st = style();
    print!("{prompt} {}[{default}]{} ", st.dim, st.off);
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    match std::io::stdin().lock().read_line(&mut s) {
        Ok(0) | Err(_) => None,
        Ok(_) => {
            let t = s.trim();
            Some(if t.is_empty() { default } else { t }.to_owned())
        }
    }
}

fn yes(a: &str) -> bool {
    matches!(a.to_lowercase().as_str(), "y" | "yes" | "1")
}

/// Where aish starts: in every interactive bash, also in tmux, or manually only.
#[derive(Clone, Copy, PartialEq)]
enum Start {
    Bash,
    Tmux,
    Manual,
}

/// Asks where to start aish (answers 1, 2, 3). None:
/// a wrong answer or no input (already said).
fn ask_mode(interactive: bool) -> Option<Start> {
    if !interactive {
        return Some(Start::Bash);
    }
    let tm = if tmux_installed() {
        ""
    } else {
        " (tmux not found)"
    };
    let a = ask(
        &format!(
            "Start aish: 1 — in every interactive bash, 2 — also in tmux{tm}, 3 — manually only"
        ),
        "1",
    )?;
    match a.as_str() {
        "1" => Some(Start::Bash),
        "2" => Some(Start::Tmux),
        "3" => Some(Start::Manual),
        _ => {
            eprintln!("aish: expected 1, 2 or 3");
            None
        }
    }
}

/// The startup files `mode` changes (only those that would really change).
fn plan_changes(mode: Start, bashrc: &Path, tmux: &Path) -> Vec<FileChange> {
    let mut changes = Vec::new();
    if mode != Start::Manual {
        let old = std::fs::read_to_string(bashrc).unwrap_or_default();
        let body = bashrc_block(&aish_path());
        changes.push(FileChange {
            new: with_block_top(&old, &body),
            path: bashrc.to_owned(),
            added: block(&body).lines().count(),
        });
    }
    if mode == Start::Tmux && tmux_installed() {
        if let Ok(exe) = std::env::current_exe() {
            let body = format!("set -g default-shell {}", exe.display());
            let old = std::fs::read_to_string(tmux).unwrap_or_default();
            changes.push(FileChange {
                new: with_block(&old, &body),
                path: tmux.to_owned(),
                added: block(&body).lines().count(),
            });
        }
    }
    changes.retain(|c| std::fs::read_to_string(&c.path).ok().as_deref() != Some(c.new.as_str()));
    changes
}

/// `aish init [--remove] [--yes]`; the exit code.
pub fn run(args: &[std::ffi::OsString]) -> i32 {
    let flags: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if flags
        .iter()
        .any(|f| !["--remove", "--yes", "ssh"].contains(&f.as_str()))
    {
        eprintln!("aish init [ssh] [--remove] [--yes]");
        return 2;
    }
    let has = |flag: &str| flags.iter().any(|f| f == flag);
    let Some(home) = home() else {
        eprintln!("aish: no HOME");
        return 1;
    };
    let (bashrc, tmux) = (home.join(".bashrc"), home.join(".tmux.conf"));
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if has("ssh") {
        ssh_only(interactive, has("--yes"))
    } else if has("--remove") {
        do_remove(&[bashrc, tmux])
    } else {
        setup(&bashrc, &tmux, interactive, has("--yes"))
    }
}

/// `aish init ssh`: only the `ssh:` question.
fn ssh_only(interactive: bool, yes_all: bool) -> i32 {
    if !interactive && !yes_all {
        eprintln!(
            "aish init: input is not a terminal — nothing changed (--yes applies the defaults)"
        );
        return 1;
    }
    if !crate::config::config_path().is_some_and(|p| p.exists()) {
        let st = style();
        println!("{}no config yet: run aish init first{}", st.dim, st.off);
        return 0;
    }
    ssh_step(!yes_all)
}

/// A config made from the models found on this machine.
struct NewConfig {
    yaml: String,
    chat: String,
    comp: String,
    names: String,
}

/// Offers a config from autodetect when there is none (or the user wants it
/// regenerated).
fn new_config(path: Option<&Path>, exists: bool, prompt: bool) -> Option<NewConfig> {
    let st = style();
    let mut regenerate = !exists;
    if exists {
        let shown = path.map(tilde).unwrap_or_default();
        println!("{}config exists, keeping: {shown}{}", st.dim, st.off);
        if prompt {
            if let Some(a) = ask(
                "Regenerate from autodetect (the old one goes to .bak)?",
                "n",
            ) {
                regenerate = yes(&a);
            }
        }
    }
    if !regenerate {
        return None;
    }
    let d: Detected = firstrun::detect();
    let Some((yaml, chat, comp)) = d.config() else {
        println!(
            "{}no models found (llama.cpp :8080, ollama, LM Studio, $OPENAI_API_KEY, $DEEPSEEK_API_KEY) — config not created{}",
            st.dim, st.off
        );
        return None;
    };
    Some(NewConfig {
        yaml,
        chat,
        comp,
        names: d.names(),
    })
}

/// Writes the startup file changes and the new config (the old one to `.bak`).
fn apply(
    changes: &[FileChange],
    cfg: Option<(&NewConfig, &Path)>,
    exists: bool,
) -> Result<(), String> {
    for c in changes {
        write_with_backup(&c.path, &c.new).map_err(|e| format!("{}: {e}", tilde(&c.path)))?;
    }
    let Some((new, p)) = cfg else { return Ok(()) };
    if exists {
        let mut bak = p.as_os_str().to_owned();
        bak.push(".bak");
        std::fs::copy(p, PathBuf::from(bak)).map_err(|e| format!("backup: {e}"))?;
    }
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    crate::fsio::write_atomic(p, &new.yaml, Some(0o600)).map_err(|e| format!("{}: {e}", tilde(p)))
}

/// The plain `aish init`: where to start, models, summary, apply.
fn setup(bashrc: &Path, tmux: &Path, interactive: bool, yes_all: bool) -> i32 {
    let st = style();
    let prompt = interactive && !yes_all;
    let Some(mode) = ask_mode(prompt) else {
        return 1;
    };
    let cfg_path = crate::config::config_path();
    let cfg_exists = cfg_path.as_ref().is_some_and(|p| p.exists());
    let new_cfg = new_config(cfg_path.as_deref(), cfg_exists, prompt);

    let changes = plan_changes(mode, bashrc, tmux);
    for c in &changes {
        println!("  {}  +{} lines", tilde(&c.path), c.added);
    }
    if let (Some(n), Some(p)) = (&new_cfg, &cfg_path) {
        let bak = if cfg_exists {
            ", old → config.yaml.bak"
        } else {
            ""
        };
        println!(
            "  {}  chat: {} · complete: {} ({}){bak}",
            tilde(p),
            n.chat,
            n.comp,
            n.names
        );
    }
    if changes.is_empty() && new_cfg.is_none() {
        println!("{}already set up{}", st.dim, st.off);
        return ssh_step(prompt);
    }
    if !interactive && !yes_all {
        eprintln!(
            "aish init: input is not a terminal — nothing changed (--yes applies it without asking)"
        );
        return 1;
    }
    if !yes_all {
        match ask("Apply?", "Y") {
            Some(a) if !matches!(a.to_lowercase().as_str(), "n" | "no") => {}
            _ => {
                println!("{}cancelled{}", st.dim, st.off);
                return 1;
            }
        }
    }
    let cfg = new_cfg.as_ref().zip(cfg_path.as_deref());
    if let Err(e) = apply(&changes, cfg, cfg_exists) {
        eprintln!("aish: {e}");
        return 1;
    }
    if ssh_step(prompt) != 0 {
        return 1;
    }
    println!(
        "{}done. A new bash starts aish; to skip once: AISH_DISABLE=1 bash{}",
        st.dim, st.off
    );
    println!(
        "{}login shell: add aish's path to /etc/shells and run chsh -s <path>{}",
        st.dim, st.off
    );
    0
}

/// The `ssh: {alias}` question: `alias ssh='aish ssh'` in aish's shells. The
/// default is the current setting; without `prompt` nothing changes; without a
/// config there is nothing to set (and none is made for it).
fn ssh_step(prompt: bool) -> i32 {
    let Some(path) = crate::config::config_path() else {
        eprintln!("aish: no HOME");
        return 1;
    };
    let Ok(src) = std::fs::read_to_string(&path) else {
        return 0;
    };
    let on = crate::config::Config::parse(&src).is_ok_and(|c| c.ssh.alias_on());
    let want = if prompt {
        let q = "ssh through aish (alias ssh='aish ssh'): y/n";
        match ask(q, if on { "y" } else { "n" }) {
            Some(a) => yes(&a),
            None => return 1,
        }
    } else {
        on
    };
    if want == on {
        return 0;
    }
    let value = if want { "on" } else { "off" };
    match crate::config_edit::set_nested(&src, "ssh", "alias", value) {
        Some(new) if crate::fsio::write_atomic(&path, &new, None).is_ok() => 0,
        _ => {
            eprintln!(
                "aish: cannot set ssh: alias in {}; add it by hand",
                tilde(&path)
            );
            1
        }
    }
}

fn do_remove(files: &[PathBuf]) -> i32 {
    let mut code = 0;
    for f in files {
        match std::fs::read_to_string(f) {
            Ok(t) if has_block(&t) => match std::fs::write(f, without_block(&t)) {
                Ok(()) => println!("{}: block removed (.aish-bak copy kept)", tilde(f)),
                Err(e) => {
                    eprintln!("aish: {}: {e}", tilde(f));
                    code = 1;
                }
            },
            _ => println!("{}: no block", tilde(f)),
        }
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_is_added_replaced_and_removed_idempotently() {
        let orig = "export A=1\nalias x=y\n";
        let a = with_block(orig, "one");
        assert_eq!(
            a,
            "export A=1\nalias x=y\n\n# >>> aish >>>\none\n# <<< aish <<<\n"
        );
        assert_eq!(with_block(&a, "one"), a, "idempotent");
        let b = with_block(&a, "two");
        assert!(b.contains("two") && !b.contains("one") && b.matches(START).count() == 1);
        assert_eq!(without_block(&b), orig);
        assert_eq!(without_block(orig), orig);
        assert_eq!(with_block("", "x"), "# >>> aish >>>\nx\n# <<< aish <<<\n");
        assert_eq!(without_block(&with_block("", "x")), "");
        // text after the block survives
        let c = format!("{a}tail\n");
        assert_eq!(without_block(&c), "export A=1\nalias x=y\ntail\n");
    }

    #[test]
    fn bashrc_block_goes_to_the_top_and_moves_an_old_one_there() {
        let old = "export A=1\n\n# >>> aish >>>\nold\n# <<< aish <<<\n";
        let t = with_block_top(old, "new");
        assert_eq!(t, "# >>> aish >>>\nnew\n# <<< aish <<<\n\nexport A=1\n");
        assert_eq!(with_block_top(&t, "new"), t, "idempotent");
        assert_eq!(without_block(&t), "export A=1\n");
        let b = bashrc_block("/opt/it's/aish");
        assert!(b.ends_with("exec '/opt/it'\\''s/aish'"), "{b}");
        assert!(b.contains("-x '/opt/it'\\''s/aish'"), "{b}");
        // the remote aish of `aish ssh` sets AISH: the server's own block must stay quiet
        assert!(b.contains("-z ${AISH-}") && b.contains("$- == *i*"), "{b}");
    }
}
