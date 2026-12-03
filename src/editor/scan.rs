//! Light scanner over the terminal-bound output: the column the cursor is in
//! and the OSC 133 marks that drive prompt mode.

use unicode_width::UnicodeWidthChar;
use vte::{Params, Parser, Perform};

use crate::osc::{tagged, OscGuard};

/// Mouse reporting modes the overlay turns off (and puts back).
pub const MOUSE_MODES: [u16; 5] = [1000, 1002, 1003, 1006, 1015];

/// OSC 133 marks seen in one chunk of output.
#[derive(Default)]
pub struct Marks {
    /// A: a prompt is being (re)drawn.
    pub a: bool,
    /// B: the prompt is printed.
    pub b: bool,
    /// C or D: a command started or finished.
    pub cd: bool,
}

impl Marks {
    pub fn any(&self) -> bool {
        self.a || self.b || self.cd
    }
}

pub struct Scan {
    parser: Parser,
    guard: OscGuard,
    width: u16,
    marks: Marks,
    col: u16,
    /// Rows the cursor went down since the last prompt mark (a prompt wider
    /// than the terminal, or one with newlines, spans several rows).
    pub rows: u16,
    /// How many of those rows the terminal wrapped by itself (no line feed):
    /// they belong to one terminal line, which a resize reflows together.
    pub soft_rows: u16,
    /// Column and soft rows when 133;B arrived (the end of the prompt), and
    /// whether the cursor was moved after it (readline puts it back with
    /// backspaces after repainting on SIGWINCH, leaving it inside the prompt).
    b_col: u16,
    b_soft: u16,
    pub moved_after_b: bool,
    /// A line feed just arrived; a CR right after it is readline's own wrap
    /// break (the row count goes on), anything else is a newline of the prompt
    /// string (readline repaints only the text after it).
    lf_rows: Option<u16>,
    /// A space right after 133;B: readline's trick for a prompt that fills the
    /// row (`" \r"` moves the cursor to the next row). A CR next cancels it.
    space_after_b: bool,
    /// Our session nonce; OSC 133 marks without it (foreign shells) are ignored.
    nonce: String,
    /// Prompt printed (133;B) and no command started since.
    pub b_seen: bool,
    /// The last started command finished (133;D seen, no 133;C since): bash owns
    /// the terminal, and its own lines about background jobs may come now — even
    /// before the prompt marks of the redrawn prompt.
    pub done: bool,
    /// Something printable was written after the last B: bash's line is not
    /// empty (type-ahead echoed by readline) or it is still drawing.
    pub printed_after_b: bool,
    /// The running program enabled bracketed paste (`CSI ? 2004 h`).
    pub bracketed: bool,
    /// The program is in the alternate screen (`CSI ? 1049 / 1047 / 47 h`).
    pub alt: bool,
    /// Bit i: `MOUSE_MODES[i]` is on.
    pub mouse: u8,
    /// The program hid the cursor (`CSI ? 25 l`).
    pub cursor_hidden: bool,
}

impl Default for Scan {
    fn default() -> Self {
        Scan::new(String::new())
    }
}

impl Scan {
    pub fn new(nonce: String) -> Self {
        Scan {
            parser: Parser::new(),
            guard: OscGuard::default(),
            width: 80,
            marks: Marks::default(),
            nonce,
            col: 0,
            rows: 0,
            soft_rows: 0,
            b_col: 0,
            b_soft: 0,
            moved_after_b: false,
            lf_rows: None,
            space_after_b: false,
            b_seen: false,
            done: false,
            printed_after_b: false,
            bracketed: false,
            alt: false,
            mouse: 0,
            cursor_hidden: false,
        }
    }

    /// Scan terminal-bound output; returns the marks it carried.
    pub fn feed(&mut self, data: &[u8], width: u16) -> Marks {
        self.width = width.max(1);
        // vte buffers unterminated OSCs without bound; cut them off with CAN.
        let mut parser = std::mem::take(&mut self.parser);
        let mut rest = data;
        while let Some(i) = self.guard.advance(rest) {
            parser.advance(self, &rest[..=i]);
            parser.advance(self, &[0x18]);
            rest = &rest[i + 1..];
        }
        parser.advance(self, rest);
        self.parser = parser;
        std::mem::take(&mut self.marks)
    }

    /// We rewrote the prompt area ourselves (cursor to column 0 of its first
    /// row): forget the prompt's rows and its end.
    pub fn reset_prompt(&mut self) {
        self.col = 0;
        self.rows = 0;
        self.b_seen = false;
    }

    /// Resolve what the previous output left pending (a space right after
    /// 133;B, an LF; see the fields) now that the next one arrives.
    /// `cr`: it is a carriage return.
    fn settle(&mut self, cr: bool) {
        if std::mem::take(&mut self.space_after_b) && !cr {
            self.printed_after_b = true; // it was real typed-ahead text
        }
        if let Some(r) = self.lf_rows.take() {
            if cr {
                self.rows = r;
            }
        }
    }

    fn adv(&mut self, w: u16) {
        if w == 0 {
            return;
        }
        if self.b_seen {
            self.printed_after_b = true;
        }
        if self.col + w > self.width {
            self.rows = self.rows.saturating_add(1);
            self.soft_rows = self.soft_rows.saturating_add(1);
            self.col = w;
        } else {
            self.col += w;
        }
    }

    /// Where the input starts: column and soft-wrapped rows above it. The end
    /// of the prompt, not the cursor, when something moved the cursor back.
    pub fn input_start(&self, width: u16) -> (u16, u16) {
        if self.b_seen && self.moved_after_b {
            (
                if self.b_col >= width { 0 } else { self.b_col },
                self.b_soft,
            )
        } else {
            (self.column(width), self.soft_rows)
        }
    }

    /// Column on the current row after the last output (pending wrap = 0).
    pub fn column(&self, width: u16) -> u16 {
        if self.col >= width {
            0
        } else {
            self.col
        }
    }
}

impl Perform for Scan {
    fn print(&mut self, c: char) {
        self.settle(false);
        if c == ' ' && self.b_seen && !self.printed_after_b {
            self.space_after_b = true;
            self.adv(1);
            self.printed_after_b = false;
        } else {
            self.adv(c.width().unwrap_or(0) as u16);
        }
    }

    fn execute(&mut self, byte: u8) {
        self.settle(byte == b'\r');
        match byte {
            b'\r' => self.col = 0,
            b'\n' | 0x0b | 0x0c => {
                self.lf_rows = Some(self.rows.saturating_add(1));
                self.rows = 0;
                self.soft_rows = 0;
            }
            0x08 => {
                self.moved_after_b |= self.b_seen;
                self.col = self.col.saturating_sub(1);
            }
            b'\t' => self.col = ((self.col / 8 + 1) * 8).min(self.width - 1),
            _ => {}
        }
    }

    /// `CSI ? Pm h|l`: remember the modes the overlay needs to know about.
    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], _: bool, action: char) {
        self.settle(false);
        if intermediates != b"?" || !matches!(action, 'h' | 'l') {
            return;
        }
        let on = action == 'h';
        for &m in params.iter().flatten() {
            match m {
                2004 => self.bracketed = on,
                1049 | 1047 | 47 => self.alt = on,
                25 => self.cursor_hidden = !on,
                _ => {
                    if let Some(i) = MOUSE_MODES.iter().position(|&x| x == m) {
                        if on {
                            self.mouse |= 1 << i;
                        } else {
                            self.mouse &= !(1 << i);
                        }
                    }
                }
            }
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell: bool) {
        self.settle(false);
        let [b"133", mark, rest @ ..] = params else {
            return;
        };
        if !tagged(rest.iter().copied(), &self.nonce) {
            return;
        }
        match *mark {
            b"A" => {
                self.rows = 0;
                self.soft_rows = 0;
                self.b_seen = false;
                self.marks.a = true;
            }
            b"B" => {
                self.b_col = self.col;
                self.b_soft = self.soft_rows;
                self.moved_after_b = false;
                self.b_seen = true;
                self.marks.b = true;
                self.printed_after_b = false;
            }
            b"C" | b"D" => {
                self.b_seen = false;
                self.marks.cd = true;
                self.alt = false; // a new command starts on the main screen
                self.done = *mark == b"D";
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_and_marks() {
        let mut s = Scan::default();
        let m = s.feed(b"\x1b]133;A\x07\x1b[1;32muser\x1b[0m> \x1b]133;B\x1b\\", 80);
        assert_eq!(s.col, 6);
        assert!(s.b_seen && m.a && m.b && !m.cd);
        s.feed("日本\r\nxy".as_bytes(), 80);
        assert_eq!(s.col, 2);
        let m = s.feed(b"\x1b]133;C\x07", 80);
        assert!(!s.b_seen && m.cd);
    }

    #[test]
    fn readline_wrap_trick_after_b_is_not_typed_text() {
        let mut s = Scan::default();
        s.feed(b"\x1b]133;A\x07abc \x1b]133;B\x07 \r", 4);
        assert!(!s.printed_after_b);
        assert_eq!((s.rows, s.col), (1, 0));
        s.feed(b"x", 4); // a real key echoed
        assert!(s.printed_after_b);
    }

    #[test]
    fn prompt_rows_count_newlines_and_wraps() {
        let mut s = Scan::default();
        s.feed(b"\x1b]133;A\x07", 10);
        s.feed(b"0123456789ab", 10);
        assert_eq!((s.rows, s.col), (1, 2));
        s.feed(b"\r\n\rxy", 10); // readline's wrap break: LF then CR
        assert_eq!((s.rows, s.col), (2, 2));
        s.feed(b"\r\n$ ", 10); // a newline in PS1: only the last line counts
        assert_eq!((s.rows, s.col), (0, 2));
        s.feed(b"\x1b]133;A\x07", 10);
        assert_eq!(s.rows, 0);
    }

    #[test]
    fn split_utf8_and_osc() {
        let mut s = Scan::default();
        for chunk in [&b"\xe6"[..], b"\x97", b"\xa5\x1b]13", b"3;B\x07"] {
            s.feed(chunk, 80);
        }
        assert_eq!(s.col, 2);
        assert!(s.b_seen);
    }

    #[test]
    fn foreign_marks_are_ignored() {
        let mut s = Scan::new("abc".into());
        let m = s.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07", 80); // untagged: ssh/docker/nested shell
        assert!(!s.b_seen && !m.any());
        s.feed(b"\x1b]133;B;aish=zzz\x07", 80);
        assert!(!s.b_seen);
        let m = s.feed(b"\x1b]133;A;aish=abc\x07$ \x1b]133;B;aish=abc\x07", 80);
        assert!(s.b_seen && m.a);
        let m = s.feed(b"\x1b]133;D;130;aish=abc\x07", 80);
        assert!(!s.b_seen && m.cd);
    }

    #[test]
    fn done_flips_on_the_command_marks() {
        let mut s = Scan::default();
        assert!(!s.done, "no command yet");
        s.feed(b"\x1b]133;D;0;aish=abc\x07", 80);
        assert!(s.done);
        s.feed(b"\x1b]133;C;aish=abc\x07", 80);
        assert!(!s.done, "a command is running");
        s.feed(b"\x1b]133;D;0;aish=abc\x07", 80);
        assert!(s.done);
    }

    #[test]
    fn echo_after_prompt_marks_line_not_empty() {
        let mut s = Scan::default();
        s.feed(b"\x1b]133;B\x07\x1b[K\x1b[?2004h", 80);
        assert!(!s.printed_after_b && s.bracketed);
        s.feed(b"ls", 80); // readline echoing type-ahead
        assert!(s.printed_after_b);
        s.feed(b"\x1b]133;B\x07", 80);
        assert!(!s.printed_after_b);
        s.feed(b"\x1b[?2004l", 80);
        assert!(!s.bracketed);
    }

    #[test]
    fn alt_screen_and_bracketed_paste_tracking() {
        let mut s = Scan::default();
        s.feed(b"\x1b[?1049h", 80);
        assert!(s.alt && !s.bracketed);
        s.feed(b"\x1b[?2004h", 80);
        assert!(s.alt && s.bracketed);
        s.feed(b"\x1b[?1049l\x1b[?2004l", 80);
        assert!(!s.alt && !s.bracketed);
        // old forms, combined parameters, other modes ignored
        for (on, off) in [("1047", "1047"), ("47", "47")] {
            s.feed(format!("\x1b[?{on}h").as_bytes(), 80);
            assert!(s.alt, "{on}");
            s.feed(format!("\x1b[?{off}l").as_bytes(), 80);
            assert!(!s.alt, "{off}");
        }
        s.feed(b"\x1b[?1h\x1b[4h", 80);
        assert!(!s.alt && !s.bracketed && s.mouse == 0 && !s.cursor_hidden);
        s.feed(b"\x1b[?25l\x1b[?1000;1006h", 80);
        assert!(s.cursor_hidden && s.mouse == 0b01001);
        s.feed(b"\x1b[?25h\x1b[?1000l", 80);
        assert!(!s.cursor_hidden && s.mouse == 0b01000);
        s.feed(b"\x1b[?1006l", 80);
        assert_eq!(s.mouse, 0);
        s.feed(b"\x1b[?1049;2004h", 80);
        assert!(s.alt && s.bracketed);
        // split across reads
        s.feed(b"\x1b[?10", 80);
        s.feed(b"49l", 80);
        assert!(!s.alt);
        // a new command starts on the main screen again
        s.feed(b"\x1b[?1049h\x1b]133;D\x07", 80);
        assert!(!s.alt);
    }

    #[test]
    fn wraps() {
        let mut s = Scan::default();
        s.feed(&[b'a'; 25], 10);
        assert_eq!(s.col, 5);
        s.feed(&[b'a'; 5], 10);
        assert_eq!(s.column(10), 0);
    }
}
