//! A command handed to the line editor: the turn waits for its block.

use crate::blocks::{Block, BlockTracker};
use crate::llm::cmd::edit_distance;
use crate::llm::context::{self};
use crate::llm::Llm;
use crate::llm::Locked;
use crate::task::Task;
use aish_llm::Message;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::tools::cap;
use super::{drive, tail_cap, Turn};

pub(super) const PENDING_TTL: Duration = Duration::from_secs(30 * 60);

/// A question of the model claims the next line only this long.
pub(super) const ASK_TTL: Duration = Duration::from_secs(5 * 60);

/// A turn paused on a command the user has to run.
#[derive(Debug)]
pub struct Pending {
    pub(super) turn: Turn,
    pub(super) call_id: String,
    /// The text put into the input line.
    pub(super) proposed: String,
    pub(super) bg: Option<PathBuf>,
    pub(super) at: Instant,
    pub(super) stage: Stage,
}

/// The paused turn of a session, if any.
#[derive(Default)]
pub struct PendingCell(Mutex<Option<Pending>>);

impl PendingCell {
    pub(crate) fn locked(&self) -> MutexGuard<'_, Option<Pending>> {
        self.0.locked()
    }

    /// The proposed line was cleared or replaced: the turn ends.
    pub fn abandon(&self) {
        *self.locked() = None;
    }

    /// Does a question of the model wait for the user's answer?
    pub fn asking(&self) -> bool {
        self.locked()
            .as_ref()
            .is_some_and(|p| matches!(p.stage, Stage::Asked { .. }) && p.at.elapsed() <= ASK_TTL)
    }

    /// Is a paused turn waiting for its command to be run?
    pub fn waiting(&self) -> bool {
        self.locked().is_some()
    }

    /// Is a paused turn ready to continue?
    pub fn resumable(&self) -> bool {
        self.locked()
            .as_ref()
            .is_some_and(|p| matches!(p.stage, Stage::Done(_) | Stage::Typed { not_run: true }))
    }
}

/// Where the command of a paused turn is.
#[derive(Debug, PartialEq)]
pub(super) enum Stage {
    /// In the user's input line: they run it, maybe edited.
    Prefilled,
    /// Approved, waiting to be typed into bash (see `take_inject`).
    Approved,
    /// aish typed it itself: the result carries the duration. `not_run`: a
    /// prompt came back without the line starting; a block that follows (an
    /// Enter that raced the injection) is not its result.
    Typed { not_run: bool },
    /// A question for the user: their next line is the result.
    Asked { choices: Vec<String> },
    /// Tool result, once the block of the command finished.
    Done(String),
}

/// The approved command of a paused turn, to be typed into bash now (once).
pub fn take_inject(llm: &Llm) -> Option<String> {
    let mut g = llm.pending.locked();
    let p = g.as_mut()?;
    if p.at.elapsed() > PENDING_TTL {
        *g = None;
        return None;
    }
    if p.stage != Stage::Approved {
        return None;
    }
    p.stage = Stage::Typed { not_run: false };
    Some(p.proposed.clone())
}

/// The command could not be typed in: the model gets `why` as the result.
pub fn refuse_inject(llm: &Llm, why: &str) {
    if let Some(p) = llm
        .pending
        .locked()
        .as_mut()
        .filter(|p| p.stage == Stage::Approved)
    {
        p.stage = Stage::Done(why.to_owned());
    }
}

/// `ran` is the proposed command with a small edit: the same first two words
/// and at most 30% of the characters changed. Anything else is a different
/// command the agent must not continue with.
pub(crate) fn small_edit(proposed: &str, ran: &str) -> bool {
    let (p, r) = (proposed.trim(), ran.trim());
    if !p
        .split_whitespace()
        .take(2)
        .eq(r.split_whitespace().take(2))
    {
        return false;
    }
    let longest = p.chars().count().max(r.chars().count()).max(1);
    edit_distance(p, r) * 10 <= longest * 3
}

/// A block finished: is it the command a paused turn waits for?
pub fn on_block(llm: &Llm, tracker: &Mutex<BlockTracker>, block: &Block) {
    let mut g = llm.pending.locked();
    let Some(p) = g.as_mut() else { return };
    if !matches!(p.stage, Stage::Prefilled | Stage::Typed { .. }) {
        return;
    }
    if p.at.elapsed() > PENDING_TTL {
        *g = None;
        return;
    }
    match p.result_of(tracker, block) {
        Some(res) => p.stage = Stage::Done(res),
        // the user did something else: the agent stops silently
        None => *g = None,
    }
}

impl Pending {
    /// The tool result for `block`, `None` when it is not this command.
    fn result_of(&self, tracker: &Mutex<BlockTracker>, block: &Block) -> Option<String> {
        let ran = block.command.trim();
        let (typed, not_run) = match self.stage {
            Stage::Typed { not_run } => (true, not_run),
            _ => (false, false),
        };
        // a line aish typed must come back as typed (bash may join lines with `;`,
        // and reports no history entry for a repeat); only the user edits a line
        let same = if typed {
            (ran.is_empty() && !not_run) || squash(ran) == squash(&self.proposed)
        } else {
            ran == self.proposed.trim()
        };
        if !same && (typed || !small_edit(&self.proposed, ran)) {
            return None;
        }
        let code = context::exit_str(block.exit_code);
        let mut res = String::new();
        if !same {
            res.push_str(&format!(
                "The user edited the command before running it. What they actually ran: {ran}\n"
            ));
        }
        if let Some(log) = &self.bg {
            let id = block
                .output
                .trim_start()
                .strip_prefix('[')
                .and_then(|r| r.split(']').next())
                .and_then(|n| n.parse::<u32>().ok());
            res.push_str(&format!(
                "Started in the background (exit {code}); output goes to {}.",
                log.display()
            ));
            if let Some(id) = id {
                res.push_str(&format!(
                    " Job number: {id}: use job_output({id}) and jobs()."
                ));
                tracker.locked().jobs.link(id, log.clone());
            }
        } else if typed {
            let status = match block.exit_code {
                Some(130) => "130 (interrupted by the user with Ctrl-C)".to_owned(),
                _ => code,
            };
            res.push_str(&format!(
                "exit: {status}\nduration: {:.1}s\noutput (tail):\n{}",
                block.duration.as_secs_f32(),
                tail_cap(&block.output)
            ));
        } else {
            res.push_str(&format!("exit: {code}\noutput:\n{}", cap(&block.output)));
        }
        Some(res)
    }
}

/// Bash came back to a prompt without starting the line aish typed (a syntax
/// error, an unfinished quote that was cancelled): the model is told, and
/// whatever the user runs next is not taken for the result.
pub fn not_run(llm: &Llm) {
    if let Some(Pending {
        stage: Stage::Typed { not_run },
        ..
    }) = llm.pending.locked().as_mut()
    {
        *not_run = true;
    }
}

pub(super) const NOT_RUN: &str = "error: the command did not run: bash did not start it (a syntax error or incomplete input). Nothing was executed.";

/// `s` without blanks and `;`: the same command however bash joined its lines.
pub(super) fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && *c != ';')
        .collect()
}

/// The user's line answers the pending question: a number picks that choice,
/// an empty line skips. The turn is then resumable.
pub fn answer(llm: &Llm, line: &str) {
    let mut g = llm.pending.locked();
    let Some(p) = g.as_mut() else { return };
    let Stage::Asked { choices } = &p.stage else {
        return;
    };
    let line = line.trim();
    let picked = line
        .parse::<usize>()
        .ok()
        .and_then(|n| choices.get(n.checked_sub(1)?));
    p.stage = Stage::Done(if line.is_empty() {
        "the user did not answer".into()
    } else {
        picked.map_or(line, |c| c.as_str()).to_owned()
    });
}

/// Continue a paused turn (runs on the worker thread).
pub fn resume(llm: &Llm, tracker: &Arc<Mutex<BlockTracker>>, task: &Task) -> Option<String> {
    let p = llm.pending.locked().take()?;
    let t = llm.target("chat")?;
    let mut turn = p.turn;
    turn.msgs.push(Message::tool_result(
        p.call_id,
        match p.stage {
            Stage::Done(r) => r,
            _ => NOT_RUN.into(),
        },
    ));
    drive(llm, tracker, &t, turn, task)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::agent::start_turn;

    #[test]
    fn only_small_edits_continue_the_turn() {
        assert!(small_edit("echo built", "echo built"));
        assert!(small_edit("cargo build --release", "cargo build --releas"));
        // the review scenario: a different command with the same program
        assert!(!small_edit("sudo apt install x", "sudo cat /etc/shadow"));
        assert!(!small_edit("rm -rf build", "rm -rf /"));
        assert!(!small_edit("ls", "ls /root/secret-things-and-more"));
        assert!(!small_edit("git status", "echo hi"));
    }

    fn pending_llm(proposed: &str) -> std::sync::Arc<Llm> {
        let llm = Llm::new();
        *llm.pending.locked() = Some(Pending {
            turn: start_turn(Vec::new(), "q".into(), "q".into()),
            call_id: "c1".into(),
            proposed: proposed.into(),
            bg: None,
            at: Instant::now(),
            stage: Stage::Typed { not_run: false },
        });
        llm
    }

    fn block(cmd: &str) -> Block {
        Block {
            command: cmd.into(),
            output: "out".into(),
            exit_code: Some(0),
            cwd: String::new(),
            duration: std::time::Duration::ZERO,
        }
    }

    #[test]
    fn a_line_that_never_started_resumes_the_turn_with_an_error() {
        let llm = pending_llm("echo 'a");
        assert!(!llm.pending.resumable());
        not_run(&llm);
        assert!(llm.pending.resumable());
    }

    #[test]
    fn an_empty_enter_racing_the_injection_does_not_hide_the_result() {
        let llm = pending_llm("echo hi");
        not_run(&llm);
        on_block(&llm, &Mutex::default(), &block("echo hi"));
        let g = llm.pending.locked();
        assert!(matches!(&g.as_ref().unwrap().stage, Stage::Done(r) if r.contains("out")));
    }

    #[test]
    fn after_not_run_an_empty_history_entry_is_not_the_result() {
        let llm = pending_llm("echo hi");
        not_run(&llm);
        on_block(&llm, &Mutex::default(), &block(""));
        assert!(llm.pending.locked().is_none());
    }

    #[test]
    fn a_near_match_is_not_the_typed_command() {
        let llm = pending_llm("cargo build --release");
        on_block(&llm, &Mutex::default(), &block("cargo build --releas"));
        assert!(llm.pending.locked().is_none());
        let llm = pending_llm("echo a\necho b");
        on_block(&llm, &Mutex::default(), &block("echo a; echo b"));
        let g = llm.pending.locked();
        assert!(matches!(g.as_ref().unwrap().stage, Stage::Done(_)));
    }

    #[test]
    fn an_answer_picks_a_choice_or_skips() {
        let llm = pending_llm("");
        let ask = |line: &str| {
            *llm.pending.locked().as_mut().map(|p| &mut p.stage).unwrap() = Stage::Asked {
                choices: vec!["red".into(), "blue".into()],
            };
            assert!(llm.pending.asking());
            answer(&llm, line);
            match &llm.pending.locked().as_ref().unwrap().stage {
                Stage::Done(r) => r.clone(),
                _ => panic!("not answered"),
            }
        };
        assert_eq!(ask("2"), "blue");
        assert_eq!(ask("3"), "3");
        assert_eq!(ask("my own"), "my own");
        assert_eq!(ask("  "), "the user did not answer");
        assert!(!llm.pending.asking());
    }
}
