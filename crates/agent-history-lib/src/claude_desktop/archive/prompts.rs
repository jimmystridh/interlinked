use chrono::{DateTime, Utc};
use serde_json::Value;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const PREVIEW_BYTES: u64 = 64 * 1024;

/// Claude's picker checks the transcript previews for a prompt that supersedes
/// the marker. Tool activity and title edits can also change the file's mtime.
pub(super) fn newer_prompt(transcript: &Path, at: DateTime<Utc>) -> bool {
    let Ok(mut file) = File::open(transcript) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    let mut buffer = vec![0; meta.len().min(PREVIEW_BYTES) as usize];
    let tail = meta.len().saturating_sub(PREVIEW_BYTES);
    let mut scan = |offset| {
        file.seek(SeekFrom::Start(offset)).is_ok()
            && file.read_exact(&mut buffer).is_ok()
            && buffer
                .split(|&byte| byte == b'\n')
                .filter_map(|line| std::str::from_utf8(line).ok())
                .filter(|line| {
                    (line.contains("\"user\"") || line.contains("\"queued_command\""))
                        && !line.contains("\"tool_result\"")
                })
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .any(|row| {
                    row["timestamp"]
                        .as_str()
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .is_some_and(|ts| ts.timestamp_millis() > at.timestamp_millis())
                        && human_prompt(&row)
                })
    };
    scan(tail) || (tail != 0 && scan(0))
}

fn human_prompt(row: &Value) -> bool {
    if row["isSidechain"] == true {
        return false;
    }
    let (source, content) = match row["type"].as_str() {
        Some("user") => {
            if [
                "isCompactSummary",
                "isVirtual",
                "isVisibleInTranscriptOnly",
                "textNotTyped",
                "handedOff",
                "queueSkipAttachments",
            ]
            .iter()
            .any(|&key| row[key] == true)
                || ["persist", "wakeupSource", "scheduledTaskId"]
                    .iter()
                    .any(|key| row.get(key).is_some())
                || !row["toolUseResult"].is_null()
                || !matches!(
                    row["turnOrigin"].as_str(),
                    None | Some("human" | "sdk" | "unknown")
                )
            {
                return false;
            }
            (row, &row["message"]["content"])
        }
        Some("attachment") if row["attachment"]["type"] == "queued_command" => {
            let queued = &row["attachment"];
            if !matches!(
                queued["commandMode"].as_str(),
                None | Some("prompt" | "bash")
            ) {
                return false;
            }
            (queued, &queued["prompt"])
        }
        _ => return false,
    };
    let human = source["origin"]["kind"] == "human";
    if source["isMeta"] == true || (source.get("origin").is_some() && !human) {
        return false;
    }
    let typed = |text: &str| {
        let text = text.trim_start();
        if human {
            return !text.is_empty() && !text.starts_with("<command-name>");
        }
        text.starts_with("<command-message>")
            || text.starts_with("<bash-input>")
            || text.starts_with("<pasted_content")
            || !(text.is_empty()
                || text.contains("<command-name>")
                || text.starts_with("[Request interrupted by user")
                || text
                    .strip_prefix('<')
                    .is_some_and(|tag| tag.starts_with(|c: char| c.is_ascii_lowercase())))
    };
    match content {
        Value::String(text) => typed(text),
        Value::Array(blocks) => blocks.iter().any(|block| match block["type"].as_str() {
            Some("image" | "document") => true,
            Some("text") => block["text"].as_str().is_some_and(typed),
            _ => false,
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    const PROMPT: &str =
        r#"{"type":"user","timestamp":"2026-03-01T10:00:00Z","message":{"content":"continue"}}"#;

    #[test]
    fn only_a_strictly_newer_prompt_supersedes_the_marker() {
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(file.path(), PROMPT).unwrap();
        let same = "2026-03-01T11:00:00+01:00".parse().unwrap();
        assert!(!newer_prompt(file.path(), same));
        assert!(newer_prompt(
            file.path(),
            same - chrono::Duration::milliseconds(1)
        ));
    }

    #[test]
    fn background_activity_does_not_restore_a_session() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut lines = String::new();
        for mut row in [
            json!({"type":"system","message":{"content":"user"}}),
            json!({"type":"assistant","message":{"content":"user"}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","content":"done"}]}}),
            json!({"type":"user","message":{"content":"<system-reminder>context</system-reminder>"}}),
            json!({"type":"user","message":{"content":"scheduled"},"scheduledTaskId":"job"}),
            json!({"type":"user","message":{"content":"summary"},"isCompactSummary":true}),
            json!({"type":"attachment","attachment":{"type":"queued_command","origin":{"kind":"task-notification"},"prompt":"finished"}}),
        ] {
            row["timestamp"] = json!("2026-03-01T10:00:00Z");
            lines.push_str(&format!("{row}\n"));
        }
        fs::write(file.path(), lines).unwrap();
        assert!(!newer_prompt(
            file.path(),
            "2026-03-01T09:00:00Z".parse().unwrap()
        ));
    }

    #[test]
    fn scans_only_the_head_and_tail_including_queued_prompts() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let at = "2026-03-01T09:00:00Z".parse().unwrap();
        let padding = "x".repeat(PREVIEW_BYTES as usize);
        let middle = format!("{padding}\n{PROMPT}\n{padding}");
        fs::write(file.path(), &middle).unwrap();
        assert!(!newer_prompt(file.path(), at));
        fs::write(file.path(), format!("{PROMPT}\n{middle}")).unwrap();
        assert!(newer_prompt(file.path(), at));
        let queued = json!({"type":"attachment","timestamp":"2026-03-01T10:00:00Z",
            "attachment":{"type":"queued_command","prompt":[{"type":"image"}]}});
        fs::write(file.path(), format!("{middle}\n{queued}")).unwrap();
        assert!(newer_prompt(file.path(), at));
    }
}
