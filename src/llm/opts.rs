//! Session settings of the agent's `run` mode and per-tool switches: the
//! config gives the default, `aish run` / `aish tools` override it for the session.

use std::collections::HashMap;

use super::{Llm, Locked};
use crate::config::{Coach, RunMode};

#[derive(Default)]
pub struct Opts {
    run: Option<RunMode>,
    coach: Option<Coach>,
    tools: HashMap<String, bool>,
    suggest: Option<bool>,
}

impl Llm {
    /// What the `run` tool does with commands that are not read-only.
    pub fn run_mode(&self) -> RunMode {
        let over = self.opts.locked().run;
        over.unwrap_or_else(|| self.config().map_or(RunMode::Ask, |c| c.run_mode()))
    }

    pub fn set_run_mode(&self, m: RunMode) {
        self.opts.locked().run = Some(m);
    }

    /// The language coach (`aish coach`, `coach:`).
    pub fn coach(&self) -> Coach {
        let over = self.opts.locked().coach;
        over.unwrap_or_else(|| self.config().map_or(Coach::Off, |c| c.coach_mode()))
    }

    pub fn set_coach(&self, m: Coach) {
        self.opts.locked().coach = Some(m);
    }

    /// Suggestions are on unless the user turned them off (`aish suggest`).
    pub fn suggest_on(&self) -> bool {
        self.opts.locked().suggest.unwrap_or(true)
    }

    pub fn set_suggest(&self, on: bool) {
        self.opts.locked().suggest = Some(on);
    }

    /// Is the tool offered to the model? (`run`, `files`, `web`, `skills`.)
    pub fn tool_on(&self, name: &str) -> bool {
        let over = self.opts.locked().tools.get(name).copied();
        over.unwrap_or_else(|| self.config().is_none_or(|c| c.tools.on(name)))
    }

    pub fn set_tool(&self, name: &str, on: bool) {
        self.opts.locked().tools.insert(name.to_owned(), on);
    }
}
