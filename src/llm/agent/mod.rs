//! The agent loop behind `?`: the model may call tools. Read-only commands
//! and file reads run on the spot; anything else is handed to the user's line
//! editor and the turn pauses until that command's block finishes.

use crate::blocks::BlockTracker;
use crate::llm::coach::{Fix, WAIT};
use crate::llm::context::{self, trim_middle};
use crate::llm::mask::masked_history;
use crate::llm::render::{fit_line, Renderer};
use crate::llm::web::Web;
use crate::llm::{short_reason, Llm, Target};
use crate::llm::{Locked, STOP};
use crate::task::Task;
use aish_llm::{Error, Event, Message, Request, ToolCall, Usage};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod approve;
mod pending;
mod prompt;
mod tools;

use crate::llm::allow::OUT_CAP;
use approve::{approve, ask_prompt, confirm_with, Approval, INSERT_HINTS};
use pending::Stage;
pub use pending::{
    abandon, answer, asking, not_run, on_block, refuse_inject, resumable, resume, take_inject,
    waiting, Pending,
};
pub use prompt::{request_parts, Offer};
use tools::{cwd_of, exec_tool, short, Env, ToolOut};

pub const MAX_STEPS: usize = 12;

/// What an empty `?n` asks; the user typed nothing, so the coach skips it.
pub const DEFAULT_Q: &str = "Explain what went wrong or what the last output means, briefly.";

/// Keep a finished turn: the bare question, the tool traffic, the answer.
/// (The memory is cut to `cap_tokens` as a last resort; compaction normally
/// acts long before.)
fn remember_turn(llm: &Llm, turn: &Turn, cap_tokens: usize) {
    let mut c = llm.convo.locked();
    c.push(Message::user(turn.q.clone()));
    c.extend(turn.msgs.iter().skip(1).cloned());
    crate::llm::compact::drop_oldest(&mut c, cap_tokens);
}

/// One `?` question being worked on.
#[derive(Debug, Clone)]
pub struct Turn {
    /// Earlier conversation (before this question).
    pub history: Vec<Message>,
    /// This turn's messages: the question with context, then tool traffic.
    pub msgs: Vec<Message>,
    /// The bare question (what is remembered instead of the context).
    pub q: String,
    pub steps: usize,
    /// Asked from the Ctrl-Q overlay: read-only history tools only.
    pub overlay: bool,
}

/// One `?` turn being driven: the target in use, what it is offered, the turn.
struct Drive<'a> {
    llm: &'a Llm,
    tracker: &'a Arc<Mutex<BlockTracker>>,
    task: &'a Task,
    web: Option<Web>,
    /// Labels of the models already tried (failover).
    tried: Vec<String>,
    t: Target,
    offer: Offer,
    turn: Turn,
    /// The coach's correction of the question, shown once.
    fix: Fix,
}

/// What one request streamed.
struct Streamed {
    r: Renderer,
    full: String,
    searches: Vec<String>,
    got_output: bool,
}

enum Flow {
    Retry,
    Stop,
}

/// What came of the tool calls of one round.
enum Calls {
    /// All answered: ask the model again.
    Done,
    /// Cancelled or out of steps: the turn ends.
    Stop,
    /// The user has to act: call id, line, background job, where it waits.
    Paused(String, String, Option<PathBuf>, Stage),
}

/// The agent loop for one turn. Returns the text for the input line.
pub fn drive(
    llm: &Llm,
    tracker: &Arc<Mutex<BlockTracker>>,
    t: &Target,
    turn: Turn,
    task: &Task,
) -> Option<String> {
    let web = llm
        .config()
        .filter(|_| llm.tool_on("web"))
        .and_then(|c| Web::from_config(&c));
    // native search needs `provider` in the search chain
    let offer = Offer::for_target(t, web.as_ref(), true);
    Drive {
        llm,
        tracker,
        task,
        web,
        tried: vec![t.label.clone()],
        t: t.clone(),
        offer,
        fix: Fix::start(
            llm,
            if turn.overlay || turn.msgs.len() > 1 || turn.q == DEFAULT_Q {
                ""
            } else {
                &turn.q
            },
        ),
        turn,
    }
    .run()
}

impl Drive<'_> {
    fn run(mut self) -> Option<String> {
        let task = self.task;
        loop {
            if task.cancelled() {
                note_only(task, STOP);
                return None;
            }
            let (res, mut s) = self.stream_once();
            let (usage, calls) = match res {
                Ok(x) => x,
                Err(e) => match self.on_error(e, &mut s) {
                    Flow::Retry => continue,
                    Flow::Stop => return None,
                },
            };
            let mut out = Vec::new();
            if calls.is_empty() {
                // A cut-off answer never yields a command to run.
                // with tools the model hands commands over with `insert`
                let prefill = !usage.truncated && (!self.offer.tools || self.turn.overlay);
                let cmd = s.r.finish(&mut out, prefill);
                search_notes(&s.r, &s.searches, &mut out);
                if usage.truncated {
                    s.r.note("answer cut off (token limit)", &mut out);
                } else if s.full.trim().is_empty() {
                    s.r.note("empty answer", &mut out);
                }
                task.write(&out);
                self.fix.show(task, WAIT);
                self.turn.msgs.push(Message::assistant(s.full));
                let window = self.llm.window_known(&self.t) as usize;
                remember_turn(self.llm, &self.turn, window);
                return cmd;
            }
            s.r.finish(&mut out, false);
            search_notes(&s.r, &s.searches, &mut out);
            // (nothing to show: the waiting row stays for the next row to replace)
            if !out.is_empty() {
                task.write(&out);
            }
            self.turn
                .msgs
                .push(Message::assistant_calls(&s.full, &calls));
            match self.run_calls(&calls) {
                Calls::Done => {}
                Calls::Stop => return None,
                Calls::Paused(call_id, line, bg, stage) => {
                    self.fix.show(task, WAIT);
                    let prefill = stage == Stage::Prefilled;
                    *self.llm.pending.locked() = Some(Pending {
                        turn: self.turn,
                        call_id,
                        proposed: line.clone(),
                        bg,
                        at: Instant::now(),
                        stage,
                    });
                    // an approved command is typed into bash by the controller at the
                    // next idle prompt (`take_inject`); a proposed one is prefilled
                    return prefill.then_some(line);
                }
            }
        }
    }

    /// Send one request and render what streams back.
    fn stream_once(&mut self) -> (Result<(Usage, Vec<ToolCall>), Error>, Streamed) {
        let (task, t, fix) = (self.task, &self.t, &mut self.fix);
        let (system, tools) = request_parts(self.llm, self.turn.overlay, &self.offer);
        let mut all = self.turn.history.clone();
        all.extend(self.turn.msgs.iter().cloned());
        let req = Request {
            max_tokens: 2048,
            tools,
            native_search: self.offer.native && self.offer.tools,
            ..Request::chat(
                system,
                masked_history(&crate::llm::compact::merge_user_runs(all), t.local),
            )
        };
        let mut s = Streamed {
            r: Renderer::new(&task.theme, task.cols),
            full: String::new(),
            searches: Vec::new(),
            got_output: false,
        };
        let mut waiter = crate::llm::wait::Waiter::start(task, t.local.then(|| t.ep.clone()));
        let res = aish_llm::stream_tools(&t.ep, &req, &task.shared.cancel, |e| {
            waiter.event(&e);
            match e {
                Event::Delta(d) => {
                    s.got_output = true;
                    s.full.push_str(&d);
                    let mut out = Vec::new();
                    s.r.push(&d, &mut out);
                    if !out.is_empty() {
                        fix.show(task, Duration::ZERO);
                        task.write(&out);
                    }
                }
                Event::Search(q) => s.searches.push(q),
                _ => {}
            }
        });
        waiter.stop();
        (res, s)
    }

    /// A request failed: retry with other settings or another model, or stop.
    fn on_error(&mut self, e: Error, s: &mut Streamed) -> Flow {
        let (task, llm) = (self.task, self.llm);
        let mut out = Vec::new();
        if matches!(e, Error::Cancelled) {
            s.r.note(STOP, &mut out);
            task.write(&out);
            return Flow::Stop;
        }
        if let Error::Http {
            status: 400,
            message,
        } = &e
        {
            let m = message.to_lowercase();
            if self.offer.tools && (m.contains("tool") || m.contains("function")) {
                if self.offer.native {
                    // maybe only the built-in search is refused: try without it first;
                    // our own web_search takes over
                    tracing::warn!("model rejects native search: {message}");
                    self.offer = Offer::for_target(&self.t, self.web.as_ref(), false);
                } else {
                    tracing::warn!("model rejects tools: {message}");
                    llm.mark_no_tools(&self.t.label);
                    self.offer.tools = false;
                }
                return Flow::Retry;
            }
        }
        if !s.got_output && s.searches.is_empty() && super::failover(&e) {
            llm.mark_failed("chat", &self.t.label);
            let next = llm
                .targets("chat")
                .into_iter()
                .find(|n| !self.tried.contains(&n.label));
            if let Some(next) = next {
                // nothing came back from this model: the next one answers instead
                tracing::warn!("ask: {} down: {e}", self.t.label);
                let alias = |l: &str| l.split_once('/').map_or(l.to_owned(), |x| x.1.to_owned());
                let note = format!(
                    "↪ {} · {} unavailable",
                    alias(&next.label),
                    alias(&self.t.label)
                );
                s.r.note(
                    &fit_line(&note, usize::from(task.cols).saturating_sub(2)),
                    &mut out,
                );
                task.write(&out);
                self.tried.push(next.label.clone());
                self.fit_context(&next);
                self.t = next;
                self.offer = Offer::for_target(&self.t, self.web.as_ref(), true);
                return Flow::Retry;
            }
        }
        tracing::warn!("ask: {e}");
        s.r.finish(&mut out, false);
        s.r.note(&short_reason(&e, &self.t), &mut out);
        task.write(&out);
        Flow::Stop
    }

    /// A smaller window than the current one: the context is cut to fit it.
    fn fit_context(&mut self, next: &Target) {
        if context::budget_tokens(next.window) >= context::budget_tokens(self.t.window) {
            return;
        }
        let max = context::budget_chars(next.window);
        if let Some(m) = self.turn.msgs.first_mut() {
            for part in &mut m.parts {
                if let aish_llm::Part::Text(x) = part {
                    *x = trim_middle(x, max + 400);
                }
            }
        }
    }

    /// Execute the model's tool calls; the first command for the user pauses
    /// the turn and the rest are not executed.
    fn run_calls(&mut self, calls: &[ToolCall]) -> Calls {
        let (llm, task) = (self.llm, self.task);
        let env = Env {
            llm,
            tracker: self.tracker,
            cancel: &task.shared.cancel,
            overlay: self.turn.overlay,
            web: self.web.as_ref(),
        };
        let mut paused: Option<(String, String, Option<PathBuf>, Stage)> = None;
        for c in calls {
            if paused.is_some() {
                self.turn.msgs.push(Message::tool_result(
                    &c.id,
                    "not executed: one command at a time; the previous one waits for the user",
                ));
                continue;
            }
            if task.cancelled() {
                return stopped(task);
            }
            self.turn.steps += 1;
            if self.turn.steps > MAX_STEPS {
                note_only(task, &format!("step limit ({MAX_STEPS})"));
                return Calls::Stop;
            }
            let out = exec_tool(&env, c, task.cols as usize);
            if !matches!(out, ToolOut::Done { .. } | ToolOut::Handoff { .. }) {
                self.fix.show(task, WAIT); // before the user is asked
            }
            match out {
                ToolOut::Done { result, shown } => {
                    if task.cancelled() {
                        return stopped(task);
                    }
                    note_only(task, &shown);
                    self.turn.msgs.push(Message::tool_result(&c.id, result));
                }
                ToolOut::Handoff { line, bg } => {
                    paused = Some((c.id.clone(), line, bg, Stage::Prefilled));
                }
                ToolOut::Insert { line } => match confirm_with(task, &line, None, INSERT_HINTS, false, llm) {
                    Approval::Go => paused = Some((c.id.clone(), line, None, Stage::Prefilled)),
                    Approval::Cancelled => {
                        return stopped(task);
                    }
                    _ => self.turn.msgs.push(Message::tool_result(
                        &c.id,
                        "The user declined to insert this command. Do not retry it: continue without it, \
                         or propose something different.",
                    )),
                },
                ToolOut::Ask { question, choices } => {
                    ask_prompt(task, &question, &choices);
                    paused = Some((c.id.clone(), String::new(), None, Stage::Asked { choices }));
                }
                ToolOut::Run {
                    line,
                    bg,
                    cmd,
                    listed,
                } => match approve(llm, task, &cmd, listed, &self.turn.q, &cwd_of(self.tracker)) {
                    Approval::Cancelled => {
                        return stopped(task);
                    }
                    Approval::Declined => self.turn.msgs.push(Message::tool_result(
                        &c.id,
                        // measured on gpt-oss-20b: it then asks before inserting 10/12 (was 0/12)
                        "The user said no to running this command. Do not run it again. Ask them once, \
                         with ask, whether to put it in their input line to edit or run themselves; \
                         if yes, insert it; if no, continue without it.",
                    )),
                    Approval::Denied(why) => self.turn.msgs.push(Message::tool_result(
                        &c.id,
                        format!(
                            "The command was denied by the safety reviewer{}. It was not run. \
                             Do not retry it or work around it: tell the user what you wanted and why it was refused.",
                            if why.is_empty() { String::new() } else { format!(": {why}") }
                        ),
                    )),
                    Approval::Go => paused = Some((c.id.clone(), line, bg, Stage::Approved)),
                },
            }
        }
        match paused {
            Some((id, line, bg, stage)) => Calls::Paused(id, line, bg, stage),
            None => Calls::Done,
        }
    }
}

/// The last `OUT_CAP` bytes of `s`.
fn tail_cap(s: &str) -> String {
    let s = s.trim_end();
    if s.is_empty() {
        return "(no output)".into();
    }
    if s.len() <= OUT_CAP {
        return s.to_owned();
    }
    let mut cut = s.len() - OUT_CAP;
    while !s.is_char_boundary(cut) {
        cut += 1;
    }
    format!("[... earlier output omitted ...]\n{}", &s[cut..])
}

/// Dim lines for searches the provider ran by itself.
fn search_notes(r: &Renderer, searches: &[String], out: &mut Vec<u8>) {
    for q in searches {
        let line = if q.trim().is_empty() {
            "↗ search · provider".to_owned()
        } else {
            format!("↗ search: {} · provider", short(q, 80))
        };
        r.note(&line, out);
    }
}

/// The user cancelled: say so and end the turn.
fn stopped(task: &Task) -> Calls {
    note_only(task, STOP);
    Calls::Stop
}

pub(super) fn note_only(task: &Task, text: &str) {
    let r = Renderer::new(&task.theme, task.cols);
    let mut out = Vec::new();
    r.note(
        &fit_line(text, usize::from(task.cols).saturating_sub(2)),
        &mut out,
    );
    task.write(&out);
}

/// Start a turn for a question.
pub fn start_turn(history: Vec<Message>, user_msg: String, q: String) -> Turn {
    Turn {
        history,
        msgs: vec![Message::user(user_msg)],
        q,
        steps: 0,
        overlay: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_cut_at_the_cap_by_whole_turns() {
        let llm = Llm::new();
        for i in 0..5 {
            let mut turn = start_turn(Vec::new(), "ctx".into(), format!("q{i}"));
            turn.msgs.push(Message::assistant("a".repeat(100)));
            remember_turn(&llm, &turn, 112);
        }
        let c = llm.convo.locked();
        assert!(
            crate::llm::compact::convo_chars(&c) <= 450
                && c.len().is_multiple_of(2)
                && c[0].text().starts_with('q')
        );
    }
}
