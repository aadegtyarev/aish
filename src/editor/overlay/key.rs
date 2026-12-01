//! The ask key: finding it in the keyboard stream.

use aish_editor::{PASTE_OFF, PASTE_ON};

use crate::config::{Keys, Setting};
use crate::llm::render::unsafe_cmd;

/// The letters a-z on a Russian keyboard: Alt sends the character typed.
const RUSSIAN: &str = "фисвуапршолдьтщзйкыегмцчня";

/// A key that aish takes from a running program: Ctrl or Alt plus a letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AskKey {
    letter: u8,
    alt: bool,
}

impl AskKey {
    pub const ASK: AskKey = AskKey {
        letter: b'q',
        alt: false,
    };
    pub const COMPOSE: AskKey = AskKey {
        letter: b'q',
        alt: true,
    };

    /// `ctrl-<letter>` or `alt-<letter>` (case-insensitive, `ctrl+x` too) or `off`.
    pub fn parse(s: &str) -> Result<Option<AskKey>, String> {
        let t = s.trim().to_ascii_lowercase().replace('+', "-");
        if t == "off" {
            return Ok(None);
        }
        let (alt, l) = match t.split_once('-') {
            Some(("ctrl", l)) => (false, l),
            Some(("alt", l)) => (true, l),
            _ => (false, ""),
        };
        let &[letter @ b'a'..=b'z'] = l.as_bytes() else {
            return Err(format!(
                "keys: '{s}' is not ctrl-<letter>, alt-<letter> or off"
            ));
        };
        // Tab, Enter, Backspace, Ctrl-C and Ctrl-J cannot be given away
        if !alt && matches!(letter, b'c' | b'h' | b'i' | b'j' | b'm') {
            return Err(format!("keys: {t} is taken by the terminal"));
        }
        Ok(Some(AskKey { letter, alt }))
    }

    /// The configured key; a bad value is logged and the default is used.
    pub fn from_config(s: &Setting<String>, default: AskKey) -> Option<AskKey> {
        match s {
            Setting::Unset => Some(default),
            Setting::Off => None,
            Setting::Value(v) => AskKey::parse(v).unwrap_or_else(|e| {
                tracing::warn!("{e}");
                Some(default)
            }),
        }
    }

    /// The editor key bound to the same press.
    pub fn editor_key(self) -> aish_editor::Key {
        if self.alt {
            aish_editor::Key::Alt(self.letter as char)
        } else {
            aish_editor::Key::Ctrl(self.letter)
        }
    }

    /// The control byte (0x11 for ctrl-q); an Alt key has none.
    fn byte(self) -> Option<u8> {
        (!self.alt).then_some(self.letter - b'a' + 1)
    }

    /// The first press in `buf`: the raw form or the kitty/CSI-u one
    /// (`ESC [ 113 ; 5 u`). Returns its byte range. Stateless: sequences
    /// split across reads are the [`Detector`]'s job.
    pub fn find(self, buf: &[u8]) -> Option<(usize, usize)> {
        (0..buf.len()).find_map(|i| match self.press(&buf[i..]) {
            M::Full(n) => Some((i, i + n)),
            _ => None,
        })
    }

    /// A press at the start of `d` (not empty).
    fn press(self, d: &[u8]) -> M {
        if Some(d[0]) == self.byte() {
            return M::Full(1);
        }
        if d[0] != 0x1b {
            return M::No;
        }
        if self.alt && d.len() > 1 {
            let mut c = [0; 4];
            let russian = RUSSIAN.chars().nth(usize::from(self.letter - b'a'));
            let russian = russian.map_or("", |r| r.encode_utf8(&mut c));
            if d[1] == self.letter {
                return M::Full(2);
            }
            if d[1..].starts_with(russian.as_bytes()) {
                return M::Full(1 + russian.len());
            }
        }
        self.csi_u(d)
    }

    /// `ESC [ code ; mods[:event] u` with the key's modifier bit set and no modifier
    /// but Caps/Num Lock (`5`, `69`, `133`...).
    fn csi_u(self, d: &[u8]) -> M {
        let bit = if self.alt { 2 } else { 4 };
        let code = self.letter.to_string();
        if d.len() < 2 {
            return M::Partial;
        }
        if d[1] != b'[' {
            return M::No;
        }
        let mut i = 2;
        while i < d.len() {
            match d[i] {
                b'0'..=b'9' | b';' | b':' => i += 1,
                b'u' => {
                    let body = std::str::from_utf8(&d[2..i]).unwrap_or("");
                    let mut f = body.split(';');
                    let c = f.next().unwrap_or("").split(':').next();
                    let mut m = f.next().unwrap_or("").split(':');
                    let mods = m.next().and_then(|x| x.parse::<u32>().ok());
                    let ev = m.next().map_or(Some(1), |x| x.parse::<u32>().ok());
                    let ok = c == Some(code.as_str())
                        && mods.is_some_and(|x| {
                            let b = x.saturating_sub(1);
                            x >= 1 && b & bit != 0 && b & !(bit | 64 | 128) == 0
                        })
                        && matches!(ev, Some(1 | 2));
                    return if ok { M::Full(i + 1) } else { M::No };
                }
                _ => return M::No,
            }
        }
        // out of bytes: could still become ours
        let body = &d[2..];
        let first = body.split(|&c| c == b';').next().unwrap_or(&[]);
        let started = body.contains(&b';');
        let code_ok = if started {
            first.split(|&c| c == b':').next() == Some(code.as_bytes())
        } else {
            code.as_bytes().starts_with(first)
        };
        if code_ok && d.len() < 24 {
            M::Partial
        } else {
            M::No
        }
    }
}

enum M {
    No,
    Partial,
    Full(usize),
}

/// The keys taken from a running program (`None` = off).
#[derive(Debug, Clone, Copy)]
pub struct Hotkeys {
    pub ask: Option<AskKey>,
    pub compose: Option<AskKey>,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Hotkeys::from_config(&Keys::default())
    }
}

impl Hotkeys {
    pub fn from_config(k: &Keys) -> Hotkeys {
        Hotkeys {
            ask: AskKey::from_config(&k.ask, AskKey::ASK),
            compose: AskKey::from_config(&k.compose, AskKey::COMPOSE),
        }
    }

    pub fn any(self) -> bool {
        self.all().next().is_some()
    }

    fn all(self) -> impl Iterator<Item = AskKey> {
        self.ask.into_iter().chain(self.compose)
    }
}

/// A press of a hotkey found in the keyboard stream.
#[derive(Debug, PartialEq, Eq)]
pub struct AskReq {
    pub which: AskKey,
    /// Bytes typed before the key: they belong to the program.
    pub before: Vec<u8>,
    /// Bytes typed after it: the first input of the overlay.
    pub after: Vec<u8>,
    /// The key as the terminal sent it (what "a literal Ctrl-Q" is).
    pub key: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    /// Nothing found, nothing held: forward the bytes untouched.
    Clear,
    /// Forward these bytes instead (some bytes may be held back).
    Forward(Vec<u8>),
    Hit(AskReq),
}

/// Finds the hotkeys in bytes bound for the program. The common path is one
/// pass over the chunk without allocation. Only the start of a CSI-u
/// sequence at the very end of a read (three bytes or more, so a lone Escape
/// is never delayed) is held back until the next read or the Esc timeout.
#[derive(Default)]
pub struct Detector {
    held: Vec<u8>,
    /// Inside a bracketed paste (`ESC[200~` .. `ESC[201~`): pasted text never
    /// triggers the key.
    paste: bool,
}

impl Detector {
    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// Forget the state (the prompt took over the keyboard).
    pub fn reset(&mut self) -> Vec<u8> {
        self.paste = false;
        std::mem::take(&mut self.held)
    }

    /// Bytes that were waiting for the rest of a sequence (Esc timeout).
    pub fn take_held(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.held)
    }

    pub fn scan(&mut self, keys: Hotkeys, buf: &[u8]) -> Found {
        let raw = |c: u8| keys.all().any(|k| k.byte() == Some(c));
        if self.held.is_empty() && !buf.iter().any(|&c| c == 0x1b || (!self.paste && raw(c))) {
            return Found::Clear;
        }
        let had_held = !self.held.is_empty();
        let joined;
        let data: &[u8] = if had_held {
            joined = [&self.held[..], buf].concat();
            &joined
        } else {
            buf
        };
        let mut hold_at = None;
        let mut skip = 0;
        for (i, &c) in data.iter().enumerate() {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let rest = &data[i..];
            if c == 0x1b {
                if rest.starts_with(PASTE_ON) || rest.starts_with(PASTE_OFF) {
                    self.paste = rest.starts_with(PASTE_ON);
                    skip = PASTE_ON.len() - 1;
                    continue;
                }
                let marker_start = rest.len() < PASTE_ON.len()
                    && (PASTE_ON.starts_with(rest) || PASTE_OFF.starts_with(rest));
                if marker_start && rest.len() >= 3 {
                    hold_at = Some(i);
                    break;
                }
            }
            if self.paste {
                continue;
            }
            let hit = keys.all().find_map(|k| match k.press(rest) {
                M::Full(n) => Some((k, n)),
                _ => None,
            });
            let Some((which, n)) = hit else {
                let partial = |k: AskKey| matches!(k.press(rest), M::Partial);
                if rest.len() >= 3 && keys.all().any(partial) {
                    hold_at = Some(i);
                    break;
                }
                continue;
            };
            self.held.clear();
            return Found::Hit(AskReq {
                which,
                before: data[..i].to_vec(),
                after: data[i + n..].to_vec(),
                key: data[i..i + n].to_vec(),
            });
        }
        match hold_at {
            Some(h) => {
                let fwd = data[..h].to_vec();
                self.held = data[h..].to_vec();
                Found::Forward(fwd)
            }
            None if had_held => {
                let all = data.to_vec();
                self.held.clear();
                Found::Forward(all)
            }
            None => Found::Clear,
        }
    }
}

/// What to type into the program for a composed text (spaces at its ends stay):
/// without bracketed paste its newlines, which would act as Enter, become spaces.
pub fn compose_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text.trim_matches('\n');
    if text.trim().is_empty() || unsafe_cmd(text) {
        Vec::new()
    } else if !text.contains('\n') {
        text.as_bytes().to_vec()
    } else if bracketed {
        [PASTE_ON, text.as_bytes(), PASTE_OFF].concat()
    } else {
        let lines: Vec<_> = text.lines().map(str::trim).collect();
        lines.join(" ").into_bytes()
    }
}

/// What to type into the program for a command from the model, or `None`
/// when it must only be shown: a multi-line command needs bracketed paste
/// (otherwise its newlines would act as Enter).
pub fn insert_bytes(cmd: &str, bracketed: bool) -> Option<Vec<u8>> {
    let c = cmd.trim_end();
    if c.is_empty() || unsafe_cmd(c) {
        return None;
    }
    if !c.contains('\n') {
        return Some(c.as_bytes().to_vec());
    }
    bracketed.then(|| {
        let mut v = PASTE_ON.to_vec();
        v.extend_from_slice(c.as_bytes());
        v.extend_from_slice(PASTE_OFF);
        v
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const Q: AskKey = AskKey::ASK;

    fn ctrl(letter: u8) -> AskKey {
        AskKey { letter, alt: false }
    }

    /// Only this key is on.
    fn only(k: AskKey) -> Hotkeys {
        Hotkeys {
            ask: Some(k),
            compose: None,
        }
    }

    fn hit(s: Found) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        match s {
            Found::Hit(r) => (r.before, r.after, r.key),
            other => panic!("expected a hit, got {other:?}"),
        }
    }

    #[test]
    fn parse_key() {
        assert_eq!(AskKey::parse("ctrl-q"), Ok(Some(Q)));
        assert_eq!(AskKey::parse(" Ctrl+G "), Ok(Some(ctrl(b'g'))));
        assert_eq!(AskKey::parse("off"), Ok(None));
        for bad in [
            "q", "ctrl-", "ctrl-qq", "alt-", "alt-й", "ctrl-1", "ctrl-c", "ctrl-m", "ctrl-i",
        ] {
            assert!(AskKey::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(AskKey::parse("Alt+Q"), Ok(Some(AskKey::COMPOSE)));
        assert_eq!(Q.byte(), Some(0x11));
        assert_eq!(AskKey::from_config(&Setting::Unset, Q), Some(Q));
        assert_eq!(AskKey::from_config(&Setting::Off, Q), None);
        assert_eq!(
            AskKey::from_config(&Setting::Value("nope".into()), Q),
            Some(Q)
        );
    }

    #[test]
    fn raw_byte_and_csi_u() {
        let mut d = Detector::default();
        assert_eq!(d.scan(only(Q), b"hello"), Found::Clear);
        assert_eq!(d.scan(only(Q), b"\x1b[A\x1b[1;5C"), Found::Clear); // other keys
        assert_eq!(
            hit(d.scan(only(Q), b"ab\x11cd")),
            (b"ab".to_vec(), b"cd".to_vec(), vec![0x11])
        );
        assert_eq!(
            hit(d.scan(only(Q), b"\x1b[113;5u")),
            (vec![], vec![], b"\x1b[113;5u".to_vec())
        );
        assert_eq!(
            hit(d.scan(only(Q), b"x\x1b[113;5:1uy")),
            (b"x".to_vec(), b"y".to_vec(), b"\x1b[113;5:1u".to_vec())
        );
        // other letters / modifiers are not ours
        assert_eq!(
            d.scan(only(Q), b"\x1b[119;5u\x1b[113;3u\x1b[113u"),
            Found::Clear
        );
        assert_eq!(AskKey::find(Q, b"\x1b[113;5u"), Some((0, 8)));
    }

    #[test]
    fn csi_u_split_across_reads() {
        let mut d = Detector::default();
        // everything but a lone Escape / `ESC [` is held back, then completed
        assert_eq!(
            d.scan(only(Q), b"ab\x1b[11"),
            Found::Forward(b"ab".to_vec())
        );
        assert!(!d.is_empty());
        assert_eq!(
            hit(d.scan(only(Q), b"3;5uzz")),
            (vec![], b"zz".to_vec(), b"\x1b[113;5u".to_vec())
        );
        assert!(d.is_empty());
        // three pieces
        assert_eq!(d.scan(only(Q), b"\x1b[113"), Found::Forward(vec![]));
        assert_eq!(d.scan(only(Q), b";5"), Found::Forward(vec![]));
        assert_eq!(hit(d.scan(only(Q), b"u")).2, b"\x1b[113;5u");
        // the held start turns out to be something else: it is released
        assert_eq!(d.scan(only(Q), b"\x1b[11"), Found::Forward(vec![]));
        assert_eq!(
            d.scan(only(Q), b"~x"),
            Found::Forward(b"\x1b[11~x".to_vec())
        );
        assert!(d.is_empty());
        // Esc timeout releases what is held
        assert_eq!(d.scan(only(Q), b"\x1b[113;"), Found::Forward(vec![]));
        assert_eq!(d.take_held(), b"\x1b[113;");
        assert!(d.is_empty());
        // a lone Escape (or `ESC [`) is never held: no added latency for vim
        assert_eq!(d.scan(only(Q), b"\x1b"), Found::Clear);
        assert_eq!(d.scan(only(Q), b"\x1b["), Found::Clear);
        assert!(d.is_empty());
    }

    #[test]
    fn csi_u_modifiers_and_two_digit_codes() {
        let a = ctrl(b'a');
        assert_eq!(a.find(b"\x1b[97;5u"), Some((0, 7))); // no zero padding
        assert_eq!(a.find(b"\x1b[097;5u"), None);
        // Ctrl with Caps/Num Lock, and the event-type form
        for m in ["5", "69", "133", "197", "5:1", "5:2"] {
            let seq = format!("\x1b[113;{m}u");
            assert_eq!(Q.find(seq.as_bytes()), Some((0, seq.len())), "{m}");
        }
        // Ctrl-Alt/Shift/Super, no Ctrl, other keys: not ours
        for m in ["1", "3", "6", "7", "13", "5:3"] {
            assert_eq!(Q.find(format!("\x1b[113;{m}u").as_bytes()), None, "{m}");
        }
        let mut d = Detector::default();
        assert_eq!(d.scan(only(a), b"\x1b[9"), Found::Forward(vec![]));
        assert_eq!(hit(d.scan(only(a), b"7;69u")).2, b"\x1b[97;69u");
    }

    #[test]
    fn pasted_key_does_not_open_the_overlay() {
        let mut d = Detector::default();
        assert_eq!(
            d.scan(only(Q), b"\x1b[200~ab\x11cd\x1b[113;5u"),
            Found::Clear
        );
        assert_eq!(d.scan(only(Q), b"more\x11"), Found::Clear); // still inside
        let (before, after, _) = hit(d.scan(only(Q), b"\x1b[201~x\x11y"));
        assert_eq!((before, after), (b"\x1b[201~x".to_vec(), b"y".to_vec()));
        // the marker split across reads
        assert_eq!(d.scan(only(Q), b"\x1b[20"), Found::Forward(vec![]));
        assert_eq!(
            d.scan(only(Q), b"0~\x11"),
            Found::Forward(b"\x1b[200~\x11".to_vec())
        );
        assert_eq!(d.reset(), Vec::<u8>::new());
    }

    #[test]
    fn both_keys_and_the_alt_forms() {
        let keys = Hotkeys::default();
        let mut d = Detector::default();
        let mut which = |b: &[u8]| match d.scan(keys, b) {
            Found::Hit(r) => Some((r.which, r.before.len(), r.after.len())),
            _ => None,
        };
        assert_eq!(which(b"ab\x11c"), Some((AskKey::ASK, 2, 1)));
        assert_eq!(which(b"ab\x1bqc"), Some((AskKey::COMPOSE, 2, 1)));
        assert_eq!(which("\x1bй".as_bytes()), Some((AskKey::COMPOSE, 0, 0)));
        assert_eq!(which(b"\x1b[113;3u"), Some((AskKey::COMPOSE, 0, 0)));
        assert_eq!(which(b"\x1b[113;5u"), Some((AskKey::ASK, 0, 0)));
        for other in [&b"\x1b"[..], b"q", b"\x1bw", b"\x1bOq", b"\x1b[A"] {
            assert_eq!(which(other), None, "{other:?}");
        }
        assert_eq!(which(b"\x1b[200~\x1bq\x1b[201~"), None, "pasted");
        assert_eq!(RUSSIAN.chars().count(), 26);
    }

    #[test]
    fn composed_text() {
        assert_eq!(compose_bytes("hi there ", false), b"hi there ");
        assert_eq!(compose_bytes("a\n  b", false), b"a b");
        assert_eq!(compose_bytes("a\nb", true), b"\x1b[200~a\nb\x1b[201~");
        assert_eq!(compose_bytes(" \n", true), b"");
        assert_eq!(compose_bytes("x\x1b[31m", true), b"");
    }

    #[test]
    fn insert_decision() {
        let ins = |c: &str, bp| insert_bytes(c, bp);
        // single line: typed as is, with and without bracketed paste, no newline
        assert_eq!(ins("ls -l\n", false), Some(b"ls -l".to_vec()));
        assert_eq!(ins("ls -l", true), Some(b"ls -l".to_vec()));
        // multi-line: only as a bracketed paste
        assert_eq!(ins("a \\\n  b", false), None);
        assert_eq!(
            ins("a \\\n  b", true),
            Some(b"\x1b[200~a \\\n  b\x1b[201~".to_vec())
        );
        // never Enter, never escapes
        assert_eq!(ins("", true), None);
        assert_eq!(ins("echo \x1b[31m", true), None);
        assert_eq!(ins("echo a\rb", true), None);
        for c in ["ls", "a\nb"] {
            let v = ins(c, true).unwrap();
            assert!(!v.ends_with(b"\n") && !v.ends_with(b"\r"));
        }
    }
}
