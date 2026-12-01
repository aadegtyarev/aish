//! The language coach: a correction of the user's question, asked from the
//! `chat` model in parallel with the turn.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use aish_llm::{Message, Request};

use super::render::Renderer;
use super::reply_language;
use super::Llm;
use crate::config::Coach;
use crate::task::Task;

/// How long the end of a turn waits for a correction that is not ready.
pub const WAIT: Duration = Duration::from_secs(2);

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
    Better(String),
    Correct,
    /// Not checked, and why.
    Skipped(String),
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
        std::thread::spawn(move || {
            let req = Request {
                max_tokens: 120,
                temperature: Some(0.2),
                deadline: Some(Instant::now() + 8 * WAIT),
                ..Request::chat(
                    format!(
                        "Correct the spelling and grammar of the user's {lang} question. Reply with \
ONLY the corrected question, or exactly OK if it is already correct, or exactly SKIP if it is not in {lang}."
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

    /// Draw the verdict if it is ready; once. With a `wait` it must come within
    /// it, else the line says so.
    pub fn show(&mut self, task: &Task, wait: Duration) {
        let Some(rx) = &self.0 else { return };
        let v = match rx.recv_timeout(wait) {
            Ok(v) => v,
            Err(RecvTimeoutError::Timeout) if wait.is_zero() => return,
            Err(_) => Verdict::Skipped("slow model".into()),
        };
        self.0 = None;
        let (text, good) = match v {
            Verdict::Better(t) => (format!("Better: {t}"), false),
            Verdict::Correct => ("✓ Correct".into(), true),
            Verdict::Skipped(why) => (format!("Not checked: {why}"), false),
        };
        let mut out = Vec::new();
        Renderer::new(&task.theme, task.cols).coach(&text, good, &mut out);
        task.write(&out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_question_modulo_case_and_punctuation() {
        assert_eq!(
            norm("What does `chmod 755` do?"),
            norm("what does chmod 755 do?")
        );
        assert_ne!(norm("how to list file"), norm("how to list files"));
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
