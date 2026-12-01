use std::sync::{Arc, RwLock};

use crate::history::MemHistory;
use crate::keys::Key;
use crate::plugin::{Ctx, Handled, Plugin, SubmitAction};

/// The history shared between plugins and the host (which can swap in a
/// freshly loaded one from any thread).
#[derive(Clone)]
pub struct SharedHistory(Arc<RwLock<MemHistory>>);

impl SharedHistory {
    /// Wrap a history.
    pub fn new(h: MemHistory) -> Self {
        SharedHistory(Arc::new(RwLock::new(h)))
    }
    /// Replace the history.
    pub fn set(&self, h: MemHistory) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = h;
    }
    /// The most recent history line that extends `prefix` (and is longer).
    pub fn suggest(&self, prefix: &str) -> Option<String> {
        self.suggest_where(prefix, |_| true)
    }
    /// The same, the most recent line that is `ok`.
    pub fn suggest_where(&self, prefix: &str, ok: impl Fn(&str) -> bool) -> Option<String> {
        let mut before = self.with(|h| h.len());
        loop {
            let (i, line) = self.with(|h| {
                let i = h.suggest_before(prefix, before.min(h.len()))?;
                Some((i, h.get(i).to_owned()))
            })?;
            if ok(&line) {
                return Some(line);
            }
            before = i;
        }
    }
    /// The `n` most recent lines that start with `prefix`, the oldest first.
    pub fn recent(&self, prefix: &str, n: usize) -> Vec<String> {
        self.with(|h| {
            let mut before = h.len();
            let mut v: Vec<String> = std::iter::from_fn(|| {
                before = h.suggest_before(prefix, before)?;
                Some(h.get(before).to_owned())
            })
            .take(n)
            .collect();
            v.reverse();
            v
        })
    }
    pub(crate) fn with<R>(&self, f: impl FnOnce(&MemHistory) -> R) -> R {
        f(&self.0.read().unwrap_or_else(|e| e.into_inner()))
    }
    pub(crate) fn add(&self, line: &str) {
        self.0.write().unwrap_or_else(|e| e.into_inner()).add(line);
    }
}

struct Nav {
    pos: usize,
    prefix: String,
    draft: String,
}

/// Ghost text from history, Up/Down (actions `history-prev` / `history-next`,
/// prefix-filtered when the line is not empty) and recording submitted lines.
pub struct HistorySuggest {
    hist: SharedHistory,
    nav: Option<Nav>,
    own_rev: u64,
    last: String,
    /// Cached lookup: `(query, history length, hit)`. A longer query that
    /// extends the cached one can only match the cached hit or something older.
    cache: Option<(String, usize, Option<usize>)>,
}

impl HistorySuggest {
    /// Use `hist` as the source.
    pub fn new(hist: SharedHistory) -> Self {
        HistorySuggest {
            hist,
            nav: None,
            own_rev: u64::MAX,
            last: String::with_capacity(128),
            cache: None,
        }
    }

    fn up(&mut self, ctx: &mut Ctx) {
        let mut nav = self.nav.take().unwrap_or_else(|| Nav {
            pos: self.hist.with(|h| h.len()),
            prefix: ctx.text().to_owned(),
            draft: ctx.text().to_owned(),
        });
        let hit = self.hist.with(|h| {
            h.prev_matching(nav.pos, &nav.prefix, &nav.draft)
                .map(|i| (i, h.get(i).to_owned()))
        });
        if let Some((i, text)) = hit {
            nav.pos = i;
            ctx.set_text(&text);
        }
        self.own_rev = ctx.generation();
        self.nav = Some(nav);
    }

    fn down(&mut self, ctx: &mut Ctx) {
        let Some(mut nav) = self.nav.take() else {
            return;
        };
        let hit = self.hist.with(|h| {
            h.next_matching(nav.pos, &nav.prefix, &nav.draft)
                .map(|i| (i, h.get(i).to_owned()))
        });
        match hit {
            Some((i, text)) => {
                nav.pos = i;
                ctx.set_text(&text);
                self.nav = Some(nav);
            }
            None => ctx.set_text(&nav.draft),
        }
        self.own_rev = ctx.generation();
    }
}

impl Plugin for HistorySuggest {
    fn name(&self) -> &'static str {
        "history-suggest"
    }
    fn bindings(&self) -> &'static [(Key, &'static str)] {
        &[
            (Key::Up, "history-prev"),
            (Key::Ctrl(b'p'), "history-prev"),
            (Key::Down, "history-next"),
            (Key::Ctrl(b'n'), "history-next"),
        ]
    }
    fn on_action(&mut self, ctx: &mut Ctx, action: &str) -> Handled {
        match action {
            "history-prev" => self.up(ctx),
            "history-next" => self.down(ctx),
            _ => return Handled::Pass,
        }
        Handled::Yes
    }
    fn on_buffer_change(&mut self, ctx: &mut Ctx) {
        if ctx.generation() != self.own_rev {
            self.nav = None;
        }
    }
    fn suggest(&mut self, ctx: &mut Ctx) -> Option<&str> {
        let q = ctx.text();
        let (hit, len) = self.hist.with(|h| {
            let len = h.len();
            let before = match &self.cache {
                Some((cq, clen, chit)) if *clen == len && q.starts_with(cq.as_str()) => {
                    match chit {
                        // Still matches: it is the most recent match for `q` too.
                        Some(i) if h.get(*i).starts_with(q) && h.get(*i).len() > q.len() => {
                            return (Some(*i), len);
                        }
                        Some(i) => *i,
                        None => return (None, len),
                    }
                }
                _ => len,
            };
            (h.suggest_before(q, before), len)
        });
        self.cache = Some((q.to_owned(), len, hit));
        let i = hit?;
        self.hist.with(|h| {
            self.last.clear();
            self.last.push_str(h.get(i));
        });
        Some(&self.last)
    }
    fn on_submit(&mut self, _ctx: &mut Ctx, line: &str) -> SubmitAction {
        self.hist.add(line);
        self.nav = None;
        SubmitAction::Submit
    }
}
