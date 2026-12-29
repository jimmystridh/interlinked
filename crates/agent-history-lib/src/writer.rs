use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use crate::error::{HistoryError, Result};
use crate::paths::{archive_root_dir, compute_relative_path, encode_path_to_dir_name};

/// Result of a session action, containing the paths involved.
#[derive(Debug, Clone)]
pub struct SessionAction {
    pub original_path: PathBuf,
    pub new_path: PathBuf,
}

/// Generate a new UUID v4 string.
pub fn generate_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Archive a session file by moving it to the archive directory.
/// The archive maintains the same relative directory structure as the projects directory.
pub fn archive_session(file: &Path, projects_dir: &Path) -> Result<SessionAction> {
    if !file.exists() {
        return Err(HistoryError::SessionNotFound(file.to_path_buf()));
    }

    let relative_path = compute_relative_path(file, projects_dir)?;
    let archive_root = archive_root_dir(projects_dir);
    let archived_path = archive_root.join(&relative_path);

    if archived_path.exists() {
        return Err(HistoryError::DestinationExists(archived_path));
    }

    if let Some(parent) = archived_path.parent() {
        fs::create_dir_all(parent)?;
    }

    fs::rename(file, &archived_path)?;

    Ok(SessionAction {
        original_path: file.to_path_buf(),
        new_path: archived_path,
    })
}

/// Restore an archived session back to the projects directory.
pub fn unarchive_session(
    archived_file: &Path,
    archive_dir: &Path,
    projects_dir: &Path,
) -> Result<SessionAction> {
    if !archived_file.exists() {
        return Err(HistoryError::SessionNotFound(archived_file.to_path_buf()));
    }

    let relative_path = compute_relative_path(archived_file, archive_dir)?;
    let restored_path = projects_dir.join(&relative_path);

    if restored_path.exists() {
        return Err(HistoryError::DestinationExists(restored_path));
    }

    if let Some(parent) = restored_path.parent() {
        fs::create_dir_all(parent)?;
    }

    fs::rename(archived_file, &restored_path)?;

    Ok(SessionAction {
        original_path: archived_file.to_path_buf(),
        new_path: restored_path,
    })
}

/// Keep the name in the listing's head window and make it the last custom
/// title seen by Claude's full transcript reader as well.
pub fn rename_session(file: &Path, name: &str) -> Result<SessionAction> {
    if !file.exists() {
        return Err(HistoryError::SessionNotFound(file.to_path_buf()));
    }

    let id = file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| HistoryError::InvalidPath(file.into()))?;
    let staged = titled_session(file, id, name)?;
    staged.as_file().sync_all()?;
    staged.persist(file).map_err(|e| e.error)?;

    let mut first = String::new();
    BufReader::new(File::open(file)?).read_line(&mut first)?;
    let saved: serde_json::Value = serde_json::from_str(&first)?;
    if saved["type"] != "custom-title" || saved["customTitle"] != name || saved["sessionId"] != id {
        return Err(HistoryError::OverwrittenBy("Claude Code"));
    }

    Ok(SessionAction {
        original_path: file.to_path_buf(),
        new_path: file.to_path_buf(),
    })
}

fn titled_session(file: &Path, id: &str, name: &str) -> Result<tempfile::NamedTempFile> {
    let parent = file.parent().unwrap_or_else(|| Path::new("."));
    let mut input = BufReader::new(File::open(file)?);
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    let title = serde_json::json!({"type": "custom-title", "customTitle": name, "sessionId": id});
    writeln!(staged, "{title}")?;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        if !line.trim().is_empty() {
            let record: serde_json::Value = serde_json::from_str(&line)?;
            match record["type"].as_str() {
                Some("custom-title") if record["customTitle"].is_string() => continue,
                Some("custom-title") | None => {
                    return Err(HistoryError::UnrecognisedStorage(
                        "Claude Code",
                        "invalid record type or custom title".into(),
                    ));
                }
                Some(_) => {}
            }
        }
        staged.write_all(line.as_bytes())?;
        if !line.ends_with('\n') {
            writeln!(staged)?;
        }
    }
    Ok(staged)
}

/// Change the recorded Working directory and keep Claude's Child Sessions
/// beside the parent transcript.
pub fn repath_session(file: &Path, new_cwd: &str, projects_dir: &Path) -> Result<SessionAction> {
    let new_cwd = new_cwd.trim();
    if new_cwd.is_empty() {
        return Err(HistoryError::EmptyPath);
    }
    compute_relative_path(file, projects_dir)?;
    let name = file
        .file_name()
        .ok_or_else(|| HistoryError::InvalidPath(file.into()))?;
    let dir = projects_dir.join(encode_path_to_dir_name(new_cwd));
    let target = dir.join(name);
    let children = file.with_extension("");
    let target_children = target.with_extension("");
    if target != file {
        for path in [&target, &target_children] {
            if path.try_exists()? || path.is_symlink() {
                return Err(HistoryError::DestinationExists(path.to_owned()));
            }
        }
    }

    let source = File::open(file)?;
    fs::create_dir_all(&dir)?;
    let mut staged = tempfile::NamedTempFile::new_in(&dir)?;
    let metadata = serde_json::json!({"type": "metadata", "cwd": new_cwd});
    writeln!(staged, "{metadata}")?;
    for line in BufReader::new(source).lines() {
        let line = line?;
        if !line.trim().is_empty() {
            let record: serde_json::Value = serde_json::from_str(&line)?;
            let Some(kind) = record["type"].as_str() else {
                return Err(HistoryError::UnrecognisedStorage(
                    "Claude Code",
                    "missing record type".into(),
                ));
            };
            if kind == "metadata"
                && record.as_object().is_some_and(|obj| {
                    obj.keys()
                        .all(|k| matches!(k.as_str(), "type" | "cwd" | "workspace" | "path"))
                })
            {
                continue;
            }
        }
        writeln!(staged, "{line}")?;
    }
    staged.as_file().sync_all()?;

    if target == file {
        staged.persist(&target).map_err(|e| e.error)?;
    } else {
        let move_children = children.try_exists()?;
        staged.persist_noclobber(&target).map_err(|e| e.error)?;
        if move_children {
            if let Err(error) = fs::rename(&children, &target_children) {
                fs::remove_file(&target)?;
                return Err(error.into());
            }
        }
        if let Err(error) = fs::remove_file(file) {
            if move_children {
                fs::rename(&target_children, &children)?;
            }
            fs::remove_file(&target)?;
            return Err(error.into());
        }
    }
    Ok(SessionAction {
        original_path: file.into(),
        new_path: target,
    })
}

/// Duplicate a session file with a new UUID and marked as a copy.
pub fn duplicate_session(file: &Path, original_title: Option<&str>) -> Result<SessionAction> {
    if !file.exists() {
        return Err(HistoryError::SessionNotFound(file.to_path_buf()));
    }

    let new_id = generate_uuid();
    let extension = file.extension().and_then(|s| s.to_str()).unwrap_or("jsonl");
    let parent = file.parent().unwrap_or_else(|| Path::new("."));
    let new_path = parent.join(format!("{}.{}", new_id, extension));

    if new_path.exists() {
        return Err(HistoryError::DestinationExists(new_path));
    }

    let original_id = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown");

    let title = original_title
        .filter(|s| !s.is_empty())
        .unwrap_or(original_id);
    let mut staged = titled_session(file, &new_id, &format!("(Copy) {title}"))?;
    let dup_msg = serde_json::json!({
        "type": "assistant",
        "message": {
            "role": "assistant",
            "content": format!("Session duplicated from {}", original_id)
        }
    });
    writeln!(staged, "{dup_msg}")?;
    staged.as_file().sync_all()?;
    staged.persist_noclobber(&new_path).map_err(|e| e.error)?;

    Ok(SessionAction {
        original_path: file.to_path_buf(),
        new_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn create_test_session(dir: &Path, id: &str, content: &str) -> PathBuf {
        let path = dir.join(format!("{}.jsonl", id));
        let mut f = File::create(&path).unwrap();
        write!(f, "{}", content).unwrap();
        path
    }

    #[test]
    fn test_generate_uuid() {
        let uuid1 = generate_uuid();
        let uuid2 = generate_uuid();
        assert_ne!(uuid1, uuid2);
        assert_eq!(uuid1.len(), 36); // UUID format: 8-4-4-4-12
    }

    #[test]
    fn rename_replaces_only_custom_titles_and_keeps_the_session_id() {
        let tmp = TempDir::new().unwrap();
        let content = r#"{"type":"summary","summary":"Original summary","leafUuid":"leaf"}
{"type":"user","message":{"role":"user","content":"Hello"}}
{"type":"ai-title","aiTitle":"Generated"}
"#;
        let old = r#"{"type":"custom-title","customTitle":"Old title"}"#;
        let path = create_test_session(
            tmp.path(),
            "test-session",
            &format!("{old}\n{content}{old}\n"),
        );

        rename_session(&path, "First name").unwrap();
        rename_session(&path, "A \"better\" name").unwrap();

        let saved = fs::read_to_string(path).unwrap();
        let (first, rest) = saved.split_once('\n').unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(first).unwrap(),
            serde_json::json!({"type":"custom-title","sessionId":"test-session","customTitle":"A \"better\" name"})
        );
        assert_eq!(rest, content);
    }

    #[test]
    fn rename_leaves_an_unrecognised_transcript_intact() {
        let tmp = TempDir::new().unwrap();
        for line in [
            "incomplete",
            "{}",
            r#"{"type":"custom-title","customTitle":42}"#,
        ] {
            let content = format!("{{\"type\":\"user\"}}\n{line}");
            let path = create_test_session(tmp.path(), "session", &content);
            assert!(rename_session(&path, "New name").is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), content);
            assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn repath_refuses_malformed_records_and_existing_child_directories() {
        let tmp = TempDir::new().unwrap();
        let projects = tmp.path();
        let session = create_test_session(projects, "session", "broken json");
        assert!(repath_session(&session, "/new", projects).is_err());
        assert_eq!(fs::read_to_string(&session).unwrap(), "broken json");
        let target = projects.join("-new/session.jsonl");
        assert!(!target.exists());

        fs::write(&session, r#"{"type":"user","cwd":"/old"}"#).unwrap();
        fs::create_dir_all(target.with_extension("")).unwrap();
        assert!(matches!(
            repath_session(&session, "/new", projects),
            Err(HistoryError::DestinationExists(_))
        ));
        assert!(session.exists());
        assert!(!target.exists());
    }

    #[test]
    fn repath_replaces_only_the_directory_metadata_in_the_same_encoded_folder() {
        let tmp = TempDir::new().unwrap();
        let encoded = tmp.path().join("-my-project");
        fs::create_dir(&encoded).unwrap();
        let content = "{\"type\":\"metadata\",\"cwd\":\"/my_project\"}\n{\"type\":\"user\",\"message\":\"look in /my_project\"}\n";
        let session = create_test_session(&encoded, "session", content);
        let result = repath_session(&session, "/my-project", tmp.path()).unwrap();
        assert_eq!(result.new_path, session);
        let updated = fs::read_to_string(&session).unwrap();
        assert_eq!(updated.matches("metadata").count(), 1);
        assert!(updated.contains("/my-project"));
        assert!(updated.contains("look in /my_project"));
    }

    #[test]
    fn test_duplicate_session() {
        let tmp = TempDir::new().unwrap();
        let content = r#"{"type":"user","message":{"role":"user","content":"Hello"}}
"#;
        let path = create_test_session(tmp.path(), "original-id", content);
        rename_session(&path, "Test session").unwrap();

        let result = duplicate_session(&path, Some("Test session")).unwrap();

        assert!(result.new_path.exists());
        assert_ne!(result.original_path, result.new_path);

        let new_content = fs::read_to_string(&result.new_path).unwrap();
        assert!(new_content.contains("(Copy) Test session"));
        let (copy, _) = crate::ChatReader::parse_conversation_file(&result.new_path).unwrap();
        assert_eq!(copy.title(), Some("(Copy) Test session"));
        assert!(new_content.contains("Hello"));
        assert!(new_content.contains("Session duplicated from original-id"));
    }

    #[test]
    fn test_archive_and_unarchive() {
        let tmp = TempDir::new().unwrap();
        let projects_dir = tmp.path().join("projects");
        let project_subdir = projects_dir.join("-test-project");
        fs::create_dir_all(&project_subdir).unwrap();

        let content = r#"{"type":"user","message":{"role":"user","content":"Hello"}}
"#;
        let path = create_test_session(&project_subdir, "test-session", content);

        // Archive
        let archive_result = archive_session(&path, &projects_dir).unwrap();
        assert!(!path.exists());
        assert!(archive_result.new_path.exists());

        // Unarchive
        let archive_dir = archive_root_dir(&projects_dir);
        let unarchive_result =
            unarchive_session(&archive_result.new_path, &archive_dir, &projects_dir).unwrap();
        assert!(unarchive_result.new_path.exists());
        assert!(!archive_result.new_path.exists());
    }
}
