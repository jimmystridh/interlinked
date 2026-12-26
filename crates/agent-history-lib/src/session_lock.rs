//! Native ownership signals and short-lived Interlinked turn locks.
use std::fs::{self, File};
use std::path::Path;

use serde::Deserialize;
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

use crate::{AgentHistory, ConversationMeta, HistoryError, Result};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeSession {
    session_id: String,
    pid: u32,
    started_at: Option<u64>,
    proc_start: Option<serde_json::Value>,
}

impl ClaudeSession {
    fn owner_alive(&self) -> bool {
        if self.pid == 0 || self.pid > i32::MAX as u32 {
            return false;
        }
        let pid = Pid::from_u32(self.pid);
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        let Some(process) = system.process(pid) else {
            return false;
        };
        if matches!(
            process.status(),
            ProcessStatus::Zombie | ProcessStatus::Dead
        ) {
            return false;
        }
        // A dead terminal can leave a record behind and its PID can be reused.
        let start = process.start_time();
        if let Some(recorded) = self
            .proc_start
            .as_ref()
            .and_then(|value| value.as_str())
            .and_then(|value| chrono::NaiveDateTime::parse_from_str(value, "%a %b %e %T %Y").ok())
        {
            return recorded.and_utc().timestamp().abs_diff(start as i64) <= 1;
        }
        self.started_at.is_none_or(|ms| start <= ms / 1000 + 1)
    }
}

pub(crate) fn claude_open(projects: &Path, id: &str) -> bool {
    let Some(home) = projects.parent() else {
        return false;
    };
    let Ok(records) = fs::read_dir(home.join("sessions")) else {
        return false;
    };
    records.flatten().any(|entry| {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "json") {
            return false;
        }
        let Some(pid) = path
            .file_stem()
            .and_then(|v| v.to_str())
            .and_then(|s| s.parse::<u32>().ok())
        else {
            return false;
        };
        let Ok(bytes) = fs::read(path) else {
            return false;
        };
        let Ok(record) = serde_json::from_slice::<ClaudeSession>(&bytes) else {
            return false;
        };
        record.pid == pid && record.session_id == id && record.owner_alive()
    })
}

impl AgentHistory {
    fn turn_lock_path(&self, meta: &ConversationMeta) -> std::path::PathBuf {
        // IDs also come from imported transcripts. Keep path separators out of lock names.
        let id: String = meta.id.bytes().map(|b| format!("{b:02x}")).collect();
        self.turn_locks
            .join(format!("{}-{id}.lock", meta.harness.badge()))
    }

    pub(crate) fn turn_in_progress(&self, meta: &ConversationMeta) -> bool {
        File::open(self.turn_lock_path(meta))
            .is_ok_and(|file| matches!(file.try_lock_shared(), Err(fs::TryLockError::WouldBlock)))
    }

    /// Keep the returned file alive through SDK shutdown. The OS releases it on exit.
    pub fn lock_turn(&self, meta: &ConversationMeta) -> Result<File> {
        fs::create_dir_all(&self.turn_locks)?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.turn_lock_path(meta))?;
        match file.try_lock() {
            Ok(()) => Ok(file),
            Err(fs::TryLockError::WouldBlock) => Err(HistoryError::SessionRunning("Interlinked")),
            Err(fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Blocker, Harness};
    use serde_json::json;

    #[test]
    fn only_a_matching_live_claude_process_owns_the_session() {
        let tmp = tempfile::tempdir().unwrap();
        let projects = tmp.path().join("projects");
        let records = tmp.path().join("sessions");
        fs::create_dir(&records).unwrap();
        let pid = std::process::id();
        let path = records.join(format!("{pid}.json"));
        let mut record = json!({"pid":pid,"sessionId":"abc","status":"idle","startedAt":chrono::Utc::now().timestamp_millis()});
        fs::write(&path, record.to_string()).unwrap();
        assert!(claude_open(&projects, "abc"));
        assert!(!claude_open(&projects, "another"));
        record["startedAt"] = json!(1);
        fs::write(&path, record.to_string()).unwrap();
        assert!(!claude_open(&projects, "abc"));
        fs::write(&path, "{").unwrap();
        assert!(!claude_open(&projects, "abc"));
    }

    #[test]
    fn separate_hosts_cannot_resume_the_same_session_until_the_guard_drops() {
        let tmp = tempfile::tempdir().unwrap();
        let roots = crate::fixtures::build_fixture_home(tmp.path(), 1_800_000_000_000).unwrap();
        let first = AgentHistory::with_roots(roots.clone());
        let second = AgentHistory::with_roots(roots);
        let meta = first.list_sessions(Some(Harness::Claude)).pop().unwrap();
        let guard = first.lock_turn(&meta).unwrap();
        assert_eq!(
            second.blocker(&meta),
            Some(Blocker::RunningIn("Interlinked"))
        );
        assert!(matches!(
            second.lock_turn(&meta),
            Err(HistoryError::SessionRunning(_))
        ));
        let other = ConversationMeta {
            id: "two".into(),
            ..meta.clone()
        };
        assert!(second.lock_turn(&other).is_ok());
        drop(guard);
        assert_eq!(second.blocker(&meta), None);
        assert!(second.lock_turn(&meta).is_ok());
    }
}
