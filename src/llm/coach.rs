//! The language coach: a correction of the user's question, asked from the
//! `chat` model in parallel with the turn.

use std::any::Any;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aish_editor::{Ctx, Decoration, Handle, Plugin, RowStyle};
use aish_llm::{Message, Request};

use super::render::Renderer;
use super::reply_language;
use super::Llm;
use crate::config::{Coach, Config};
use crate::task::Task;

/// How long the end of a turn waits for a correction that is not ready.
pub const WAIT: Duration = Duration::from_secs(2);
/// The pause before the coach checks the line of the compose line.
const PAUSE: Duration = Duration::from_millis(800);
/// How long the compose line waits for a verdict.
const SLOW: Duration = Duration::from_secs(8);
/// How many tokens the coach may use for one correction.
const DEFAULT_TOKENS: u32 = 320;

/// How many tokens the coach may use for one correction: `coach_tokens:` or the default.
fn tokens(cfg: Option<&Config>) -> u32 {
    cfg.and_then(|c| c.coach_tokens).unwrap_or(DEFAULT_TOKENS)
}

/// Letters and digits, lowercase: what makes two questions "the same".
fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// What the coach says about one question.
#[derive(Debug, PartialEq)]
enum Verdict {
    /// A corrected version of the question.
    Better(String),
    /// Nothing to correct.
    Correct,
    /// Not checked, and why.
    Skipped(String),
}

impl Verdict {
    /// The text to show and whether it is good.
    fn text(&self) -> (String, bool) {
        match self {
            Verdict::Better(t) => (format!("Better: {t}"), false),
            Verdict::Correct => ("✓ Correct".into(), true),
            Verdict::Skipped(why) => (format!("Not checked: {why}"), false),
        }
    }
}

/// The pending verdict on one question.
pub struct Fix(Option<Receiver<Verdict>>);

/// A correction changes a few characters; anything further is the model answering,
/// translating or rewriting the question instead (small models follow it as an order).
fn close(fix: &str, q: &str) -> bool {
    let (a, b) = (norm(fix), norm(q));
    super::cmd::edit_distance(&a, &b) * 2 <= a.chars().count().max(b.chars().count())
}

/// What the model's reply to the question `q` means.
fn verdict(reply: &str, q: &str, lang: &str) -> Verdict {
    let r = reply.trim().lines().next().unwrap_or("").trim();
    match r.trim_end_matches('.') {
        "OK" => Verdict::Correct,
        "SKIP" => Verdict::Skipped(format!("not {lang}")),
        _ if norm(r).is_empty() => Verdict::Skipped("no answer".into()),
        _ if norm(r) == norm(q) => Verdict::Correct,
        _ if close(r, q) => Verdict::Better(r.to_owned()),
        _ => Verdict::Skipped("unclear answer".into()),
    }
}

impl Fix {
    /// Ask for the correction of `q` now (nothing for an empty question or
    /// `coach: off`; a non-ASCII question when the language is English is not
    /// sent: it would be translated).
    pub fn start(llm: &Llm, q: &str) -> Fix {
        if llm.coach() == Coach::Off || q.trim().is_empty() {
            return Fix(None);
        }
        let lang = reply_language(llm.config().as_deref());
        let (tx, rx) = mpsc::channel();
        let foreign = lang.eq_ignore_ascii_case("english")
            && q.chars().any(|c| c.is_alphabetic() && !c.is_ascii());
        let t = llm.targets_up("chat").into_iter().next();
        let (Some(t), false) = (t, foreign) else {
            let why = if foreign {
                format!("not {lang}")
            } else {
                "no model".into()
            };
            let _ = tx.send(Verdict::Skipped(why));
            return Fix(Some(rx));
        };
        let q = t.outbound(q.trim());
        let tokens = tokens(llm.config().as_deref());
        // A check of the wording does not need thoughts: a model that knows the language
        // answers at once. A cloud model without an effort may not know `none`.
        let no_reasoning = t.local || t.ep.effort.is_some();
        std::thread::spawn(move || {
            let req = Request {
                max_tokens: tokens,
                temperature: Some(0.2),
                deadline: Some(Instant::now() + 8 * WAIT),
                no_reasoning,
                ..Request::chat(
                    format!(
                        "Correct the spelling and grammar of the user's {lang} request, usually about \
computers: keep the commands, file names and technical terms as they are, and keep the topic as it \
is. Reply with ONLY the corrected request, or exactly OK if it is already correct, or exactly SKIP \
if it is not in {lang}."
                    ),
                    vec![Message::user(q.clone())],
                )
            };
            let _ = tx.send(
                match aish_llm::complete(&t.ep, &req, &AtomicBool::new(false)) {
                    Ok(r) => verdict(&r, &q, &lang),
                    Err(_) => Verdict::Skipped("no answer".into()),
                },
            );
        });
        Fix(Some(rx))
    }

    /// The verdict, if it is ready. With a `wait` it must come within it, else
    /// the verdict says that the model was slow.
    fn take(&mut self, wait: Duration) -> Option<Verdict> {
        let rx = self.0.as_ref()?;
        let v = match rx.recv_timeout(wait) {
            Ok(v) => v,
            Err(RecvTimeoutError::Timeout) if wait.is_zero() => return None,
            Err(_) => Verdict::Skipped("slow model".into()),
        };
        self.0 = None;
        Some(v)
    }

    /// Draw the verdict if it is ready; once. With a `wait` it must come within
    /// it, else the line says so.
    pub fn show(&mut self, task: &Task, wait: Duration) {
        let Some(v) = self.take(wait) else { return };
        let (text, good) = v.text();
        let mut out = Vec::new();
        Renderer::new(&task.theme, task.cols).coach(&text, good, &mut out);
        task.write(&out);
    }
}

/// The coach's check of the compose line: after a pause in typing the line is
/// checked and the verdict goes under the input.
pub struct CoachCheck {
    tx: mpsc::Sender<Job>,
    /// The verdict to show (about the current line).
    shown: Option<Verdict>,
    /// The line of the last check: a cursor move is not a new line.
    last: String,
}

/// A line to check.
struct Job {
    text: String,
    handle: Handle,
}

/// A verdict and the line it is about.
struct Checked {
    text: String,
    verdict: Verdict,
}

impl CoachCheck {
    /// The coach checks the line of the compose line (nothing to check when
    /// the coach is off).
    pub fn new(llm: Arc<Llm>) -> Self {
        let (tx, rx) = mpsc::channel();
        let l = llm.clone();
        std::thread::spawn(move || worker(&l, &rx));
        CoachCheck {
            tx,
            shown: None,
            last: String::new(),
        }
    }
}

/// Check the newest line after a pause; one check at a time.
fn worker(llm: &Llm, rx: &mpsc::Receiver<Job>) {
    while let Ok(mut job) = rx.recv() {
        // the pause: the newest line wins
        loop {
            match rx.recv_timeout(PAUSE) {
                Ok(j) => job = j,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        let mut fix = Fix::start(llm, &job.text);
        if let Some(v) = fix.take(SLOW) {
            job.handle.deliver_any(Box::new(Checked {
                text: job.text,
                verdict: v,
            }));
        }
    }
}

impl Plugin for CoachCheck {
    fn name(&self) -> &'static str {
        "coach-check"
    }
    fn priority(&self) -> i32 {
        -5
    }
    fn on_buffer_change(&mut self, ctx: &mut Ctx) {
        let text = ctx.text().trim().to_owned();
        if text == self.last {
            return; // the cursor moved, the line did not change
        }
        self.last = text.clone();
        self.shown = None; // the old verdict is about another line
        if text.is_empty() {
            return;
        }
        let _ = self.tx.send(Job {
            text,
            handle: ctx.handle(),
        });
    }
    fn on_delivery(&mut self, _ctx: &mut Ctx, payload: Box<dyn Any + Send>) {
        let Ok(c) = payload.downcast::<Checked>() else {
            return;
        };
        if c.text != self.last {
            return; // the line changed: the verdict is about another line
        }
        self.shown = Some(c.verdict);
    }
    fn decorate(&mut self, ctx: &mut Ctx, width: u16, out: &mut Decoration) {
        let Some(v) = &self.shown else { return };
        if matches!(v, Verdict::Skipped(_)) {
            return; // nothing to say
        }
        let (text, good) = v.text();
        let text = text.replace(['`', '*'], ""); // as in the chat
        let style = if !ctx.theme().enabled {
            RowStyle::Normal
        } else if good {
            RowStyle::Good
        } else {
            RowStyle::Dim
        };
        for (i, r) in wrap(&text, width).into_iter().enumerate() {
            let mark = if i == 0 { "✎ " } else { "  " };
            out.push_row(|row| row.push(style, &format!("{mark}{r}")));
        }
    }
}

/// The verdict in rows that fit the width (the editor cuts a row that is too long).
fn wrap(text: &str, width: u16) -> Vec<String> {
    let room = usize::from(width).saturating_sub(4).max(8);
    let mut out: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > room {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verdict_wraps_into_rows_that_fit() {
        let rows = wrap("How do I list all the files in this folder?", 20);
        assert_eq!(rows, ["How do I list", "all the files in", "this folder?"]);
        for r in &rows {
            assert!(r.chars().count() <= 16, "{r:?}");
        }
        assert_eq!(wrap("✓ Correct", 36), ["✓ Correct"]);
    }

    #[test]
    fn same_question_modulo_case_and_punctuation() {
        assert_eq!(
            norm("What does `chmod 755` do?"),
            norm("what does chmod 755 do?")
        );
        assert_ne!(norm("how to list file"), norm("how to list files"));
    }

    #[test]
    fn the_token_limit_comes_from_the_config() {
        assert_eq!(tokens(None), DEFAULT_TOKENS);
        let cfg: Config = serde_norway::from_str("coach_tokens: 640").unwrap();
        assert_eq!(tokens(Some(&cfg)), 640);
    }

    #[test]
    fn verdicts() {
        let v = |r| verdict(r, "how i list files", "English");
        assert_eq!(v("OK"), Verdict::Correct);
        assert_eq!(v(" OK.\n"), Verdict::Correct);
        assert_eq!(v("How I list files?"), Verdict::Correct);
        assert_eq!(
            v("How do I list files?"),
            Verdict::Better("How do I list files?".into())
        );
        assert_eq!(v("SKIP"), Verdict::Skipped("not English".into()));
        assert_eq!(v(""), Verdict::Skipped("no answer".into()));
        assert_eq!(
            v("Use ls -la to see everything."),
            Verdict::Skipped("unclear answer".into())
        );
    }

    #[test]
    fn an_answer_is_not_a_correction() {
        assert!(close("How do I list files?", "how i list files"));
        assert!(close(
            "which process uses the most memory?",
            "which process use most memory"
        ));
        assert!(!close("pong", "reply with the single word pong"));
        assert!(!close(
            "Use df -h to see free space.",
            "how much free disk space?"
        ));
    }
}
