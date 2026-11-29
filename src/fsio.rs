//! Atomic file writes: a temp file next to the target, then a rename.

use std::io::{ErrorKind, Result, Write};
use std::os::unix::fs::{fchown, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

/// `~` and `~/x` with `$HOME` (when set and non-empty); anything else as is.
pub fn expand_tilde(p: &str) -> String {
    let h = std::env::var("HOME").unwrap_or_default();
    match p.strip_prefix('~') {
        Some("") if !h.is_empty() => h,
        Some(r) if r.starts_with('/') && !h.is_empty() => format!("{h}{r}"),
        _ => p.to_owned(),
    }
}

/// `path` as the kernel would see it from `cwd`: `~` expanded, relative paths joined.
pub fn expand(path: &str, cwd: &str) -> PathBuf {
    Path::new(cwd).join(expand_tilde(path))
}

/// `~/x` for a path under `$HOME`, else the path as is.
pub fn tilde(p: &Path) -> String {
    let h = std::env::var("HOME").unwrap_or_default();
    let s = p.display().to_string();
    match s.strip_prefix(&h) {
        Some(r) if !h.is_empty() && r.starts_with('/') => format!("~{r}"),
        _ => s,
    }
}

/// Lower-case hex SHA-256 of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// An XDG base dir: `$var` if set and non-empty, else `$HOME/fallback`.
pub fn xdg(var: &str, fallback: &str) -> Option<PathBuf> {
    match std::env::var_os(var).filter(|v| !v.is_empty()) {
        Some(x) => Some(x.into()),
        None => Some(PathBuf::from(std::env::var_os("HOME")?).join(fallback)),
    }
}

fn temp(path: &Path, content: &[u8], mode: u32) -> Result<NamedTempFile> {
    let mut f = NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    f.write_all(content)?;
    f.as_file()
        .set_permissions(std::fs::Permissions::from_mode(mode))?;
    f.as_file().sync_all()?;
    Ok(f)
}

/// Replace `path` atomically. A symlink is followed (the target changes, the
/// link stays). Mode: `mode`, else the file's own, else 0600; owner is kept.
pub fn write_atomic(path: &Path, content: impl AsRef<[u8]>, mode: Option<u32>) -> Result<()> {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let meta = std::fs::metadata(&path).ok();
    let own = meta.as_ref().map(|m| m.mode() & 0o7777);
    let f = temp(&path, content.as_ref(), mode.or(own).unwrap_or(0o600))?;
    if let Some(m) = &meta {
        let _ = fchown(f.as_file(), Some(m.uid()), Some(m.gid()));
    }
    f.persist(&path).map_err(|e| e.error)?;
    if let Some(d) = path.parent() {
        std::fs::File::open(d)?.sync_all()?;
    }
    Ok(())
}

/// Create `path` (0600) unless it exists: never overwrites, even in a race.
/// Returns whether it was written.
pub fn write_new(path: &Path, content: &str) -> Result<bool> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    match temp(path, content.as_bytes(), 0o600)?.persist_noclobber(path) {
        Ok(_) => Ok(true),
        Err(e) if e.error.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e.error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forced_mode_wins_and_new_files_are_private() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("config.yaml");
        std::fs::write(&p, "a: 1\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic(&p, "b: 2\n", Some(0o600)).unwrap();
        let q = d.path().join("new");
        write_atomic(&q, "x", None).unwrap();
        for f in [&p, &q] {
            assert_eq!(std::fs::metadata(f).unwrap().mode() & 0o777, 0o600);
        }
    }
}
