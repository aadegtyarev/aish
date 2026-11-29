//! Removes bash's own job report lines from the shell output.

/// Removes bash's own job report lines (`[1]+  Done  cmd`) from a stream of
/// output chunks; the controller uses it while it has asked the shell about a
/// job itself and prints its own line instead. Only lines of the exact shape
/// `[N][+- ] <Done|Exit N|Terminated|Killed|Stopped|Hangup|Interrupt|Quit|Aborted|
/// Segmentation fault>` are removed; a line start is held back until it is clear.
pub struct LineStripper {
    at_start: bool,
    skipping: bool,
    held: Vec<u8>,
}

impl Default for LineStripper {
    fn default() -> Self {
        LineStripper {
            at_start: true,
            skipping: false,
            held: Vec::new(),
        }
    }
}

#[derive(PartialEq)]
enum Verdict {
    Yes,
    No,
    Maybe,
}

const STATES: &[&str] = &[
    "Done",
    "Terminated",
    "Killed",
    "Stopped",
    "Hangup",
    "Interrupt",
    "Quit",
    "Aborted",
    "Segmentation fault",
];

fn judge(h: &[u8]) -> Verdict {
    let mut i = 1; // h[0] == '['
    while h.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    if i == 1 {
        return if h.len() == 1 {
            Verdict::Maybe
        } else {
            Verdict::No
        };
    }
    match h.get(i) {
        None => return Verdict::Maybe,
        Some(b']') => {}
        _ => return Verdict::No,
    }
    match h.get(i + 1) {
        None => return Verdict::Maybe,
        Some(b'+' | b'-' | b' ') => {}
        _ => return Verdict::No,
    }
    i += 2;
    let ws = h[i.min(h.len())..]
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    if ws == 0 {
        return if i >= h.len() {
            Verdict::Maybe
        } else {
            Verdict::No
        };
    }
    let rest = &h[i + ws..];
    if rest.is_empty() {
        return Verdict::Maybe;
    }
    let word_end = |w: &[u8]| rest.get(w.len()).is_none_or(|c| !c.is_ascii_alphanumeric());
    let mut maybe = false;
    for w in STATES {
        let w = w.as_bytes();
        if rest.starts_with(w) {
            if rest.len() == w.len() {
                maybe = true; // `Done` or `Done...`: the next byte decides
            } else if word_end(w) {
                return Verdict::Yes;
            }
        } else if w.starts_with(rest) {
            maybe = true;
        }
    }
    let exit = b"Exit ";
    if rest.starts_with(exit) {
        match rest.get(exit.len()) {
            None => maybe = true,
            Some(c) if c.is_ascii_digit() => return Verdict::Yes,
            _ => {}
        }
    } else if exit.starts_with(rest) {
        maybe = true;
    }
    if maybe {
        Verdict::Maybe
    } else {
        Verdict::No
    }
}

impl LineStripper {
    pub fn strip(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        for &b in data {
            if self.skipping {
                if b == b'\n' {
                    self.skipping = false;
                    self.at_start = true;
                }
                continue;
            }
            if !self.held.is_empty() || (self.at_start && b == b'[') {
                self.held.push(b);
                match judge(&self.held) {
                    Verdict::Yes => {
                        self.held.clear();
                        self.skipping = true;
                    }
                    Verdict::No => {
                        out.append(&mut self.held);
                        self.at_start = b == b'\n' || b == b'\r';
                    }
                    Verdict::Maybe if self.held.len() > 64 => {
                        out.append(&mut self.held);
                        self.at_start = false;
                    }
                    Verdict::Maybe => {}
                }
                continue;
            }
            self.at_start = matches!(b, b'\n' | b'\r');
            out.push(b);
        }
        out
    }

    /// The window closed: give back what was held while undecided.
    pub fn finish(&mut self) -> Vec<u8> {
        let held = std::mem::take(&mut self.held);
        *self = LineStripper::default();
        held
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bash_report_lines_are_removed() {
        let d = "\x1b[K\r[2]+  Exit 3               sh -c x\r\n\x1b[?2004hP> ".as_bytes();
        assert_eq!(
            LineStripper::default().strip(d),
            "\x1b[K\r\x1b[?2004hP> ".as_bytes()
        );
        // the line split over two chunks
        let mut s = LineStripper::default();
        assert_eq!(s.strip(b"\r[1]+  Done  sl"), b"\r");
        assert_eq!(s.strip(b"eep 1\r\nE> "), b"E> ");
        for line in [
            "[1]- Terminated   x",
            "[2]+ Exit 3  x",
            "[1]+ Segmentation fault (core dumped) y",
        ] {
            let mut s = LineStripper::default();
            assert_eq!(s.strip(format!("{line}\r\nok").as_bytes()), b"ok", "{line}");
        }
        // decided across byte-sized chunks
        let mut s = LineStripper::default();
        let mut got = Vec::new();
        for b in "[1]+  Done   sleep 1\r\nE> [1] x\r\n".bytes() {
            got.extend(s.strip(&[b]));
        }
        assert_eq!(got, b"E> [1] x\r\n");
        // not at a line start, or not a job line: kept
        for k in [
            "echo [1] x\r\n",
            "[a] x\r\n",
            "[1]x\r\n",
            "ok\r\n[ 1 ]\r\n",
            "[1] foo bar\r\n",
            "[2]+ Donkey\r\n",
            "[3]  Exitx\r\n",
            "[1] 12345\r\n",
        ] {
            assert_eq!(
                LineStripper::default().strip(k.as_bytes()),
                k.as_bytes(),
                "{k}"
            );
        }
    }
}
