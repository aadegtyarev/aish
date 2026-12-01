//! What `aish ssh` puts on the server (a rewritten config, memory, skills) and
//! what comes back from there. Both ways are one tar stream through the
//! master; what comes back is read in memory, never extracted, and only
//! `memory.md` and `skills/<name>.md` (regular files, size-capped) are taken.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use serde_norway::Value;

use super::Master;
use crate::fsio::sha256_hex;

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
    "suggest",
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
/// aish checks it by) and gets `via: http://127.0.0.1:0/p/<id><original path>`
/// (the gateway, where requests go; the real port and token are picked from
/// `gw/` at every send). Secrets and every key aish does not know are gone, no
/// update check, no `ssh:`.
pub fn rewrite_config(src: &str) -> Result<String, String> {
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
        p["via"] = format!("http://127.0.0.1:0/p/{id}{path}").into();
        p["key"] = "gateway".into();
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

/// Fill the laptop's dir `dir` (0700) on the server:
/// the config, this session's `gw/<pid>` (`port token`) and the files. `.sent`
/// lists what was sent (hash, name) so that the way back can tell who changed
/// what. Everything is unpacked aside first and moved in with renames (`tar -m`:
/// the gw file's mtime is what "newest" means); only the swap of `skills/` is
/// two renames.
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
    let script = format!(
        "umask 077; mkdir -p {dir}/gw && cd {dir} && t=$(mktemp -d .new.XXXXXX) && tar -xmf - -C $t \
         && mkdir -p $t/skills && mv $t/gw/* gw/ && rm -rf skills.old \
         && {{ [ ! -d skills ] || mv skills skills.old; }} && mv $t/skills . \
         && {{ [ -e $t/memory.md ] || rm -f memory.md; }} \
         && for f in config.yaml .sent memory.md; do [ ! -e $t/$f ] || mv -f $t/$f .; done; \
         rm -rf $t skills.old"
    );
    m.run(&script, &tar).map(|_| ())
}

/// Remove the gw files of laptop sessions that are gone (a dropped connection
/// leaves one); they belong to this laptop, so a local pid tells.
pub fn drop_dead_gw(m: &Master, dir: &str) -> Result<(), String> {
    let list = m.run(&format!("ls {dir}/gw 2>/dev/null; true"), b"")?;
    let dead: String = list
        .split_whitespace()
        .filter(|p| p.bytes().all(|b| b.is_ascii_digit()) && !Path::new("/proc").join(p).exists())
        .map(|p| format!(" {dir}/gw/{p}"))
        .collect();
    if dead.is_empty() {
        return Ok(());
    }
    m.run(&format!("rm -f{dead}"), b"").map(|_| ())
}

/// On exit: this session's gw file goes (the others stay, as do their files).
pub fn leave(m: &Master, dir: &str) -> Result<(), String> {
    m.run(&format!("rm -f {dir}/gw/{}", std::process::id()), b"")
        .map(|_| ())
}

/// After everything was taken: remove the laptop's dir and the binary, unless
/// another session of this laptop is connected or any aish from the cache still
/// runs (a tmux pane, another laptop's session). Other laptops' dirs stay; with
/// `keep` so does the binary.
pub fn clean(m: &Master, dir: &str, keep: bool) -> Result<(), String> {
    let binary = if keep { "" } else { "rm -rf aish-* bin; " };
    let script = format!(
        "cd ~/.cache/aish 2>/dev/null || exit 0; \
         for g in {dir}/gw/*; do [ ! -e \"$g\" ] || exit 0; done; \
         ls -l /proc/[0-9]*/exe 2>/dev/null | grep -qF -e \"-> $(pwd -P)/aish-\" && exit 0; \
         rm -rf {dir}; {binary}cd .. && rmdir aish 2>/dev/null; true"
    );
    m.run(&script, b"").map(|_| ())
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

/// The wanted regular files of a tar stream, as (name, text), and whether that
/// is all there was. A file that is too big (or the stream would be) or not text
/// is skipped, with one dim line.
fn read_tar(raw: &[u8], memory: bool) -> Result<(Vec<(String, String)>, bool), String> {
    let (mut files, mut total, mut all) = (Vec::new(), 0, true);
    for e in tar::Archive::new(raw)
        .entries()
        .map_err(|e| e.to_string())?
    {
        let mut e = e.map_err(|e| e.to_string())?;
        let path = e.path().map_err(|e| e.to_string())?;
        let name = path.to_string_lossy().trim_start_matches("./").to_owned();
        if !e.header().entry_type().is_file() || !wanted(&name) || (!memory && name == "memory.md")
        {
            all &= e.header().entry_type().is_dir();
            continue;
        }
        if e.size() > MAX_FILE || total + e.size() > MAX_TOTAL {
            crate::term::note(&format!("{name} from the server is too big, skipped"));
            all = false;
            continue;
        }
        total += e.size();
        let mut text = String::new();
        if e.read_to_string(&mut text).is_err() {
            crate::term::note(&format!("{name} from the server is not text, skipped"));
            all = false;
            continue;
        }
        files.push((name, text));
    }
    Ok((files, all))
}

/// Bring what changed on the server since the last push of `memory.md` and
/// `skills/` back (merge rules in [`merge`]); one dim line lists what was applied
/// here. Then `.sent` becomes what the server holds, so that what was taken now
/// is not taken again. A dir that is not there yet is simply done.
/// False: something was not taken and is only on the server.
pub fn pull(m: &Master, dir: &str, local: &Path, memory: bool) -> Result<bool, String> {
    let script =
        format!("cd {dir} 2>/dev/null && tar -cf - .sent memory.md skills 2>/dev/null; true");
    let (files, mut all) = read_tar(&m.run_bytes(&script, b"")?, memory)?;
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
                crate::term::note(&format!(
                    "{name} changed here and on {}: the server's copy is {name}.{}",
                    m.short(),
                    m.short()
                ));
                local.join(format!("{name}.{}", m.short()))
            }
        };
        let saved = target
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .map_err(|e| e.to_string())
            .and_then(|()| {
                crate::fsio::write_atomic(&target, text, Some(0o600)).map_err(|e| e.to_string())
            });
        if let Err(e) = saved {
            crate::term::note(&format!("{name} from {}: {e}, skipped", m.short()));
            applied.retain(|a| *a != name.as_str());
            all = false;
        }
    }
    if !applied.is_empty() {
        crate::term::note(&format!(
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
    m.run(&script, seen.as_bytes()).map(|_| all)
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
        let out = rewrite_config(CFG).unwrap();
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
            Some("http://127.0.0.1:0/p/cloud/v1")
        );
        assert_eq!(
            c.providers[1].via.as_deref(),
            Some("http://127.0.0.1:0/p/local/v1")
        );
        assert!(c
            .providers
            .iter()
            .all(|p| p.key.as_deref() == Some("gateway")));
        assert_eq!(c.roles["chat"].ids, ["cloud/m"]);
        assert!(out.contains("ctrl-q"), "other settings stay:\n{out}");
        assert_eq!(c.update_check, Some(false));
    }

    #[test]
    fn a_cloud_provider_is_still_not_local_on_the_server() {
        let out = rewrite_config(CFG).unwrap();
        let c = crate::config::Config::parse(&out).unwrap();
        assert!(
            !crate::llm::is_local(&c.providers[0].url),
            "masking stays on"
        );
        assert!(crate::llm::is_local(c.providers[0].via.as_deref().unwrap()));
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
            .0
            .into_iter()
            .map(|f| f.0)
            .collect();
        assert_eq!(names, [".sent", "memory.md", "skills/a b.md"]);
        let names: Vec<_> = read_tar(&raw, false)
            .unwrap()
            .0
            .into_iter()
            .map(|f| f.0)
            .collect();
        assert_eq!(names, [".sent", "skills/a b.md"], "ssh: {{memory: off}}");
    }

    #[test]
    fn too_big_or_binary_files_are_skipped_not_fatal() {
        let f = tar::EntryType::Regular;
        let big = "x".repeat(MAX_FILE as usize + 1);
        let raw = tarball(&[("memory.md", f, &big), ("skills/ok.md", f, "ok")]);
        let got = read_tar(&raw, true).unwrap().0;
        assert_eq!(got, [("skills/ok.md".to_owned(), "ok".to_owned())]);
        let part = "x".repeat(MAX_FILE as usize);
        let names: Vec<_> = (0..9).map(|i| format!("skills/{i}.md")).collect();
        let e: Vec<_> = names
            .iter()
            .map(|n| (n.as_str(), f, part.as_str()))
            .collect();
        assert_eq!(
            read_tar(&tarball(&e), true).unwrap().0.len(),
            8,
            "total cap"
        );
        let mut b = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_size(2);
        b.append_data(&mut h, "memory.md", &[0xff, 0xfe][..])
            .unwrap();
        assert!(read_tar(&b.into_inner().unwrap(), true)
            .unwrap()
            .0
            .is_empty());
    }
}
