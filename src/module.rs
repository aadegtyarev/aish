//! App-level modules (history, completion, highlighting, model access): each
//! contributes plugins to the line editor, and the model and highlight parts
//! also get called by the Controller. See docs/PLUGINS.md.

use std::sync::{Arc, Mutex};

use aish_editor::plugins::SharedHistory;
use aish_editor::Plugin;

use crate::blocks::BlockTracker;
use crate::modules::{completion, highlight::Highlight, history, model::Model};
use crate::resolve::Resolver;

/// Editor action bound to the ask key (see `keys.ask`): Ctrl-Q at the prompt
/// puts a `? ` in front of the line, or takes it away again.
pub const ASK_TOGGLE: &str = "ask-toggle";

/// Shared services handed to modules.
pub struct Env {
    pub llm: Arc<crate::llm::Llm>,
    pub tracker: Arc<Mutex<BlockTracker>>,
    pub resolver: Resolver,
    pub history: SharedHistory,
}

/// The modules the Controller calls into (`None` = disabled in the config).
pub struct Modules {
    pub highlight: Option<Highlight>,
    pub model: Option<Model>,
}

/// Editor plugins of the modules enabled by the config list (`None` = all).
/// Anything slow (loading files, starting helper processes) runs on a thread.
pub fn build(env: &Env, enabled: Option<&[String]>) -> (Vec<Box<dyn Plugin>>, Modules) {
    let on = |name: &str| enabled.is_none_or(|e| e.iter().any(|n| n == name));
    let mut plugins = Vec::new();
    if on("history") {
        plugins.extend(history::plugins(env));
    }
    let highlight = on("highlight").then(|| Highlight::new(env));
    plugins.extend(highlight.as_ref().map(|h| h.plugin(env)));
    if on("completion") {
        plugins.extend(completion::plugins(env));
    }
    let model = on("model").then(|| Model::new(env));
    plugins.extend(model.iter().flat_map(|m| m.plugins(env)));
    (plugins, Modules { highlight, model })
}
