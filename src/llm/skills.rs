//! Skills: short notes in `~/.config/aish/skills/<name>.md`. The first
//! non-empty line is the catalog line, the rest is the body.

use std::collections::HashSet;
use std::sync::Arc;

use super::mask::mask;
use super::Llm;
use crate::config::SkillsCfg;

/// Built in; only loaded by hand (`@new-skill`). `{desc}` and `{body}` are the limits.
pub const NEW_SKILL: &str = "Help the user write a skill: a short note for one task, kept in a file. \
Form: the first line is `when: <topic>: <the words the user types>`, at most {desc} characters after `when:`, \
e.g. `when: free disk space: df, du, what fills the disk`; the rest is the body (at most {body} characters). \
No markdown. Write imperatives, one fact per line, exact commands. \
Never include secrets. Ask what is missing, then call skill_save(name, text); \
name is a-z, 0-9, - (up to 32 characters), text is the whole file.";

pub const STUB: &str = "when: <topic: the words you type>\n\
one fact or command per line, imperative\n";

pub struct Skill {
    pub name: String,
    pub line: String,
    pub body: String,
    /// Which limit is broken (`body 2400/2000`).
    pub err: Option<String>,
}

pub fn reserved(n: &str) -> bool {
    matches!(n, "all" | "new-skill")
}

pub fn valid_name(n: &str) -> bool {
    (1..=32).contains(&n.len())
        && n.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Skill {
    pub fn parse(name: &str, text: &str, c: &SkillsCfg) -> Skill {
        let t = text.trim_start();
        let (first, body) = t.split_once('\n').unwrap_or((t, ""));
        let when = first.trim().strip_prefix("when:");
        let (line, body) = (when.unwrap_or("").trim().to_owned(), body.trim().to_owned());
        let (d, b) = (line.chars().count(), body.chars().count());
        let err = if reserved(name) {
            Some("reserved name".into())
        } else if when.is_none() {
            Some("first line must be \"when: …\"".into())
        } else if d == 0 {
            Some("empty".into())
        } else if d > c.desc {
            Some(format!("line {d}/{}", c.desc))
        } else if b > c.body {
            Some(format!("body {b}/{}", c.body))
        } else if mask(text) != text {
            Some("looks like a secret".into())
        } else {
            None
        };
        Skill {
            name: name.into(),
            line,
            body,
            err,
        }
    }
}

pub type Loaded = (SkillsCfg, Vec<Skill>);

/// The files as read at the start of the question (`None`: `skills: off`).
pub fn loaded(llm: &Llm) -> Option<Arc<Loaded>> {
    let mut c = llm.skills.lock().ok()?;
    if c.is_none() {
        *c = load(llm).map(Arc::new);
    }
    c.clone()
}

/// Forget the read files: a new question (or a saved skill) reads them again.
pub fn refresh(llm: &Llm) {
    if let Ok(mut c) = llm.skills.lock() {
        *c = None;
    }
}

/// Every `.md` file in the folder by name (a bad name or an unreadable file
/// is listed with its error); `None` when `skills: off`.
pub fn load(llm: &Llm) -> Option<(SkillsCfg, Vec<Skill>)> {
    let cfg = llm.config()?.skills()?;
    let bad = |n: &str, e: &str| Skill {
        name: n.into(),
        line: String::new(),
        body: String::new(),
        err: Some(e.into()),
    };
    let mut v: Vec<Skill> = std::fs::read_dir(llm.skills_dir()?)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_str()?.strip_suffix(".md")?.to_owned();
            Some(match std::fs::read_to_string(&p) {
                _ if !valid_name(&name) => bad(&name, "bad name"),
                Ok(t) => Skill::parse(&name, &t, &cfg),
                Err(_) => bad(&name, "unreadable"),
            })
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    Some((cfg, v))
}

/// Lowercase words cut to 5 characters (so word forms match).
fn words(s: &str) -> HashSet<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase().chars().take(5).collect())
        .collect()
}

/// `name: line` rows; with `pick > 0` only the `pick` best matches for `query`
/// in full, the rest as `more: a, b`.
pub fn catalog(ok: &[&Skill], query: &str, pick: usize) -> String {
    let row = |s: &&Skill| format!("{}: {}", s.name, s.line);
    if pick == 0 || ok.len() <= pick {
        return ok.iter().map(row).collect::<Vec<_>>().join("\n");
    }
    let q = words(query);
    let mut r = ok.to_vec();
    r.sort_by_key(|s| {
        std::cmp::Reverse(
            words(&format!("{} {}", s.name, s.line))
                .intersection(&q)
                .count(),
        )
    });
    let more: Vec<&str> = r[pick..].iter().map(|s| s.name.as_str()).collect();
    let mut rows: Vec<String> = r[..pick].iter().map(row).collect();
    rows.push(format!("more: {}", more.join(", ")));
    rows.join("\n")
}

/// The catalog for the dynamic context (`auto: on` and a valid skill only).
pub fn context(llm: &Llm, q: &str, cwd: &str) -> String {
    let Some(l) = loaded(llm).filter(|l| l.0.auto_on()) else {
        return String::new();
    };
    let (c, all) = &*l;
    let ok: Vec<&Skill> = all.iter().filter(|s| s.err.is_none()).collect();
    match ok.is_empty() {
        true => String::new(),
        false => format!(
            "skills (when the task matches one, call skill first: it holds the steps to follow):\n{}\n",
            catalog(&ok, &format!("{q} {cwd}"), c.pick)
        ),
    }
}

/// The pinned skills for the system prompt (empty when none).
pub fn pinned_text(llm: &Llm, c: &SkillsCfg, all: &[Skill]) -> String {
    let pins = llm.pinned.lock().map(|p| p.clone()).unwrap_or_default();
    let body = |n: &String| match n.as_str() {
        "new-skill" => Some(
            NEW_SKILL
                .replace("{desc}", &c.desc.to_string())
                .replace("{body}", &c.body.to_string()),
        ),
        _ => all
            .iter()
            .find(|s| &s.name == n && s.err.is_none())
            .map(|s| s.body.clone()),
    };
    let t: String = pins
        .iter()
        .filter_map(|n| Some(format!("\n## {n}\n{}", body(n)?)))
        .collect();
    match t.is_empty() {
        true => t,
        false => format!("\n\nLoaded skills (the user's notes, follow them when they apply):{t}"),
    }
}

/// Leading `@name`, `@-name` (pinned) and `@all`, `@-all` tokens of a question
/// pin or unpin skills. Returns what is left of the question (`None`: nothing
/// to send) and the dim rows to print; `None` when there is nothing to do. An
/// unknown leading `@name` stays in the question with a note.
pub fn attach(llm: &Llm, q: &str, tools: bool) -> Option<(Option<String>, Vec<String>)> {
    if !q.trim_start().starts_with('@') {
        return None;
    }
    let loaded = loaded(llm)?;
    let all = &loaded.1;
    let mut pins = llm.pinned.lock().ok()?;
    let (mut rest, mut on, mut off, mut notes, mut seen) = (q, vec![], vec![], vec![], false);
    loop {
        let t = rest.trim_start();
        let (w, r) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
        let Some(n) = w.strip_prefix('@') else { break };
        if let Some(x) = n
            .strip_prefix('-')
            .filter(|x| *x == "all" || pins.contains(*x))
        {
            let names: Vec<String> = if x == "all" {
                pins.iter().cloned().collect()
            } else {
                vec![x.into()]
            };
            for x in names {
                pins.remove(&x);
                off.push(x);
            }
        } else if n == "all" || n == "new-skill" || all.iter().any(|s| s.name == n) {
            let names: Vec<&str> = match n {
                "all" => all
                    .iter()
                    .filter(|s| s.err.is_none())
                    .map(|s| s.name.as_str())
                    .collect(),
                n => vec![n],
            };
            for x in names {
                match all
                    .iter()
                    .find(|s| s.name == x)
                    .filter(|_| x != "new-skill")
                {
                    Some(Skill { err: Some(e), .. }) => notes.push(format!("{e}: {x}")),
                    None if !tools => notes.push("new-skill needs a model with tools".into()),
                    _ if pins.insert(x.into()) => on.push(x.to_owned()),
                    _ => {}
                }
            }
        } else {
            if valid_name(n) {
                notes.push(format!("no skill {n}"));
            }
            break;
        }
        rest = r;
        seen = true;
    }
    if !seen && notes.is_empty() {
        return None;
    }
    let mut rows = Vec::new();
    for (verb, v) in [("loaded", on), ("unloaded", off)] {
        if !v.is_empty() {
            rows.push(format!("◆ {verb} {}", v.join(", ")));
        }
    }
    rows.extend(notes.into_iter().map(|n| format!("◆ {n}")));
    if rows.is_empty() {
        let p: Vec<_> = pins.iter().cloned().collect();
        rows.push(match p.is_empty() {
            true => "◆ no skills loaded".into(),
            false => format!("◆ already loaded: {}", p.join(", ")),
        });
    }
    let q = rest.trim();
    Some(((!q.is_empty()).then(|| q.to_owned()), rows))
}

/// The `skill` tool: the body (marked, so that it can expire), or a note when
/// it is already there.
pub fn tool_load(llm: &Llm, name: &str) -> Result<String, String> {
    let l = loaded(llm)
        .filter(|l| l.0.auto_on())
        .ok_or("skills are off")?;
    let s = l.1.iter().find(|s| s.name == name).ok_or("no such skill")?;
    if let Some(e) = &s.err {
        return Err(format!("{name}: {e}"));
    }
    if llm.pinned.lock().is_ok_and(|p| p.contains(name)) {
        return Ok(format!("{name} is already loaded in the system prompt"));
    }
    let mut a = llm.auto_skills.lock().map_err(|_| "busy")?;
    if a.1.contains_key(name) {
        return Ok(format!("{name} is already loaded above"));
    }
    let q = a.0;
    a.1.insert(name.into(), q);
    Ok(format!("[skill {name}]\n{}", s.body))
}

/// At the start of a question: count it, forget loads that never reached the
/// stored conversation (a cancelled turn), and replace the bodies the model
/// loaded `keep` questions ago with a stub there.
pub fn expire(llm: &Llm) {
    let keep = llm.config().and_then(|c| c.skills()).map_or(2, |c| c.keep);
    let (Ok(mut a), Ok(mut convo)) = (llm.auto_skills.lock(), llm.convo.lock()) else {
        return;
    };
    a.0 += 1;
    let n = a.0;
    let held: HashSet<String> = convo
        .iter()
        .flat_map(|m| &m.parts)
        .filter_map(|p| match p {
            aish_llm::Part::ToolResult { content, .. } => Some(
                content
                    .strip_prefix("[skill ")?
                    .split_once("]\n")?
                    .0
                    .to_owned(),
            ),
            _ => None,
        })
        .collect();
    a.1.retain(|k, _| held.contains(k));
    let old: Vec<String> =
        a.1.iter()
            .filter(|(_, &j)| n - j >= keep)
            .map(|(k, _)| k.clone())
            .collect();
    for name in old {
        a.1.remove(&name);
        let head = format!("[skill {name}]\n");
        for p in convo.iter_mut().flat_map(|m| m.parts.iter_mut()) {
            if let aish_llm::Part::ToolResult { content, .. } = p {
                if content.starts_with(&head) {
                    *content = format!("[skill {name} unloaded; call skill again if needed]");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sk(name: &str, text: &str) -> Skill {
        Skill::parse(
            name,
            text,
            &SkillsCfg {
                desc: 20,
                body: 30,
                ..Default::default()
            },
        )
    }

    #[test]
    fn parse_splits_line_and_body_and_checks_limits() {
        let s = sk("a", "\n when:  deploy it \nline one\nline two\n");
        assert_eq!(
            (s.line.as_str(), s.body.as_str()),
            ("deploy it", "line one\nline two")
        );
        assert!(s.err.is_none());
        assert_eq!(
            sk("a", &format!("when: {}", "x".repeat(21))).err.as_deref(),
            Some("line 21/20")
        );
        assert_eq!(
            sk("a", &format!("when: x\n{}", "y".repeat(31)))
                .err
                .as_deref(),
            Some("body 31/30")
        );
        assert_eq!(sk("a", "when: \n").err.as_deref(), Some("empty"));
        assert_eq!(
            sk("a", "deploy it\nbody").err.as_deref(),
            Some("first line must be \"when: …\"")
        );
        assert_eq!(
            sk("a", "when: x\nexport API_KEY=abc1").err.as_deref(),
            Some("looks like a secret")
        );
    }

    #[test]
    fn the_builtin_note_is_short() {
        assert!(NEW_SKILL.len() < 800 && STUB.lines().count() == 2);
    }

    #[test]
    fn names() {
        assert!(valid_name("deploy-2") && valid_name(&"a".repeat(32)));
        for n in ["", "Deploy", "a_b", "a.b", "ключ", &"a".repeat(33)] {
            assert!(!valid_name(n), "{n}");
        }
    }

    #[test]
    fn reserved_names_are_invalid() {
        assert_eq!(sk("all", "when: x").err.as_deref(), Some("reserved name"));
        assert_eq!(
            sk("new-skill", "when: x").err.as_deref(),
            Some("reserved name")
        );
    }

    #[test]
    fn pick_shows_the_best_in_full_and_the_rest_by_name() {
        let all = [
            sk("backup", "when: nightly backups of the NAS"),
            sk("deploy", "when: deploy this site: staging"),
            sk("vpn", "when: connect the office vpn"),
        ];
        let ok: Vec<&Skill> = all.iter().collect();
        let full = catalog(&ok, "", 0);
        assert_eq!(full.lines().count(), 3);
        assert!(full.starts_with("backup: nightly"));
        let c = catalog(&ok, "Deploying the site /srv", 1);
        assert_eq!(c, "deploy: deploy this site: staging\nmore: backup, vpn");
        // words are cut to 5 characters: "бэкапы" matches "бэкап"
        let ru = [
            sk("a", "when: бэкап сервера"),
            sk("b", "when: деплой сайта"),
        ];
        let ok: Vec<&Skill> = ru.iter().collect();
        assert!(catalog(&ok, "сделай бэкапы", 1).starts_with("a: "));
        assert_eq!(catalog(&ok, "x", 2).lines().count(), 2);
    }
}
