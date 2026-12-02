//! Removes bash's own job report lines from the shell output.

/// Removes bash's own job report lines (`[1]+  Done  cmd`) from a stream of
/// output chunks; the controller uses it while it has asked the shell about a
/// job itself and prints its own line instead. Bash localises the status, so a
/// line is recognised by its shape: `[N]`, `+`, `-` or a space, spaces, a status
/// of any text, spaces, and the command of the known job N. A line start is held
/// back until it is clear.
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

/// How much of a line start is held while it may still turn out to be a job line.
const HOLD: usize = 512;

/// `jobs`: the known jobs, `(id, command)`.
fn judge(h: &[u8], jobs: &[(u32, String)]) -> Verdict {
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
    let id: Option<u32> = std::str::from_utf8(&h[1..i])
        .ok()
        .and_then(|n| n.parse().ok());
    let rest = &h[(i + 2).min(h.len())..];
    if rest.contains(&b'\n') || rest.first().is_some_and(|b| !matches!(b, b' ' | b'\t')) {
        return Verdict::No;
    }
    let mut known = false;
    for (_, c) in jobs.iter().filter(|j| Some(j.0) == id) {
        known = true;
        // status (any text), spaces, the command
        let c = c.as_bytes();
        if let Some(p) = rest.windows(c.len()).position(|w| w == c) {
            if p > 0 && rest[p - 1] == b' ' && rest[..p].iter().any(|b| !b.is_ascii_whitespace()) {
                return Verdict::Yes;
            }
        }
    }
    if known {
        Verdict::Maybe
    } else {
        Verdict::No
    }
}

/// The length of the escape sequence at the start of `b` (at least one byte).
///
/// An escape sequence does not move the cursor: the line it sits on is still the
/// line bash may print its report on.
fn esc_len(b: &[u8]) -> usize {
    match b.get(1) {
        // CSI: parameters and a final byte
        Some(b'[') => b[2..]
            .iter()
            .position(|c| (0x40..=0x7e).contains(c))
            .map_or(1, |p| p + 3),
        // OSC: up to BEL or ST
        Some(b']') => b[2..]
            .iter()
            .position(|c| *c == 0x07 || *c == 0x1b)
            .map_or(1, |p| p + 3),
        Some(_) => 2,
        None => 1,
    }
}

impl LineStripper {
    pub fn strip(&mut self, data: &[u8], jobs: &[(u32, String)]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        let mut i = 0;
        while i < data.len() {
            let b = data[i];
            if self.skipping {
                if b == b'\n' {
                    self.skipping = false;
                    self.at_start = true;
                }
                i += 1;
                continue;
            }
            if b == 0x1b && self.held.is_empty() {
                // the escape sequence goes out as it is, but the line start stays
                let n = esc_len(&data[i..]);
                out.extend_from_slice(&data[i..i + n]);
                i += n;
                continue;
            }
            if !self.held.is_empty() || (self.at_start && b == b'[') {
                self.held.push(b);
                match judge(&self.held, jobs) {
                    Verdict::Yes => {
                        self.held.clear();
                        self.skipping = true;
                    }
                    Verdict::No => {
                        out.append(&mut self.held);
                        self.at_start = b == b'\n' || b == b'\r';
                    }
                    Verdict::Maybe if self.held.len() > HOLD => {
                        out.append(&mut self.held);
                        self.at_start = false;
                    }
                    Verdict::Maybe => {}
                }
                i += 1;
                continue;
            }
            self.at_start = matches!(b, b'\n' | b'\r');
            out.push(b);
            i += 1;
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

    fn jobs() -> Vec<(u32, String)> {
        vec![(1, "sleep 3".into()), (2, "sh -c x".into())]
    }

    fn strip(d: &str) -> Vec<u8> {
        LineStripper::default().strip(d.as_bytes(), &jobs())
    }

    #[test]
    fn bash_report_lines_are_removed_in_any_language() {
        assert_eq!(
            strip("\x1b[K\r[2]+  Exit 3               sh -c x\r\n\x1b[?2004hP> "),
            "\x1b[K\r\x1b[?2004hP> ".as_bytes()
        );
        for line in [
            "[1]+  Done                    sleep 3",
            "[1]+  Завершён           sleep 3",
            "[1]-  Fertig                  sleep 3",
            "[1]   Завершён (сбой)  sleep 3 (wd: ~)",
            "[2]+ Segmentation fault (core dumped) sh -c x",
        ] {
            assert_eq!(strip(&format!("{line}\r\nok")), b"ok", "{line}");
        }
        // the line split over chunks, down to single bytes
        let mut s = LineStripper::default();
        let mut got = Vec::new();
        for b in "[1]+  Завершён   sleep 3\r\nE> [1] x\r\n".bytes() {
            got.extend(s.strip(&[b], &jobs()));
        }
        assert_eq!(got, b"E> [1] x\r\n");
    }

    #[test]
    fn a_report_behind_an_escape_sequence_is_removed() {
        // bash prints the cwd and then its report, both in one go
        assert_eq!(
            strip("\x1b]7;file://host/src\x07[1]+  Terminated   sleep 3\r\nok"),
            "\x1b]7;file://host/src\x07ok".as_bytes()
        );
    }

    #[test]
    fn lines_not_matching_a_known_job_are_kept() {
        for k in [
            "[3]+  Done        sleep 3\r\n",   // unknown job id
            "[1]+  Done        other cmd\r\n", // not the job's command
            "[1]+  sleep 3\r\n",               // no status
            "echo [1] x\r\n",
            "[a] x\r\n",
            "[1]x\r\n",
            "ok\r\n[ 1 ]\r\n",
            "[1] 12345\r\n",
        ] {
            assert_eq!(strip(k), k.as_bytes(), "{k}");
        }
    }
}
