use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{HistoryError, Result};

/// Interlinked data under `$XDG_DATA_HOME/interlinked`,
/// defaulting to `~/.local/share/interlinked` on every platform.
pub fn data_dir() -> PathBuf {
    xdg_dir("XDG_DATA_HOME", &[".local", "share"])
}

/// Interlinked settings under `$XDG_CONFIG_HOME/interlinked`, defaulting to
/// `~/.config/interlinked`.
pub fn config_dir() -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", &[".config"])
}

fn xdg_dir(variable: &str, fallback: &[&str]) -> PathBuf {
    let base = std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            fallback.iter().fold(
                dirs::home_dir().unwrap_or_else(|| PathBuf::from("")),
                |path, part| path.join(part),
            )
        });
    app_dir(&base)
}

/// Use existing profiles in place so absolute paths in drafts and backups remain valid.
pub(crate) fn app_dir(base: &Path) -> PathBuf {
    let current = base.join("interlinked");
    let previous = base.join("meta-harness");
    if !current.exists() && previous.is_dir() {
        previous
    } else {
        current
    }
}

/// Returns the archive directory path for the given projects directory.
/// The archive directory is a sibling of the projects directory named "projects-archive".
pub fn archive_root_dir(projects_dir: &Path) -> PathBuf {
    projects_dir.with_file_name("projects-archive")
}

/// The name Claude Code gives a working directory's folder under
/// `~/.claude/projects`: every character but an ASCII letter or digit becomes
/// `-`, so `/Users/me/my_app` is `-Users-me-my-app` and `C:\work` is
/// `C--work`.
pub fn encode_path_to_dir_name(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Compute the relative path of a file within a projects directory.
/// Returns an error if the file is not within the projects directory.
pub fn compute_relative_path(source: &Path, projects_dir: &Path) -> Result<PathBuf> {
    if let Ok(rel) = source.strip_prefix(projects_dir) {
        return Ok(rel.to_path_buf());
    }

    let canonical_source = fs::canonicalize(source)?;
    let canonical_projects = fs::canonicalize(projects_dir)?;

    if let Ok(rel) = canonical_source.strip_prefix(&canonical_projects) {
        return Ok(rel.to_path_buf());
    }

    Err(HistoryError::NotInProjectsDir(source.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_installs_use_interlinked_and_upgrades_keep_their_existing_profiles() {
        let home = tempfile::tempdir().unwrap();
        let base = home.path();
        let previous = base.join("meta-harness");
        let current = base.join("interlinked");
        assert_eq!(app_dir(base), current);
        fs::create_dir(&previous).unwrap();
        assert_eq!(app_dir(base), previous);
        assert!(!current.exists());
        fs::create_dir(&current).unwrap();
        assert_eq!(app_dir(base), current);
    }

    #[test]
    fn test_encode_path_to_dir_name() {
        assert_eq!(
            encode_path_to_dir_name("/Users/js/code/project"),
            "-Users-js-code-project"
        );
        assert_eq!(
            encode_path_to_dir_name("/Users/js/code/acme.admin"),
            "-Users-js-code-acme-admin"
        );
        assert_eq!(encode_path_to_dir_name("/"), "-");
        assert_eq!(encode_path_to_dir_name("foo.bar/baz"), "foo-bar-baz");
        assert_eq!(
            encode_path_to_dir_name("/Users/me/My Repo/web_app@2"),
            "-Users-me-My-Repo-web-app-2"
        );
        assert_eq!(
            encode_path_to_dir_name(r"C:\Users\me\repo"),
            "C--Users-me-repo",
            "a Windows path stays one folder name, not an absolute path"
        );
    }

    #[test]
    fn test_archive_root_dir() {
        let projects = PathBuf::from("/Users/js/.claude/projects");
        let archive = archive_root_dir(&projects);
        assert_eq!(archive, PathBuf::from("/Users/js/.claude/projects-archive"));
    }
}
