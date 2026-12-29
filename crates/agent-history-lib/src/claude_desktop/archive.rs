//! Claude Desktop owns the Code-tab archive flag. A legacy file must not
//! reappear as live between setting that flag and returning it to projects.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde_json::value::{to_raw_value, RawValue};
use serde_json::{json, Value};
use tempfile::NamedTempFile;

use super::{is_record, ClaudeDesktop, Record};
use crate::writer::{archive_session, unarchive_session};
use crate::{
    archive_root_dir, encode_path_to_dir_name, AgentHistory, ConversationMeta, HistoryError,
    MutationOutcome, Result, SessionKind, SessionOperation,
};

const APP: &str = "Claude desktop";

fn invalid(reason: &str) -> HistoryError {
    HistoryError::UnrecognisedStorage(APP, reason.into())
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
        let file = if let Some(paths) = links.get(&meta.id) {
            let _guard = desktop.guard_archive()?;
            let change = NativeArchive::plan(self, meta, paths, archived)?;
            change.apply()?;
            change.transcript
        } else if meta.kind == SessionKind::ClaudeDesktop || (!archived && !legacy) {
            return Err(invalid("the Code-tab record is missing"));
        } else if archived {
            archive_session(&meta.file, projects)?.new_path
        } else {
            unarchive_session(&meta.file, &archive, projects)?.new_path
        };
        Ok(MutationOutcome {
            id: meta.id.clone(),
            file,
        })
    }

    /// Preview or migrate just the file archives that belong to the Code tab.
    /// Preflight the entire batch, then recheck each Session under its own lock.
    pub fn migrate_claude_archives(&self, apply: bool) -> Result<Vec<String>> {
        let desktop = self.claude_desktop();
        let links = desktop.archive_links(true)?;
        let archive = archive_root_dir(self.claude_projects_dir());
        if !archive.try_exists()? || links.is_empty() {
            return Ok(Vec::new());
        }
        let mut candidates = Vec::new();
        for entry in walkdir::WalkDir::new(archive).min_depth(2).max_depth(2) {
            let entry = entry.map_err(std::io::Error::from)?;
            let file = entry.path();
            if file.extension().is_none_or(|ext| ext != "jsonl")
                || !file
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|id| links.contains_key(id))
            {
                continue;
            }
            if !entry.file_type().is_file() {
                return Err(HistoryError::InvalidPath(file.into()));
            }
            let meta = crate::reader::read_conversation_head(file)
                .ok_or_else(|| invalid("unreadable archived transcript"))?;
            candidates.push(meta);
        }
        candidates.sort_by(|a, b| a.id.cmp(&b.id));
        if candidates.windows(2).any(|pair| pair[0].id == pair[1].id) {
            return Err(invalid("multiple archived transcripts have the same ID"));
        }
        for meta in &mut candidates {
            meta.kind = SessionKind::ClaudeDesktop;
            meta.archived = true;
            NativeArchive::plan(self, meta, &links[&meta.id], true)?;
        }
        if apply {
            for meta in &candidates {
                let _guard = self.require(meta, SessionOperation::Unarchive)?;
                self.set_claude_archived(meta, true)?;
            }
        }
        Ok(candidates.into_iter().map(|meta| meta.id).collect())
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
    source: PathBuf,
    transcript: PathBuf,
    backup: PathBuf,
    record: Change,
    marker: Option<Change>,
}

impl NativeArchive {
    fn plan(
        history: &AgentHistory,
        meta: &ConversationMeta,
        paths: &[PathBuf],
        archived: bool,
    ) -> Result<Self> {
        let [path] = paths else {
            return Err(invalid(
                "multiple Code-tab records claim the same transcript",
            ));
        };
        let source = &meta.file;
        let transcript = live_path(history.claude_projects_dir(), meta)?;
        let now = Utc::now();
        let record = Change::code_record(path, meta, archived, source != &transcript, now)?;
        let marker = Change::existing_marker(&transcript, archived, now)?;
        Ok(Self {
            source: source.clone(),
            transcript,
            backup: history
                .data_dir()
                .join("backups/claude")
                .join(&meta.id)
                .join(uuid::Uuid::new_v4().to_string()),
            record,
            marker,
        })
    }

    fn apply(&self) -> Result<()> {
        fs::create_dir_all(&self.backup)?;
        save_new(&self.backup.join("record.json"), &self.record.original)?;
        if let Some(marker) = &self.marker {
            save_new(&self.backup.join("archived.json"), &marker.original)?;
        }
        let moving = self.source != self.transcript;
        if moving {
            fs::create_dir_all(self.transcript.parent().unwrap())?;
            let mut backup = NamedTempFile::new_in(&self.backup)?;
            std::io::copy(&mut File::open(&self.source)?, &mut backup)?;
            backup.as_file().sync_all()?;
            backup
                .persist_noclobber(self.backup.join("transcript.jsonl"))
                .map_err(|e| e.error)?;
        }
        self.record.write()?;
        let result = (|| -> Result<()> {
            if let Some(marker) = &self.marker {
                marker.write()?;
            }
            if moving {
                // Both paths share a filesystem. Link first so a racing file
                // at the destination can never be overwritten by rename.
                fs::hard_link(&self.source, &self.transcript)?;
                if let Err(error) = fs::remove_file(&self.source) {
                    fs::remove_file(&self.transcript)?;
                    return Err(error.into());
                }
            }
            Ok(())
        })();
        if result.is_err() {
            let marker_result = self.marker.as_ref().map(Change::rollback).transpose();
            self.record.rollback()?;
            marker_result?;
        }
        result
    }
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
    if legacy && projects.try_exists()? {
        for project in fs::read_dir(projects)? {
            let other = project?.path().join(source.file_name().unwrap());
            if other.is_file() || other.is_symlink() {
                return Err(HistoryError::DestinationExists(other));
            }
        }
    }

    Ok(transcript)
}

fn validate_transcript(file: &Path, id: &str, repair: bool) -> Result<()> {
    let mut matched = false;
    let mut message = false;
    for line in BufReader::new(File::open(file)?).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let row: Value = serde_json::from_str(&line)?;
        let kind = row["type"]
            .as_str()
            .ok_or_else(|| invalid("invalid transcript row"))?;
        message |= matches!(kind, "assistant" | "user");
        if let Some(session) = row.get("sessionId") {
            if repair && session != id {
                return Err(invalid("conflicting transcript IDs"));
            }
            matched |= session == id;
        }
    }
    if !message || (repair && !matched) {
        return Err(invalid("cannot verify archived transcript"));
    }
    Ok(())
}

struct Change {
    path: PathBuf,
    original: Vec<u8>,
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
            validate_transcript(source, &meta.id, repair)?;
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
            original,
            updated,
        })
    }

    fn existing_marker(
        transcript: &Path,
        archived: bool,
        now: chrono::DateTime<Utc>,
    ) -> Result<Option<Self>> {
        let dir = transcript.with_extension("");
        let path = dir.join("archived.json");
        if dir.is_symlink() || path.is_symlink() {
            return Err(HistoryError::InvalidPath(path));
        }
        if !path.try_exists()? {
            return Ok(None);
        }
        if !path.is_file() || path.metadata()?.len() > 4096 {
            return Err(invalid("unexpected terminal archive marker"));
        }
        let original = fs::read(&path)?;
        let mut mark: Value = serde_json::from_slice(&original)?;
        if !mark["archived"].is_boolean()
            || mark["at"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .is_none()
        {
            return Err(invalid("unrecognised terminal archive marker"));
        }
        if mark["archived"] == archived {
            return Ok(None);
        }
        mark["archived"] = archived.into();
        mark["by"] = "sdk".into();
        mark["at"] = now
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            .into();
        Ok(Some(Self {
            path,
            original,
            updated: serde_json::to_vec(&mark)?,
        }))
    }

    fn write(&self) -> Result<()> {
        if self.updated != self.original {
            self.replace(&self.original, &self.updated)?;
        }
        if fs::read(&self.path)? != self.updated {
            return Err(HistoryError::OverwrittenBy(APP));
        }
        Ok(())
    }

    fn rollback(&self) -> Result<()> {
        if self.updated != self.original && fs::read(&self.path)? == self.updated {
            self.replace(&self.updated, &self.original)?;
        }
        Ok(())
    }

    fn replace(&self, expected: &[u8], bytes: &[u8]) -> Result<()> {
        let mut file = NamedTempFile::new_in(self.path.parent().unwrap())?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        if fs::read(&self.path)? != expected || self.path.is_symlink() {
            return Err(HistoryError::OverwrittenBy(APP));
        }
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
