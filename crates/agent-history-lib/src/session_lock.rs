//! Native ownership signals and short-lived Interlinked turn locks.
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

use crate::{AgentHistory, ConversationMeta, Harness, HistoryError, Result};

/// Ownership can outlast a turn. An idle writer still prevents a second resume.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Activity {
    Open,
    Idle,
    Waiting,
    Working,
    Interlinked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveSession {
    pub harness: Harness,
    pub id: String,
    pub activity: Activity,
    pub background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child: Option<LiveChild>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveChild {
    pub root_id: String,
    pub name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeSession {
    session_id: String,
    pid: u32,
    kind: Option<String>,
    status: Option<String>,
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

fn claude_records(projects: &Path) -> impl Iterator<Item = ClaudeSession> {
    projects
        .parent()
        .and_then(|dir| fs::read_dir(dir.join("sessions")).ok())
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            if path.extension()? != "json" {
                return None;
            }
            let pid = path.file_stem()?.to_str()?.parse::<u32>().ok()?;
            let record: ClaudeSession = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
            (record.pid == pid).then_some(record)
        })
}

pub(crate) fn claude_open(projects: &Path, id: &str) -> bool {
    claude_records(projects).any(|record| record.session_id == id && record.owner_alive())
}

fn held_locks(dir: &Path) -> impl Iterator<Item = String> {
    fs::read_dir(dir).into_iter().flatten().filter_map(|entry| {
        let path = entry.ok()?.path();
        if path.extension()? != "lock" || !path.is_file() {
            return None;
        }
        let file = File::open(&path).ok()?;
        matches!(file.try_lock_shared(), Err(fs::TryLockError::WouldBlock))
            .then(|| path.file_stem()?.to_str().map(String::from))?
    })
}

fn codex_activity(path: &Path) -> Option<Activity> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    const WINDOW: u64 = 128 * 1024;
    file.seek(SeekFrom::Start(len.saturating_sub(WINDOW)))
        .ok()?;
    let mut bytes = Vec::new();
    file.take(WINDOW).read_to_end(&mut bytes).ok()?;
    for line in bytes.rsplit(|c| *c == b'\n') {
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        let event = value["payload"]["type"].as_str();
        // A long tool result may push task_started outside the bounded read.
        if value["type"] == "response_item"
            && matches!(
                event,
                Some(
                    "reasoning"
                        | "function_call"
                        | "function_call_output"
                        | "custom_tool_call"
                        | "custom_tool_call_output"
                        | "web_search_call"
                        | "image_generation_call"
                )
            )
        {
            return Some(Activity::Working);
        }
        if value["type"] != "event_msg" {
            continue;
        }
        match event {
            Some("task_complete" | "turn_aborted" | "turn_complete") => {
                return Some(Activity::Idle)
            }
            Some(
                "task_started" | "turn_started" | "user_message" | "exec_command_begin"
                | "agent_message" | "item_started" | "exec_command_end",
            ) => return Some(Activity::Working),
            _ => {}
        }
    }
    None
}

// Only inspect working threads with a held writer lock. Detached children
// can outlive a parent's SDK turn, including across nested delegations.
fn codex_child(db: &rusqlite::Connection, id: &str) -> Option<LiveChild> {
    let root_id = db
        .query_row(
            "WITH RECURSIVE ancestors(id) AS (
            SELECT parent_thread_id FROM thread_spawn_edges WHERE child_thread_id = ?1
            UNION
            SELECT e.parent_thread_id FROM thread_spawn_edges e
            JOIN ancestors a ON e.child_thread_id = a.id
        )
        SELECT id FROM ancestors a WHERE NOT EXISTS (
            SELECT 1 FROM thread_spawn_edges WHERE child_thread_id = a.id
        )",
            [id],
            |row| row.get::<_, String>(0),
        )
        .ok()?;
    let source = db
        .query_row("SELECT source FROM threads WHERE id = ?1", [id], |row| {
            row.get::<_, String>(0)
        })
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .unwrap_or_default();
    let spawn = &source["subagent"]["thread_spawn"];
    let name = spawn["agent_path"]
        .as_str()
        .and_then(|p| p.strip_prefix("/root/"))
        .filter(|s| !s.is_empty())
        .or_else(|| spawn["agent_nickname"].as_str())
        .unwrap_or_default()
        .chars()
        .take(180)
        .collect();
    Some(LiveChild { root_id, name })
}

impl AgentHistory {
    /// Sample ownership in one pass without opening every historical transcript.
    /// This is for display. Mutations still check the full Session family.
    pub fn live_sessions(&self) -> Vec<LiveSession> {
        let mut live = Vec::new();
        for record in claude_records(self.claude_projects_dir()).filter(ClaudeSession::owner_alive)
        {
            live.push(LiveSession {
                harness: Harness::Claude,
                id: record.session_id,
                activity: match record.status.as_deref() {
                    Some("idle" | "shell") => Activity::Idle,
                    Some("busy" | "working") => Activity::Working,
                    Some("waiting") => Activity::Waiting,
                    _ => Activity::Open,
                },
                background: record.kind.as_deref() == Some("background"),
                child: None,
            });
        }
        let home = self.codex_reader().home();
        let db = crate::codex_store::open_state_db(home, false).ok();
        for id in held_locks(&home.root().join("thread-writer-locks")) {
            let activity = db
                .as_ref()
                .and_then(|conn| {
                    conn.query_row(
                        "SELECT rollout_path FROM threads WHERE id=?1",
                        [&id],
                        |row| row.get::<_, String>(0),
                    )
                    .ok()
                })
                .and_then(|path| codex_activity(Path::new(&path)))
                .unwrap_or(Activity::Open);
            live.push(LiveSession {
                harness: Harness::Codex,
                child: db
                    .as_ref()
                    .filter(|_| activity == Activity::Working)
                    .and_then(|db| codex_child(db, &id)),
                id,
                activity,
                background: false,
            });
        }
        for id in self.antigravity_reader().running_ids() {
            live.push(LiveSession {
                harness: Harness::Antigravity,
                child: None,
                id,
                activity: Activity::Working,
                background: false,
            });
        }
        for name in held_locks(&self.turn_locks) {
            let Some((badge, hex)) = name.split_once('-') else {
                continue;
            };
            let Some(&harness) = Harness::all().iter().find(|h| h.badge() == badge) else {
                continue;
            };
            if !hex.is_ascii() || hex.len() % 2 != 0 {
                continue;
            }
            let bytes = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
                .collect::<std::result::Result<Vec<_>, _>>();
            if let Some(id) = bytes.ok().and_then(|bytes| String::from_utf8(bytes).ok()) {
                live.push(LiveSession {
                    harness,
                    id,
                    activity: Activity::Interlinked,
                    child: None,
                    background: false,
                });
            }
        }
        live
    }

    pub fn claude_session_pid(&self, id: &str) -> Option<u32> {
        claude_records(self.claude_projects_dir())
            .find(|r| r.session_id == id && r.owner_alive())
            .map(|r| r.pid)
    }

    pub fn worker_path(&self, harness: Harness, id: &str) -> std::path::PathBuf {
        let name: String = id.bytes().map(|b| format!("{b:02x}")).collect();
        self.data_dir()
            .join("workers-v1/owners")
            .join(format!("{}-{name}", harness.badge()))
    }

    /// The idle marker is valid only while locked by the owner in this Profile.
    pub fn idle_worker(&self, harness: Harness, id: &str) -> bool {
        File::open(self.worker_path(harness, id).join("idle"))
            .is_ok_and(|f| matches!(f.try_lock_shared(), Err(fs::TryLockError::WouldBlock)))
    }

    pub fn visible_workers(&self) -> Vec<LiveSession> {
        self.live_sessions()
            .into_iter()
            .filter(|s| !self.idle_worker(s.harness, &s.id))
            .collect()
    }

    pub fn view_worker(&self, meta: &ConversationMeta) {
        if self.idle_worker(meta.harness, &meta.id) {
            let _ = File::create(self.worker_path(meta.harness, &meta.id).join("view"));
        }
    }

    pub fn release_worker(&self, meta: &ConversationMeta) -> Result<()> {
        if self.idle_worker(meta.harness, &meta.id) {
            let path = self.worker_path(meta.harness, &meta.id);
            let generation = fs::read_to_string(path.join("generation"))?;
            if !generation.is_empty()
                && generation.len() <= 40
                && generation.chars().all(|c| c.is_ascii_hexdigit())
            {
                File::create(path.join(format!("release-{generation}")))?;
                for _ in 0..100 {
                    if !self.turn_in_progress(meta) {
                        return Ok(());
                    }
                    if fs::read_to_string(path.join("generation")).ok().as_ref()
                        != Some(&generation)
                    {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
        if self.turn_in_progress(meta) {
            return Err(HistoryError::SessionRunning("Interlinked"));
        }
        Ok(())
    }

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
    use crate::Blocker;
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
        let roots = crate::HistoryRoots::under_home(tmp.path());
        let history = AgentHistory::with_roots(crate::HistoryRoots {
            claude_projects: projects.clone(),
            ..roots
        });
        assert_eq!(history.live_sessions()[0].activity, Activity::Idle);
        record["status"] = json!("busy");
        record["kind"] = json!("background");
        fs::write(&path, record.to_string()).unwrap();
        let owner = history.live_sessions().remove(0);
        assert!(owner.background);
        assert_eq!(owner.activity, Activity::Working);
        assert!(!claude_open(&projects, "another"));
        record["startedAt"] = json!(1);
        fs::write(&path, record.to_string()).unwrap();
        assert!(!claude_open(&projects, "abc"));
        fs::write(&path, "{").unwrap();
        assert!(!claude_open(&projects, "abc"));
    }

    #[test]
    fn a_working_codex_child_reports_its_name_and_root_only_while_live() {
        use crate::codex_store::test_support::{create_state_db, insert_thread};
        let tmp = tempfile::tempdir().unwrap();
        let roots = crate::HistoryRoots::under_home(tmp.path());
        let home = crate::codex_store::CodexHome::at(roots.codex_home.clone());
        let db = create_state_db(&home);
        let path = tmp.path().join("child.jsonl");
        insert_thread(&db, "leaf", &path, "/repo", "Private prompt");
        db.execute_batch(
            r#"INSERT INTO thread_spawn_edges VALUES ('root','middle','open'),('middle','leaf','open');
               UPDATE threads SET source='{"subagent":{"thread_spawn":{"agent_path":"/root/review/tests","agent_nickname":"Ada"}}}';"#,
        ).unwrap();
        let lock = home.writer_lock("leaf");
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let guard = File::create(lock).unwrap();
        guard.lock().unwrap();
        let history = AgentHistory::with_roots(roots);
        fs::write(
            &path,
            r#"{"type":"event_msg","payload":{"type":"task_started"}}"#,
        )
        .unwrap();
        let live = || history.visible_workers().remove(0).child;
        let child = live().unwrap();
        assert_eq!(
            (child.root_id.as_str(), child.name.as_str()),
            ("root", "review/tests")
        );
        db.execute(
            "UPDATE threads SET source=?1",
            [r#"{"subagent":{"thread_spawn":{"agent_nickname":"Ada"}}}"#],
        )
        .unwrap();
        assert_eq!(live().unwrap().name, "Ada");
        fs::write(
            &path,
            r#"{"type":"event_msg","payload":{"type":"task_complete"}}"#,
        )
        .unwrap();
        assert!(live().is_none());
        fs::write(
            &path,
            r#"{"type":"event_msg","payload":{"type":"task_started"}}"#,
        )
        .unwrap();
        drop(guard);
        assert!(history.visible_workers().is_empty());
    }

    #[test]
    fn codex_uses_the_last_turn_boundary_even_with_an_incomplete_record() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("rollout.jsonl");
        let event = |kind| json!({"type":"event_msg","payload":{"type":kind}});
        fs::write(
            &path,
            format!("{}\n{}\n{{", event("task_complete"), event("task_started")),
        )
        .unwrap();
        assert_eq!(codex_activity(&path), Some(Activity::Working));
        fs::write(
            &path,
            format!("{}\n{}\n", event("task_started"), event("turn_aborted")),
        )
        .unwrap();
        assert_eq!(codex_activity(&path), Some(Activity::Idle));
    }

    #[test]
    fn long_codex_turns_remain_working_between_tools_until_completion() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("rollout.jsonl");
        for kind in ["custom_tool_call", "function_call_output", "reasoning"] {
            let item = json!({"type":"response_item","payload":{"type":kind}});
            let tail = format!("{}\n{item}\n", "x".repeat(150_000));
            fs::write(&path, &tail).unwrap();
            assert_eq!(codex_activity(&path), Some(Activity::Working));
            let complete = json!({"type":"event_msg","payload":{"type":"task_complete"}});
            fs::write(&path, format!("{tail}{complete}\n")).unwrap();
            assert_eq!(codex_activity(&path), Some(Activity::Idle));
        }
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
        assert!(second
            .live_sessions()
            .iter()
            .any(|owner| owner.id == meta.id && owner.activity == Activity::Interlinked));
        drop(guard);
        assert!(!second
            .live_sessions()
            .iter()
            .any(|owner| owner.id == meta.id));
        assert_eq!(second.blocker(&meta), None);
        assert!(second.lock_turn(&meta).is_ok());
    }
}
