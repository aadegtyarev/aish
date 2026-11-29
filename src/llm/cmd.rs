//! The `aish` command inside a session (status, chat/complete, on/off,
//! config) and the same status as a real CLI subcommand.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Llm, Locked, Target};
use crate::config::{Coach, Config, RunMode, Setting};

/// Subcommands with the short description shown in completion hints.
pub const SUBS: &[(&str, &str)] = &[
    ("status", "model status"),
    ("chat", "switch the chat model"),
    ("complete", "switch the suggestion model"),
    ("model", "switch a role's model"),
    ("models", "list models"),
    ("profile", "profiles"),
    ("on", "turn suggestions on"),
    ("off", "turn suggestions off"),
    ("config", "open the config"),
    ("memory", "edit the model's memory"),
    ("init", "set up launch and models"),
    ("help", "list commands"),
    ("run", "may the model run commands"),
    ("coach", "language coach"),
    ("tools", "tools on/off"),
    ("find", "search commands and output"),
    ("skills", "list skills, edit one"),
];

pub fn sub_names() -> impl Iterator<Item = &'static str> {
    SUBS.iter().map(|s| s.0)
}

/// `aish` or `aish <subcommand, or a one-letter typo of one> ...`; anything
/// else (`aish -c ...`, `aish script.sh`) is a real command.
pub fn is_aish_line(s: &str) -> bool {
    let mut w = s.split_whitespace();
    let near = |x: &str| x.chars().count() >= 3 && sub_names().any(|c| edit_distance(x, c) == 1);
    w.next() == Some("aish")
        && w.next()
            .is_none_or(|x| x == "-h" || sub_names().any(|c| c == x) || near(x))
}

/// The configured short form (`ai` by default): every line that starts with
/// it is ours (an unknown subcommand gets a hint, never bash's "not found").
pub fn is_short_line(s: &str, name: Option<&str>) -> bool {
    name.is_some_and(|n| s.split_whitespace().next() == Some(n))
}

/// Levenshtein distance over chars.
pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push(
                (prev[j] + usize::from(ca != cb))
                    .min(prev[j + 1] + 1)
                    .min(cur[j] + 1),
            );
        }
        prev = cur;
    }
    prev[b.len()]
}

/// The candidate `w` most likely meant: a unique prefix, else the nearest by
/// edit distance (at most 2, for words of 3+ letters).
pub fn closest<'a>(w: &str, cands: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let cands: Vec<&str> = cands.into_iter().collect();
    let pre: Vec<&&str> = cands
        .iter()
        .filter(|c| c.starts_with(w) && !w.is_empty())
        .collect();
    if let [one] = pre.as_slice() {
        return Some(**one);
    }
    if w.chars().count() < 3 {
        return None;
    }
    cands
        .iter()
        .map(|c| (edit_distance(w, c), *c))
        .filter(|(d, _)| *d <= 2)
        .min_by_key(|(d, _)| *d)
        .map(|x| x.1)
}

/// ` · did you mean x?` or ` · have: a, b, c, …` (cut to the width by the caller).
fn did_you_mean(w: &str, cands: &[&str], fallback: &str) -> String {
    match closest(w, cands.iter().copied()) {
        Some(c) => format!("· did you mean {c}?"),
        None if cands.is_empty() => format!("· {fallback}"),
        None => format!(
            "· have: {}, …",
            cands.iter().take(6).copied().collect::<Vec<_>>().join(", ")
        ),
    }
}

#[derive(Debug, PartialEq)]
pub enum Cmd {
    Status,
    Help,
    Models,
    /// `model <role> <ref>` (also `chat <ref>`, `complete <ref>`, `model <ref>`).
    Model(String, String),
    /// `profile [name]`
    Profile(Option<String>),
    Suggest(bool),
    Config,
    Memory,
    /// `skills [name]`
    Skills(Option<String>),
    Init,
    /// `run [ask|judge|off] [--save]`
    Run(Option<String>, bool),
    /// `coach [on|fix|off] [--save]`
    Coach(Option<String>, bool),
    /// `tools [name on|off] [--save]`
    Tools(Option<(String, Option<String>)>, bool),
    /// `find <text>`
    Find(String),
    /// A first word that is no subcommand: a hint and the help, nothing else.
    Unknown(String),
}

pub fn parse(line: &str) -> Cmd {
    let w: Vec<&str> = line.split_whitespace().collect();
    match (w.get(1).copied(), w.get(2).copied(), w.get(3).copied()) {
        (Some("status"), ..) => Cmd::Status,
        (Some("on"), ..) => Cmd::Suggest(true),
        (Some("off"), ..) => Cmd::Suggest(false),
        (Some("config"), ..) => Cmd::Config,
        (Some("memory"), ..) => Cmd::Memory,
        (Some("skills"), n, _) => Cmd::Skills(n.map(Into::into)),
        (Some("init"), ..) => Cmd::Init,
        (Some("models"), ..) => Cmd::Models,
        (Some("find"), ..) => Cmd::Find(w[2..].join(" ")),
        (Some(r @ ("chat" | "complete")), Some(m), _) => Cmd::Model(r.into(), m.into()),
        (Some("model"), Some(m), None) => Cmd::Model("chat".into(), m.into()),
        (Some("model"), Some(r), Some(m)) => Cmd::Model(r.into(), m.into()),
        (Some("profile"), n, _) => Cmd::Profile(n.map(Into::into)),
        (Some(c @ ("run" | "coach")), ..) => {
            let save = w[2..].contains(&"--save");
            let a = w[2..].iter().find(|x| **x != "--save");
            let a = a.map(|x| (*x).to_owned());
            if c == "run" {
                Cmd::Run(a, save)
            } else {
                Cmd::Coach(a, save)
            }
        }
        (Some("tools"), ..) => {
            let save = w[2..].contains(&"--save");
            let a: Vec<&&str> = w[2..].iter().filter(|x| **x != "--save").collect();
            let first = a.first().map(|x| (**x).to_owned());
            Cmd::Tools(first.map(|n| (n, a.get(1).map(|x| (**x).to_owned()))), save)
        }
        (None, ..)
        | (Some("help" | "-h" | "--help"), ..)
        | (Some("chat" | "complete" | "model"), None, _) => Cmd::Help,
        (Some(w), ..) => Cmd::Unknown(w.into()),
    }
}

/// One output row: `.0` as is, `.1` dim.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Ln(pub String, pub String);

impl Ln {
    pub fn dim(s: impl Into<String>) -> Ln {
        Ln(String::new(), s.into())
    }
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

/// `head — description`, the description wrapped under the head, indented.
fn help_rows(head: &str, desc: &str, w: usize) -> Vec<Ln> {
    let mut rows = Vec::new();
    let mut cur = format!(" — {}", desc.split(' ').next().unwrap_or(""));
    let mut room = w.saturating_sub(chars(head));
    for word in desc.split(' ').skip(1) {
        if chars(&cur) + 1 + chars(word) > room {
            rows.push(std::mem::take(&mut cur));
            room = w.saturating_sub(2);
            cur = format!("  {word}");
            continue;
        }
        cur.push(' ');
        cur.push_str(word);
    }
    rows.push(cur);
    rows.into_iter()
        .enumerate()
        .map(|(i, r)| {
            if i == 0 {
                Ln(head.into(), r)
            } else {
                Ln::dim(r)
            }
        })
        .collect()
}

const HELP: &[(&str, &str)] = &[
    ("status", "models and whether they answer"),
    ("models", "list models"),
    ("model [role] <model>", "switch model and save"),
    ("chat|complete <model>", "same for a role"),
    ("profile [name]", "profiles, switch"),
    (
        "run [ask|judge|off]",
        "may the model run commands; --save keeps it",
    ),
    (
        "coach [on|fix|off]",
        "language coach: fix = corrections, on = + word completion; --save keeps it",
    ),
    ("tools [name on|off]", "switch tools; --save keeps it"),
    ("find <text>", "search commands and output"),
    ("on | off", "suggestions"),
    ("config", "open the config"),
    ("memory", "edit the model's memory"),
    ("skills [name]", "list skills, edit one"),
    ("init", "set up launch and models"),
    ("update", "install the latest release"),
    ("ssh [options] host", "ssh with aish on the server"),
    (
        "put <file>...",
        "on an aish ssh server: send files to the laptop",
    ),
    ("help", "this help"),
];

pub fn help_lines(w: usize, prefix: char) -> Vec<Ln> {
    let mut v = vec![Ln::dim("aish + command:")];
    for (h, d) in HELP {
        v.extend(help_rows(h, d, w));
    }
    v.push(Ln::dim("at the prompt:"));
    v.extend(form_lines(w, prefix));
    v
}

/// The prefix forms (`?h`), fitted to the width like the rest of the help.
pub fn form_lines(w: usize, prefix: char) -> Vec<Ln> {
    super::prefix::forms(prefix)
        .iter()
        .flat_map(|(h, d)| help_rows(h, d, w))
        .collect()
}

/// Models by provider: alias, id (dim, cut with `…`), roles using it.
pub fn models_lines(llm: &Llm, w: usize) -> Vec<Ln> {
    let Some(cfg) = llm.config() else {
        return vec![Ln::dim("no model configured · aish config")];
    };
    let roles: Vec<(&str, Vec<String>)> = ["chat", "complete"]
        .into_iter()
        .map(|r| (r, llm.labels(r)))
        .collect();
    let mut v = Vec::new();
    if let Some(p) = &cfg.profile {
        v.push(Ln::dim(format!("profile {p}")));
    }
    for p in &cfg.providers {
        v.push(Ln::dim(p.id.clone()));
        let mut al: Vec<(&String, &crate::config::Model)> = p.models.iter().collect();
        al.sort_by(|a, b| a.0.cmp(b.0));
        for (alias, m) in al {
            let label = format!("{}/{alias}", p.id);
            let marks: Vec<String> = roles
                .iter()
                .filter_map(|(r, ls)| {
                    ls.iter().position(|l| *l == label).map(|i| {
                        if i == 0 {
                            (*r).to_owned()
                        } else {
                            format!("{r}·{}", i + 1)
                        }
                    })
                })
                .collect();
            let marks = marks.join(" ");
            let head = format!("  {alias}");
            let mut tail = String::new();
            let mut room = w.saturating_sub(chars(&head));
            if !marks.is_empty() {
                room = room.saturating_sub(chars(&marks) + 1);
            }
            if m.id != *alias && room > 2 {
                let id = if chars(&m.id) + 1 > room {
                    let cut: String = m.id.chars().take(room.saturating_sub(2)).collect();
                    format!(" {cut}…")
                } else {
                    format!(" {}", m.id)
                };
                tail.push_str(&id);
            }
            if !marks.is_empty() {
                tail.push(' ');
                tail.push_str(&marks);
            }
            v.push(Ln(head, tail));
        }
    }
    if cfg.providers.is_empty() {
        v.push(Ln::dim("no models"));
    }
    v
}

fn profile_lines(llm: &Llm, name: Option<&str>) -> Vec<Ln> {
    let Some(cfg) = llm.config() else {
        return vec![Ln::dim("no model configured")];
    };
    let Some(name) = name else {
        if cfg.profiles.0.is_empty() {
            return vec![Ln::dim("no profiles · see config")];
        }
        return cfg
            .profiles
            .0
            .iter()
            .map(|(n, _)| {
                let on = cfg.profile.as_deref() == Some(n);
                Ln(format!("{} {n}", if on { "*" } else { " " }), String::new())
            })
            .collect();
    };
    if cfg.profile_roles(name).is_none() {
        let names: Vec<&str> = cfg.profiles.0.iter().map(|(n, _)| n.as_str()).collect();
        let hint = did_you_mean(name, &names, "no profiles");
        return vec![Ln::dim(format!("no profile: {name} {hint}"))];
    }
    if cfg.profile.as_deref() == Some(name) {
        return vec![Ln::dim(format!("profile {name} already selected"))];
    }
    let ok = persist(
        llm,
        |s| crate::config_edit::set_profile(s, name),
        |c| c.profile.as_deref() == Some(name),
    );
    if ok {
        llm.clear_overrides();
        vec![Ln::dim(format!("profile → {name}"))]
    } else {
        vec![Ln::dim("config unchanged · edit profile: by hand")]
    }
}

/// Apply `edit` to the config file text; written only if the result parses
/// and `check` holds. False: nothing was changed.
fn persist(
    llm: &Llm,
    edit: impl FnOnce(&str) -> Option<String>,
    check: impl FnOnce(&Config) -> bool,
) -> bool {
    let Some(path) = llm.path() else { return false };
    let Ok(src) = std::fs::read_to_string(path) else {
        return false;
    };
    let Some(new) = edit(&src) else { return false };
    match Config::parse(&new) {
        Ok(c) if check(&c) => {}
        _ => return false,
    }
    crate::fsio::write_atomic(path, &new, None).is_ok()
}

/// Write `run: <mode>` to the config; false if the file's shape does not allow it.
pub fn save_run(llm: &Llm, mode: RunMode) -> bool {
    persist(
        llm,
        |s| crate::config_edit::set_run(s, mode.name()),
        |c| c.run_mode() == mode,
    )
}

fn save_tool(llm: &Llm, name: &str, on: bool) -> bool {
    persist(
        llm,
        |s| crate::config_edit::set_nested(s, "tools", name, on_off(on)),
        |c| c.tools.on(name) == on,
    )
}

fn run_lines(llm: &Llm, arg: Option<&str>, save: bool) -> Vec<Ln> {
    let Some(a) = arg else {
        let mode = llm.run_mode();
        let mut v = vec![Ln::dim(format!("run: {}", mode.name()))];
        if !llm.tool_on("run") {
            v.push(Ln::dim("tool run is off: aish tools run on"));
        } else {
            if mode == RunMode::Judge {
                let by = llm
                    .config()
                    .and_then(|c| c.run.judge.first().cloned())
                    .or_else(|| llm.target("chat").map(|t| t.label))
                    .unwrap_or_else(|| "no model".into());
                v.push(Ln::dim(format!("judge: {by}")));
            }
            v.push(Ln::dim("ask|judge|off · --save keeps"));
        }
        return v;
    };
    let Some(mode) = RunMode::parse(a) else {
        let names: Vec<&str> = RunMode::ALL.iter().map(|m| m.name()).collect();
        return vec![Ln::dim(format!(
            "no mode: {a} {}",
            did_you_mean(a, &names, "ask | judge | off")
        ))];
    };
    llm.set_run_mode(mode);
    let tail = saved_note(save, || save_run(llm, mode));
    vec![Ln::dim(format!("run: {} · {tail}", mode.name()))]
}

pub(super) fn on_off(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}

/// How a session-only change ended, saving it to the config when asked.
fn saved_note(save: bool, persist: impl FnOnce() -> bool) -> &'static str {
    if !save {
        "this session"
    } else if persist() {
        "saved"
    } else {
        "session only: config unchanged"
    }
}

fn coach_lines(llm: &Llm, arg: Option<&str>, save: bool) -> Vec<Ln> {
    let Some(a) = arg else {
        return vec![
            Ln::dim(format!("coach: {}", llm.coach().name())),
            Ln::dim("on|fix|off · --save keeps"),
        ];
    };
    let Some(mode) = Coach::parse(a) else {
        let names: Vec<&str> = Coach::ALL.iter().map(|m| m.name()).collect();
        return vec![Ln::dim(format!(
            "no mode: {a} {}",
            did_you_mean(a, &names, "on | fix | off")
        ))];
    };
    llm.set_coach(mode);
    let tail = saved_note(save, || {
        persist(
            llm,
            |s| crate::config_edit::set_top(s, "coach", mode.name()),
            |c| c.coach_mode() == mode,
        )
    });
    vec![Ln::dim(format!("coach: {} · {tail}", mode.name()))]
}

fn tools_lines(llm: &Llm, arg: Option<&(String, Option<String>)>, save: bool) -> Vec<Ln> {
    let Some((name, state)) = arg else {
        let cfg_web = llm.config().is_none_or(|c| !matches!(c.web, Setting::Off));
        let mut v: Vec<Ln> = crate::config::SWITCHABLE_TOOLS
            .iter()
            .map(|n| {
                let on = llm.tool_on(n) && (*n != "web" || cfg_web);
                Ln::dim(format!("{n:<6}{}", on_off(on)))
            })
            .collect();
        v.push(Ln::dim("aish tools <name> on|off · --save"));
        return v;
    };
    if !crate::config::SWITCHABLE_TOOLS.contains(&name.as_str()) {
        return vec![Ln::dim(format!(
            "no tool: {name} {}",
            did_you_mean(name, crate::config::SWITCHABLE_TOOLS, "run | files | web")
        ))];
    }
    let on = match state.as_deref() {
        Some("on") => true,
        Some("off") => false,
        other => {
            let shown = other.map_or_else(|| "on | off".to_owned(), |o| format!("{o}? on | off"));
            return vec![Ln::dim(format!("{name}: {shown}"))];
        }
    };
    llm.set_tool(name, on);
    let tail = saved_note(save, || save_tool(llm, name, on));
    vec![Ln::dim(format!("{name}: {} · {tail}", on_off(on)))]
}

fn bad_ref(cfg: &Config, r: &str) -> String {
    let mut aliases: Vec<&str> = Vec::new();
    for p in &cfg.providers {
        let mut a: Vec<&str> = p.models.keys().map(String::as_str).collect();
        a.sort_unstable();
        for x in a {
            if !aliases.contains(&x) {
                aliases.push(x);
            }
        }
    }
    match r.split_once('/') {
        Some((p, _)) if cfg.providers.iter().all(|x| x.id != p) => {
            let ps: Vec<&str> = cfg.providers.iter().map(|x| x.id.as_str()).collect();
            format!("no provider: {p} {}", did_you_mean(p, &ps, "no providers"))
        }
        Some((p, a)) => {
            let own: Vec<&str> = cfg
                .providers
                .iter()
                .find(|x| x.id == p)
                .map(|x| x.models.keys().map(String::as_str).collect())
                .unwrap_or_default();
            format!("no model {p}/{a} {}", did_you_mean(a, &own, "no models"))
        }
        None => match cfg.providers_with(r).as_slice() {
            [] => format!("no model: {r} {}", did_you_mean(r, &aliases, "no models")),
            ps => format!("{r}: on {} · use {}/{r}", ps.join(", "), ps[0]),
        },
    }
}

fn set_model(llm: &Llm, role: &str, r: &str) -> Vec<Ln> {
    if !matches!(role, "chat" | "complete") {
        let hint = did_you_mean(role, &["chat", "complete"], "chat | complete");
        return vec![Ln::dim(format!("no role: {role} {hint}"))];
    }
    let Some(cfg) = llm.config() else {
        return vec![Ln::dim("no model configured · aish config")];
    };
    let Ok(new) = cfg.resolve_ref(r, &Setting::Unset) else {
        return vec![Ln::dim(bad_ref(&cfg, r))];
    };
    let want = super::label(&new);
    // the model goes to the front, the rest stay as fallbacks
    let mut refs = vec![r.to_owned()];
    for old in cfg.role(role).map(|x| x.ids.clone()).unwrap_or_default() {
        let same = cfg
            .resolve_ref(&old, &Setting::Unset)
            .is_ok_and(|o| super::label(&o) == want);
        if !same {
            refs.push(old);
        }
    }
    let profile = cfg.profile.clone();
    let ok = persist(
        llm,
        |s| crate::config_edit::set_role(s, profile.as_deref(), role, &refs),
        |c| {
            // the whole list must read back as written
            c.role(role).is_some_and(|x| x.ids == refs)
                && c.resolve(role).is_ok_and(|x| super::label(&x) == want)
        },
    );
    let mut v = Vec::new();
    if ok {
        llm.clear_override(role);
    } else {
        llm.set_override(role, r);
        v.push(Ln::dim("session only: config unchanged"));
    }
    let shown = if ok { refs.join(" · ") } else { r.to_owned() };
    v.insert(0, Ln::dim(format!("{role} → {shown}")));
    v
}

/// Output of a non-status command.
pub fn run(llm: &Llm, cmd: &Cmd, width: usize) -> Vec<Ln> {
    match cmd {
        Cmd::Suggest(on) => {
            llm.suggest_on.store(*on, Ordering::Relaxed);
            vec![Ln::dim(format!("suggestions: {}", on_off(*on)))]
        }
        Cmd::Help => help_lines(width, llm.prefix()),
        Cmd::Models => models_lines(llm, width),
        Cmd::Model(role, r) => set_model(llm, role, r),
        Cmd::Profile(n) => profile_lines(llm, n.as_deref()),
        Cmd::Run(a, save) => run_lines(llm, a.as_deref(), *save),
        Cmd::Coach(a, save) => coach_lines(llm, a.as_deref(), *save),
        Cmd::Tools(a, save) => tools_lines(llm, a.as_ref(), *save),
        Cmd::Unknown(w) => {
            let mut v = Vec::new();
            if let Some(c) = closest(w, sub_names()) {
                v.push(Ln::dim(format!("unknown {w} · did you mean {c}?")));
            }
            v.push(Ln::dim(format!(
                "ask the model: {} <question>",
                llm.prefix()
            )));
            v.extend(help_lines(width, llm.prefix()));
            v
        }
        Cmd::Skills(None) => skills_lines(llm, width),
        Cmd::Status | Cmd::Config | Cmd::Memory | Cmd::Skills(_) | Cmd::Init | Cmd::Find(_) => {
            Vec::new()
        }
    }
}

/// Text for the input line that opens the config in the user's editor.
pub fn config_command(llm: &Llm) -> String {
    editor_command(llm.path())
}

/// `aish init` by the absolute path of this binary: a line starting with `aish`
/// would be intercepted again, so bash must run the program itself.
pub fn init_command() -> String {
    let exe = std::env::current_exe().unwrap_or_else(|_| "aish".into());
    format!("{} init", crate::shell::quote(&exe.to_string_lossy()))
}

/// Same for the model's memory file.
pub fn memory_command(llm: &Llm) -> String {
    editor_command(llm.memory_path().as_ref())
}

/// The editor command for a skill; a missing one starts from a stub.
pub fn skill_command(llm: &Llm, name: &str) -> Result<String, String> {
    use super::skills::{reserved, valid_name, STUB};
    let dir = llm.skills_dir().ok_or("no HOME")?;
    if !valid_name(name) {
        return Err("name: a-z, 0-9, -, up to 32 characters".into());
    }
    if reserved(name) {
        return Err(format!("{name} is a reserved name"));
    }
    let path = dir.join(format!("{name}.md"));
    crate::fsio::write_new(&path, STUB).map_err(|e| e.to_string())?;
    Ok(editor_command(Some(&path)))
}

/// One row per skill: sizes (line+body); a broken limit gets a ✗ and its reason
/// on a second row; then the catalog size. Names are cut to leave the sizes.
fn skills_lines(llm: &Llm, w: usize) -> Vec<Ln> {
    let Some((c, all)) = super::skills::load(llm) else {
        return vec![Ln::dim("skills: off")];
    };
    if all.is_empty() {
        return vec![Ln::dim("no skills · aish skills <name> makes one")];
    }
    let pins = llm.pinned.locked().clone();
    let head = |n: &str, dim: &str| {
        let mark = if pins.contains(n) { "◆ " } else { "" };
        let room = w.saturating_sub(chars(dim) + chars(mark));
        format!("{mark}{}", super::render::fit_line(n, room + 1))
    };
    let mut v = Vec::new();
    for s in &all {
        match &s.err {
            Some(e) => v.extend([
                Ln(head(&s.name, " ✗"), " ✗".into()),
                Ln::dim(format!("  {e}")),
            ]),
            None => {
                let d = format!(" {}+{}", chars(&s.line), chars(&s.body));
                v.push(Ln(head(&s.name, &d), d));
            }
        }
    }
    if pins.contains(super::skills::PIN_NEW) {
        v.push(Ln("◆ new-skill".into(), " built in".into()));
    }
    let ok: Vec<_> = all.iter().filter(|s| s.valid()).collect();
    let n = chars(&super::skills::catalog(&ok, &[], 0));
    let auto = if c.auto_on() { "auto" } else { "manual" };
    v.push(Ln::dim(format!("catalog {n} chars · {auto}")));
    v
}

fn editor_command(path: Option<&PathBuf>) -> String {
    let path = path.map(|p| p.display().to_string()).unwrap_or_default();
    let home = std::env::var("HOME").unwrap_or_default();
    let shown = match path.strip_prefix(&home) {
        Some(r) if !home.is_empty() && r.starts_with('/') => format!("~{r}"),
        _ => format!("'{path}'"),
    };
    format!("${{EDITOR:-vi}} {shown}")
}

fn probe(t: &Target) -> String {
    let t0 = Instant::now();
    let probed =
        t.ep.route()
            .and_then(|(base, key)| aish_llm::list_models(&base, &key, Duration::from_secs(1)));
    match probed {
        Ok(_) => format!("ok {}ms", t0.elapsed().as_millis()),
        Err(aish_llm::Error::Http { status, .. }) => format!("{status}"),
        Err(_) => "no answer".into(),
    }
}

/// One line per role (probed in parallel; fallbacks listed under it) and the
/// suggestions switch.
pub fn status_lines(llm: &Arc<Llm>) -> Vec<String> {
    let roles = ["chat", "complete"];
    let hs: Vec<_> = roles
        .iter()
        .map(|r| {
            let ts = llm.targets(r);
            let llm = llm.clone();
            let chat = *r == "chat";
            std::thread::spawn(move || {
                let first = ts.first()?;
                let mut line = format!("{} · {} · {}", first.label, first.ep.model, probe(first));
                if chat {
                    let w = super::compact::fmt_window(llm.window(first));
                    line.push_str(&format!(" · ctx {w}"));
                }
                let rest: Vec<&str> = ts[1..].iter().map(|t| t.label.as_str()).collect();
                Some((line, rest.join(" · ")))
            })
        })
        .collect();
    let mut v = Vec::new();
    for (r, h) in roles.iter().zip(hs) {
        match h.join().ok().flatten() {
            Some((body, rest)) => {
                v.push(format!("{r:<9}{body}"));
                if !rest.is_empty() {
                    v.push(format!("{:<9}↪ {rest}", ""));
                }
            }
            None => v.push(format!("{r:<9}not set")),
        }
    }
    let on = llm.suggest_on.load(Ordering::Relaxed);
    v.push(format!("suggestions: {}", on_off(on)));
    let pins: Vec<String> = llm.pinned.locked().iter().cloned().collect();
    if !pins.is_empty() {
        v.push(format!("skills: ◆ {}", pins.join(", ")));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_detection() {
        for t in [
            "aish",
            "aish status",
            "aish chat a/b",
            "aish off",
            "aish  config",
            "aish couch on --save",
            "aish modls",
        ] {
            assert!(is_aish_line(t), "{t}");
        }
        for t in [
            "llm",
            "llm chat x",
            "aish -c ls",
            "aishx",
            "echo aish",
            "aish foo",
            "aish run.sh",
            "aish ab",
        ] {
            assert!(!is_aish_line(t), "{t}");
        }
        for t in ["ai", "ai chat a/b", "ai  off", "ai config"] {
            assert!(is_short_line(t, Some("ai")), "{t}");
        }
        assert!(is_short_line("ai -h", Some("ai")));
        assert!(is_short_line("ai models", Some("ai")));
        for t in ["aix", "echo ai"] {
            assert!(!is_short_line(t, Some("ai")), "{t}");
        }
    }

    #[test]
    fn skill_command_makes_a_stub_and_refuses_bad_names() {
        let d = tempfile::TempDir::new().unwrap();
        let llm = Llm::at(d.path().join("config.yaml"));
        let c = skill_command(&llm, "deploy").unwrap();
        assert!(
            c.starts_with("${EDITOR:-vi} ") && c.contains("skills/deploy.md"),
            "{c}"
        );
        let f = d.path().join("skills/deploy.md");
        std::fs::write(&f, "mine\n").unwrap();
        skill_command(&llm, "deploy").unwrap();
        assert_eq!(std::fs::read_to_string(f).unwrap(), "mine\n");
        for bad in ["../x", "A", "all", "new-skill"] {
            assert!(skill_command(&llm, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parsing() {
        assert_eq!(parse("aish"), Cmd::Help);
        assert_eq!(parse("aish skills"), Cmd::Skills(None));
        assert_eq!(
            parse("ai skills deploy"),
            Cmd::Skills(Some("deploy".into()))
        );
        assert!(is_aish_line("aish skills") && is_aish_line("aish skils"));
        assert_eq!(parse("ai status"), Cmd::Status);
        assert_eq!(parse("ai modls"), Cmd::Unknown("modls".into()));
        assert_eq!(parse("ai тест"), Cmd::Unknown("тест".into()));
        assert_eq!(parse("ai как найти файлы"), Cmd::Unknown("как".into()));
        assert_eq!(
            parse("aish chat a/b"),
            Cmd::Model("chat".into(), "a/b".into())
        );
        assert_eq!(parse("aish chat"), Cmd::Help);
        assert_eq!(parse("ai model x"), Cmd::Model("chat".into(), "x".into()));
        assert_eq!(
            parse("ai model complete x"),
            Cmd::Model("complete".into(), "x".into())
        );
        assert_eq!(parse("ai model"), Cmd::Help);
        assert_eq!(parse("ai -h"), Cmd::Help);
        assert_eq!(parse("ai models"), Cmd::Models);
        assert_eq!(parse("ai profile"), Cmd::Profile(None));
        assert_eq!(parse("ai profile inet"), Cmd::Profile(Some("inet".into())));
        assert_eq!(parse("aish off"), Cmd::Suggest(false));
    }

    #[test]
    fn typos_and_closest() {
        assert!(is_short_line("ai write a poem", Some("ai")));
        assert_eq!(closest("chst", sub_names()), Some("chat"));
        assert_eq!(closest("modls", sub_names()), Some("models"));
        assert_eq!(closest("sta", sub_names()), Some("status"));
        assert_eq!(closest("тест", sub_names()), None);
        assert_eq!(closest("x", sub_names()), None);
        assert_eq!(parse("ai chst тест"), Cmd::Unknown("chst".into()));
    }

    #[test]
    fn help_fits_narrow_width() {
        for l in help_lines(33, '?') {
            assert!(chars(&l.0) + chars(&l.1) <= 33, "{l:?}");
        }
        assert!(help_lines(33, '?').len() > HELP.len());
        let all: String = help_lines(80, ',')
            .iter()
            .map(|l| format!("{}{}\n", l.0, l.1))
            .collect();
        assert!(all.contains(",c") && all.contains(", text") && !all.contains("?c"));
    }
}
