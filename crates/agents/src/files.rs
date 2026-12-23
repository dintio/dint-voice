//! Writing agent config files safely: a one-time `.bak` of the user's original and atomic
//! replacement (temporary file + rename), shared by [`crate::hooks`] and [`crate::harness`].

use std::path::{Path, PathBuf};

/// The file's text, `None` when it does not exist.
pub(crate) fn read_optional(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Writes `text` to `path` (creating parent folders). An existing file is first copied to
/// `<name>.bak`, but only when no `.bak` exists yet: the oldest backup is the user's original
/// from before Dint touched the file, and later installs/uninstalls must not replace it.
/// Written to a temporary file in the same folder and renamed, so the agent never reads half
/// a file. A symlinked config (dotfiles repo) is followed, so the link stays and its target is
/// updated; the file keeps its permissions (e.g. 0600 for a settings file with keys in it).
pub(crate) fn write_with_backup(path: &Path, text: &str) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    // Follow symlinks: write next to the real file, not over the link.
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(dir) = real.parent() {
        std::fs::create_dir_all(dir).map_err(err)?;
    }
    let existing = std::fs::metadata(&real).ok();
    let bak = with_suffix(path, ".bak");
    if existing.is_some() && !bak.exists() {
        std::fs::copy(&real, &bak).map_err(err)?;
    }
    let tmp = with_suffix(&real, ".dint-tmp");
    let written = std::fs::write(&tmp, text).and_then(|()| match &existing {
        Some(meta) => std::fs::set_permissions(&tmp, meta.permissions()),
        None => Ok(()),
    });
    written.and_then(|()| std::fs::rename(&tmp, &real)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        err(e)
    })
}

/// `path` with `suffix` appended to its file name (`settings.json` → `settings.json.bak`).
pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn keeps_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        std::fs::write(&p, "{}").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        write_with_backup(&p, "{\"a\":1}").unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"a\":1}");
        assert_eq!(std::fs::read_to_string(dir.path().join("settings.json.bak")).unwrap(), "{}");
    }

    #[cfg(unix)]
    #[test]
    fn follows_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let dotfiles = dir.path().join("dotfiles");
        std::fs::create_dir(&dotfiles).unwrap();
        let real = dotfiles.join("settings.json");
        std::fs::write(&real, "{}").unwrap();
        let link = dir.path().join("settings.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_with_backup(&link, "{\"a\":1}").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "link kept");
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "{\"a\":1}", "target updated");
        assert!(!dotfiles.join("settings.json.dint-tmp").exists());
    }

    #[test]
    fn creates_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a").join("config.toml");
        write_with_backup(&p, "x = 1\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "x = 1\n");
        assert!(!dir.path().join("a").join("config.toml.bak").exists(), "nothing to back up");
    }
}
