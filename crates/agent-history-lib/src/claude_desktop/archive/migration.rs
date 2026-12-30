use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use super::{invalid, live_path, NativeArchive};
use crate::{
    archive_root_dir, AgentHistory, ConversationMeta, Harness, HistoryError, Result, SessionKind,
    SessionOperation,
};

impl AgentHistory {
    /// Preview or migrate legacy archives without replacing existing transcripts.
    pub fn migrate_claude_archives(&self, apply: bool) -> Result<Vec<String>> {
        self.migrate_claude_archives_with_options(apply, false)
    }

    /// Preflight the entire batch. Joining requires evidence that the file in
    /// projects is a continuation of this same terminal Session.
    pub fn migrate_claude_archives_with_options(
        &self,
        apply: bool,
        join_continuations: bool,
    ) -> Result<Vec<String>> {
        let projects = self.claude_projects_dir();
        let archive = transcripts(&archive_root_dir(projects))?;
        if archive.is_empty() {
            return Ok(Vec::new());
        }
        let desktop = self.claude_desktop();
        let links = desktop.archive_links(true)?;
        let live = transcripts(projects)?;
        let mut plans = Vec::new();
        for (id, mut files) in archive {
            if files.len() != 1 {
                return Err(invalid("multiple archived transcripts have the same ID"));
            }
            let paths = links.get(&id).map(Vec::as_slice).unwrap_or_default();
            // Claude also archives metadata-only files, including snapshots
            // that have no conversation head to display in the catalog.
            let meta = ConversationMeta {
                id,
                harness: Harness::Claude,
                file: files.pop().unwrap(),
                kind: if paths.is_empty() {
                    SessionKind::File
                } else {
                    SessionKind::ClaudeDesktop
                },
                archived: true,
                path: None,
                created_at: None,
                updated_at: None,
                summary: None,
                custom_title: None,
                git_branch: None,
                model: None,
            };
            let join = if let Some(existing) = live.get(&meta.id) {
                if !join_continuations
                    || !paths.is_empty()
                    || existing.len() != 1
                    || existing[0] != live_path(projects, &meta)?
                {
                    return Err(HistoryError::DestinationExists(existing[0].clone()));
                }
                true
            } else {
                false
            };
            let plan = NativeArchive::plan(self, &meta, paths, true, join)?;
            plans.push((meta, plan));
        }
        if apply {
            for (meta, plan) in &plans {
                let _guard = self.require(meta, SessionOperation::Unarchive)?;
                let _desktop = plan
                    .record
                    .as_ref()
                    .map(|_| desktop.guard_archive())
                    .transpose()?;
                live_path(projects, meta)?;
                plan.apply()?;
            }
        }
        Ok(plans.into_iter().map(|(meta, _)| meta.id).collect())
    }
}

pub(super) fn transcripts(root: &Path) -> Result<BTreeMap<String, Vec<PathBuf>>> {
    let mut files = BTreeMap::<String, Vec<PathBuf>>::new();
    if !root.try_exists()? {
        return Ok(files);
    }
    for entry in walkdir::WalkDir::new(root).min_depth(2).max_depth(2) {
        let entry = entry.map_err(std::io::Error::from)?;
        let path = entry.path();
        if path.extension().is_none_or(|s| s != "jsonl") {
            continue;
        }
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| HistoryError::InvalidPath(path.into()))?;
        if !id.starts_with("agent-") {
            files
                .entry(id.to_owned())
                .or_default()
                .push(entry.into_path());
        }
    }
    Ok(files)
}

pub(super) fn validate_transcript(
    file: &Path,
    id: &str,
    repair: bool,
    terminal: bool,
) -> Result<()> {
    #[derive(Deserialize)]
    struct Row {
        #[serde(rename = "type")]
        kind: String,
        #[serde(rename = "sessionId", default)]
        session: Option<String>,
    }
    let mut matched = false;
    let mut recognized = false;
    let mut reader = BufReader::new(File::open(file)?);
    let mut line = String::new();
    while reader.read_line(&mut line)? != 0 {
        if !line.trim().is_empty() {
            let row: Row = serde_json::from_str(&line)?;
            recognized |= matches!(row.kind.as_str(), "assistant" | "user")
                || terminal
                    && matches!(
                        row.kind.as_str(),
                        "queue-operation" | "system" | "file-history-snapshot"
                    );
            if let Some(session) = row.session {
                if repair && session != id {
                    return Err(invalid("conflicting transcript IDs"));
                }
                matched |= session == id;
            }
        }
        line.clear();
    }
    if !recognized || (repair && !matched) {
        return Err(invalid("cannot verify archived transcript"));
    }
    Ok(())
}
