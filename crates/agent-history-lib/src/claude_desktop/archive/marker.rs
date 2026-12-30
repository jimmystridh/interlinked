use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::value::{to_raw_value, RawValue};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use super::{invalid, prompts, Change};
use crate::head_cache::FileStamp;
use crate::{HistoryError, Result};

const MAX_MARKER_BYTES: u64 = 4096;

struct Marker {
    original: Vec<u8>,
    archived: bool,
    at: DateTime<Utc>,
}

fn read(path: &Path) -> Result<Option<Marker>> {
    let dir = path.parent().unwrap();
    if dir.is_symlink() {
        return Err(HistoryError::InvalidPath(dir.to_owned()));
    }
    let metadata = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() {
        return Err(HistoryError::InvalidPath(path.to_owned()));
    }
    let mut original = Vec::new();
    File::open(path)?
        .take(MAX_MARKER_BYTES + 1)
        .read_to_end(&mut original)?;
    if original.len() as u64 > MAX_MARKER_BYTES {
        return Err(invalid("oversized terminal archive marker"));
    }
    #[derive(serde::Deserialize)]
    struct Fields {
        archived: bool,
        at: String,
    }
    let malformed = || invalid("unrecognised terminal archive marker");
    let fields: Fields = serde_json::from_slice(&original).map_err(|_| malformed())?;
    let at = DateTime::parse_from_rfc3339(&fields.at).map_err(|_| malformed())?;
    Ok(Some(Marker {
        original,
        archived: fields.archived,
        at: at.with_timezone(&Utc),
    }))
}

/// A new prompt can reopen a Session without touching the marker. Only cache
/// that transcript check, and always read the current marker.
pub(in super::super) fn terminal_archived(transcript: &Path) -> bool {
    let path = transcript.with_extension("").join("archived.json");
    let Ok(Some(mark)) = read(&path) else {
        return false;
    };
    if !mark.archived {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(transcript) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Ok(modified) = meta.modified() else {
        return !prompts::newer_prompt(transcript, mark.at);
    };

    type Cache = HashMap<PathBuf, (FileStamp, DateTime<Utc>, bool)>;
    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);
    let cache = || CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let stamp = (modified, meta.len());
    if let Some((cached, at, archived)) = cache().get(transcript).copied() {
        if stamp == cached && at == mark.at {
            return archived;
        }
    }
    let archived = !prompts::newer_prompt(transcript, mark.at);
    let mut entries = cache();
    if entries.len() >= 8192 {
        entries.clear();
    }
    entries.insert(transcript.to_owned(), (stamp, mark.at, archived));
    archived
}

pub(super) fn plan(
    source: &Path,
    transcript: &Path,
    archived: bool,
    desktop: bool,
    now: DateTime<Utc>,
) -> Result<Option<Change>> {
    let path = transcript.with_extension("").join("archived.json");
    let marker = read(&path)?;
    if desktop {
        if marker.as_ref().is_none_or(|mark| mark.archived == archived) {
            return Ok(None);
        }
    } else if source == transcript {
        let current = marker
            .as_ref()
            .is_some_and(|mark| mark.archived && !prompts::newer_prompt(transcript, mark.at));
        if current == archived {
            return Err(HistoryError::OverwrittenBy("Claude Code"));
        }
    }

    let original = marker.map(|mark| mark.original);
    let mut fields: BTreeMap<String, Box<RawValue>> = original
        .as_deref()
        .map(serde_json::from_slice)
        .transpose()?
        .unwrap_or_default();
    fields.insert("archived".into(), to_raw_value(&archived)?);
    fields.insert(
        "at".into(),
        to_raw_value(&now.to_rfc3339_opts(SecondsFormat::Millis, true))?,
    );
    fields.insert(
        "by".into(),
        to_raw_value(if desktop { "sdk" } else { "cli" })?,
    );
    let updated = serde_json::to_vec(&fields)?;
    if updated.len() as u64 > MAX_MARKER_BYTES {
        return Err(invalid(
            "updated terminal archive marker would be oversized",
        ));
    }
    Ok(Some(Change {
        path,
        original,
        updated,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_prompts_reopen_the_session_and_allow_rearchiving() {
        let home = tempfile::tempdir().unwrap();
        let transcript = home.path().join("chat.jsonl");
        let dir = transcript.with_extension("");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("archived.json");
        let original = br#"{"archived":true,"at":"2026-01-02T00:00:00Z","by":"sdk","extra":{"n":1.2300000000000000000123}}"#;
        fs::write(&path, original).unwrap();
        fs::write(&transcript, "").unwrap();
        let now = "2026-01-04T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let change = |archived| plan(&transcript, &transcript, archived, false, now);
        assert!(terminal_archived(&transcript));
        assert!(matches!(
            change(true),
            Err(HistoryError::OverwrittenBy("Claude Code"))
        ));

        fs::write(&transcript, r#"{"type":"user","timestamp":"2026-01-03T00:00:00Z","message":{"role":"user","content":"Hello"}}"#).unwrap();
        assert!(!terminal_archived(&transcript));
        assert!(matches!(
            change(false),
            Err(HistoryError::OverwrittenBy("Claude Code"))
        ));
        let planned = change(true).unwrap().unwrap();
        assert_eq!(planned.original.as_deref(), Some(original.as_slice()));
        let updated = String::from_utf8(planned.updated).unwrap();
        assert!(updated.contains("1.2300000000000000000123"));
        assert!(updated.contains(r#""by":"cli""#));
        fs::write(&path, updated).unwrap();
        assert!(terminal_archived(&transcript));
    }

    #[test]
    fn unsafe_or_unrecognised_markers_cannot_be_overwritten() {
        let home = tempfile::tempdir().unwrap();
        let transcript = home.path().join("chat.jsonl");
        fs::write(&transcript, "").unwrap();
        let dir = transcript.with_extension("");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("archived.json");
        let change = || plan(&transcript, &transcript, true, false, Utc::now());
        for malformed in [r#"{"archived":false,"at":"invalid"}"#, &" ".repeat(4097)] {
            fs::write(&path, malformed).unwrap();
            assert!(change().is_err());
        }
        #[cfg(unix)]
        {
            fs::remove_file(&path).unwrap();
            let other = home.path().join("other.json");
            fs::write(&other, r#"{"archived":true,"at":"2026-01-02T00:00:00Z"}"#).unwrap();
            std::os::unix::fs::symlink(other, &path).unwrap();
            assert!(matches!(change(), Err(HistoryError::InvalidPath(_))));
            assert!(!terminal_archived(&transcript));
        }
    }
}
