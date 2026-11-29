//! Syntax highlighting with command resolution (PATH, builtins, aliases...).
//! The shell reports its PATH whenever it changes (private OSC), so
//! `export PATH=...` and venv activation are followed.

use std::sync::{Arc, Mutex};

use aish_editor::plugins::SyntaxHighlight;
use aish_editor::Plugin;

use crate::blocks::BlockTracker;
use crate::module::Env;
use crate::resolve::{scan_path, Resolver};

pub struct Highlight {
    resolver: Resolver,
    tracker: Arc<Mutex<BlockTracker>>,
    seen_path: u64,
}

impl Highlight {
    pub fn new(env: &Env) -> Self {
        let scan = env.resolver.clone();
        std::thread::spawn(move || {
            scan.set_path(scan_path(None));
        });
        Self {
            resolver: env.resolver.clone(),
            tracker: env.tracker.clone(),
            seen_path: 0,
        }
    }

    pub fn plugin(&self, env: &Env) -> Box<dyn Plugin> {
        // our own command (`ai`, `aish`) is known although no such program exists
        let (llm, r) = (env.llm.clone(), self.resolver.clone());
        Box::new(SyntaxHighlight::new(move |w| {
            w == "aish" || llm.command().as_deref() == Some(w) || r.resolves(w)
        }))
    }

    /// The shell prompt is shown.
    pub fn on_prompt(&mut self) {
        // The shell's PATH changed: rescan it off the key path.
        let new = self.tracker.lock().ok().and_then(|t| {
            let (p, v) = t.path();
            (v != self.seen_path).then(|| (p.map(str::to_owned), v))
        });
        if let Some((Some(path), v)) = new {
            self.seen_path = v;
            let r = self.resolver.clone();
            std::thread::spawn(move || {
                r.set_path(scan_path(Some(path.into())));
            });
        }
    }
}
