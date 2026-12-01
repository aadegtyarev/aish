//! Asking the user to approve a command or answer a question.

use crate::config::RunMode;
use crate::llm::render::{fit_line, Renderer};
use crate::llm::Llm;
use crate::task::{Key, Task};

use super::note_only;

pub(super) enum Approval {
    Go,
    Declined,
    Denied(String),
    Cancelled,
}

pub(super) fn judge_note(task: &Task, verdict: &str, reason: &str) {
    let t = if reason.is_empty() {
        format!("⚖ {verdict}")
    } else {
        format!("⚖ {verdict} · {reason}")
    };
    note_only(task, &t);
}

/// Decide about a command the model wants to run. `ask`: the user decides.
/// `judge`: a model reviews it first (ALLOW runs it unless it is on the hard
/// list, DENY refuses it, the rest asks the user with the reason in view).
pub(super) fn approve(
    llm: &Llm,
    task: &Task,
    cmd: &str,
    listed: bool,
    question: &str,
    cwd: &str,
) -> Approval {
    let mode = llm.run_mode();
    // `s` switches to judge for the session; in judge mode there is nothing to grant
    let grant = mode == RunMode::Ask;
    let mut reason: Option<String> = None;
    if mode == RunMode::Judge {
        let w = crate::llm::wait::Waiter::start_judging(task);
        let v = crate::llm::judge::judge(llm, task, cmd, cwd, question);
        drop(w);
        if task.cancelled() {
            return Approval::Cancelled;
        }
        match v {
            crate::llm::judge::Verdict::Allow(r) if !listed => {
                judge_note(task, "allowed", &r);
                return Approval::Go;
            }
            // the hard list: the user still decides
            crate::llm::judge::Verdict::Allow(r) | crate::llm::judge::Verdict::Ask(r) => {
                reason = Some(r).filter(|r| !r.is_empty());
            }
            crate::llm::judge::Verdict::Deny(r) => {
                judge_note(task, "denied", &r);
                return Approval::Denied(r);
            }
        }
    }
    let hints = if grant { RUN_HINTS_GRANT } else { RUN_HINTS };
    confirm_with(task, cmd, reason.as_deref(), hints, grant, llm)
}

pub(super) const RUN_HINTS_GRANT: &[&str] = &[
    "Enter run · s session · Esc no · ^C stop",
    "Enter run · s session · Esc no",
    "Enter run · s · Esc",
    "Enter · s · Esc",
    "⏎ s Esc",
];

pub(super) const RUN_HINTS: &[&str] = &[
    "Enter run · Esc no · ^C stop",
    "Enter run · Esc no",
    "Enter · Esc",
    "⏎ Esc",
];

pub(super) const INSERT_HINTS: &[&str] = &[
    "Enter insert · Esc no · ^C stop",
    "Enter insert · Esc no",
    "Enter · Esc",
    "⏎ Esc",
];

/// Show `cmd` with a hint row and wait for the user's key. `grant`: `s`
/// switches the run mode to judge for the session.
pub(super) fn confirm_with(
    task: &Task,
    cmd: &str,
    reason: Option<&str>,
    hints: &[&str],
    grant: bool,
    llm: &Llm,
) -> Approval {
    let r = Renderer::new(&task.theme, task.cols);
    let mut out = Vec::new();
    r.run_prompt(cmd, reason, hints, &mut out);
    task.write(&out);
    let end = |note: Option<&str>| {
        let mut out = Vec::new();
        r.run_prompt_done(note, &mut out);
        task.write(&out);
    };
    let hint_keys = if grant {
        "press Enter, s or Esc"
    } else {
        "press Enter or Esc"
    };
    loop {
        match task.wait_key() {
            Key::Cancelled => return Approval::Cancelled,
            Key::Other => {
                let mut out = Vec::new();
                r.run_prompt_hint(hint_keys, &mut out);
                task.write(&out);
            }
            Key::Press(b'\r') => {
                end(None);
                return Approval::Go;
            }
            Key::Press(0x1b) => {
                end(Some("declined"));
                return Approval::Declined;
            }
            Key::Press(b's') if grant => {
                llm.set_run_mode(RunMode::Judge);
                end(None);
                return Approval::Go;
            }
            Key::Press(_) => {}
        }
    }
}

/// A question of the model and its numbered choices; the answer is typed
/// into the input line afterwards, after a pre-filled `? `.
pub(super) fn ask_prompt(task: &Task, question: &str, choices: &[String]) {
    let mut r = Renderer::new(&task.theme, task.cols);
    let mut out = Vec::new();
    r.push(&format!("{question}\n"), &mut out);
    r.finish(&mut out, false);
    let room = usize::from(task.cols).saturating_sub(2);
    for (i, c) in choices.iter().enumerate() {
        r.note(&fit_line(&format!("{} {c}", i + 1), room), &mut out);
    }
    r.note(&fit_line("answer · Esc skip", room), &mut out);
    task.write(&out);
}
