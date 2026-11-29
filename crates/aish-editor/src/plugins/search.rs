use super::history::SharedHistory;
use crate::history::fuzzy;
use crate::keys::Key;
use crate::plugin::{Ctx, Decoration, Handled, Plugin, RowStyle};

const ROWS: usize = 8;

struct State {
    query: String,
    /// Every entry matching `query` as a subsequence (None = all, for the
    /// empty query). Appending a character only narrows it.
    pool: Option<Vec<usize>>,
    /// Best matches, best first.
    results: Vec<usize>,
    sel: usize,
}

/// Ctrl-R: inline fuzzy history search below the input (no alternate
/// screen). Action `history-search`. Enter puts the selection in the line,
/// Esc / Ctrl-G cancel.
pub struct HistorySearch {
    hist: SharedHistory,
    st: Option<State>,
}

impl HistorySearch {
    /// Search in `hist`.
    pub fn new(hist: SharedHistory) -> Self {
        HistorySearch { hist, st: None }
    }

    /// Recompute results. `narrow`: the query only grew, so the old pool is a
    /// superset of the new matches.
    fn requery(&mut self, narrow: bool) {
        let Some(s) = &mut self.st else { return };
        if s.query.is_empty() {
            s.pool = None;
            s.results = (0..self.hist.with(|h| h.len())).rev().take(ROWS).collect();
        } else {
            let old = if narrow { s.pool.take() } else { None };
            let (pool, top) = self.hist.with(|h| h.rank(&s.query, ROWS, old));
            s.pool = Some(pool);
            s.results = top;
        }
        s.sel = 0;
    }
}

impl Plugin for HistorySearch {
    fn name(&self) -> &'static str {
        "history-search"
    }
    fn priority(&self) -> i32 {
        100
    }
    fn bindings(&self) -> &'static [(Key, &'static str)] {
        &[(Key::Ctrl(b'r'), "history-search")]
    }
    fn on_action(&mut self, _ctx: &mut Ctx, action: &str) -> Handled {
        if action != "history-search" {
            return Handled::Pass;
        }
        self.st = Some(State {
            query: String::new(),
            pool: None,
            results: Vec::new(),
            sel: 0,
        });
        self.requery(false);
        Handled::Yes
    }
    fn on_key(&mut self, ctx: &mut Ctx, key: &Key) -> Handled {
        let Some(s) = &mut self.st else {
            return Handled::Pass;
        };
        let mut requery = None;
        match key {
            Key::Char(c) => {
                s.query.push(*c);
                requery = Some(true);
            }
            Key::Paste(t) => {
                s.query.push_str(t.lines().next().unwrap_or(""));
                requery = Some(true);
            }
            Key::Backspace => {
                s.query.pop();
                requery = Some(false);
            }
            Key::Ctrl(b'u') => {
                s.query.clear();
                requery = Some(false);
            }
            Key::Ctrl(b'w') => {
                let t = s.query.trim_end().len();
                let cut = s.query[..t].rfind(' ').map_or(0, |i| i + 1);
                s.query.truncate(cut);
                requery = Some(false);
            }
            Key::Ctrl(b'r') | Key::Down | Key::Ctrl(b'n') => {
                if s.sel + 1 < s.results.len() {
                    s.sel += 1;
                }
            }
            Key::Up | Key::Ctrl(b'p') | Key::Ctrl(b's') => s.sel = s.sel.saturating_sub(1),
            Key::Enter | Key::Tab | Key::Right | Key::End => {
                let pick = s.results.get(s.sel).copied();
                self.st = None;
                if let Some(text) = pick.map(|i| self.hist.with(|h| h.get(i).to_owned())) {
                    ctx.set_text(&text);
                }
                return Handled::Yes;
            }
            Key::Esc | Key::Ctrl(b'g') | Key::Ctrl(b'c') => {
                self.st = None;
                return Handled::Yes;
            }
            _ => {}
        }
        if let Some(narrow) = requery {
            self.requery(narrow);
        }
        Handled::Yes
    }
    fn decorate(&mut self, _ctx: &mut Ctx, _width: u16, out: &mut Decoration) {
        let Some(s) = &self.st else { return };
        out.show_input(&s.query, s.query.len());
        out.hide_ghost();
        let ci = !s.query.bytes().any(|b| b.is_ascii_uppercase());
        for (row, &i) in s.results.iter().enumerate() {
            let sel = row == s.sel;
            let cand = self.hist.with(|h| h.get(i).to_owned());
            let mut pos = Vec::new();
            fuzzy(s.query.as_bytes(), cand.as_bytes(), ci, Some(&mut pos));
            out.push_row(|r| {
                let base = if sel {
                    RowStyle::Selected
                } else {
                    RowStyle::Normal
                };
                let hl = if sel {
                    RowStyle::MatchedSelected
                } else {
                    RowStyle::Matched
                };
                r.push(base, if sel { "> " } else { "  " });
                let mut pi = 0;
                for (bi, c) in cand.char_indices() {
                    while pi < pos.len() && pos[pi] < bi {
                        pi += 1;
                    }
                    let m = pi < pos.len() && pos[pi] < bi + c.len_utf8();
                    let mut tmp = [0u8; 4];
                    r.push(if m { hl } else { base }, c.encode_utf8(&mut tmp));
                }
            });
        }
    }
}
