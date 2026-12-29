//! Only UUIDs address managed storage. A project path is never a cleanup target.
use crate::catalog::SessionKey;
use agent_history_lib::AgentHistory;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Operation {
    Create,
    Inspect,
    Recover,
    Clean { key: SessionKey, caches: bool },
    Export(String),
    Move { key: SessionKey, parent: String },
    Trash(SessionKey),
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub path: String,
    pub bytes: u64,
    pub missing: bool,
    pub protected: bool,
}

fn plain(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}
fn directory(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    ensure!(plain(&m) && m.is_dir(), "Unexpected Scratch folder or link");
    Ok(())
}
fn scan(path: &Path, destination: Option<&Path>, depth: u32) -> Result<u64> {
    ensure!(depth < 100, "Too many nested folders");
    directory(path)?;
    let mut total = 0u64;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let source = entry.path();
        let meta = fs::symlink_metadata(&source)?;
        let target = destination.map(|d| d.join(entry.file_name()));
        if !plain(&meta) || (!meta.is_dir() && !meta.is_file()) {
            ensure!(
                target.is_none(),
                "Links and special files cannot be exported"
            );
            continue;
        }
        if meta.is_dir() {
            if let Some(t) = &target {
                fs::create_dir(t)?;
            }
            total = total.saturating_add(scan(&source, target.as_deref(), depth + 1)?);
        } else {
            if let Some(t) = target {
                let mut out = fs::File::create_new(t)?;
                std::io::copy(&mut fs::File::open(source)?, &mut out)?;
            }
            total = total.saturating_add(meta.len());
        }
    }
    Ok(total)
}

pub fn run(history: &AgentHistory, id: Uuid, op: Operation) -> Result<Report> {
    let data = history.data_dir();
    if let Operation::Move { key, parent } = &op {
        let path = data.join("scratch").join(id.to_string()).join("workspace");
        let meta = crate::transfer::resolve(history, key, &path.to_string_lossy())?;
        ensure!(
            history.supports(&meta, agent_history_lib::SessionOperation::Repath)
                && history.blocker(&meta).is_none(),
            "Cannot move this Session right now"
        );
        let mut report = manage(data, id, Operation::Inspect)?;
        if report.missing {
            directory(Path::new(parent))?;
            ensure!(
                Path::new(parent).is_absolute()
                    && !Path::new(parent)
                        .canonicalize()?
                        .starts_with(data.join("scratch").canonicalize()?),
                "Choose a folder outside Scratch storage"
            );
            report.path = parent.clone();
        } else {
            report = manage(data, id, Operation::Export(parent.clone()))?;
        }
        history
            .repath(&meta, &report.path)
            .with_context(|| format!("Could not move Session. Check {}", report.path))?;
        return Ok(report);
    }
    if let Operation::Clean { key, .. } | Operation::Trash(key) = &op {
        let meta = history
            .list_archived_sessions(Some(key.harness))
            .into_iter()
            .find(|m| m.id == key.id)
            .context("Scratch Session must still be archived")?;
        let path = data.join("scratch").join(id.to_string()).join("workspace");
        ensure!(
            meta.path.as_deref().map(Path::new) == Some(path.as_path()),
            "Working directory changed"
        );
        ensure!(history.blocker(&meta).is_none(), "Session in use");
        let _guard = history.lock_turn(&meta)?;
        ensure!(
            !history.list_sessions(None).iter().any(|m| m
                .path
                .as_deref()
                .is_some_and(|p| Path::new(p).starts_with(&path))),
            "Another Session uses this folder"
        );
        return manage(data, id, op);
    }
    manage(data, id, op)
}

fn manage(data: &Path, id: Uuid, op: Operation) -> Result<Report> {
    let base = data.join("scratch");
    let owned = base.join(id.to_string());
    let marker = owned.join("metadata.json");
    let mut dir = owned.join("workspace");
    let identity = serde_json::to_vec(&serde_json::json!({"scratch":id,"version":1}))?;
    if matches!(op, Operation::Create) {
        fs::create_dir_all(&base)?;
        directory(&base)?;
        fs::create_dir(&owned)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&owned, fs::Permissions::from_mode(0o700))?;
        }
        use std::io::Write;
        fs::File::create_new(&marker)?.write_all(&identity)?;
    }
    directory(&base)?;
    directory(&owned)?;
    let meta = fs::symlink_metadata(&marker)?;
    ensure!(
        plain(&meta)
            && meta.is_file()
            && meta.len() == identity.len() as u64
            && fs::read(&marker)? == identity,
        "Unrecognized Scratch folder"
    );
    if matches!(op, Operation::Create | Operation::Recover) && !dir.try_exists()? {
        fs::create_dir(&dir)?;
    }
    let mut missing = match fs::symlink_metadata(&dir) {
        Ok(_) => {
            directory(&dir)?;
            false
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(e) => return Err(e.into()),
    };
    if let Operation::Trash(_) = op {
        ensure!(
            cfg!(target_os = "macos") && !missing,
            "Trash is available on this Mac only"
        );
        ensure!(
            std::process::Command::new("/usr/bin/trash")
                .arg(&dir)
                .status()?
                .success(),
            "Could not move workspace to Trash"
        );
        missing = true;
    } else if let Operation::Export(to) = op {
        let parent = Path::new(&to);
        ensure!(
            parent.is_absolute() && !missing,
            "Choose an existing destination"
        );
        directory(parent)?;
        ensure!(
            !parent.canonicalize()?.starts_with(base.canonicalize()?),
            "Choose a folder outside Scratch storage"
        );
        let out = parent.join(format!("Scratch-{id}"));
        fs::create_dir(&out)?;
        scan(&dir, Some(&out), 0)?;
        dir = out;
    } else if let Operation::Clean { caches, .. } = op {
        if !missing {
            if caches {
                clean_cache(&dir)?;
            }
            if fs::read_dir(&dir)?.next().is_none() {
                fs::remove_dir(&dir)?;
                missing = true;
            }
        }
    }
    Ok(Report {
        path: dir.to_string_lossy().into_owned(),
        bytes: if missing { 0 } else { scan(&dir, None, 0)? },
        missing,
        protected: !missing && fs::read_dir(dir)?.next().is_some(),
    })
}

// Limit automatic eviction to compiled Python files with a bytecode header.
// Never recursively delete a directory, even one named like a build cache.
fn clean_cache(dir: &Path) -> Result<()> {
    use std::io::Read;
    let cache = dir.join("__pycache__");
    if directory(&cache).is_err() {
        return Ok(());
    }
    let mut files = vec![];
    for e in fs::read_dir(&cache)? {
        let path = e?.path();
        let m = fs::symlink_metadata(&path)?;
        let mut header = [0; 16];
        if !plain(&m)
            || !m.is_file()
            || !path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|s| s.contains(".cpython-") && s.ends_with(".pyc"))
            || fs::File::open(&path)?.read_exact(&mut header).is_err()
            || header[2..4] != [13, 10]
        {
            return Ok(());
        }
        files.push(path);
    }
    if fs::read_dir(dir)?.count() != 1 {
        return Ok(());
    }
    for path in files {
        fs::remove_file(path)?;
    }
    fs::remove_dir(cache)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cleanup_requires_an_archived_session_at_its_original_managed_path() {
        let tmp = tempfile::tempdir().unwrap();
        let roots =
            agent_history_lib::fixtures::build_fixture_home(tmp.path(), 1700000000000).unwrap();
        let history = AgentHistory::with_roots(roots);
        let id = Uuid::new_v4();
        let path = run(&history, id, Operation::Create).unwrap().path;
        let meta = history
            .list_sessions(Some(agent_history_lib::Harness::Claude))
            .into_iter()
            .find(|m| history.supports(m, agent_history_lib::SessionOperation::Repath))
            .unwrap();
        let key = SessionKey::of(&meta);
        let clean = || {
            run(
                &history,
                id,
                Operation::Clean {
                    key: key.clone(),
                    caches: true,
                },
            )
        };
        assert!(clean().is_err());
        history.repath(&meta, &path).unwrap();
        let current = crate::transfer::resolve(&history, &key, &path).unwrap();
        assert!(clean().is_err());
        history.archive(&current).unwrap();
        let project = Path::new(&path).join(".git");
        fs::create_dir(&project).unwrap();
        assert!(clean().unwrap().protected);
        fs::remove_dir(project).unwrap();
        assert!(clean().unwrap().missing);
        assert!(history.find_archived_by_id(&key.id).is_some());
        assert_eq!(run(&history, id, Operation::Recover).unwrap().path, path);
    }
    #[test]
    fn only_empty_owned_directories_are_removed_and_can_be_recreated() {
        let home = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let run = |op| manage(home.path(), id, op);
        let path = run(Operation::Create).unwrap().path;
        let dir = Path::new(&path);
        assert!(run(Operation::Create).is_err());
        let clean = || {
            run(Operation::Clean {
                key: SessionKey {
                    harness: agent_history_lib::Harness::Codex,
                    id: "test".into(),
                },
                caches: true,
            })
        };
        fs::write(dir.join("notes"), "keep").unwrap();
        assert!(clean().unwrap().protected);
        let export = run(Operation::Export(home.path().display().to_string())).unwrap();
        assert_eq!(
            fs::read(Path::new(&export.path).join("notes")).unwrap(),
            b"keep"
        );
        fs::remove_file(dir.join("notes")).unwrap();
        assert!(clean().unwrap().missing);
        assert_eq!(run(Operation::Recover).unwrap().path, path);
        assert!(dir.is_dir());
        fs::write(dir.parent().unwrap().join("metadata.json"), "{}").unwrap();
        assert!(clean().is_err());
        assert!(dir.is_dir());
    }
    #[cfg(unix)]
    #[test]
    fn swapped_workspace_never_follows_a_link() {
        let home = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let dir = manage(home.path(), id, Operation::Create).unwrap().path;
        fs::remove_dir(&dir).unwrap();
        std::os::unix::fs::symlink(home.path(), &dir).unwrap();
        assert!(manage(home.path(), id, Operation::Recover).is_err());
    }
}
