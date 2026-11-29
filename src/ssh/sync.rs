//! What `aish ssh` puts on the server (a rewritten config, memory, skills) and
//! what comes back from there. Both ways are one tar stream through the
//! master; what comes back is read in memory, never extracted, and only
//! `memory.md` and `skills/<name>.md` (regular files, size-capped) are taken.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use serde_norway::Value;

use super::{dim, Master};
use crate::update::sha256_hex;

const MAX_FILE: u64 = 256 << 10;
const MAX_TOTAL: u64 = 2 << 20;
/// The top-level keys of the config; anything else is not passed on.
const KNOWN: &[&str] = &[
    "providers",
    "roles",
    "profiles",
    "profile",
    "modules",
    "command",
    "allow",
    "keys",
    "web",
    "update_check",
    "prefix",
    "language",
    "coach",
    "compact",
    "run",
    "tools",
    "memory",
    "skills",
    "system",
];

/// Keys that hold a secret: `key`, `api-key`, `brave_key`, `token`, ...
fn secret(k: &Value) -> bool {
    k.as_str().is_some_and(|k| {
        let k = k.to_lowercase().replace('-', "_");
        ["key", "token", "secret", "password"]
            .iter()
            .any(|w| k == *w || k.ends_with(&format!("_{w}")))
    })
}

fn strip_secrets(v: &mut Value) {
    match v {
        Value::Mapping(m) => {
            m.retain(|k, _| !secret(k));
            m.values_mut().for_each(strip_secrets);
        }
        Value::Sequence(s) => s.iter_mut().for_each(strip_secrets),
        _ => {}
    }
}

/// The laptop config as the server gets it: every provider keeps its `url` (what
/// aish checks it by) and gets `via: http://127.0.0.1:<port>/p/<id><original path>`
/// (the gateway, where requests go) with the session token as its key. Secrets
/// and every key aish does not know are gone, no update check, no `ssh:`.
pub fn rewrite_config(src: &str, port: u16, token: &str) -> Result<String, String> {
    let mut v: Value = serde_norway::from_str(src).map_err(|e| e.to_string())?;
    strip_secrets(&mut v);
    let top = v.as_mapping_mut().ok_or("the config is not a mapping")?;
    top.retain(|k, _| k.as_str().is_some_and(|k| KNOWN.contains(&k)));
    top.insert("update_check".into(), "off".into());
    for p in top
        .get_mut("providers")
        .and_then(Value::as_sequence_mut)
        .into_iter()
        .flatten()
    {
        let (Some(id), Some(url)) = (p["id"].as_str(), p["url"].as_str()) else {
            continue;
        };
        let path = url::Url::parse(url)
            .map_err(|e| format!("{id}: {e}"))?
            .path()
            .to_owned();
        let id = percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC);
        p["via"] = format!("http://127.0.0.1:{port}/p/{id}{path}").into();
        p["key"] = token.into();
    }
    serde_norway::to_string(&v).map_err(|e| e.to_string())
}

/// `memory.md` (unless `memory` is off) and `skills/*.md` of the config dir, as (name, text).
pub fn collect(dir: &Path, memory: bool) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let read = |rel: String| Some((std::fs::read_to_string(dir.join(&rel)).ok()?, rel));
    files.extend(
        memory
            .then(|| read("memory.md".into()))
            .flatten()
            .map(|(t, n)| (n, t)),
    );
    for e in std::fs::read_dir(dir.join("skills"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some((t, n)) = name
            .ends_with(".md")
            .then(|| read(format!("skills/{name}")))
            .flatten()
        {
            files.push((n, t));
        }
    }
    files
}

/// `.sent` lines: the hash and the name of each file.
fn manifest<'a>(files: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    files
        .map(|(n, t)| format!("{}  {n}\n", sha256_hex(t.as_bytes())))
        .collect()
}

/// Fill the laptop's dir `dir` (0700, kept between sessions) on the server:
/// the config, this session's `gw/<pid>` (`port token`) and the files. `.sent`
/// lists what was sent (hash, name) so that the way back can tell who changed
/// what. `tar -m`: the new mtime is what makes running aish reload the config.
pub fn push(
    m: &Master,
    dir: &str,
    config: &str,
    gw: &str,
    files: &[(String, String)],
) -> Result<(), String> {
    let sent = manifest(files.iter().map(|(n, t)| (n.as_str(), t.as_str())));
    let gw_name = format!("gw/{}", std::process::id());
    let all = [("config.yaml", config), (".sent", &sent), (&gw_name, gw)]
        .into_iter()
        .chain(files.iter().map(|(n, t)| (n.as_str(), t.as_str())));
    let mut tar = tar::Builder::new(Vec::new());
    for (name, text) in all {
        let mut h = tar::Header::new_gnu();
        h.set_size(text.len() as u64);
        h.set_mode(0o600);
        tar.append_data(&mut h, name, text.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    let tar = tar.into_inner().map_err(|e| e.to_string())?;
    let script = format!("umask 077; mkdir -p {dir} && cd {dir} && rm -rf skills memory.md && tar -xmf - && mkdir -p skills");
    m.run(&script, &tar).map(|_| ())
}

/// On exit: drop this session's gw file and point config.yaml (from the laptop
/// config `src`) at the newest session of this laptop that is still alive, or
/// at the closed port, so that requests are refused. gw files of dead
/// sessions are removed.
pub fn release(m: &Master, dir: &str, src: &str) -> Result<(), String> {
    let list = m.run(
        &format!(
            "cd {dir}/gw && rm -f {} && for f in $(ls -t); do echo \"$f $(cat $f)\"; done",
            std::process::id()
        ),
        b"",
    )?;
    let rows = list.lines().filter_map(|l| {
        let mut w = l.split_whitespace();
        let pid: u32 = w.next()?.parse().ok()?;
        Some((pid, w.next()?.parse::<u16>().ok()?, w.next()?))
    });
    let (live, dead): (Vec<_>, Vec<_>) =
        rows.partition(|(pid, ..)| Path::new(&format!("/proc/{pid}")).exists());
    let (port, token) = live
        .first()
        .map_or((crate::llm::laptop::CLOSED_PORT, "closed"), |r| (r.1, r.2));
    let rm: String = dead.iter().map(|r| format!(" {}", r.0)).collect();
    let cfg = rewrite_config(src, port, token)?;
    let script = format!(
        "cd {dir} && cat > config.yaml.new && mv config.yaml.new config.yaml; cd gw && rm -f{rm}"
    );
    m.run(&script, cfg.as_bytes()).map(|_| ())
}

#[derive(Debug, PartialEq)]
pub enum Merge {
    Keep,
    Apply,
    Conflict,
}

/// A file that came back: `sent` is the hash of what the session started with,
/// `local` the laptop copy now. The server's change is applied when the laptop
/// copy is still the one that was sent; otherwise it is a conflict.
pub fn merge(sent: Option<&str>, local: Option<&[u8]>, remote: &[u8]) -> Merge {
    if sent == Some(&sha256_hex(remote)) || local == Some(remote) {
        Merge::Keep
    } else if local.map(sha256_hex).as_deref() == sent {
        Merge::Apply
    } else {
        Merge::Conflict
    }
}

/// Names that may come back: `.sent`, `memory.md`, `skills/<name>.md`.
fn wanted(name: &str) -> bool {
    let skill = name
        .strip_prefix("skills/")
        .is_some_and(|f| f.len() > 3 && f.ends_with(".md") && !f.contains('/'));
    matches!(name, ".sent" | "memory.md") || skill
}

/// The wanted regular files of a tar stream, as (name, text); too big a file
/// or stream is an error.
fn read_tar(raw: &[u8], memory: bool) -> Result<Vec<(String, String)>, String> {
    let (mut files, mut total) = (Vec::new(), 0);
    for e in tar::Archive::new(raw)
        .entries()
        .map_err(|e| e.to_string())?
    {
        let mut e = e.map_err(|e| e.to_string())?;
        let path = e.path().map_err(|e| e.to_string())?;
        let name = path.to_string_lossy().trim_start_matches("./").to_owned();
        if !e.header().entry_type().is_file() || !wanted(&name) || (!memory && name == "memory.md")
        {
            continue;
        }
        total += e.size();
        if e.size() > MAX_FILE || total > MAX_TOTAL {
            return Err(format!("{name} from the server is too big"));
        }
        let mut text = String::new();
        e.read_to_string(&mut text)
            .map_err(|_| format!("{name} from the server is not text"))?;
        files.push((name, text));
    }
    Ok(files)
}

/// Bring what changed on the server since the last push of `memory.md` and
/// `skills/` back (merge rules in [`merge`]); one dim line lists what was applied
/// here. Then `.sent` becomes what the server holds, so that what was taken now
/// is not taken again. A dir that is not there yet is simply done.
pub fn pull(m: &Master, dir: &str, local: &Path, memory: bool) -> Result<(), String> {
    let script =
        format!("cd {dir} 2>/dev/null && tar -cf - .sent memory.md skills 2>/dev/null; true");
    let files = read_tar(&m.run_bytes(&script, b"")?, memory)?;
    let sent = files
        .iter()
        .find(|(n, _)| n == ".sent")
        .map(|f| f.1.as_str());
    let sent: HashMap<&str, &str> = sent
        .unwrap_or("")
        .lines()
        .filter_map(|l| l.split_once("  "))
        .map(|(h, n)| (n, h))
        .collect();
    let mut applied = Vec::new();
    for (name, text) in files.iter().filter(|(n, _)| n != ".sent") {
        let path = local.join(name);
        let mine = std::fs::read(&path).ok();
        let target = match merge(
            sent.get(name.as_str()).copied(),
            mine.as_deref(),
            text.as_bytes(),
        ) {
            Merge::Keep => continue,
            Merge::Apply => {
                applied.push(name.as_str());
                path
            }
            Merge::Conflict => {
                dim(&format!(
                    "{name} changed here and on {}: the server's copy is {name}.{}",
                    m.short(),
                    m.short()
                ));
                local.join(format!("{name}.{}", m.short()))
            }
        };
        if let Some(d) = target.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        crate::fsio::write_atomic(&target, text, Some(0o600)).map_err(|e| e.to_string())?;
    }
    if !applied.is_empty() {
        dim(&format!(
            "changed here from {}: {}",
            m.short(),
            applied.join(", ")
        ));
    }
    let seen = manifest(
        files
            .iter()
            .filter(|(n, _)| n != ".sent")
            .map(|(n, t)| (n.as_str(), t.as_str())),
    );
    let script = format!("[ -d {dir} ] && cat > {dir}/.sent; true");
    m.run(&script, seen.as_bytes()).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CFG: &str = "providers:
  - id: cloud
    url: https://api.openai.com/v1
    type: responses
    key: sk-REAL
    models: {m: {id: g}}
  - id: local
    url: http://localhost:8080/v1
    type: chat
roles: {chat: cloud/m}
web: {search: [brave], brave_key: BRAVE-REAL, jina_key: $JINA, api-key: DASH-REAL}
keys: {ask: ctrl-q}
ssh: {alias: on}
x-keys: &a sk-ANCHOR
extra: *a
";

    #[test]
    fn config_goes_through_the_gateway_without_secrets() {
        let out = rewrite_config(CFG, 4242, "TOKEN").unwrap();
        for s in [
            "sk-REAL",
            "BRAVE-REAL",
            "DASH-REAL",
            "JINA",
            "sk-ANCHOR",
            "brave_key",
            "ssh",
            "alias",
        ] {
            assert!(!out.contains(s), "{s} in\n{out}");
        }
        let c = crate::config::Config::parse(&out).unwrap();
        assert_eq!(c.providers[0].url, "https://api.openai.com/v1");
        assert_eq!(
            c.providers[0].via.as_deref(),
            Some("http://127.0.0.1:4242/p/cloud/v1")
        );
        assert_eq!(
            c.providers[1].via.as_deref(),
            Some("http://127.0.0.1:4242/p/local/v1")
        );
        assert!(c
            .providers
            .iter()
            .all(|p| p.key.as_deref() == Some("TOKEN")));
        assert_eq!(c.roles["chat"].ids, ["cloud/m"]);
        assert!(out.contains("ctrl-q"), "other settings stay:\n{out}");
        assert!(matches!(c.update_check, crate::config::Setting::Off));
    }

    #[test]
    fn a_cloud_provider_is_still_not_local_on_the_server() {
        let out = rewrite_config(CFG, 4242, "TOKEN").unwrap();
        let c = crate::config::Config::parse(&out).unwrap();
        assert!(
            !crate::llm::is_local(&c.providers[0].url),
            "masking stays on"
        );
        assert!(crate::llm::is_local(c.providers[0].via.as_deref().unwrap()));
        let ep = aish_llm::Endpoint {
            kind: aish_llm::Kind::Chat,
            url: c.providers[0].url.clone(),
            via: c.providers[0].via.clone(),
            key: None,
            model: "m".into(),
            effort: None,
        };
        assert_eq!(ep.base(), "http://127.0.0.1:4242/p/cloud/v1");
    }

    #[test]
    fn collect_reads_memory_and_skills_only() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("skills")).unwrap();
        std::fs::write(d.path().join("memory.md"), "m").unwrap();
        std::fs::write(d.path().join("skills/a.md"), "a").unwrap();
        std::fs::write(d.path().join("skills/b.txt"), "b").unwrap();
        std::fs::write(d.path().join("config.yaml"), "k: v").unwrap();
        let mut f = collect(d.path(), true);
        f.sort();
        assert_eq!(
            f,
            [
                ("memory.md".into(), "m".into()),
                ("skills/a.md".into(), "a".into())
            ]
        );
        assert_eq!(collect(d.path(), false).len(), 1, "ssh: {{memory: off}}");
    }

    #[test]
    fn merge_rules() {
        let h = sha256_hex(b"old");
        let s = Some(h.as_str());
        assert_eq!(merge(s, Some(b"old"), b"old"), Merge::Keep);
        assert_eq!(merge(s, Some(b"old"), b"new"), Merge::Apply);
        assert_eq!(merge(s, Some(b"mine"), b"old"), Merge::Keep);
        assert_eq!(merge(s, Some(b"mine"), b"new"), Merge::Conflict);
        assert_eq!(merge(s, Some(b"new"), b"new"), Merge::Keep);
        assert_eq!(merge(None, None, b"new"), Merge::Apply);
        assert_eq!(merge(None, Some(b"mine"), b"new"), Merge::Conflict);
        assert_eq!(merge(s, None, b"new"), Merge::Conflict);
    }

    /// A tar stream of (name, type, text).
    fn tarball(entries: &[(&str, tar::EntryType, &str)]) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        for (n, t, text) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(*t);
            h.set_size(text.len() as u64);
            h.set_cksum();
            b.append_data(&mut h, n, text.as_bytes()).unwrap();
        }
        b.into_inner().unwrap()
    }

    #[test]
    fn only_memory_and_flat_skills_come_back() {
        let f = tar::EntryType::Regular;
        let raw = tarball(&[
            (".sent", f, ""),
            ("memory.md", f, "m"),
            ("skills/a b.md", f, "s"),
            ("skills/sub/x.md", f, "no"),
            ("skills/.md", f, "no"),
            ("skills/a.txt", f, "no"),
            ("config.yaml", f, "no"),
            ("skills/link.md", tar::EntryType::Symlink, ""),
        ]);
        let names: Vec<_> = read_tar(&raw, true)
            .unwrap()
            .into_iter()
            .map(|f| f.0)
            .collect();
        assert_eq!(names, [".sent", "memory.md", "skills/a b.md"]);
        let names: Vec<_> = read_tar(&raw, false)
            .unwrap()
            .into_iter()
            .map(|f| f.0)
            .collect();
        assert_eq!(names, [".sent", "skills/a b.md"], "ssh: {{memory: off}}");
    }

    #[test]
    fn too_big_files_are_refused() {
        let big = "x".repeat(MAX_FILE as usize + 1);
        let raw = tarball(&[("memory.md", tar::EntryType::Regular, &big)]);
        assert!(read_tar(&raw, true).unwrap_err().contains("too big"));
        let part = "x".repeat(MAX_FILE as usize);
        let many: Vec<_> = (0..9).map(|i| format!("skills/{i}.md")).collect();
        let e: Vec<_> = many
            .iter()
            .map(|n| (n.as_str(), tar::EntryType::Regular, part.as_str()))
            .collect();
        assert!(
            read_tar(&tarball(&e), true)
                .unwrap_err()
                .contains("too big"),
            "in total"
        );
    }
}
