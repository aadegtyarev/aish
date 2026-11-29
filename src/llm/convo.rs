//! The conversation memory as a list of messages: its size, the summary
//! marker, and the cuts that keep it within bounds.

use aish_llm::{Message, Part, Role};

use super::context::CHARS_PER_TOKEN;

/// Starts the summary message at the head of the memory.
pub const SUMMARY_MARK: &str = "[summary of the earlier conversation]";

fn msg_chars(m: &Message) -> usize {
    m.parts
        .iter()
        .map(|p| match p {
            Part::Text(t) => t.len(),
            Part::ToolCall(c) => c.arguments.len() + c.name.len(),
            Part::ToolResult { content, .. } => content.len(),
        })
        .sum()
}

pub fn convo_chars(c: &[Message]) -> usize {
    c.iter().map(msg_chars).sum()
}

/// Tokens in `chars` characters (a rough estimate).
pub fn tokens_of(chars: usize) -> usize {
    chars.div_ceil(CHARS_PER_TOKEN)
}

/// Estimated size of the memory in tokens.
pub fn est_tokens(c: &[Message]) -> usize {
    tokens_of(convo_chars(c))
}

pub fn is_summary(m: &Message) -> bool {
    m.role == Role::User && m.text().starts_with(SUMMARY_MARK)
}

/// Consecutive plain user messages become one (a summary followed by the
/// next question: some chat templates insist on alternating roles).
pub fn merge_user_runs(v: Vec<Message>) -> Vec<Message> {
    let plain =
        |m: &Message| m.role == Role::User && m.parts.iter().all(|p| matches!(p, Part::Text(_)));
    let mut out: Vec<Message> = Vec::with_capacity(v.len());
    for m in v {
        match out.last_mut() {
            Some(last) if plain(last) && plain(&m) => {
                let joined = format!("{}\n\n{}", last.text(), m.text());
                *last = Message::user(joined);
            }
            _ => out.push(m),
        }
    }
    out
}

/// Drop whole old turns until the memory is within `max_tokens` (the last
/// turn always stays). True if anything was dropped.
pub fn drop_oldest(c: &mut Vec<Message>, max_tokens: usize) -> bool {
    let mut dropped = false;
    while c.len() > 1 && est_tokens(c) > max_tokens {
        let next = c.iter().skip(1).position(|m| {
            m.role == Role::User && matches!(m.parts.first(), Some(Part::Text(_))) && !is_summary(m)
        });
        match next {
            Some(i) => {
                c.drain(..=i);
                dropped = true;
            }
            None => break,
        }
    }
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_and_merging() {
        let s = Message::user(format!("{SUMMARY_MARK}\n- goal"));
        assert!(is_summary(&s) && !is_summary(&Message::user("hi")));
        let m = merge_user_runs(vec![s, Message::user("q")]);
        assert_eq!(m.len(), 1);
        assert!(m[0].text().ends_with("\n\nq") && m[0].text().contains("goal"));
        let m = merge_user_runs(vec![
            Message::user("a"),
            Message::assistant("b"),
            Message::user("c"),
        ]);
        assert_eq!(m.len(), 3);
    }

    #[test]
    fn dropping_keeps_whole_turns_and_the_last_one() {
        let mut c = Vec::new();
        for i in 0..4 {
            c.push(Message::user(format!("q{i} {}", "x".repeat(400))));
            c.push(Message::assistant(format!("a{i} {}", "y".repeat(400))));
        }
        assert!(drop_oldest(&mut c, 250));
        assert!(c.len() == 2 && c[0].text().starts_with("q3"), "{}", c.len());
        assert!(!drop_oldest(&mut c, 1)); // never the last turn
    }
}
