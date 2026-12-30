use serde_json::Value;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tempfile::NamedTempFile;

use super::invalid;
use crate::{HistoryError, Result};

#[derive(Clone, Copy, PartialEq)]
struct Stamp {
    modified: SystemTime,
    length: u64,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl Stamp {
    fn read(path: &Path) -> Result<Self> {
        let metadata = path.symlink_metadata()?;
        if !metadata.is_file() {
            return Err(HistoryError::InvalidPath(path.into()));
        }
        Ok(Self {
            modified: metadata.modified()?,
            length: metadata.len(),
            #[cfg(unix)]
            identity: (metadata.dev(), metadata.ino()),
        })
    }

    fn verify(&self, path: &Path) -> Result<()> {
        if *self != Self::read(path)? {
            return Err(HistoryError::OverwrittenBy("Claude Code"));
        }
        Ok(())
    }
}

pub(super) struct Transfer {
    source: PathBuf,
    transcript: PathBuf,
    original: Stamp,
    continuation: Option<Stamp>,
}

impl Transfer {
    pub(super) fn plan(source: &Path, transcript: &Path, join: bool) -> Result<Self> {
        let transfer = Self {
            source: source.into(),
            transcript: transcript.into(),
            original: Stamp::read(source)?,
            continuation: join.then(|| Stamp::read(transcript)).transpose()?,
        };
        if join {
            validate_join(source, transcript)?;
            transfer.verify_inputs()?;
        } else if transcript.try_exists()? {
            return Err(HistoryError::DestinationExists(transcript.into()));
        }
        Ok(transfer)
    }

    fn verify_inputs(&self) -> Result<()> {
        self.original.verify(&self.source)?;
        if let Some(continuation) = &self.continuation {
            continuation.verify(&self.transcript)?;
        }
        Ok(())
    }

    pub(super) fn backup(&self, backup: &Path) -> Result<()> {
        self.verify_inputs()?;
        fs::create_dir_all(backup)?;
        save_copy(&self.source, &backup.join("transcript.jsonl"))?;
        if self.continuation.is_some() {
            save_copy(&self.transcript, &backup.join("continuation.jsonl"))?;
        }
        self.verify_inputs()
    }

    pub(super) fn apply(&self, backup: &Path) -> Result<()> {
        let project = self
            .transcript
            .parent()
            .ok_or_else(|| HistoryError::InvalidPath(self.transcript.clone()))?;
        fs::create_dir_all(project)?;
        self.verify_inputs()?;
        let installed = if self.continuation.is_some() {
            let mut joined = NamedTempFile::new_in(project)?;
            let mut original = File::open(&self.source)?;
            io::copy(&mut original, &mut joined)?;
            original.seek(SeekFrom::End(-1))?;
            let mut last = [0];
            original.read_exact(&mut last)?;
            if last[0] != b'\n' {
                joined.write_all(b"\n")?;
            }
            io::copy(&mut File::open(&self.transcript)?, &mut joined)?;
            joined.as_file().sync_all()?;
            let stamp = Stamp::read(joined.path())?;
            self.verify_inputs()?;
            joined.persist(&self.transcript).map_err(|e| e.error)?;
            stamp
        } else {
            fs::hard_link(&self.source, &self.transcript)?;
            self.original
        };

        self.finish(installed, project, backup)
    }

    fn finish(&self, installed: Stamp, project: &Path, backup: &Path) -> Result<()> {
        // A concurrent edit to the installed transcript must survive a rollback.
        installed.verify(&self.transcript)?;
        let result = self
            .original
            .verify(&self.source)
            .and_then(|()| fs::remove_file(&self.source).map_err(Into::into));
        if result.is_err() {
            if self.continuation.is_some() {
                let restored = staged_copy(&backup.join("continuation.jsonl"), project)?;
                installed.verify(&self.transcript)?;
                restored.persist(&self.transcript).map_err(|e| e.error)?;
            } else {
                installed.verify(&self.transcript)?;
                fs::remove_file(&self.transcript)?;
            }
        }
        result
    }
}

fn staged_copy(source: &Path, dir: &Path) -> Result<NamedTempFile> {
    let mut copy = NamedTempFile::new_in(dir)?;
    io::copy(&mut File::open(source)?, &mut copy)?;
    copy.as_file().sync_all()?;
    Ok(copy)
}

fn save_copy(source: &Path, destination: &Path) -> Result<()> {
    staged_copy(source, destination.parent().unwrap())?
        .persist_noclobber(destination)
        .map_err(|e| e.error)?;
    Ok(())
}

fn validate_join(source: &Path, transcript: &Path) -> Result<()> {
    let id = source
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && source.file_name() == transcript.file_name())
        .ok_or_else(|| HistoryError::InvalidPath(transcript.into()))?;
    let mut older = HashSet::new();
    inspect_rows(source, id, |row| {
        if let Some(uuid) = row["uuid"].as_str().filter(|s| !s.is_empty()) {
            older.insert(uuid.to_owned());
        }
        Ok(())
    })?;

    let mut linked = false;
    let mut settings_only = true;
    inspect_rows(transcript, id, |row| {
        if let Some(uuid) = row["uuid"].as_str().filter(|s| !s.is_empty()) {
            if older.contains(uuid) {
                return Err(invalid("overlapping Claude transcript UUIDs"));
            }
            linked |= row["parentUuid"]
                .as_str()
                .is_some_and(|parent| older.contains(parent));
        }
        settings_only &= row["sessionId"] == id
            && matches!(
                row["type"].as_str(),
                Some("last-prompt" | "mode" | "permission-mode")
            )
            && row["uuid"].is_null()
            && row["parentUuid"].is_null();
        Ok(())
    })?;
    if !linked && !settings_only {
        return Err(invalid("cannot verify the Claude transcript continuation"));
    }
    Ok(())
}

fn inspect_rows(
    path: &Path,
    id: &str,
    mut inspect: impl FnMut(&Value) -> Result<()>,
) -> Result<()> {
    let mut matched = false;
    for line in BufReader::new(File::open(path)?).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let row: Value = serde_json::from_str(&line)?;
        if !row["type"].is_string() || row.get("sessionId").is_some_and(|s| s != id) {
            return Err(invalid(
                "unexpected Claude continuation record or Session ID",
            ));
        }
        matched |= row["sessionId"] == id;
        inspect(&row)?;
    }
    if !matched {
        return Err(invalid("missing Claude transcript Session ID"));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
