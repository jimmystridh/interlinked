//! Set native archive state before returning legacy files to their projects.

mod marker;
mod migration;
mod prompts;
mod transfer;

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde_json::value::{to_raw_value, RawValue};
use serde_json::{json, Value};
use tempfile::NamedTempFile;

use super::{is_record, ClaudeDesktop, Record};
use crate::{
    archive_root_dir, encode_path_to_dir_name, AgentHistory, ConversationMeta, HistoryError,
    MutationOutcome, Result, SessionKind,
};
pub(super) use marker::terminal_archived;
use transfer::Transfer;

const APP: &str = "Claude desktop";

fn invalid(reason: &str) -> HistoryError {
    HistoryError::UnrecognisedStorage("Claude Code", reason.into())
}

impl AgentHistory {
    pub(crate) fn set_claude_archived(
        &self,
        meta: &ConversationMeta,
        archived: bool,
    ) -> Result<MutationOutcome> {
        let projects = self.claude_projects_dir();
        let archive = archive_root_dir(projects);
        let legacy = meta.file.starts_with(&archive);
        let desktop = self.claude_desktop();
        let links = desktop.archive_links(legacy)?;
        let paths = links.get(&meta.id).map(Vec::as_slice).unwrap_or_default();
        let _desktop = (!paths.is_empty())
            .then(|| desktop.guard_archive())
            .transpose()?;
        if legacy {
            if let Some(existing) = migration::transcripts(projects)?.get(&meta.id) {
                return Err(HistoryError::DestinationExists(existing[0].clone()));
            }
        }
        let change = NativeArchive::plan(self, meta, paths, archived, false)?;
        change.apply()?;
        Ok(MutationOutcome {
            id: meta.id.clone(),
            file: change.transcript,
        })
    }
}

impl ClaudeDesktop {
    fn guard_archive(&self) -> Result<Option<File>> {
        let quit = || {
            HistoryError::Unsupported(
                "Quit Claude desktop before changing a Code-tab archive".into(),
            )
        };
        #[cfg(target_os = "macos")]
        if dirs::config_dir().is_some_and(|dir| dir.join("Claude") == self.root()) {
            use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
            let mut system = System::new();
            system.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing(),
            );
            if system
                .processes()
                .values()
                .any(|process| process.name() == "Claude")
            {
                return Err(quit());
            }
        }
        let lock = self.root().join("running-app.lock");
        if !lock.try_exists()? {
            return Ok(None);
        }
        let file = File::open(lock)?;
        match file.try_lock_shared() {
            Ok(()) => Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) => Err(quit()),
            Err(fs::TryLockError::Error(error)) => Err(error.into()),
        }
    }

    fn archive_links(&self, legacy: bool) -> Result<HashMap<String, Vec<PathBuf>>> {
        let dir = self.code_dir();
        let mut links = HashMap::<String, Vec<PathBuf>>::new();
        if !dir.try_exists()? {
            return Ok(links);
        }
        for entry in walkdir::WalkDir::new(&dir).max_depth(3) {
            let entry = entry.map_err(std::io::Error::from)?;
            if entry.depth() != 3 || !is_record(entry.path()) || !entry.file_type().is_file() {
                continue;
            }
            let bytes = fs::read(entry.path())?;
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Link {
                cli_session_id: Option<String>,
            }
            let Ok(link) = serde_json::from_slice::<Link>(&bytes) else {
                continue;
            };
            let id = match link.cli_session_id {
                Some(id) => id,
                None if legacy => {
                    let record: Value = serde_json::from_slice(&bytes)?;
                    let Some(id) = lost_link(&record) else {
                        continue;
                    };
                    id.to_owned()
                }
                None => continue,
            };
            links.entry(id).or_default().push(entry.into_path());
        }
        Ok(links)
    }
}

/// A failed resume of an imported transcript can make Claude forget its
/// cliSessionId. Only repair an unambiguous single abandoned link.
fn lost_link(record: &Value) -> Option<&str> {
    let id = record["lastAssistantCliSessionId"].as_str()?;
    let prior = record["priorCliSessionLeftAt"].as_object()?;
    (record.get("cliSessionId").is_none()
        && record["fromCliTranscript"] == true
        && record["sessionId"] == format!("local_{id}")
        && record["priorErrorMark"]["category"] == "cli_resume_not_found"
        && record["givenUpCliSessionIds"] == json!([id])
        && record["cliSessionIdsLeftSinceAnswer"] == json!([id])
        && prior.len() == 1
        && prior.get(id).is_some_and(Value::is_i64))
    .then_some(id)
}

struct NativeArchive {
    transcript: PathBuf,
    backup: PathBuf,
    transfer: Option<Transfer>,
    record: Option<Change>,
    marker: Option<Change>,
}

impl NativeArchive {
    fn plan(
        history: &AgentHistory,
        meta: &ConversationMeta,
        paths: &[PathBuf],
        archived: bool,
        join: bool,
    ) -> Result<Self> {
        let source = &meta.file;
        let transcript = live_path(history.claude_projects_dir(), meta)?;
        let legacy = source != &transcript;
        let transfer = legacy
            .then(|| Transfer::plan(source, &transcript, join))
            .transpose()?;
        let now = Utc::now();
        let record = match paths {
            [] if meta.kind == SessionKind::ClaudeDesktop => {
                return Err(invalid("the Code-tab record is missing"));
            }
            [] => {
                if legacy {
                    migration::validate_transcript(source, &meta.id, false, true)?;
                }
                None
            }
            [path] => Some(Change::code_record(path, meta, archived, legacy, now)?),
            _ => {
                return Err(invalid(
                    "multiple Code-tab records claim the same transcript",
                ))
            }
        };
        let marker = marker::plan(source, &transcript, archived, record.is_some(), now)?;
        Ok(Self {
            transcript,
            backup: history
                .data_dir()
                .join("backups/claude")
                .join(&meta.id)
                .join(uuid::Uuid::new_v4().to_string()),
            transfer,
            record,
            marker,
        })
    }

    fn apply(&self) -> Result<()> {
        for (change, name) in [
            (&self.record, "record.json"),
            (&self.marker, "archived.json"),
        ] {
            if let Some(bytes) = change.as_ref().and_then(|c| c.original.as_ref()) {
                private_dir(&self.backup)?;
                save_new(&self.backup.join(name), bytes)?;
            }
        }
        if let Some(transfer) = &self.transfer {
            private_dir(&self.backup)?;
            private_dir(self.transcript.parent().unwrap())?;
            transfer.backup(&self.backup)?;
        }
        if let Some(record) = &self.record {
            record.write()?;
        }
        if let Some(marker) = &self.marker {
            if let Err(error) = marker.write() {
                if let Some(record) = &self.record {
                    record.rollback()?;
                }
                return Err(error);
            }
        }
        if let Some(transfer) = &self.transfer {
            if let Err(error) = transfer.apply(&self.backup) {
                let marker_result = self.marker.as_ref().map(Change::rollback).transpose();
                if let Some(record) = &self.record {
                    record.rollback()?;
                }
                marker_result?;
                return Err(error);
            }
        }
        Ok(())
    }
}

fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(path)?;
    if path.is_symlink() {
        return Err(HistoryError::InvalidPath(path.to_owned()));
    }
    Ok(())
}

fn live_path(projects: &Path, meta: &ConversationMeta) -> Result<PathBuf> {
    let archive = archive_root_dir(projects);
    let source = &meta.file;
    let legacy = source.starts_with(&archive);
    let root = if legacy { archive.as_path() } else { projects };
    let project = source
        .parent()
        .ok_or_else(|| HistoryError::InvalidPath(source.clone()))?;
    if project.parent() != Some(root)
        || project.file_name().is_none()
        || source.file_stem().and_then(|s| s.to_str()) != Some(&meta.id)
        || source.extension().is_none_or(|ext| ext != "jsonl")
        || !source.is_file()
        || source.is_symlink()
        || project.is_symlink()
        || root.is_symlink()
        || matches!(meta.id.as_str(), "" | "." | "..")
    {
        return Err(HistoryError::InvalidPath(source.clone()));
    }
    let transcript = projects.join(source.strip_prefix(root).unwrap());
    if projects.is_symlink() || transcript.parent().is_some_and(Path::is_symlink) {
        return Err(HistoryError::InvalidPath(transcript));
    }
    Ok(transcript)
}

struct Change {
    path: PathBuf,
    original: Option<Vec<u8>>,
    updated: Vec<u8>,
}

impl Change {
    fn code_record(
        path: &Path,
        meta: &ConversationMeta,
        archived: bool,
        legacy: bool,
        now: chrono::DateTime<Utc>,
    ) -> Result<Self> {
        let source = &meta.file;
        let original = fs::read(path)?;
        let record: Record = serde_json::from_slice(&original)?;
        let data: Value = serde_json::from_slice(&original)?;
        let repair = legacy && lost_link(&data) == Some(&meta.id);
        if (!repair && record.cli_session_id.as_ref() != Some(&meta.id))
            || data["sessionId"].as_str() != path.file_stem().and_then(|s| s.to_str())
            || !data["isArchived"].is_boolean()
            || data.get("recordKind").is_some_and(|kind| kind != "ccd")
            || data
                .get("archiveSetAtMs")
                .is_some_and(|value| !value.is_i64())
            || data
                .get("transcriptUnavailable")
                .is_some_and(|value| !value.is_boolean())
        {
            return Err(invalid("unexpected Code-tab identity or archive fields"));
        }
        if !data["standingAsk"].is_null() || !data["enteredWorktree"].is_null() {
            return Err(HistoryError::Unsupported(
                "Use Claude desktop to handle this session’s pending question or worktree".into(),
            ));
        }
        if !legacy && record.code_archived() == archived {
            return Err(HistoryError::OverwrittenBy(APP));
        }
        if repair {
            let project = source.parent().unwrap();
            let cwd = data["cwd"]
                .as_str()
                .ok_or_else(|| invalid("missing project"))?;
            if project.file_name().and_then(|s| s.to_str()) != Some(&encode_path_to_dir_name(cwd)) {
                return Err(invalid(
                    "abandoned transcript belongs to a different project",
                ));
            }
        }
        if legacy {
            migration::validate_transcript(source, &meta.id, repair, false)?;
        }

        let timestamp = now.timestamp_millis();
        // Keep unknown settings, nested payloads and numeric precision intact.
        let mut fields: BTreeMap<String, Box<RawValue>> = serde_json::from_slice(&original)?;
        if repair {
            fields.insert("cliSessionId".into(), to_raw_value(&meta.id)?);
            for key in [
                "priorErrorMark",
                "priorCliSessionLeftAt",
                "givenUpCliSessionIds",
                "cliSessionIdsLeftSinceAnswer",
            ] {
                fields.remove(key);
            }
        }
        if legacy {
            fields.remove("transcriptUnavailable");
        }
        if data["isArchived"] != archived || record.archived_in_terminal_at_ms.is_some() {
            fields.insert("isArchived".into(), to_raw_value(&archived)?);
            fields.insert("archiveSetAtMs".into(), to_raw_value(&timestamp)?);
            fields.remove("archivedInTerminalAtMs");
            if archived {
                fields.remove("autoArchiveHold");
                fields.remove("manualKeepAwake");
            } else {
                fields.remove("folderRecreatesRefused");
                fields.insert("cliMarkClearedAtMs".into(), to_raw_value(&timestamp)?);
                fields.insert("autoArchiveExempt".into(), to_raw_value(&true)?);
                fields.insert("unarchivedCliSessionId".into(), to_raw_value(&meta.id)?);
            }
        }
        let mut ordered: Vec<_> = data
            .as_object()
            .unwrap()
            .keys()
            .filter_map(|key| fields.remove_entry(key))
            .collect();
        ordered.extend(fields);
        let mut updated = Vec::new();
        serde::Serializer::collect_map(&mut serde_json::Serializer::new(&mut updated), ordered)?;
        Ok(Self {
            path: path.to_owned(),
            original: Some(original),
            updated,
        })
    }

    fn verify(&self, expected: &[u8]) -> Result<()> {
        if self.path.parent().is_some_and(Path::is_symlink)
            || self.path.is_symlink()
            || fs::read(&self.path)? != expected
        {
            let app = if self.path.ends_with("archived.json") {
                "Claude Code"
            } else {
                APP
            };
            return Err(HistoryError::OverwrittenBy(app));
        }
        Ok(())
    }

    fn write(&self) -> Result<()> {
        if let Some(original) = &self.original {
            if self.updated != *original {
                self.replace(original, &self.updated)?;
            }
        } else {
            private_dir(self.path.parent().unwrap())?;
            save_new(&self.path, &self.updated)?;
        }
        self.verify(&self.updated)
    }

    fn rollback(&self) -> Result<()> {
        self.verify(&self.updated)?;
        match &self.original {
            Some(original) if self.updated != *original => self.replace(&self.updated, original)?,
            None => fs::remove_file(&self.path)?,
            _ => {}
        }
        Ok(())
    }

    fn replace(&self, expected: &[u8], bytes: &[u8]) -> Result<()> {
        self.verify(expected)?;
        let mut file = NamedTempFile::new_in(self.path.parent().unwrap())?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        self.verify(expected)?;
        file.persist(&self.path).map_err(|e| e.error)?;
        Ok(())
    }
}

fn save_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut backup = NamedTempFile::new_in(path.parent().unwrap())?;
    backup.write_all(bytes)?;
    backup.as_file().sync_all()?;
    backup.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests;
