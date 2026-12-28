//! Native Session copies. Only this computer resolves paths and opens its own Harness storage.
pub mod code;
use std::fs;
use std::io::{BufRead, Read, Write};
use std::path::Path;

use agent_history_lib::{
    codex_store::rollout_lines,
    codex_write::{register_thread, NewThread},
    transfer::target_path,
    AgentHistory, CodexHome, ConversationMeta, Harness, HistoryRoots, SessionOperation,
    TransferRoots,
};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use uuid::Uuid;

use crate::catalog::SessionKey;
use crate::models::PROVIDERS;

pub fn resolve(history: &AgentHistory, key: &SessionKey, cwd: &str) -> Result<ConversationMeta> {
    resolve_in(history, key, cwd, false)
}

pub fn resolve_in(
    history: &AgentHistory,
    key: &SessionKey,
    cwd: &str,
    archived: bool,
) -> Result<ConversationMeta> {
    ensure!(PROVIDERS.contains(&key.harness), "Unsupported provider");
    let list = if archived {
        history.list_archived_sessions(Some(key.harness))
    } else {
        history.list_sessions(Some(key.harness))
    };
    let mut matches = list.into_iter().filter(|m| {
        m.id == key.id
            && m.harness == key.harness
            && m.path.as_deref() == Some(cwd)
            && history.supports(
                m,
                if archived {
                    SessionOperation::Unarchive
                } else {
                    SessionOperation::Continue
                },
            )
    });
    let meta = matches
        .next()
        .context("Session missing, moved or archived. Refresh this computer before continuing.")?;
    ensure!(
        matches.next().is_none(),
        "Multiple matching native sessions. Refusing to guess."
    );
    Ok(meta)
}

pub fn move_session(
    history: &AgentHistory,
    key: SessionKey,
    cwd: &str,
    peer: Option<SessionKey>,
    archive: bool,
) -> Result<()> {
    move_linked(history, key, cwd, peer.into_iter().collect(), archive)
}

pub fn move_linked(
    history: &AgentHistory,
    key: SessionKey,
    cwd: &str,
    peers: Vec<SessionKey>,
    archive: bool,
) -> Result<()> {
    let mut ids = std::collections::HashSet::from([key.harness]);
    ensure!(
        peers.iter().all(|p| ids.insert(p.harness)),
        "Invalid linked session"
    );
    let group = peers
        .iter()
        .chain([&key])
        .map(|k| resolve_in(history, k, cwd, !archive))
        .collect::<Result<Vec<_>>>()?;
    move_group(history, group, archive)?;
    Ok(())
}

pub fn move_group(
    history: &AgentHistory,
    group: Vec<ConversationMeta>,
    archive: bool,
) -> agent_history_lib::Result<()> {
    use agent_history_lib::HistoryError;
    for m in &group {
        history.release_worker(m)?;
        if let Some(b) = history.blocker(m) {
            return Err(HistoryError::Unsupported(b.reason("move linked sessions")));
        }
    }
    let directories: std::collections::BTreeSet<_> =
        group.iter().filter_map(|m| m.path.clone()).collect();
    if !archive {
        for path in &directories {
            crate::source::trees::restoring(history, path).map_err(|e| {
                HistoryError::Unsupported(format!("Could not restore the worktree. {e:#}"))
            })?;
        }
    }
    let change = |m: &ConversationMeta, on: bool| {
        if on {
            history.archive(m)
        } else {
            history.unarchive(m)
        }
    };
    let mut moved = Vec::new();
    for meta in group {
        match change(&meta, archive) {
            Ok(outcome) => moved.push(ConversationMeta {
                file: outcome.file,
                archived: archive,
                ..meta
            }),
            Err(e) => {
                let errors = moved
                    .iter()
                    .rev()
                    .filter_map(|m| change(m, !archive).err())
                    .map(|e| e.to_string())
                    .collect::<Vec<_>>();
                if errors.is_empty() {
                    return Err(e);
                }
                return Err(HistoryError::Unsupported(format!(
                    "{e}. Cannot roll back linked sessions: {}",
                    errors.join(", ")
                )));
            }
        }
    }
    if archive {
        for path in directories {
            crate::source::trees::archived(history, &path);
        }
    }
    Ok(())
}

const MAX_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Source {
    pub key: SessionKey,
    pub peer: Option<SessionKey>,
    pub cwd: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Operation {
    Code(code::Request),
    Browse {
        path: Option<String>,
    },
    Export(Source),
    Import {
        cwd: String,
        sessions: Vec<Snapshot>,
    },
    FinishMove {
        source: Source,
        revision: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Folders {
    pub path: String,
    pub parent: Option<String>,
    pub children: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Code(code::Response),
    Folders(Folders),
    Exported(Vec<Snapshot>),
    Imported(Vec<SessionKey>),
    Archived,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub key: SessionKey,
    title: Option<String>,
    turns: usize,
    compressed: String,
}

impl Source {
    pub fn keys(&self) -> impl Iterator<Item = &SessionKey> {
        std::iter::once(&self.key).chain(self.peer.iter())
    }
}

pub fn revision(sessions: &[Snapshot]) -> String {
    let mut hash = Sha256::new();
    for s in sessions {
        hash.update(Sha256::digest(s.key.row_key()));
        hash.update(Sha256::digest(s.title.as_deref().unwrap_or_default()));
        hash.update(Sha256::digest(&s.compressed));
    }
    format!("{:x}", hash.finalize())
}

fn directory(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute(),
        "Enter an absolute folder path on the destination computer"
    );
    ensure!(
        path.is_dir(),
        "Folder does not exist on this computer: {}",
        path.display()
    );
    fs::read_dir(path).context("Cannot open the destination folder")?;
    Ok(())
}

fn browse(path: Option<String>) -> Result<Folders> {
    let path = path
        .map(Into::into)
        .or_else(dirs::home_dir)
        .context("No home folder")?;
    directory(&path)?;
    let mut children = Vec::new();
    for entry in fs::read_dir(&path)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name.starts_with('.') && entry.path().is_dir() {
            children.push(entry.path().display().to_string());
        }
    }
    children.sort_by_cached_key(|s| s.to_lowercase());
    Ok(Folders {
        path: path.display().to_string(),
        parent: path.parent().map(|p| p.display().to_string()),
        children,
    })
}

pub fn execute(roots: &HistoryRoots, op: Operation) -> Result<Response> {
    let history = AgentHistory::with_roots(roots.clone());
    match op {
        Operation::Code(req) => Ok(Response::Code(code::execute(roots, &history, req)?)),
        Operation::Browse { path } => Ok(Response::Folders(browse(path)?)),
        Operation::Export(source) => Ok(Response::Exported(export(&history, &source)?)),
        Operation::Import { cwd, sessions } => {
            directory(Path::new(&cwd))?;
            for s in &sessions {
                crate::runner::executable(s.key.harness)?;
            }
            Ok(Response::Imported(install(
                &history, roots, &cwd, sessions,
            )?))
        }
        Operation::FinishMove {
            source,
            revision: previous,
        } => {
            let current = export(&history, &source)?;
            ensure!(
                revision(&current) == previous,
                "Source changed during transfer. Kept the original session."
            );
            move_session(&history, source.key, &source.cwd, source.peer, true)?;
            Ok(Response::Archived)
        }
    }
}

fn export(history: &AgentHistory, source: &Source) -> Result<Vec<Snapshot>> {
    ensure!(
        source
            .peer
            .as_ref()
            .is_none_or(|peer| peer.harness != source.key.harness),
        "Invalid linked session"
    );
    source
        .keys()
        .map(|key| {
            let meta = resolve(history, key, &source.cwd)?;
            ensure!(
                history.supports(&meta, SessionOperation::Duplicate),
                "This session cannot be copied to another computer"
            );
            history.release_worker(&meta)?;
            if let Some(b) = history.blocker(&meta) {
                bail!("{}", b.reason("copy this session"));
            }
            let mut bytes = vec![];
            rollout_lines(&meta.file)?
                .take(MAX_BYTES + 1)
                .read_to_end(&mut bytes)?;
            ensure!(
                bytes.len() as u64 <= MAX_BYTES,
                "The session exceeds the 256 MiB transfer limit"
            );
            let turns = history.get_transcript_for(&meta.locator())?.turns.len();
            ensure!(turns > 0, "Session has no readable turns");
            let compressed = STANDARD.encode(zstd::encode_all(bytes.as_slice(), 3)?);
            Ok(Snapshot {
                key: key.clone(),
                title: meta.title().map(str::to_owned),
                turns,
                compressed,
            })
        })
        .collect()
}

fn rebind(value: &mut Value, previous: &SessionKey, new: &SessionKey) {
    match value {
        Value::String(text) => crate::handoff::rebind_receipt(text, previous, new),
        Value::Object(map) => map.values_mut().for_each(|v| rebind(v, previous, new)),
        Value::Array(list) => list.iter_mut().for_each(|v| rebind(v, previous, new)),
        _ => {}
    }
}

fn rewrite(
    snapshot: &Snapshot,
    id: &str,
    cwd: &str,
    peer: Option<(&SessionKey, &SessionKey)>,
    out: &mut NamedTempFile,
) -> Result<()> {
    let data = STANDARD.decode(&snapshot.compressed)?;
    let mut input = zstd::Decoder::new(data.as_slice())?;
    input.window_log_max(28)?;
    let mut reader = std::io::BufReader::new(input.take(MAX_BYTES + 1));
    let mut line = String::new();
    let mut header = false;
    while reader.read_line(&mut line)? > 0 {
        if line.trim().is_empty() {
            line.clear();
            continue;
        }
        let mut row: Value = serde_json::from_str(&line).context("Incomplete session record")?;
        let kind = row["type"]
            .as_str()
            .context("Unrecognized session record")?;
        match snapshot.key.harness {
            Harness::Codex => {
                let meta = kind == "session_meta";
                if meta || kind == "turn_context" {
                    let p = row["payload"]
                        .as_object_mut()
                        .context("Invalid Codex metadata")?;
                    if meta {
                        ensure!(
                            p.get("id").and_then(Value::as_str) == Some(&snapshot.key.id),
                            "Unexpected Codex session ID"
                        );
                        p.insert("id".into(), id.into());
                        header = true;
                    }
                    p.insert("cwd".into(), cwd.into());
                    if p.contains_key("runtime_workspace_roots") {
                        p.insert("runtime_workspace_roots".into(), serde_json::json!([cwd]));
                    }
                }
            }
            Harness::Claude => {
                if matches!(kind, "user" | "assistant") {
                    header = true;
                }
                if matches!(kind, "user" | "assistant") || row.get("cwd").is_some() {
                    row["cwd"] = cwd.into();
                }
                if row.get("sessionId").is_some() {
                    row["sessionId"] = id.into();
                }
            }
            _ => bail!("Unsupported session format"),
        }
        if let Some((previous, new)) = peer {
            rebind(&mut row, previous, new);
        }
        writeln!(out, "{row}")?;
        line.clear();
    }
    ensure!(
        reader.into_inner().limit() > 0,
        "Session exceeds transfer limit"
    );
    ensure!(header, "No native session records found");
    if snapshot.key.harness == Harness::Claude {
        if let Some(title) = snapshot.title.as_ref() {
            writeln!(
                out,
                "{}",
                serde_json::json!({"type":"custom-title","customTitle":title,"sessionId":id})
            )?;
        }
    }
    out.as_file().sync_all()?;
    Ok(())
}

fn install(
    history: &AgentHistory,
    roots: &HistoryRoots,
    cwd: &str,
    sessions: Vec<Snapshot>,
) -> Result<Vec<SessionKey>> {
    ensure!(
        matches!(sessions.as_slice(), [_])
            || matches!(sessions.as_slice(), [a,b] if a.key.harness!=b.key.harness),
        "Invalid session group"
    );
    let now = Utc::now().timestamp_millis();
    let mut created = vec![];
    let result = (|| {
        let keys: Vec<_> = sessions
            .iter()
            .map(|session| SessionKey {
                harness: session.key.harness,
                id: Uuid::new_v4().to_string(),
            })
            .collect();
        let mut codex = None;
        for (index, session) in sessions.iter().enumerate() {
            let harness = session.key.harness;
            ensure!(
                matches!(harness, Harness::Codex | Harness::Claude),
                "Unsupported session format"
            );
            let id = keys[index].id.clone();
            let peer = sessions.get(1 - index).map(|p| (&p.key, &keys[1 - index]));
            let path = target_path(&id, cwd, now, harness, &TransferRoots::from(roots))?;
            let parent = path.parent().context("Missing session directory")?;
            fs::create_dir_all(parent)?;
            let mut tmp = NamedTempFile::new_in(parent)?;
            rewrite(session, &id, cwd, peer, &mut tmp)?;
            tmp.persist_noclobber(&path)?;
            created.push(path.clone());
            let locator =
                agent_history_lib::SessionLocator::file_session(id.clone(), harness, path.clone());
            let (meta, transcript) = history.get_meta_and_transcript(&locator)?;
            ensure!(
                meta.id == id
                    && meta.path.as_deref() == Some(cwd)
                    && session.turns > 0
                    && transcript.turns.len() == session.turns,
                "Could not verify the copied session"
            );
            if harness == Harness::Codex {
                let first = transcript
                    .first_user_text()
                    .unwrap_or("Copied session")
                    .to_owned();
                codex = Some((id, path, session.title.clone(), first));
            }
        }
        let home = CodexHome::at(roots.codex_home.clone());
        if let Some((id, path, title, first)) = codex.filter(|_| home.state_db().exists()) {
            register_thread(
                &home,
                &NewThread {
                    id: &id,
                    rollout: &path,
                    cwd,
                    title: title.as_deref().unwrap_or(&first),
                    first_user_message: &first,
                    created_ms: now,
                    updated_ms: now,
                },
            )?;
        }
        Ok(keys)
    })();
    if result.is_err() {
        for file in created {
            let _ = fs::remove_file(file);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_history_lib::fixtures::build_fixture_home;

    #[test]
    fn both_native_histories_survive_a_copy_and_a_verified_move() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let roots = build_fixture_home(home.path(), 1_767_225_600_000).unwrap();
        let target = build_fixture_home(other.path(), 1_767_225_600_000).unwrap();
        let from = AgentHistory::with_roots(roots.clone());
        let to = AgentHistory::with_roots(target.clone());
        let codex = from.list_sessions(Some(Harness::Codex));
        let claude = from.list_sessions(Some(Harness::Claude));
        let root = &codex[0];
        let peer = claude.iter().find(|m| m.path.is_some()).unwrap();
        from.repath(root, peer.path.as_deref().unwrap()).unwrap();
        let source = Source {
            key: SessionKey::of(root),
            peer: Some(SessionKey::of(peer)),
            cwd: peer.path.clone().unwrap(),
        };
        let cwd = other.path().display().to_string();
        let snapshots = export(&from, &source).unwrap();
        let previous = revision(&snapshots);
        let keys = install(&to, &target, &cwd, snapshots).unwrap();
        assert_eq!(keys.len(), 2);
        for (old, new) in source.keys().zip(&keys) {
            assert_ne!(old.id, new.id);
            let original = resolve(&from, old, &source.cwd).unwrap();
            let copy = resolve(&to, new, &cwd).unwrap();
            let mut a = from.get_transcript_for(&original.locator()).unwrap();
            // The child transcript is a separate Session on the source computer.
            for part in a.turns.iter_mut().flat_map(|t| &mut t.parts) {
                if let agent_history_lib::Part::ToolCall(call) = part {
                    if let Some(child) = &mut call.child {
                        child.file = None;
                    }
                }
            }
            let b = to.get_transcript_for(&copy.locator()).unwrap();
            assert_eq!(a.turns, b.turns);
            assert!(copy.file.starts_with(other.path()));
        }
        execute(
            &roots,
            Operation::FinishMove {
                source: source.clone(),
                revision: previous,
            },
        )
        .unwrap();
        for key in source.keys() {
            assert!(resolve(&from, key, &source.cwd).is_err());
            assert!(resolve_in(&from, key, &source.cwd, true).is_ok());
        }
    }

    #[test]
    fn a_changed_original_stays_live_and_invalid_copies_leave_no_partial_pair() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let roots = build_fixture_home(home.path(), 1_767_225_600_000).unwrap();
        let target = HistoryRoots::under_home(other.path());
        let from = AgentHistory::with_roots(roots.clone());
        let to = AgentHistory::with_roots(target.clone());
        let m = from
            .list_sessions(Some(Harness::Claude))
            .into_iter()
            .find(|m| m.path.is_some())
            .unwrap();
        let source = Source {
            key: SessionKey::of(&m),
            peer: None,
            cwd: m.path.clone().unwrap(),
        };
        let mut snapshots = export(&from, &source).unwrap();
        let before = revision(&snapshots);
        let mut file = fs::OpenOptions::new().append(true).open(&m.file).unwrap();
        writeln!(file, "\n{{\"type\":\"summary\",\"summary\":\"new title\"}}").unwrap();
        drop(file);
        assert!(execute(
            &roots,
            Operation::FinishMove {
                source: source.clone(),
                revision: before
            }
        )
        .is_err());
        assert!(resolve(&from, &source.key, &source.cwd).is_ok());
        snapshots.push(Snapshot {
            key: SessionKey {
                harness: Harness::Codex,
                id: "wrong".into(),
            },
            title: None,
            turns: 1,
            compressed: "invalid payload".into(),
        });
        assert!(install(&to, &target, other.path().to_str().unwrap(), snapshots).is_err());
        assert!(to.list_sessions(Some(Harness::Claude)).is_empty());
        assert!(directory(Path::new("relative")).is_err());
        assert!(directory(&other.path().join("missing")).is_err());
    }
}
