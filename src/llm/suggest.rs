//! Model ghost suggestions: an editor plugin that never blocks. Keystrokes
//! only send a small job to a worker thread, which waits for a pause
//! (debounce), asks the `complete` model and delivers the result through the
//! editor's generation-checked `Handle`.

use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aish_editor::completion::parse as parse_line;
use aish_editor::plugins::{HintText, SharedHistory};
use aish_editor::{Ctx, Handle, Handled, Key, MemHistory, Plugin, SubmitAction};
use aish_llm::{Message, Request};

use super::ask::tail_lines;
use super::cmd::is_aish_line;
use super::cmdhelp::Helps;
use super::hard::destroys;
use super::prefix::{is_model_line, parse, Form};
use super::Locked;
use super::{Llm, Target};
use crate::blocks::BlockTracker;
use crate::config::{Coach, PromptEdit};
use crate::modules::paths::command;
use crate::resolve::Resolver;
use crate::status::Status;

pub const DEBOUNCE: Duration = Duration::from_millis(150);
const CACHE: usize = 256;
const BACKOFF: Duration = Duration::from_secs(60);
const MAX_LEN: usize = 200;
/// Recent commands sent (up to twice as many, see [`context`]), lines of the
/// history with the same command, and the last command's output.
const RECENT: usize = 5;
const SIMILAR: usize = 5;
const OUTPUT_LINES: usize = 15;
const OUTPUT_CHARS: usize = 800;

/// The whole line back, not its continuation: models lose spaces in those.
const SYSTEM: &str = "You complete a bash command line. Reply with ONLY the whole completed \
command line, starting exactly with the given text: no explanation, no markdown, no quotes. \
One line. Reply with nothing if unsure.";

/// The system prompt for a sentence: a question line, or text for a program
/// (naming the program makes the model guess worse).
fn sentence_system(lang: &str) -> String {
    format!(
        "Complete the user's unfinished {lang} sentence (a question to a shell assistant). Reply \
with ONLY the whole sentence, starting exactly with the given text and continuing it: never \
reply with the given text alone. One line. Reply with nothing if unsure."
    )
}

fn last_line(t: &str) -> &str {
    t.rsplit('\n').next().unwrap_or(t)
}

/// Is `line` a question being typed (`? how do`) that the coach may complete?
fn is_sentence(line: &str, llm: &Llm) -> bool {
    llm.coach() == Coach::On
        && matches!(parse(line, llm.prefix()), Some(Form::Question { text, .. }) if !text.is_empty())
}

/// Names from `ls` of the working directory, refreshed when a command finished.
#[derive(Default)]
pub struct LsCache {
    state: Mutex<(String, Vec<String>)>,
    dirty: AtomicBool,
}

impl LsCache {
    pub fn invalidate(&self) {
        self.dirty.store(true, Ordering::Relaxed);
    }

    fn names(&self, cwd: &str) -> Vec<String> {
        let mut s = self.state.locked();
        if s.0 != cwd || self.dirty.swap(false, Ordering::Relaxed) {
            let mut v: Vec<String> = std::fs::read_dir(if cwd.is_empty() { "." } else { cwd })
                .map(|d| {
                    d.flatten()
                        .map(|e| {
                            let n = e.file_name().to_string_lossy().into_owned();
                            if e.path().is_dir() {
                                format!("{n}/")
                            } else {
                                n
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            v.sort();
            v.truncate(30);
            *s = (cwd.to_owned(), v);
        }
        s.1.clone()
    }
}

enum Msg {
    Job(Job),
    /// A command finished: let a local server read what the next requests
    /// start with.
    Warm,
}

/// Tells the suggestions that a command finished.
pub struct Warmer(Mutex<mpsc::Sender<Msg>>);

impl Warmer {
    pub fn warm(&self) {
        let _ = self.0.locked().send(Msg::Warm);
    }
}

struct Job {
    gen: u64,
    line: String,
    /// Lines of the history with the same command.
    similar: Vec<String>,
    prose: bool,
    handle: Handle,
    immediate: bool,
    cancel: Arc<AtomicBool>,
}

/// Result sent to `on_delivery`: the whole suggested line (or empty).
struct Suggestion {
    line: String,
    full: String,
}

/// What a raw model reply (the whole line) adds to the typed text, if usable.
pub fn clean(typed: &str, reply: &str) -> Option<String> {
    let first = reply.split('\n').next().unwrap_or("");
    let first = first.trim_end_matches('\r');
    // The model may start the line with a capital: the same text in another case still
    // continues the typed one, and the tail after it still fits.
    let t = match first.strip_prefix(typed) {
        Some(t) => t,
        None => match first.get(..typed.len()) {
            Some(head) if head.eq_ignore_ascii_case(typed) => &first[typed.len()..],
            _ => return None,
        },
    };
    if t.trim().is_empty() || t.chars().any(char::is_control) || typed.len() + t.len() > MAX_LEN {
        return None;
    }
    Some(t.to_owned())
}

/// The command word that ends `line`, where it starts (nothing for a path,
/// an assignment, a variable, anything quoted).
fn command_word(line: &str) -> Option<(usize, &str)> {
    let req = parse_line(line, line.len());
    let word = &line[req.word_start..];
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.+".contains(c);
    (command(&req).len() == 1 && !req.redirect && !word.is_empty() && word.chars().all(plain))
        .then_some((req.word_start, word))
}

/// What the known commands say about a command word being typed.
#[derive(Debug, PartialEq)]
enum Name {
    /// The only one (or the start of all the others): the whole line.
    Is(String),
    /// No command starts like this.
    None,
    /// Not a command word, or the model may choose.
    Open,
}

fn name(line: &str, known: &Resolver) -> Name {
    let Some((at, word)) = command_word(line) else {
        return Name::Open;
    };
    let Some(names) = known.longer(word) else {
        return Name::Open;
    };
    let done = known.resolves(word);
    match names.iter().min_by_key(|n| n.len()) {
        None if done => Name::Open,
        None => Name::None,
        Some(n) if !done && names.iter().all(|m| m.starts_with(n.as_str())) => {
            Name::Is(format!("{}{n}", &line[..at]))
        }
        Some(_) => Name::Open,
    }
}

/// What of `full` may be suggested for `line`: nothing if its command does not
/// exist, and only the words before it would destroy data (unless `line` does).
fn safe<'a>(line: &str, full: &'a str, known: &Resolver) -> Option<&'a str> {
    let exists = command_word(line).is_none_or(|(at, _)| {
        let word = full[at..].split([' ', ';', '|', '&']).next();
        word.is_none_or(|w| known.resolves(w))
    });
    if !exists {
        return None;
    }
    let mut cut = full;
    while !destroys(line) && destroys(cut) {
        cut = cut.rsplit_once(' ')?.0.trim_end();
    }
    (cut.len() > line.len()).then_some(cut)
}

#[derive(Default)]
struct Lru {
    map: HashMap<String, String>,
    order: VecDeque<String>,
}

impl Lru {
    fn put(&mut self, k: String, v: String) {
        if self.map.insert(k.clone(), v).is_none() {
            self.order.push_back(k);
            if self.order.len() > CACHE {
                if let Some(old) = self.order.pop_front() {
                    self.map.remove(&old);
                }
            }
        }
    }
}

pub struct ModelSuggest {
    llm: Arc<Llm>,
    history: SharedHistory,
    tx: mpsc::Sender<Msg>,
    cancel: Arc<AtomicBool>,
    /// Stops a [`Msg::Warm`] request: the server is needed now.
    warm_off: Arc<AtomicBool>,
    cache: Lru,
    /// Full suggested line currently shown for the typed text.
    cur: Option<String>,
    resolver: Resolver,
    /// Any text is a sentence (see [`ModelSuggest::prose`]).
    prose: bool,
}

impl ModelSuggest {
    pub fn new(
        llm: Arc<Llm>,
        history: SharedHistory,
        tracker: Arc<Mutex<BlockTracker>>,
        ls: Arc<LsCache>,
        status: Status,
        resolver: Resolver,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let warm_off = Arc::new(AtomicBool::new(false));
        let (l2, off) = (llm.clone(), warm_off.clone());
        std::thread::spawn(move || worker(&l2, &tracker, &ls, &status, &rx, &off));
        ModelSuggest {
            llm,
            history,
            tx,
            cancel: Arc::new(AtomicBool::new(false)),
            warm_off,
            cache: Lru::default(),
            cur: None,
            resolver,
            prose: false,
        }
    }

    pub fn warmer(&self) -> Warmer {
        Warmer(Mutex::new(self.tx.clone()))
    }

    /// Completes any text as a sentence (the compose line).
    pub fn prose(llm: Arc<Llm>, tracker: Arc<Mutex<BlockTracker>>) -> Self {
        let status = Status::new(HintText::new(""), llm.prefix());
        let history = SharedHistory::new(MemHistory::default());
        ModelSuggest {
            prose: true,
            ..Self::new(
                llm,
                history,
                tracker,
                Arc::default(),
                status,
                Resolver::default(),
            )
        }
    }

    fn eligible(&self, ctx: &Ctx) -> bool {
        let t = ctx.text();
        if self.prose {
            return ctx.cursor() == t.len()
                && !last_line(t).trim().is_empty()
                && self.llm.suggest_on();
        }
        !t.is_empty()
            && ctx.cursor() == t.len()
            && (is_sentence(t, &self.llm) || !is_model_line(t, self.llm.prefix()))
            && !is_aish_line(t)
            && !crate::modules::paths::is_cd(t)
            && !self.llm.is_own_line(t)
            && self.llm.suggest_on()
    }

    fn request(&mut self, ctx: &mut Ctx, immediate: bool) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        let t = ctx.text().to_owned();
        if !self.eligible(ctx) {
            self.cur = None;
            return;
        }
        // Typed what was suggested: keep showing the remainder.
        if let Some(c) = &self.cur {
            if c.starts_with(&t) && c.len() > t.len() {
                return;
            }
        }
        self.cur = None;
        if self.history.suggest(&t).is_some() {
            return;
        }
        if let Some(full) = self.cache.map.get(&t) {
            if full.len() > t.len() {
                self.cur = Some(full.clone());
            }
            return;
        }
        if !immediate {
            match name(&t, &self.resolver) {
                Name::Is(full) => {
                    self.cur = Some(full);
                    return;
                }
                Name::None => return,
                Name::Open => {}
            }
        }
        self.warm_off.store(true, Ordering::Relaxed);
        let similar = same_command(&t).map(|p| self.history.recent(p, SIMILAR));
        let _ = self.tx.send(Msg::Job(Job {
            gen: ctx.generation(),
            similar: similar.unwrap_or_default(),
            line: t,
            prose: self.prose,
            handle: ctx.handle(),
            immediate,
            cancel: self.cancel.clone(),
        }));
    }
}

impl Plugin for ModelSuggest {
    fn name(&self) -> &'static str {
        "model-suggest"
    }
    /// Below history: used only when history has nothing.
    fn priority(&self) -> i32 {
        -10
    }
    fn bindings(&self) -> &'static [(Key, &'static str)] {
        &[(Key::Ctrl(b' '), "model-suggest")]
    }
    fn on_action(&mut self, ctx: &mut Ctx, action: &str) -> Handled {
        if action != "model-suggest" {
            return Handled::Pass;
        }
        // Forget a cached empty answer: the user asks again.
        self.cache.map.remove(ctx.text());
        self.request(ctx, true);
        Handled::Yes
    }
    fn on_buffer_change(&mut self, ctx: &mut Ctx) {
        self.request(ctx, false);
    }
    fn suggest(&mut self, ctx: &mut Ctx) -> Option<&str> {
        let t = ctx.text();
        self.cur
            .as_deref()
            .filter(|c| c.starts_with(t) && c.len() > t.len())
    }
    /// The next command changes what the answers were made from.
    fn on_submit(&mut self, _ctx: &mut Ctx, _line: &str) -> SubmitAction {
        self.cache = Lru::default();
        SubmitAction::Submit
    }
    fn on_delivery(&mut self, ctx: &mut Ctx, payload: Box<dyn Any + Send>) {
        let Ok(s) = payload.downcast::<Suggestion>() else {
            return;
        };
        if s.line != ctx.text() {
            return;
        }
        let full = if self.prose {
            s.full
        } else {
            safe(&s.line, &s.full, &self.resolver)
                .unwrap_or(&s.line)
                .to_owned()
        };
        self.cache.put(s.line.clone(), full.clone());
        self.cur = (full.len() > s.line.len()).then_some(full);
    }
}

fn worker(
    llm: &Arc<Llm>,
    tracker: &Arc<Mutex<BlockTracker>>,
    ls: &Arc<LsCache>,
    status: &Status,
    rx: &mpsc::Receiver<Msg>,
    warm_off: &AtomicBool,
) {
    let mut fails = 0u32;
    let mut helps = Helps::default();
    let mut quiet_until: Option<Instant> = None;
    while let Ok(mut msg) = rx.recv() {
        while !matches!(&msg, Msg::Job(j) if j.immediate) {
            match rx.recv_timeout(DEBOUNCE) {
                Ok(Msg::Warm) => {}
                Ok(m) => msg = m,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        let Msg::Job(job) = msg else {
            warm_off.store(false, Ordering::Relaxed);
            warm(llm, tracker, ls, warm_off);
            continue;
        };
        if job.cancel.load(Ordering::Relaxed) {
            continue;
        }
        if quiet_until.is_some_and(|t| Instant::now() < t) && !job.immediate {
            continue;
        }
        // models not marked down, at most two per keystroke
        let ts: Vec<Target> = llm.targets_up("complete").into_iter().take(2).collect();
        if ts.is_empty() {
            continue;
        }
        status.begin();
        let sentence = job.prose || is_sentence(&job.line, llm);
        let list = llm.config().map(|c| c.suggest.help_list());
        let help = match list.filter(|l| !l.is_empty() && !sentence) {
            Some(l) => helps.find(&job.line, &l),
            None => Vec::new(),
        };
        let system = if sentence {
            sentence_system(&super::reply_language(llm.config().as_deref()))
        } else {
            command_system(llm)
        };
        // a model that is down: the next one, silently
        let mut res = Err(aish_llm::Error::Cancelled);
        for t in &ts {
            res = ask(t, tracker, ls, &job, &system, sentence, &help);
            match &res {
                Err(e) if super::failover(e) && !job.cancel.load(Ordering::Relaxed) => {
                    // a mere timeout of a short request does not mark the model down
                    if !matches!(e, aish_llm::Error::Timeout) {
                        llm.mark_failed("complete", &t.label);
                    }
                }
                _ => break,
            }
        }
        status.end();
        match res {
            Ok(full) => {
                fails = 0;
                job.handle.deliver(
                    job.gen,
                    Box::new(Suggestion {
                        line: job.line.clone(),
                        full: full.unwrap_or_default(),
                    }),
                );
            }
            Err(aish_llm::Error::Cancelled) => {}
            // Stale (cancelled) jobs say nothing about the server's health.
            Err(_) if job.cancel.load(Ordering::Relaxed) => {}
            Err(e) => {
                tracing::debug!("suggest: {e}");
                fails += 1;
                if fails >= 3 {
                    fails = 0;
                    quiet_until = Some(Instant::now() + BACKOFF);
                }
            }
        }
    }
}

fn command_system(llm: &Llm) -> String {
    PromptEdit::apply(llm.config().and_then(|c| c.suggest.prompt.clone()), SYSTEM)
}

/// What is sent before the typed line: what changes least comes first, so that
/// a server's prompt cache is good for most of it. The recent commands start at
/// every [`RECENT`]th one for the same reason.
fn context(
    tracker: &Mutex<BlockTracker>,
    ls: &LsCache,
    similar: &[String],
    help: &[String],
) -> String {
    let (cwd, recent, output) = {
        let tr = tracker.locked();
        let n = RECENT + (tr.blocks().total() % RECENT as u64) as usize;
        let first_line = |b: &crate::blocks::Block| {
            let exit = super::context::exit_str(b.exit_code);
            format!(
                "$ {} (exit {exit})\n",
                b.command.lines().next().unwrap_or("")
            )
        };
        let recent: String = tr.blocks().last(n).map(first_line).collect();
        let last = tr.blocks().last(1).next();
        let output = last.map(|b| tail_lines(&b.output, OUTPUT_LINES, OUTPUT_CHARS).0);
        (tr.cwd().to_owned(), recent, output.unwrap_or_default())
    };
    let mut s = format!(
        "cwd: {cwd}\nfiles: {}\nrecent commands:\n{recent}",
        ls.names(&cwd).join(" ")
    );
    if !output.trim().is_empty() {
        s.push_str(&format!("output of the last command:\n{output}\n"));
    }
    if !similar.is_empty() {
        let lines = similar.join("\n");
        s.push_str(&format!("earlier commands like this:\n{lines}\n"));
    }
    if !help.is_empty() {
        s.push_str(&format!("from the command's help:\n{}\n", help.join("\n")));
    }
    s.push_str("Line so far:\n");
    s
}

/// The command of a line whose arguments are being typed, with the space after
/// it (`sudo` and the command under it); nothing before that.
fn same_command(line: &str) -> Option<&str> {
    let skip = if line.starts_with("sudo ") { 5 } else { 0 };
    let end = skip + line[skip..].find(' ')? + 1;
    Some(&line[..end])
}

/// One token from a local model, for its prompt cache.
fn warm(llm: &Llm, tracker: &Mutex<BlockTracker>, ls: &LsCache, off: &AtomicBool) {
    let t = llm.targets_up("complete").into_iter().next();
    let Some(t) = t.filter(|t| t.local && llm.suggest_on()) else {
        return;
    };
    let ctx = t.outbound(&context(tracker, ls, &[], &[]));
    let req = Request {
        max_tokens: 1,
        temperature: Some(0.0),
        ..Request::chat(command_system(llm), vec![Message::user(ctx)])
    };
    let _ = aish_llm::complete(&t.ep, &req, off);
}

fn ask(
    t: &Target,
    tracker: &Arc<Mutex<BlockTracker>>,
    ls: &LsCache,
    job: &Job,
    system: &str,
    sentence: bool,
    help: &[String],
) -> Result<Option<String>, aish_llm::Error> {
    // a question line: the sentence after `? `, alone
    let typed = if job.prose {
        last_line(&job.line)
    } else if sentence {
        job.line.split_once(' ').map_or("", |x| x.1)
    } else {
        job.line.trim_start()
    };
    let mut ctx = if sentence {
        String::new()
    } else {
        context(tracker, ls, &job.similar, help)
    };
    ctx.push_str(typed);
    let ctx = t.outbound(&ctx);
    let req = Request {
        max_tokens: 96,
        temperature: Some(0.0),
        stop: vec!["\n".into()],
        first_token_timeout: aish_llm::FIRST_TOKEN_COMPLETE,
        ..Request::chat(system, vec![Message::user(ctx)])
    };
    // Only the first line matters: stop (and close the connection) at "\n".
    let mut reply = String::new();
    let mut seen_nl = false;
    let r = aish_llm::stream(&t.ep, &req, &job.cancel, |e| {
        let aish_llm::Event::Delta(d) = e else { return };
        reply.push_str(&d);
        if reply.contains('\n') && !seen_nl {
            seen_nl = true;
            job.cancel.store(true, Ordering::Relaxed); // this job is done: close it
        }
    });
    match r {
        Err(aish_llm::Error::Cancelled) if seen_nl => {}
        Err(e) => return Err(e),
        Ok(_) => {}
    }
    let cut = clean(typed, &reply)
        // (a sentence that only gets a mark is not completed)
        .filter(|c| !sentence || c.chars().any(char::is_alphanumeric));
    Ok(cut.map(|c| format!("{}{c}", job.line)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaning() {
        assert_eq!(
            clean("git che", "git checkout main\nmore").as_deref(),
            Some("ckout main")
        );
        assert_eq!(clean("git che", "ckout x"), None, "not the whole line");
        assert_eq!(
            clean("git che", "git checkout x").as_deref(),
            Some("ckout x")
        );
        assert_eq!(clean("ls", "   "), None);
        assert_eq!(clean("ls", "ls\x1b[31m"), None);
        assert_eq!(clean("ls", &format!("ls {}", "a".repeat(300))), None);
        assert_eq!(clean("ls", "ls"), None);
        assert_eq!(clean("ls ", "ls -la").as_deref(), Some("-la"));
        assert_eq!(clean("sudo apt install <x>", "sudo apt install htop"), None);
        // the same text in another case still continues the typed one
        assert_eq!(
            clean("how do i", "How do i list the files").as_deref(),
            Some(" list the files")
        );
        assert_eq!(clean("how do i", "How do u list the files"), None);
        assert_eq!(
            clean("how do i", "How do I list files").as_deref(),
            Some(" list files")
        );
        assert_eq!(clean("how do i", "How"), None, "shorter than the text");
    }

    #[test]
    fn command_names_come_from_the_known_ones() {
        let r = Resolver::default();
        assert_eq!(name("podm", &r), Name::Open, "not known yet");
        assert_eq!(safe("dock", "dockr ps", &r), Some("dockr ps"));
        let cmds = ["podman", "docker", "docker-compose", "cat", "catdoc", "jq"];
        r.set_path(cmds.iter().map(|c| (*c).into()).collect());
        let is = |l: &str| Name::Is(l.into());
        assert_eq!(name("podm", &r), is("podman"));
        assert_eq!(name("ls | dock", &r), is("ls | docker"));
        assert_eq!(name("sudo podm", &r), is("sudo podman"));
        assert_eq!(name("kubec", &r), Name::None);
        for open in [
            "ca",
            "cat",
            "docker p",
            "./sys",
            "A=1",
            "jq",
            "$x",
            "echo a > b",
        ] {
            assert_eq!(name(open, &r), Name::Open, "{open}");
        }
        assert_eq!(safe("ca", "cat a", &r), Some("cat a"));
        assert_eq!(safe("ca", "cats a", &r), None);
        assert_eq!(safe("docker p", "docker ps", &r), Some("docker ps"));
    }

    #[test]
    fn the_command_of_a_line() {
        assert_eq!(same_command("docker exec -i"), Some("docker "));
        assert_eq!(same_command("sudo systemctl re"), Some("sudo systemctl "));
        assert_eq!(same_command("docker"), None);
        assert_eq!(same_command("sudo sys"), None);
        let h = MemHistory::parse("git a\nls\ngit b\ngit c\n");
        assert_eq!(SharedHistory::new(h).recent("git ", 2), ["git b", "git c"]);
    }

    #[test]
    fn a_suggestion_does_not_destroy_data() {
        let r = Resolver::default();
        let s = |line, full| safe(line, full, &r);
        assert_eq!(s("git che", "git checkout -- ."), Some("git checkout"));
        assert_eq!(s("git che", "git checkout main"), Some("git checkout main"));
        assert_eq!(s("git checkout", "git checkout -- ."), None);
        assert_eq!(s("ls &", "ls && rm -rf x"), Some("ls && rm"));
        assert_eq!(
            s("rm -rf bu", "rm -rf build"),
            Some("rm -rf build"),
            "the user's own"
        );
    }

    #[test]
    fn question_lines_are_sentences_only_with_coach_on() {
        let llm = Llm::new();
        for (m, want) in [(Coach::Off, false), (Coach::Fix, false), (Coach::On, true)] {
            llm.set_coach(m);
            assert_eq!(is_sentence("? how do", &llm), want, "{m:?}");
            assert!(!is_sentence("how do", &llm) && !is_sentence("? ", &llm));
        }
        assert!(sentence_system("Russian").contains("Russian sentence"));
    }

    #[test]
    fn lru_evicts_oldest() {
        let mut l = Lru::default();
        for i in 0..300 {
            l.put(format!("k{i}"), "v".into());
        }
        assert_eq!(l.map.len(), CACHE);
        assert!(!l.map.contains_key("k0") && l.map.contains_key("k299"));
    }
}
