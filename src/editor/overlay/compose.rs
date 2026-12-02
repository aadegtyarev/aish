//! The compose line (Alt-Q): a line with the model's suggestions at the bottom
//! of the screen, over the running program. Enter types the text into the
//! program (never followed by Enter), Esc drops it. The program's screen stays:
//! on the main screen it is scrolled up to make room, a full-screen program
//! redraws itself afterwards.

use std::time::{Duration, Instant};

use aish_editor::plugins::{HintText, RightHint};
use aish_editor::{PASTE_OFF, PASTE_ON};

use super::gate::{enter_bytes, nudge, restore_modes};
use super::*;
use crate::llm::coach::CoachCheck;
use crate::llm::suggest::ModelSuggest;
use crate::pty::wait_input;

/// Rows kept for the line when there is room below the program's cursor.
const ROWS: u16 = 5;
/// How long the terminal has to say where the cursor is.
const REPORT: Duration = Duration::from_millis(200);

struct Compose {
    s: Setup,
    ed: Editor,
    /// The program's cursor (row, column) when the line opened, if known.
    cursor: Option<(u16, u16)>,
    /// Row the line starts at, and rows scrolled to make room for it.
    origin: u16,
    scrolled: u16,
    /// The terminal was resized: the program has to redraw.
    resized: bool,
}

/// The first cursor report (`ESC [ row ; col R`) in `b`, and the other bytes.
fn take_report(b: &[u8]) -> Option<((u16, u16), Vec<u8>)> {
    let start = (0..b.len()).find(|&i| b[i..].starts_with(b"\x1b["))?;
    let end = start + b[start..].iter().position(|&c| c == b'R')?;
    let body = std::str::from_utf8(&b[start + 2..end]).ok()?;
    let (row, col) = body.split_once(';')?;
    let at = (row.parse().ok()?, col.parse().ok()?);
    Some((at, [&b[..start], &b[end + 1..]].concat()))
}

/// Ask the terminal where the cursor is; what was typed meanwhile comes back too.
fn cursor(out: &mut File, stdin: &File, wake: &Waker) -> (Option<(u16, u16)>, Vec<u8>) {
    let _ = out.write_all(b"\x1b[6n").and_then(|()| out.flush());
    let end = Instant::now() + REPORT;
    let (mut got, mut buf) = (Vec::new(), [0u8; 1024]);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        if let Some((at, rest)) = take_report(&got) {
            return (Some(at), rest);
        }
        let (inp, woke) = wait_input(stdin, wake, Some(left));
        if woke {
            wake.drain();
        }
        match inp.then(|| (&*stdin).read(&mut buf)) {
            Some(Ok(n)) if n > 0 => got.extend_from_slice(&buf[..n]),
            Some(_) => break,
            None => {}
        }
    }
    (None, got)
}

fn rows() -> u16 {
    crate::term::window_size().ws_row.max(2)
}

impl Compose {
    fn w(&mut self, b: &[u8]) {
        let _ = self.s.stdout.write_all(b);
        let _ = self.s.stdout.flush();
    }

    /// Make room at the bottom and draw the line there.
    fn place(&mut self) {
        let rows = rows();
        let room = self
            .cursor
            .is_some_and(|(r, _)| rows.saturating_sub(r) >= 2 * ROWS);
        self.origin = if room { rows + 1 - ROWS } else { rows };
        let mut o = format!("\x1b[{};1H", self.origin).into_bytes();
        if !room && !self.s.modes.alt {
            o.extend_from_slice(b"\n");
            self.scrolled = 1;
        }
        o.extend_from_slice(b"\x1b[0m\x1b[J");
        o.extend_from_slice(self.s.theme.paint(&self.s.theme.accent, "✎ ").as_bytes());
        self.w(&o);
        self.ed.reset_screen(2);
        self.draw();
    }

    fn draw(&mut self) {
        let _ = self.ed.draw(&mut self.s.stdout, cols());
        let _ = self.s.stdout.flush();
    }

    fn enter(&mut self, stdin: &File, wake: &Waker) -> Vec<u8> {
        let (at, typed) = cursor(&mut self.s.stdout, stdin, wake);
        self.cursor = at;
        self.s
            .gate
            .set_restore(restore_modes(self.s.modes, b"\r\n"));
        self.w(b"\x1b7");
        self.w(&enter_bytes(true));
        self.place();
        typed
    }

    fn feed(&mut self, b: &[u8]) -> Close {
        let mut ev = Vec::new();
        self.ed.input(b, &mut ev);
        for e in ev {
            if let Event::Submit(text) = e {
                return Some(compose_bytes(&text, self.s.modes.bracketed));
            }
        }
        self.draw();
        None
    }

    /// Keyboard input. `Some(bytes)` closes the line.
    fn on_bytes(&mut self, b: &[u8]) -> Close {
        if let Some((s, e)) = self.s.key.find(b) {
            if self.ed.text().is_empty() && s == 0 {
                return Some(b.to_vec()); // the key again: the program gets it
            }
            return self.on_bytes(&[&b[..s], &b[e..]].concat());
        }
        if is_esc(b) || (is_ctrl_c(b) && self.ed.text().is_empty()) {
            return Some(Vec::new());
        }
        if is_ctrl_c(b) {
            self.ed.clear();
            return self.feed(b"");
        }
        if matches!(b, b"\x1b\r" | b"\x1b\n" | b"\x1b[13;3u") {
            return self.feed(&[PASTE_ON, b"\n", PASTE_OFF].concat()); // Alt-Enter
        }
        self.feed(b)
    }

    fn on_wake(&mut self) {
        if self.s.gate.resized.swap(false, Ordering::Relaxed) {
            self.resized = true;
            self.cursor = None;
            self.place();
        } else if self.ed.poll() {
            self.draw();
        }
    }

    fn event_loop(&mut self, stdin: &File, wake: &Waker, first: &[u8]) -> Close {
        if !first.is_empty() {
            if let Some(c) = self.on_bytes(first) {
                return Some(c);
            }
        }
        let mut buf = [0u8; 4096];
        loop {
            if self.s.gate.closing.load(Ordering::SeqCst) {
                return Some(Vec::new()); // the shell is gone
            }
            let (inp, woke) = wait_input(stdin, wake, None);
            if woke {
                wake.drain();
                self.on_wake();
            }
            if inp {
                match (&*stdin).read(&mut buf) {
                    Ok(0) => return Some(Vec::new()),
                    Ok(n) => {
                        if let Some(c) = self.on_bytes(&buf[..n]) {
                            return Some(c);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => return Some(Vec::new()),
                }
            }
        }
    }

    /// Erase the line and give the terminal back, the cursor where the program
    /// left it: as many rows up as the screen was scrolled.
    fn leave(&mut self) {
        let _ = self.ed.erase(&mut self.s.stdout);
        self.w(b"\r\x1b[J"); // the mark in front of it
        let last = self.origin + self.ed.height().max(1) - 1;
        let up = self.scrolled + last.saturating_sub(rows());
        let back = match self.cursor {
            _ if self.resized => String::new(),
            Some((r, c)) => format!("\x1b[{};{c}H", r.saturating_sub(up).max(1)),
            None if up > 0 => format!("\x1b8\x1b[{up}A"),
            None => "\x1b8".to_owned(),
        };
        if self.s.gate.take_restore().is_some() {
            let b = restore_modes(self.s.modes, back.as_bytes());
            self.w(&b);
        }
        self.s.gate.close();
    }
}

fn editor(s: &Setup, wake: &Waker) -> Editor {
    let hint = HintText::new("Enter insert · Esc");
    let wake = wake.clone();
    let model = ModelSuggest::prose(s.llm.clone(), s.tracker.clone());
    Editor::builder()
        .theme(s.theme.clone())
        .waker(move || wake.wake())
        .with(RightHint::new(hint))
        .with(model)
        .with(CoachCheck::new(s.llm.clone()))
        .build()
}

/// Run the line until it closes (blocking, on the input thread; the gate is
/// open). Returns false if the program's input is gone.
pub fn run(s: Setup, req: &AskReq, stdin: &File, wake: &Waker, master: &mut File) -> bool {
    let mut c = Compose {
        ed: editor(&s, &s.tasks.wake),
        s,
        cursor: None,
        origin: 1,
        scrolled: 0,
        resized: false,
    };
    crate::term::IN_GUARD.with(|x| x.set(true));
    let r = catch_unwind(AssertUnwindSafe(|| {
        let typed = c.enter(stdin, wake);
        c.event_loop(stdin, wake, &[&req.after[..], &typed].concat())
    }));
    let send = r.unwrap_or_else(|_| {
        tracing::error!("compose line panicked; resuming passthrough");
        Some(Vec::new())
    });
    let _ = catch_unwind(AssertUnwindSafe(|| c.leave()));
    c.s.gate.close();
    crate::term::IN_GUARD.with(|x| x.set(false));
    if (c.s.modes.alt || c.resized) && !c.s.gate.closing.load(Ordering::SeqCst) {
        nudge(master); // before the text: a redraw may eat a key (nano)
        std::thread::sleep(Duration::from_millis(40));
    }
    match send {
        Some(b) if !b.is_empty() => master.write_all(&b).is_ok(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_reports() {
        assert_eq!(take_report(b"\x1b[12;5R"), Some(((12, 5), vec![])));
        assert_eq!(
            take_report(b"ab\x1b[1;80Rc"),
            Some(((1, 80), b"abc".to_vec()))
        );
        for none in [&b""[..], b"abc", b"\x1b[12", b"\x1b[A"] {
            assert_eq!(take_report(none), None);
        }
    }
}
