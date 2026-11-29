//! What `aish ssh` puts on the server (a rewritten config, memory, skills) and
//! what comes back from there.

use std::collections::HashMap;
use std::path::Path;

use serde_norway::Value;

use super::{dim, quote, Master};
use crate::update::sha256_hex;

/// Keys that hold a secret: `key`, `token`, `brave_key`, ...
fn secret(k: &Value) -> bool {
    k.as_str().is_some_and(|k| {
        let k = k.to_lowercase();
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

/// The laptop config as the server gets it: every provider points at the
/// gateway (`http://127.0.0.1:<port>/p/<id>/<original path>`) with the session
/// token as its key, all other secrets are gone, no update check, no `ssh:`.
pub fn rewrite_config(src: &str, port: u16, token: &str) -> Result<String, String> {
    let mut v: Value = serde_norway::from_str(src).map_err(|e| e.to_string())?;
    strip_secrets(&mut v);
    let top = v.as_mapping_mut().ok_or("the config is not a mapping")?;
    top.remove("ssh");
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
        p["url"] = format!("http://127.0.0.1:{port}/p/{id}{path}").into();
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

/// Create the session dir `dir` (0700) on the server and fill it. `.sent` lists
/// what was sent (hash, name) so that the way back can tell who changed what.
pub fn push(m: &Master, dir: &str, config: &str, files: &[(String, String)]) -> Result<(), String> {
    m.run(
        &format!("umask 077; mkdir -p ~/.cache/aish && mkdir -m 700 {dir} && mkdir {dir}/skills"),
        b"",
    )?;
    let sent: String = files
        .iter()
        .map(|(n, t)| format!("{}  {n}\n", sha256_hex(t.as_bytes())))
        .collect();
    let all = [("config.yaml", config), (".sent", &sent)]
        .into_iter()
        .chain(files.iter().map(|(n, t)| (n.as_str(), t.as_str())));
    for (name, text) in all {
        m.run(
            &format!("umask 077; cat > {dir}/{}", quote(name)),
            text.as_bytes(),
        )?;
    }
    Ok(())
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

fn safe(name: &str) -> bool {
    let ok = name == "memory.md" || (name.starts_with("skills/") && name.ends_with(".md"));
    ok && !name.split('/').any(|c| c == "..")
}

/// Bring `memory.md` and `skills/` back from the session dir (merge rules in
/// [`merge`]), then remove it. On an error the dir stays for the next time.
pub fn pull(m: &Master, dir: &str, local: &Path, memory: bool) -> Result<(), String> {
    let sent = m.run(&format!("cat {dir}/.sent"), b"")?;
    let sent: HashMap<&str, &str> = sent
        .lines()
        .filter_map(|l| l.split_once("  "))
        .map(|(h, n)| (n, h))
        .collect();
    let names = m.run(
        &format!("cd {dir} && find memory.md skills -type f -name '*.md' 2>/dev/null; true"),
        b"",
    )?;
    for name in names
        .lines()
        .filter(|n| safe(n) && (memory || *n != "memory.md"))
    {
        let text = m.run(&format!("cat {dir}/{}", quote(name)), b"")?;
        let path = local.join(name);
        let mine = std::fs::read(&path).ok();
        let target = match merge(sent.get(name).copied(), mine.as_deref(), text.as_bytes()) {
            Merge::Keep => continue,
            Merge::Apply => path,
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
        crate::fsio::write_atomic(&target, &text, Some(0o600)).map_err(|e| e.to_string())?;
    }
    m.run(&format!("rm -rf {dir}"), b"").map(|_| ())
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
web: {search: [brave], brave_key: BRAVE-REAL, jina_key: $JINA}
keys: {ask: ctrl-q}
ssh: {alias: on}
";

    #[test]
    fn config_goes_through_the_gateway_without_secrets() {
        let out = rewrite_config(CFG, 4242, "TOKEN").unwrap();
        for s in ["sk-REAL", "BRAVE-REAL", "JINA", "brave_key", "ssh", "alias"] {
            assert!(!out.contains(s), "{s} in\n{out}");
        }
        let c = crate::config::Config::parse(&out).unwrap();
        assert_eq!(c.providers[0].url, "http://127.0.0.1:4242/p/cloud/v1");
        assert_eq!(c.providers[1].url, "http://127.0.0.1:4242/p/local/v1");
        assert!(c
            .providers
            .iter()
            .all(|p| p.key.as_deref() == Some("TOKEN")));
        assert_eq!(c.roles["chat"].ids, ["cloud/m"]);
        assert!(out.contains("ctrl-q"), "other settings stay:\n{out}");
        assert!(matches!(c.update_check, crate::config::Setting::Off));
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
        assert_eq!(
            merge(s, Some(b"old"), b"old"),
            Merge::Keep,
            "nobody changed it"
        );
        assert_eq!(
            merge(s, Some(b"old"), b"new"),
            Merge::Apply,
            "only the server changed it"
        );
        assert_eq!(
            merge(s, Some(b"mine"), b"old"),
            Merge::Keep,
            "only the laptop changed it"
        );
        assert_eq!(merge(s, Some(b"mine"), b"new"), Merge::Conflict);
        assert_eq!(
            merge(s, Some(b"new"), b"new"),
            Merge::Keep,
            "same change on both"
        );
        assert_eq!(
            merge(None, None, b"new"),
            Merge::Apply,
            "a new file, absent here"
        );
        assert_eq!(
            merge(None, Some(b"mine"), b"new"),
            Merge::Conflict,
            "a new file on both"
        );
        assert_eq!(
            merge(s, None, b"new"),
            Merge::Conflict,
            "deleted here, changed there"
        );
    }

    #[test]
    fn only_memory_and_skills_come_back() {
        assert!(safe("memory.md") && safe("skills/a b.md"));
        assert!(!safe("config.yaml") && !safe("skills/../x.md") && !safe("../memory.md"));
        assert!(!safe("skills/a.txt") && !safe("/etc/passwd"));
    }
}
