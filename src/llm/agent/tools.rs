//! The tools the model can call and their handlers.

use crate::blocks::{Block, BlockTracker};
use crate::config::RunMode;
use crate::fsio::write_atomic;
use crate::llm::allow::{plan, readable, run_plan, OUT_CAP, RUN_TIMEOUT};
use crate::llm::context::{self, trim_middle};
use crate::llm::find;
use crate::llm::mask::mask;
use crate::llm::render::{one_line, run_rows, unsafe_cmd};
use crate::llm::skills;
use crate::llm::web::{self, Web};
use crate::llm::Llm;
use crate::llm::Locked;
use aish_llm::ToolCall;
use serde_json::Value;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

pub(super) const FILE_LINES: usize = 200;
pub(super) const FILE_BYTES: usize = 32 * 1024;

/// One tool: the config switch that turns it off (`""`: always on), whether the
/// Ctrl-Q overlay may use it, and what the model sees.
pub(super) struct ToolSpec {
    pub(super) name: &'static str,
    pub(super) switch: &'static str,
    pub(super) overlay_ok: bool,
    pub(super) desc: &'static str,
    pub(super) schema: &'static str,
}

pub(super) const TOOLS: [ToolSpec; 13] = [
    ToolSpec {
        name: "memory",
        switch: "",
        overlay_ok: false,
        desc: "Replace your memory notes with this text. They persist across sessions and are shown to you every time: \
               keep only lasting facts about the user and their machines (preferences, hosts, paths), short.",
        schema: r#"{"type":"object","properties":{"content":{"type":"string"}},"required":["content"]}"#,
    },
    ToolSpec {
        name: "skill",
        switch: "",
        overlay_ok: false,
        desc: "Load a skill from the catalog in the context: a short note with how to do a task. Load it when it fits the question.",
        schema: r#"{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]}"#,
    },
    ToolSpec {
        name: "skill_save",
        switch: "",
        overlay_ok: false,
        desc: "Save a skill file: name (a-z, 0-9, -) and the whole text (the first line says when to use it).",
        schema: r#"{"type":"object","properties":{"name":{"type":"string"},"text":{"type":"string"}},"required":["name","text"]}"#,
    },
    ToolSpec {
        name: "run",
        switch: "run",
        overlay_ok: false,
        desc: "Run a shell command. Read-only commands (ls, cat, grep, git status, ...) run immediately and \
               their output is returned. Any other command is placed in the user's input line; the user runs it \
               and you receive its exit code and output.",
        schema: r#"{"type":"object","properties":{"command":{"type":"string"},"background":{"type":"boolean","description":"start as a background job (for long-running commands)"}},"required":["command"]}"#,
    },
    ToolSpec {
        name: "insert",
        switch: "",
        overlay_ok: false,
        desc: "Hand the user a command to run or edit themselves: after they agree it is placed in their input line, not executed. \
               If they run it you receive its exit code and output.",
        schema: r#"{"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}"#,
    },
    ToolSpec {
        name: "ask",
        switch: "",
        overlay_ok: false,
        desc: "Ask the user a question and wait for the answer; optionally with a short list of choices.",
        schema: r#"{"type":"object","properties":{"question":{"type":"string"},"choices":{"type":"array","items":{"type":"string"}}},"required":["question"]}"#,
    },
    ToolSpec {
        name: "read_block",
        switch: "",
        overlay_ok: true,
        desc: "Read the n-th most recent command block from the terminal history (1 = the last one): command, exit code, output \
               (a long output is cut in the middle; start_line/max_lines read a slice, at most 200 lines / 32 KB).",
        schema: r#"{"type":"object","properties":{"n":{"type":"integer","minimum":1},"start_line":{"type":"integer","minimum":1},"max_lines":{"type":"integer","minimum":1}},"required":["n"]}"#,
    },
    ToolSpec {
        name: "find",
        switch: "",
        overlay_ok: true,
        desc: "Search the terminal history (last 100 commands and their output) for text or a regex; returns `block N Lk: line` hits for read_block.",
        schema: r#"{"type":"object","properties":{"query":{"type":"string"},"regex":{"type":"boolean"}},"required":["query"]}"#,
    },
    ToolSpec {
        name: "jobs",
        switch: "",
        overlay_ok: true,
        desc: "List the shell's current background jobs.",
        schema: r#"{"type":"object","properties":{}}"#,
    },
    ToolSpec {
        name: "job_output",
        switch: "",
        overlay_ok: true,
        desc: "Tail of the log of a background job that was started with run(background=true).",
        schema: r#"{"type":"object","properties":{"id":{"type":"integer"},"lines":{"type":"integer"}},"required":["id"]}"#,
    },
    ToolSpec {
        name: "read_file",
        switch: "files",
        overlay_ok: false,
        desc: "Read a text file (at most 200 lines / 32 KB per call).",
        schema: r#"{"type":"object","properties":{"path":{"type":"string"},"start_line":{"type":"integer","minimum":1},"max_lines":{"type":"integer","minimum":1}},"required":["path"]}"#,
    },
    ToolSpec {
        name: "web_search",
        switch: "web",
        overlay_ok: true,
        desc: "Search the web; returns the top results (title, URL, snippet). Read-only; the query is sent to a search service.",
        schema: r#"{"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}"#,
    },
    ToolSpec {
        name: "web_read",
        switch: "web",
        overlay_ok: true,
        desc: "Fetch a web page (http/https) and return its readable text (up to ~12000 characters). Read-only.",
        schema: r#"{"type":"object","properties":{"url":{"type":"string"}},"required":["url"]}"#,
    },
];

pub(super) enum ToolOut {
    /// Result for the model and what to show to the user.
    Done { result: String, shown: String },
    /// Put into the input line; the turn pauses.
    Handoff { line: String, bg: Option<PathBuf> },
    /// `insert`: the user agrees, then it is put into the input line.
    Insert { line: String },
    /// `ask`: shown to the user; the turn pauses for the answer.
    Ask {
        question: String,
        choices: Vec<String>,
    },
    /// The model wants to run it in the user's bash (`run: ask|judge`).
    Run {
        line: String,
        bg: Option<PathBuf>,
        /// What the user is shown and the hard list judged.
        cmd: String,
        /// On the hard list.
        listed: bool,
    },
}

pub(super) struct Env<'a> {
    pub(super) llm: &'a Llm,
    pub(super) tracker: &'a Arc<Mutex<BlockTracker>>,
    pub(super) cancel: &'a AtomicBool,
    pub(super) overlay: bool,
    pub(super) web: Option<&'a Web>,
}

pub(super) fn cwd_of(tracker: &Arc<Mutex<BlockTracker>>) -> String {
    Some(tracker.locked().cwd().to_owned())
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| ".".to_owned())
}

/// Head and tail of `s` within `OUT_CAP` bytes.
pub(super) fn cap(s: &str) -> String {
    trim_middle(s.trim_end(), OUT_CAP)
}

pub(super) fn arg_str(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().map(str::to_owned)
}

pub(super) fn arg_u(v: &Value, k: &str) -> Option<usize> {
    v[k].as_u64()
        .map(|n| n as usize)
        .or_else(|| v[k].as_str().and_then(|s| s.parse::<usize>().ok()))
}

pub(super) fn short(cmd: &str, cols: usize) -> String {
    one_line(cmd, cols.saturating_sub(24).max(20))
}

/// `host/path…` of a URL, shortened.
pub(super) fn short_url(u: &str, cols: usize) -> String {
    let rest = u.split_once("://").map_or(u, |x| x.1);
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    short(rest.trim_end_matches('/'), cols)
}

pub(super) fn read_block(env: &Env, n: usize, start: Option<usize>, max: Option<usize>) -> String {
    let b = {
        let t = env.tracker.locked();
        let bl = t.blocks();
        (n >= 1 && n <= bl.len())
            .then(|| bl.last(n).next().cloned())
            .flatten()
    };
    match b {
        Some(b) => show_block(&b, start, max.unwrap_or(FILE_LINES)),
        None => format!("error: no block number {n}"),
    }
}

/// A block for the model: all of it (middle cut when long) or lines from `start`.
pub(super) fn show_block(b: &Block, start: Option<usize>, max: usize) -> String {
    let lines: Vec<&str> = b.output.lines().collect();
    let total = lines.len();
    let head = format!(
        "command: {}\nexit: {}\ncwd: {}\n",
        b.command,
        context::exit_str(b.exit_code),
        b.cwd
    );
    let Some(a) = start.map(|a| a.max(1)) else {
        let text = b.output.trim_end();
        let n = text.chars().count();
        let cut = if n > OUT_CAP {
            let line = |c: usize| text.chars().take(c).filter(|&ch| ch == '\n').count() + 1;
            let (h, t) = (OUT_CAP / 3, n - (OUT_CAP - OUT_CAP / 3));
            format!(
                " (middle trimmed: use start_line to read lines {}..{})",
                line(h),
                line(t)
            )
        } else {
            String::new()
        };
        return format!("{head}lines: {total}{cut}\noutput:\n{}", cap(&b.output));
    };
    if a > total {
        return format!("{head}error: the output has {total} lines");
    }
    let mut out = String::new();
    let mut last = a - 1;
    for l in lines.iter().skip(a - 1).take(max.clamp(1, FILE_LINES)) {
        if !out.is_empty() && out.len() + l.len() >= FILE_BYTES {
            break;
        }
        out.push_str(&trim_middle(l, FILE_BYTES));
        out.push('\n');
        last += 1;
    }
    format!(
        "{head}lines {a}-{last} of {total}\noutput:\n{}",
        out.trim_end()
    )
}

pub(super) fn expand(path: &str, cwd: &str) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    let p = match path.strip_prefix("~/") {
        Some(r) if !home.is_empty() => PathBuf::from(&home).join(r),
        _ if path == "~" && !home.is_empty() => PathBuf::from(&home),
        _ => PathBuf::from(path),
    };
    if p.is_absolute() {
        p
    } else {
        PathBuf::from(cwd).join(p)
    }
}

/// Why `read_file` refused: a short label for the user, the message for the model.
#[derive(Debug)]
pub struct ReadErr {
    why: &'static str,
    msg: String,
}

pub(super) fn refuse(why: &'static str, msg: String) -> ReadErr {
    ReadErr { why, msg }
}

/// Lines `start..start+max` of the file at `path` (read-only, capped).
pub fn read_file(path: &str, cwd: &str, start: usize, max: usize) -> Result<String, ReadErr> {
    let secret = || {
        refuse(
            "secret file",
            format!("refused: {path} looks like a secret file"),
        )
    };
    let cannot = |e: std::io::Error| refuse("cannot read", format!("cannot read {path}: {e}"));
    if !readable(path, cwd) {
        return Err(secret());
    }
    let real = std::fs::canonicalize(expand(path, cwd)).map_err(cannot)?;
    if !std::fs::metadata(&real).map_err(cannot)?.is_file() {
        return Err(refuse(
            "not a file",
            format!("{path} is not a regular file"),
        ));
    }
    let mut data = Vec::new();
    std::fs::File::open(&real)
        .and_then(|f| f.take(4 * 1024 * 1024).read_to_end(&mut data))
        .map_err(cannot)?;
    if data[..data.len().min(1024)].contains(&0) {
        return Err(refuse("binary file", format!("{path} is a binary file")));
    }
    let text = String::from_utf8_lossy(&data);
    let all: Vec<&str> = text.lines().collect();
    let start = start.max(1);
    let max = max.clamp(1, FILE_LINES);
    let mut out = String::new();
    let mut last = start - 1;
    for (i, l) in all.iter().enumerate().skip(start - 1).take(max) {
        if out.len() + l.len() + 1 > FILE_BYTES {
            break;
        }
        out.push_str(l);
        out.push('\n');
        last = i + 1;
    }
    out.push_str(&format!("[lines {start}-{last} of {}]", all.len()));
    Ok(out)
}

/// `~/...` when under $HOME, else a quoted absolute path.
pub(super) fn shell_path(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().into_owned();
    let home = std::env::var("HOME").unwrap_or_default();
    match s.strip_prefix(&home) {
        Some(r) if !home.is_empty() && r.starts_with('/') && !r.contains(['\'', ' ']) => {
            format!("~{r}")
        }
        _ => crate::shell::quote(&s),
    }
}

pub(super) fn done(result: impl Into<String>, shown: impl Into<String>) -> ToolOut {
    ToolOut::Done {
        result: result.into(),
        shown: shown.into(),
    }
}

pub(super) fn exec_tool(env: &Env, call: &ToolCall, cols: usize) -> ToolOut {
    let v: Value = serde_json::from_str(&call.arguments).unwrap_or_default();
    if let Some(spec) = TOOLS.iter().find(|s| s.name == call.name) {
        if env.overlay && !spec.overlay_ok {
            return done(
                "error: not available now: a program is running, possibly on another machine",
                format!("{} unavailable", call.name),
            );
        }
        if !spec.switch.is_empty() && !env.llm.tool_on(spec.switch) {
            return done(
                format!("error: the {} tool is turned off by the user", call.name),
                format!("{} is off", call.name),
            );
        }
    }
    match call.name.as_str() {
        "web_search" => tool_web(env, true, &v, cols),
        "web_read" => tool_web(env, false, &v, cols),
        "run" => tool_run(env, &v, cols),
        "insert" => tool_insert(&v, cols),
        "ask" => tool_ask(&v),
        "read_block" => {
            let n = arg_u(&v, "n").unwrap_or(1);
            let (start, max) = (arg_u(&v, "start_line"), arg_u(&v, "max_lines"));
            done(read_block(env, n, start, max), format!("read_block {n}"))
        }
        "find" => {
            let q = arg_str(&v, "query").unwrap_or_default();
            let re = v["regex"].as_bool().unwrap_or(false);
            let r = find::tool_text(env.tracker.locked().blocks().newest_first(), &q, re);
            done(r, format!("find {}", short(&q, cols)))
        }
        "jobs" => done(env.llm.jobs.locked().describe(), "jobs"),
        "job_output" => tool_job_output(env, &v),
        "read_file" => tool_read_file(env, &v, cols),
        "memory" => tool_memory(env.llm, &v),
        "skill" => tool_skill(env.llm, &v),
        "skill_save" => tool_skill_save(env.llm, &v),
        other => done(
            format!("error: unknown tool {other}"),
            format!("unknown tool {other}"),
        ),
    }
}

pub(super) fn tool_web(env: &Env, search: bool, v: &Value, cols: usize) -> ToolOut {
    let Some(w) = env.web else {
        return done("error: web tools are off", "web is off");
    };
    let arg = arg_str(v, if search { "query" } else { "url" }).unwrap_or_default();
    let r = if search {
        web::search(w, &arg, env.cancel)
    } else {
        web::read(w, &arg, env.cancel)
    };
    match r {
        Ok(o) if search => done(
            o.text,
            format!("↗ search: {} · {}", short(&o.shown, cols), o.backend),
        ),
        Ok(o) => done(
            o.text,
            format!("↗ {} · {}", short_url(&o.shown, cols), o.backend),
        ),
        Err(e) => {
            let reason: String = e.chars().take(80).collect();
            done(format!("error: {e}"), format!("↗ failed: {reason}"))
        }
    }
}

/// A command the user could not review properly is refused.
pub(super) fn refuse_cmd(cmd: &str, cols: usize) -> Option<ToolOut> {
    if unsafe_cmd(cmd) {
        return Some(done(
            "error: the command contains control characters and was refused",
            "command with control characters rejected",
        ));
    }
    if cmd.chars().count() > 1000 || run_rows(cmd, cols as u16) > 12 {
        return Some(done(
            "error: command too long to review: split it into smaller commands",
            "command too long to review",
        ));
    }
    None
}

pub(super) fn tool_insert(v: &Value, cols: usize) -> ToolOut {
    let Some(line) = arg_str(v, "command").filter(|c| !c.trim().is_empty()) else {
        return done("error: missing command", "insert: ?");
    };
    refuse_cmd(&line, cols).unwrap_or(ToolOut::Insert { line })
}

pub(super) fn memory_text(llm: &Llm) -> Option<String> {
    let t = std::fs::read_to_string(llm.memory_path()?).ok()?;
    (!t.trim().is_empty()).then(|| t.trim_end().to_owned())
}

/// What a rewrite changed, by lines (longest common subsequence):
/// "+2 lines", "-1 line", "-3 +23 lines" or "unchanged".
pub(super) fn line_delta(old: &str, new: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let mut row = vec![0usize; b.len() + 1];
    for x in &a {
        let mut diag = 0;
        for (j, y) in b.iter().enumerate() {
            let up = row[j + 1];
            row[j + 1] = if x == y { diag + 1 } else { up.max(row[j]) };
            diag = up;
        }
    }
    let (del, add) = (a.len() - row[b.len()], b.len() - row[b.len()]);
    let lines = |n: usize| if n == 1 { "line" } else { "lines" };
    match (del, add) {
        (0, 0) => "unchanged".into(),
        (0, n) => format!("+{n} {}", lines(n)),
        (n, 0) => format!("-{n} {}", lines(n)),
        (d, n) => format!("-{d} +{n} lines"),
    }
}

pub(super) fn tool_memory(llm: &Llm, v: &Value) -> ToolOut {
    let (Some(limit), Some(content), Some(path)) = (
        llm.config().and_then(|c| c.memory_limit()),
        arg_str(v, "content"),
        llm.memory_path(),
    ) else {
        return done("error: memory is off", "memory is off");
    };
    let n = content.chars().count();
    if n > limit {
        return done(
            format!("error: too long: now {n}, limit {limit} characters; rewrite it shorter"),
            "memory: too long",
        );
    }
    if mask(&content) != content {
        return done(
            "error: looks like a secret; never store secrets",
            "memory: refused",
        );
    }
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    match write_atomic(&path, &content, Some(0o600)) {
        Ok(()) => done(
            format!("saved ({n} characters)"),
            format!("memory ({})", line_delta(&old, &content)),
        ),
        Err(e) => done(format!("error: {e}"), "memory: failed"),
    }
}

pub(super) fn tool_skill(llm: &Llm, v: &Value) -> ToolOut {
    let name = arg_str(v, "name").unwrap_or_default();
    match skills::tool_load(llm, &name) {
        Ok(body) => done(body, format!("◆ {name}")),
        Err(e) => done(format!("error: {e}"), format!("◆ {name}: {e}")),
    }
}

pub(super) fn tool_skill_save(llm: &Llm, v: &Value) -> ToolOut {
    let (name, text) = (
        arg_str(v, "name").unwrap_or_default(),
        arg_str(v, "text").unwrap_or_default(),
    );
    let fail = |e: &str| done(format!("error: {e}"), format!("◆ not saved: {e}"));
    let (Some(l), Some(dir)) = (skills::loaded(llm), llm.skills_dir()) else {
        return fail("skills are off");
    };
    if !llm.pinned.locked().contains(skills::PIN_NEW) {
        return fail("not available: the user has not loaded @new-skill");
    }
    if !skills::valid_name(&name) {
        return fail("name: a-z, 0-9, -, up to 32 characters");
    }
    if let Some(e) = skills::Skill::parse(&name, &text, &l.0).err {
        return fail(&format!("{e}; rewrite it"));
    }
    let path = dir.join(format!("{name}.md"));
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let saved =
        std::fs::create_dir_all(&dir).and_then(|()| write_atomic(&path, &text, Some(0o600)));
    skills::refresh(llm);
    match saved {
        Ok(()) => done(
            "saved",
            format!("◆ saved {name} ({})", line_delta(&old, &text)),
        ),
        Err(e) => fail(&e.to_string()),
    }
}

pub(super) fn tool_ask(v: &Value) -> ToolOut {
    let Some(question) = arg_str(v, "question").filter(|q| !q.trim().is_empty()) else {
        return done("error: missing question", "ask: ?");
    };
    let choices = v["choices"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| c.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    ToolOut::Ask { question, choices }
}

/// A read-only command runs on the spot; anything else is handed to the user.
pub(super) fn tool_run(env: &Env, v: &Value, cols: usize) -> ToolOut {
    let Some(cmd) = arg_str(v, "command").filter(|c| !c.trim().is_empty()) else {
        return done("error: missing command", "run: ?");
    };
    let bg = v["background"].as_bool().unwrap_or(false);
    let cwd = cwd_of(env.tracker);
    let read_only = if bg {
        None
    } else {
        plan(&cmd, &env.llm.allow(), &cwd)
    };
    if let Some(pl) = read_only {
        let (out, code, timed_out) = run_plan(&pl, &cwd, env.cancel);
        let lines = out.lines().count();
        let tail = if timed_out {
            format!(" · timeout {} s", RUN_TIMEOUT.as_secs())
        } else if code != Some(0) {
            format!(" · exit {}", context::exit_str(code))
        } else {
            format!(" · {lines} lines")
        };
        let result = format!(
            "exit: {}\n{}",
            if timed_out {
                "timeout after 10 s".to_owned()
            } else {
                code.map_or("?".into(), |c| c.to_string())
            },
            cap(&out)
        );
        return done(result, format!("$ {}{tail}", short(&cmd, cols)));
    }
    if let Some(refused) = refuse_cmd(&cmd, cols) {
        return refused;
    }
    let listed = crate::llm::hard::on_hard_list(&cmd);
    let (line, bgj) = if bg {
        let Some(dir) = crate::shell::state_dir().map(|d| d.join("jobs")) else {
            return done("error: no state directory", "run: no HOME");
        };
        let _ = std::fs::create_dir_all(&dir);
        let n = {
            let mut j = env.llm.jobs.locked();
            j.seq += 1;
            j.seq
        };
        // unique across sessions too
        let n = format!("{}-{n}", std::process::id());
        let log = dir.join(format!("{n}.log"));
        let line = format!("{} &>{} &", cmd.trim_end(), shell_path(&log));
        (line, Some(log))
    } else {
        (cmd.clone(), None)
    };
    if env.llm.run_mode() == RunMode::Off {
        return ToolOut::Handoff { line, bg: bgj };
    }
    ToolOut::Run {
        line,
        bg: bgj,
        cmd: if bg {
            format!("{} &", cmd.trim_end())
        } else {
            cmd
        },
        listed,
    }
}

pub(super) fn tool_job_output(env: &Env, v: &Value) -> ToolOut {
    let id = arg_u(v, "id").unwrap_or(0) as u32;
    let lines = arg_u(v, "lines").unwrap_or(40).clamp(1, 500);
    let log = env.llm.jobs.locked().log_of(id);
    let r = match log {
        None => {
            format!("error: job {id} has no log (only jobs started with run(background=true) do)")
        }
        Some(p) => match std::fs::read_to_string(&p) {
            Ok(s) => {
                let all: Vec<&str> = s.lines().collect();
                let from = all.len().saturating_sub(lines);
                cap(&all[from..].join("\n"))
            }
            Err(e) => format!("error: cannot read the log: {e}"),
        },
    };
    done(r, format!("job_output {id}"))
}

pub(super) fn tool_read_file(env: &Env, v: &Value, cols: usize) -> ToolOut {
    let Some(path) = arg_str(v, "path") else {
        return done("error: missing path", "read_file: ?");
    };
    let cwd = cwd_of(env.tracker);
    let start = arg_u(v, "start_line").unwrap_or(1);
    let max = arg_u(v, "max_lines").unwrap_or(FILE_LINES);
    match read_file(&path, &cwd, start, max) {
        Ok(s) => {
            let n = s.lines().count().saturating_sub(1);
            done(s, format!("read_file {} · {n} lines", short(&path, cols)))
        }
        // reason first: on a narrow screen the path gets cut, not it
        Err(e) => done(
            format!("error: {}", e.msg),
            format!("read_file refused: {} · {}", e.why, short(&path, cols)),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_delta_counts_removed_and_added_lines() {
        assert_eq!(line_delta("", "a\nb\n"), "+2 lines");
        assert_eq!(line_delta("a\nb", "a"), "-1 line");
        assert_eq!(line_delta("a\nb\nc", "a\nx\nc\nd"), "-1 +2 lines");
        assert_eq!(line_delta("a\nb", "b\na"), "-1 +1 lines");
        assert_eq!(line_delta("a\n", "a"), "unchanged");
    }

    #[test]
    fn show_block_slices_and_marks_the_cut() {
        let mut b = Block {
            command: "seq".into(),
            output: (1..=500).map(|i| format!("l{i}\n")).collect(),
            exit_code: Some(0),
            cwd: "/".into(),
            duration: Default::default(),
        };
        let s = show_block(&b, Some(10), 3);
        assert!(
            s.contains("lines 10-12 of 500\noutput:\nl10\nl11\nl12"),
            "{s}"
        );
        assert!(show_block(&b, None, 200).contains("lines: 500\noutput:"));
        b.output = (1..=20000).map(|i| format!("line number {i}\n")).collect();
        let s = show_block(&b, None, 200);
        assert!(
            s.contains("lines: 20000 (middle trimmed: use start_line to read lines "),
            "{s}"
        );
        assert!(show_block(&b, Some(19999), 200).contains("lines 19999-20000 of 20000"));
        assert!(show_block(&b, Some(20001), 200).ends_with("error: the output has 20000 lines"));
        b.output = "x".repeat(40_000);
        assert!(show_block(&b, Some(1), 200).contains("lines 1-1 of 1\noutput:\nxxx"));
    }

    #[test]
    fn read_file_refuses_secrets_and_caps() {
        let d = tempfile::TempDir::new().unwrap();
        let cwd = d.path().to_str().unwrap();
        std::fs::write(d.path().join(".env"), "TOKEN=x\n").unwrap();
        std::fs::write(d.path().join("k.pem"), "KEY\n").unwrap();
        std::fs::create_dir(d.path().join(".ssh")).unwrap();
        std::fs::write(d.path().join(".ssh/id"), "k").unwrap();
        std::fs::write(d.path().join("link"), "x").unwrap();
        std::os::unix::fs::symlink(d.path().join(".env"), d.path().join("sneaky")).unwrap();
        for p in [
            ".env",
            "k.pem",
            ".ssh/id",
            "sneaky",
            "~/.ssh/id_rsa",
            "~/.netrc",
        ] {
            let e = read_file(p, cwd, 1, 10).unwrap_err().msg;
            assert!(
                e.contains("refused") || e.contains("cannot read"),
                "{p}: {e}"
            );
        }
        // same answer as `run cat`: another process's files are refused
        for p in ["/proc/1/status", "/proc/self/stack"] {
            assert_eq!(
                read_file(p, cwd, 1, 10).unwrap_err().why,
                "secret file",
                "{p}"
            );
        }
        assert!(read_file("sneaky", cwd, 1, 10)
            .unwrap_err()
            .msg
            .contains("refused"));
        assert_eq!(
            read_file("link", cwd, 1, 10).unwrap(),
            "x\n[lines 1-1 of 1]"
        );
        let big: String = (1..=500).map(|i| format!("line{i}\n")).collect();
        std::fs::write(d.path().join("big"), big).unwrap();
        let r = read_file("big", cwd, 10, 1000).unwrap();
        assert!(
            r.starts_with("line10\n") && r.ends_with("[lines 10-209 of 500]"),
            "{r}"
        );
        std::fs::write(d.path().join("bin"), [0u8, 1, 2]).unwrap();
        assert!(read_file("bin", cwd, 1, 5).unwrap_err().why == "binary file");
    }
}
