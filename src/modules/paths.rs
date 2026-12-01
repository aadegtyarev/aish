//! Paths without Tab: while a path is typed, what is there is listed under the
//! line (the first ones) and the first match is the grey suggestion. After `cd`
//! only directories count, and a history line only if it leads somewhere here.
//! Disks are read on a worker thread, so a hung mount never blocks typing.

use std::any::Any;
use std::sync::{mpsc, Arc, Mutex};

use aish_editor::completion::{parse, quote, unescape, Request};
use aish_editor::plugins::SharedHistory;
use aish_editor::{Ctx, Decoration, Handle, Plugin, RowStyle};

use crate::blocks::BlockTracker;
use crate::complete::{complete_files, finish};
use crate::fsio::expand;
use crate::llm::prefix::is_model_line;
use crate::llm::Llm;
use crate::module::Env;

/// Names listed, and the rows they may take.
const NAMES: usize = 10;
const ROWS: usize = 3;

const CD: &[&str] = &["cd", "pushd", "rmdir"];
/// Commands whose arguments are files (the last ones: after another argument).
const FILES: &[&str] = &[
    "cat", "bat", "less", "more", "head", "tail", "vim", "vi", "nvim", "nano", "emacs", "code",
    "cp", "mv", "rm", "ls", "ll", "tree", "du", "stat", "file", "wc", "sort", "uniq", "diff",
    "cmp", "source", ".", "bash", "sh", "python", "python3", "node", "touch", "ln", "tar", "unzip",
    "gunzip", "zcat", "scp", "rsync", "xdg-open",
];
const FILES_AFTER: &[&str] = &["grep", "rg", "sed", "awk", "jq", "chmod", "chown", "zip"];

#[derive(Debug, PartialEq)]
struct Found {
    /// The line this is for.
    line: String,
    /// The whole suggested line.
    full: Option<String>,
    /// The first candidates and how many more there are.
    names: Vec<String>,
    more: usize,
}

struct Job {
    gen: u64,
    line: String,
    handle: Handle,
}

/// The command and its arguments (with the one being typed), without `sudo`.
pub fn command(req: &Request) -> &[String] {
    match req.words.as_slice() {
        [sudo, rest @ ..] if sudo == "sudo" => rest,
        all => all,
    }
}

fn cd_words(req: &Request) -> bool {
    matches!(command(req), [c, _] if CD.contains(&c.as_str()))
}

/// Is the last command of `line` a `cd` with its directory being typed?
pub fn is_cd(line: &str) -> bool {
    cd_words(&parse(line, line.len()))
}

/// Is a path being typed?
fn is_path(req: &Request) -> bool {
    let (words, cur) = (command(req), req.cur());
    if req.redirect || cur.contains('/') {
        return true;
    }
    let is = |list: &[&str]| words.first().is_some_and(|c| list.contains(&c.as_str()));
    !cur.starts_with('-')
        && (cd_words(req) || (words.len() > 1 && is(FILES)) || (words.len() > 2 && is(FILES_AFTER)))
}

/// The last part of a path: `src/llm/` is `llm/`.
fn tail(p: &str) -> &str {
    let end = p.trim_end_matches('/');
    &p[end.rfind('/').map_or(0, |i| i + 1)..]
}

/// The history line `hit` is `<line so far>dir` with `dir` a directory here.
fn dir_exists(hit: &str, word_start: usize, cwd: &str) -> bool {
    let word = &hit[word_start..];
    !word.contains([' ', ';', '&', '|', '$']) && expand(&unescape(word), cwd).is_dir()
}

fn compute(line: &str, cwd: &str, hist: &SharedHistory) -> Option<Found> {
    let req = parse(line, line.len());
    if !is_path(&req) {
        return None;
    }
    let (cur, cd) = (req.cur(), cd_words(&req));
    let mut found = complete_files(cur, cwd);
    finish(&mut found, cwd);
    if cd {
        found.items.retain(|i| i.ends_with('/'));
    }
    let first = || {
        let word = quote(found.items.first()?, cur, true);
        Some(format!("{}{word}", &line[..req.word_start]))
    };
    let full = if cd {
        hist.suggest_where(line, |h| dir_exists(h, req.word_start, cwd))
            .or_else(first)
    } else if cur.is_empty() || hist.suggest(line).is_some() {
        None // the list only: history or the model suggests
    } else {
        first()
    };
    let n = found.items.len();
    let names = match n {
        0 | 1 => Vec::new(),
        _ => found
            .items
            .iter()
            .take(NAMES)
            .map(|i| tail(i).to_owned())
            .collect(),
    };
    let more = n.saturating_sub(NAMES);
    (full.is_some() || !names.is_empty()).then(|| Found {
        line: line.to_owned(),
        full,
        names,
        more,
    })
}

/// The names in rows of `width` columns, at most [`ROWS`], and how many did not fit.
fn rows(names: &[String], width: usize) -> (Vec<String>, usize) {
    use unicode_width::UnicodeWidthStr;
    let mut out = vec![String::new()];
    for (i, n) in names.iter().enumerate() {
        let row = out.last().map_or(0, |r| r.width());
        if row > 0 && row + n.width() >= width {
            if out.len() == ROWS {
                return (out, names.len() - i);
            }
            out.push(String::new());
        }
        if let Some(r) = out.last_mut() {
            r.push_str(n);
            r.push_str("  ");
        }
    }
    (out, 0)
}

pub struct PathSuggest {
    llm: Arc<Llm>,
    tx: mpsc::Sender<Job>,
    cur: Option<Found>,
}

impl PathSuggest {
    pub fn new(env: &Env) -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        let (hist, tracker) = (env.history.clone(), env.tracker.clone());
        std::thread::spawn(move || worker(&rx, &hist, &tracker));
        PathSuggest {
            llm: env.llm.clone(),
            tx,
            cur: None,
        }
    }
}

fn worker(rx: &mpsc::Receiver<Job>, hist: &SharedHistory, tracker: &Arc<Mutex<BlockTracker>>) {
    while let Ok(mut job) = rx.recv() {
        while let Ok(j) = rx.try_recv() {
            job = j;
        }
        let cwd = tracker
            .lock()
            .map(|t| t.cwd().to_owned())
            .unwrap_or_default();
        let found = compute(&job.line, if cwd.is_empty() { "." } else { &cwd }, hist);
        job.handle.deliver(job.gen, Box::new(found));
    }
}

impl Plugin for PathSuggest {
    fn name(&self) -> &'static str {
        "path-suggest"
    }
    /// Above history: its `cd` lines are used only where they lead somewhere.
    fn priority(&self) -> i32 {
        5
    }
    fn on_buffer_change(&mut self, ctx: &mut Ctx) {
        let t = ctx.text();
        let path = ctx.cursor() == t.len()
            && !is_model_line(t, self.llm.prefix())
            && is_path(&parse(t, t.len()));
        if !path {
            self.cur = None;
            return;
        }
        let _ = self.tx.send(Job {
            gen: ctx.generation(),
            line: t.to_owned(),
            handle: ctx.handle(),
        });
    }
    fn suggest(&mut self, ctx: &mut Ctx) -> Option<&str> {
        let full = self.cur.as_ref()?.full.as_deref()?;
        full.starts_with(ctx.text()).then_some(full)
    }
    fn decorate(&mut self, ctx: &mut Ctx, width: u16, out: &mut Decoration) {
        let Some(f) = &self.cur else { return };
        // the Tab menu or a search is open, or the cursor left the end
        if f.names.is_empty()
            || out.is_used()
            || ctx.cursor() != ctx.text().len()
            || !ctx.text().starts_with(&f.line)
        {
            return;
        }
        let (rows, unfit) = rows(&f.names, usize::from(width).saturating_sub(1));
        for r in rows {
            out.push_row(|row| row.push(RowStyle::Dim, r.trim_end()));
        }
        let more = f.more + unfit;
        if more > 0 {
            out.push_row(|row| row.push(RowStyle::Dim, &format!("… {more} more · Tab")));
        }
    }
    fn on_delivery(&mut self, _ctx: &mut Ctx, payload: Box<dyn Any + Send>) {
        if let Ok(f) = payload.downcast::<Option<Found>>() {
            self.cur = *f;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aish_editor::MemHistory;

    fn dirs() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for n in ["docs", "src/llm", "src/ssh", "tests", "my dir", ".git"] {
            std::fs::create_dir_all(d.path().join(n)).unwrap();
        }
        std::fs::write(d.path().join("src/main.rs"), "").unwrap();
        std::fs::write(d.path().join("notes.md"), "").unwrap();
        d
    }

    fn at(d: &tempfile::TempDir, hist: &str, line: &str) -> Option<(String, String)> {
        let h = SharedHistory::new(MemHistory::parse(hist));
        compute(line, d.path().to_str().unwrap(), &h)
            .map(|f| (f.full.unwrap_or_default(), f.names.join(" ")))
    }

    fn some(full: &str, names: &str) -> Option<(String, String)> {
        Some((full.into(), names.into()))
    }

    #[test]
    fn cd_suggests_a_directory_and_lists_them() {
        let d = dirs();
        assert_eq!(
            at(&d, "", "cd "),
            some("cd docs/", "docs/ my dir/ src/ tests/"),
            "no files, nothing hidden"
        );
        assert_eq!(at(&d, "", "cd t"), some("cd tests/", ""));
        assert_eq!(at(&d, "", "cd src/"), some("cd src/llm/", "llm/ ssh/"));
        assert_eq!(at(&d, "", "cd .g"), some("cd .git/", ""));
        assert_eq!(at(&d, "", "ls; cd my"), some("ls; cd my\\ dir/", ""));
        assert_eq!(at(&d, "", "cd nope"), None);
    }

    #[test]
    fn history_comes_first_only_where_it_leads_somewhere() {
        let d = dirs();
        let hist = "cd src/ssh\ncd /no/such/place\ncd gone\n";
        assert_eq!(
            at(&d, hist, "cd "),
            some("cd src/ssh", "docs/ my dir/ src/ tests/")
        );
        assert_eq!(at(&d, hist, "cd g"), None);
    }

    #[test]
    fn paths_in_other_commands() {
        let d = dirs();
        assert_eq!(at(&d, "", "vim src/m"), some("vim src/main.rs", ""));
        assert_eq!(at(&d, "", "cat n"), some("cat notes.md", ""));
        assert_eq!(at(&d, "", "sudo cat n"), some("sudo cat notes.md", ""));
        assert_eq!(at(&d, "", "echo x > n"), some("echo x > notes.md", ""));
        assert_eq!(at(&d, "", "grep x n"), some("grep x notes.md", ""));
        assert_eq!(at(&d, "", "grep n"), None, "the pattern");
        assert_eq!(
            at(&d, "", "foo ./src/"),
            some("foo ./src/llm/", "llm/ main.rs ssh/")
        );
        assert_eq!(
            at(&d, "", "cat "),
            some("", "docs/ my dir/ notes.md src/ tests/"),
            "a list, no guess"
        );
        assert_eq!(at(&d, "vim src/mod.rs\n", "vim src/m"), None, "history's");
        for other in ["git n", "git commit -m n", "ls -n", "n"] {
            assert_eq!(at(&d, "", other), None, "{other}");
        }
    }

    #[test]
    fn the_first_ten_and_a_few_rows() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..14 {
            std::fs::create_dir(d.path().join(format!("dir{i:02}"))).unwrap();
        }
        let h = SharedHistory::new(MemHistory::parse(""));
        let f = compute("cd ", d.path().to_str().unwrap(), &h).unwrap();
        assert_eq!((f.names.len(), f.more), (10, 4));
        let (r, unfit) = rows(&f.names, 80);
        assert_eq!((r.len(), unfit), (1, 0), "{r:?}");
        let (r, unfit) = rows(&f.names, 20);
        assert_eq!((r.len(), unfit), (ROWS, 4), "{r:?}");
    }
}
