//! Questions (`?` or the configured prefix) and the `aish` command: the line
//! stays on screen, the reply follows (dim `│` rows) and nothing reaches the shell.

use aish_editor::plugins::{HintText, RightHint};
use aish_editor::{Class, Ctx, Decoration, Handled, Key, Plugin, Span, SubmitAction};
use std::sync::atomic::Ordering::Relaxed;

use std::sync::{Arc, Mutex};

use crate::blocks::BlockTracker;
use crate::llm::cmd::{self, is_aish_line, is_short_line, Cmd};
use crate::llm::help::form_lines;
use crate::llm::prefix::toggle_prefix;
use crate::llm::prefix::{self, is_model_line, Form};
use crate::llm::render::{fit_line, Renderer};
use crate::llm::suggest::{LsCache, ModelSuggest};
use crate::llm::{agent, find};
use crate::llm::{ask, compact, Llm};
use crate::module::{Env, ASK_TOGGLE};
use crate::status::Status;
use crate::task::{Task, TaskShared};

/// Paints the prefix in the accent color and the rest as plain text.
struct Accent(char);

impl Plugin for Accent {
    fn name(&self) -> &'static str {
        "model-accent"
    }
    fn priority(&self) -> i32 {
        50
    }
    fn highlight(&self, text: &str, out: &mut Vec<Span>) {
        if is_model_line(text, self.0) {
            out.push(Span {
                start: 1,
                end: text.len(),
                class: Class::Default,
            });
            out.push(Span {
                start: 0,
                end: 1,
                class: Class::Accent,
            });
        }
    }
}

struct AskToggle(char);

impl Plugin for AskToggle {
    fn name(&self) -> &'static str {
        ASK_TOGGLE
    }
    fn on_action(&mut self, ctx: &mut Ctx, action: &str) -> Handled {
        if action != ASK_TOGGLE {
            return Handled::Pass;
        }
        let (text, cursor) = toggle_prefix(ctx.text(), ctx.cursor(), self.0);
        ctx.set_text(&text);
        ctx.set_cursor(cursor);
        Handled::Yes
    }
}

pub struct Model {
    llm: Arc<Llm>,
    /// The right-edge hint of the input line.
    status: Status,
    tracker: Arc<Mutex<BlockTracker>>,
    ls: Arc<LsCache>,
    warmer: std::sync::OnceLock<crate::llm::suggest::Warmer>,
}

/// What the model did with an intercepted line.
pub enum Reply {
    /// Not ours: the shell gets the line.
    Pass,
    /// The shell gets this line instead.
    Run(String),
    /// Handled; the text for the line below is in `out`.
    Notice,
    /// A worker answers and writes the rows.
    Task(Arc<TaskShared>),
}

/// Lines the model module takes: questions, `aish ...` and the configured
/// short command (`ai`), which wins over anything of that name in the system.
fn claims(line: &str, llm: &Llm) -> bool {
    is_model_line(line, llm.prefix())
        || is_aish_line(line)
        || is_short_line(line, llm.command().as_deref())
}

/// Hands `t` to `f`; the controller keeps the shared part to know when it ends.
fn spawned(t: Task, f: impl FnOnce(Task)) -> Arc<TaskShared> {
    let shared = t.shared.clone();
    f(t);
    shared
}

impl Model {
    pub fn new(env: &Env) -> Self {
        let p = env.llm.prefix();
        Self {
            status: Status::new(HintText::new(&p.to_string()), p),
            llm: env.llm.clone(),
            tracker: env.tracker.clone(),
            ls: Arc::default(),
            warmer: std::sync::OnceLock::new(),
        }
    }

    /// The number of background jobs shown in the hint.
    pub fn set_jobs(&self, n: usize) {
        self.status.set_jobs(n);
    }

    pub fn plugins(&self, env: &Env) -> Vec<Box<dyn Plugin>> {
        let llm = env.llm.clone();
        let p = env.llm.prefix();
        let suggest = ModelSuggest::new(
            env.llm.clone(),
            env.history.clone(),
            env.tracker.clone(),
            self.ls.clone(),
            self.status.clone(),
            env.resolver.clone(),
        );
        let _ = self.warmer.set(suggest.warmer());
        vec![
            Box::new(Answering { llm, skip: false }),
            Box::new(RightHint::new(self.status.hint())),
            Box::new(Accent(p)),
            Box::new(AskToggle(p)),
            Box::new(crate::llm::cmdsuggest::CmdSuggest::new(env.llm.clone())),
            Box::new(suggest),
        ]
    }

    /// A command finished (command, output, exit code, ...).
    pub fn on_block(&self, block: &crate::blocks::Block) {
        self.ls.invalidate();
        if let Some(w) = self.warmer.get() {
            w.warm();
        }
        agent::on_block(&self.llm, &self.tracker, block);
    }

    /// The prompt is about to be shown: continue the agent's earlier work (it
    /// resumes after the user ran its command). `mk` makes the task only when
    /// there is something to continue.
    pub fn resume(&self, mk: &dyn Fn() -> Task) -> Option<Arc<TaskShared>> {
        if !self.llm.pending.resumable() {
            return None;
        }
        let (llm, tracker) = (self.llm.clone(), self.tracker.clone());
        let run = move |t| crate::task::run_task(t, move |t| agent::resume(&llm, &tracker, t));
        Some(spawned(mk(), run))
    }

    /// A line the editor's intercept plugins claimed. Write what should be
    /// shown below it into `out` (no trailing newline); for a slow reply `mk`
    /// makes the task and a worker thread answers.
    pub fn intercept(&self, line: &str, out: &mut Vec<u8>, mk: &dyn Fn() -> Task) -> Reply {
        let llm = self.llm.clone();
        if let Some(a) = answer_of(line, &llm) {
            agent::answer(&llm, a);
            let note = if a.is_empty() {
                "skipped"
            } else {
                "answer sent"
            };
            out.extend_from_slice(format!("│ {note}").as_bytes());
            return Reply::Notice;
        }
        if !claims(line, &llm) {
            return Reply::Pass;
        }
        let Some(form) = prefix::parse(line, llm.prefix()) else {
            if cmd::parse(line) == Cmd::Program {
                return Reply::Run(cmd::program_line(line));
            }
            let s = spawned(mk(), |t| aish_command(&llm, &self.tracker, line, t));
            return Reply::Task(s);
        };
        if form == Form::Chat {
            let on = !llm.chat.fetch_xor(true, Relaxed);
            let msg = if on { "chat on" } else { "chat off" };
            out.extend_from_slice(format!("◇ {msg}").as_bytes());
            return Reply::Notice;
        }
        if form == Form::Help {
            let p = llm.prefix();
            let s = spawned(mk(), |t| {
                crate::task::run_task(t, move |t| {
                    let w = usize::from(t.cols).saturating_sub(3).max(10);
                    write_rows(t, &form_lines(w, p));
                    None
                })
            });
            return Reply::Task(s);
        }
        llm.pending.abandon(); // a new question ends a paused turn
        if form == Form::New {
            if !llm.reset_memory() {
                out.extend_from_slice("◇ busy · Ctrl-C first".as_bytes());
                return Reply::Notice;
            }
            out.extend_from_slice("◇ new conversation".as_bytes());
            return Reply::Notice;
        }
        let Some(target) = llm.target("chat") else {
            let n = format!("│ {}", crate::config::NO_MODEL);
            out.extend_from_slice(n.as_bytes());
            return Reply::Notice;
        };
        let tracker = self.tracker.clone();
        let s = spawned(mk(), |t| match form {
            Form::Compact => crate::task::run_task(t, move |t| {
                let _turn = llm.turn.lock().unwrap_or_else(|e| e.into_inner());
                compact::run_command(&llm, &target, t);
                None
            }),
            Form::Question { blocks, text, .. } => {
                ask::spawn(llm, tracker, target, blocks, text, t);
            }
            Form::New | Form::Help | Form::Chat => {}
        });
        Reply::Task(s)
    }
}

fn aish_command(llm: &Arc<Llm>, tracker: &Arc<Mutex<BlockTracker>>, line: &str, t: Task) {
    match cmd::parse(line) {
        Cmd::Status => {
            let llm = llm.clone();
            crate::task::run_task(t, move |t| {
                let r = Renderer::new(&t.theme, t.cols);
                let mut b = Vec::new();
                for l in cmd::status_lines(&llm) {
                    r.note(&l, &mut b);
                }
                t.write(&b);
                None
            });
        }
        Cmd::Init(a) => t.finish(Some(cmd::init_command(&a))),
        Cmd::Config => t.finish(Some(cmd::config_command(llm))),
        Cmd::Memory => t.finish(Some(cmd::memory_command(llm))),
        Cmd::Skills(Some(n)) => match cmd::skill_command(llm, &n) {
            Ok(c) => t.finish(Some(c)),
            Err(e) => {
                write_rows(&t, &[cmd::Ln::dim(e)]);
                t.finish(None)
            }
        },
        Cmd::Find(q) => {
            let tracker = tracker.clone();
            crate::task::run_task(t, move |t| {
                let ls = tracker.lock().map_or_else(
                    |_| Vec::new(),
                    |b| find::user_lines(b.blocks().newest_first(), &q),
                );
                write_rows(t, &ls);
                None
            });
        }
        cmd => {
            // (on a worker, like status: the editor finishes its own line first)
            let llm = llm.clone();
            crate::task::run_task(t, move |t| {
                let w = usize::from(t.cols).saturating_sub(3).max(10);
                write_rows(t, &cmd::run(&llm, &cmd, w));
                None
            });
        }
    }
}

/// Rows of a command's output, each cut to the width.
fn write_rows(t: &Task, lines: &[cmd::Ln]) {
    let r = Renderer::new(&t.theme, t.cols);
    let w = usize::from(t.cols).saturating_sub(3).max(10);
    let mut b = Vec::new();
    for l in lines {
        let (h, d) = (fit_line(&l.0, w + 1), &l.1);
        let room = (w + 1).saturating_sub(h.chars().count());
        let d = fit_line(d, room.max(1));
        r.split_row(&h, &d, &mut b);
    }
    t.write(&b);
}

/// The answer `line` gives to the model's waiting question: the text after the
/// pre-filled `? ` (an empty one skips the question).
fn answer_of<'a>(line: &'a str, llm: &Llm) -> Option<&'a str> {
    let text = match line.strip_prefix(llm.prefix()) {
        None if line.is_empty() => line, // Esc
        None => return None,
        Some(t) => t,
    };
    let ours = text.is_empty() || text.starts_with(' ');
    (ours && llm.pending.asking()).then(|| text.trim())
}

/// Takes the lines aish handles (`?` questions, `ai …`). While the model waits
/// for an answer to its question, a `?` line is the answer, Esc on the
/// pre-filled `? ` skips it and a command drops it.
struct Answering {
    llm: Arc<Llm>,
    skip: bool,
}

impl Answering {
    fn chat_line(&self) -> String {
        format!("{} ", self.llm.prefix())
    }
}

impl Plugin for Answering {
    fn name(&self) -> &'static str {
        "answering"
    }
    fn on_key(&mut self, ctx: &mut Ctx, key: &Key) -> Handled {
        let empty = ctx.text().is_empty() || ctx.text() == self.chat_line();
        if *key == Key::Esc && empty && self.llm.pending.asking() {
            ctx.set_text("");
            self.skip = true;
            return Handled::Submit;
        }
        // Esc on the pre-filled `? ` leaves chat mode
        if *key == Key::Esc && self.llm.chat.load(Relaxed) && ctx.text() == self.chat_line() {
            self.llm.chat.store(false, Relaxed);
            ctx.set_text("");
            return Handled::Yes;
        }
        Handled::Pass
    }
    fn on_submit(&mut self, _ctx: &mut Ctx, line: &str) -> SubmitAction {
        let answer = !line.is_empty() && answer_of(line, &self.llm).is_some();
        if std::mem::take(&mut self.skip) || answer || claims(line, &self.llm) {
            return SubmitAction::Intercept;
        }
        if self.llm.pending.asking() && !line.trim().is_empty() {
            self.llm.pending.abandon();
        }
        SubmitAction::Submit
    }
    fn decorate(&mut self, _ctx: &mut Ctx, _width: u16, out: &mut Decoration) {
        if self.llm.pending.asking() {
            out.right_hint("answer · Esc skip");
        } else if self.llm.chat.load(Relaxed) {
            out.right_hint("chat · Esc exit");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_lines() {
        for t in ["?", "? x", "?3 x", "?12", "? ", "?n", "?c", "?h"] {
            assert!(is_model_line(t, '?'), "{t}");
        }
        for t in [
            "?.txt", "??", "?x", "?3x", "?!", "?! x", "?!x", "", "ls ?", " ?", "\\?",
        ] {
            assert!(!is_model_line(t, '?'), "{t}");
        }
        assert!(is_model_line(", x", ',') && !is_model_line("? x", ','));
    }
}
