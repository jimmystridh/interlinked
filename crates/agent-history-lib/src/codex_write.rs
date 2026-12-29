//! Codex Session mutations, written directly into Codex's storage (ADR 0003).
//!
//! Every operation: checks the `threads` schema, holds the thread's writer
//! lock (refusing when Codex has it open), backs up the rollout before
//! rewriting it, and applies file and database changes together, undoing the
//! file side when the database transaction fails.

use chrono::{SecondsFormat, Utc};
use fs2::FileExt;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use crate::codex_store::{existing_rollout, is_compressed, open_state_db, CodexHome};
use crate::error::{HistoryError, Result};
use crate::formatting::lossy_lines;

pub struct CodexWriter {
    home: CodexHome,
    backup_root: PathBuf,
}

/// A thread whose rollout agent-history wrote (a copy from another Harness),
/// to list in Codex.
#[derive(Debug, Clone)]
pub struct NewThread<'a> {
    pub id: &'a str,
    pub rollout: &'a Path,
    pub cwd: &'a str,
    pub title: &'a str,
    pub first_user_message: &'a str,
    pub created_ms: i64,
    pub updated_ms: i64,
}

/// Adds `thread` to Codex's `threads` table the way Codex records a thread of
/// its own, so its apps list it: the preview they filter on, the CLI as its
/// source, and the sandbox and approval settings of the latest thread.
pub fn register_thread(home: &CodexHome, thread: &NewThread) -> Result<()> {
    use rusqlite::types::Value as Sql;

    let mut conn = open_state_db(home, true)?;
    let tx = conn.transaction()?;
    let present: std::collections::HashSet<String> = tx
        .prepare("SELECT name FROM pragma_table_info('threads')")?
        .query_map([], |row| row.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    let (sandbox, approval): (String, String) = tx
        .query_row(
            "SELECT sandbox_policy, approval_mode FROM threads
             ORDER BY updated_at_ms DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or_else(|| (r#"{"type":"read-only"}"#.into(), "on-request".into()));
    let preview: String = thread.first_user_message.chars().take(400).collect();
    let text = |value: &str| Sql::Text(value.to_string());
    let values = [
        ("id", text(thread.id)),
        ("rollout_path", text(&thread.rollout.display().to_string())),
        ("created_at", Sql::Integer(thread.created_ms / 1000)),
        ("updated_at", Sql::Integer(thread.updated_ms / 1000)),
        ("created_at_ms", Sql::Integer(thread.created_ms)),
        ("updated_at_ms", Sql::Integer(thread.updated_ms)),
        ("recency_at", Sql::Integer(thread.updated_ms / 1000)),
        ("recency_at_ms", Sql::Integer(thread.updated_ms)),
        ("source", text("cli")),
        ("model_provider", text("openai")),
        ("cwd", text(thread.cwd)),
        ("title", text(thread.title)),
        ("sandbox_policy", text(&sandbox)),
        ("approval_mode", text(&approval)),
        ("has_user_event", Sql::Integer(1)),
        ("first_user_message", text(thread.first_user_message)),
        ("preview", text(&preview)),
        ("thread_source", text("user")),
        ("originator", text("codex_cli_rs")),
        ("history_mode", text("legacy")),
    ];
    let (columns, params): (Vec<&str>, Vec<Sql>) = values
        .into_iter()
        .filter(|(column, _)| present.contains(*column))
        .unzip();
    let sql = format!(
        "INSERT INTO threads ({}) VALUES ({})",
        columns
            .iter()
            .map(|column| format!("\"{column}\""))
            .collect::<Vec<_>>()
            .join(", "),
        vec!["?"; columns.len()].join(", ")
    );
    tx.execute(&sql, rusqlite::params_from_iter(params))?;
    tx.commit()?;
    Ok(())
}

/// What a mutation changed, for callers that refresh their views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexChange {
    pub id: String,
    pub rollout: PathBuf,
}

impl CodexWriter {
    pub fn new(home: CodexHome, backup_root: PathBuf) -> Self {
        Self { home, backup_root }
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<CodexChange> {
        let name = name.trim();
        if name.is_empty() {
            return Err(HistoryError::Unsupported("name cannot be empty".into()));
        }
        let _lock = self.lock(id)?;
        let mut conn = open_state_db(&self.home, true)?;
        let (rollout, _) = self.rollout_of(&conn, id)?;
        let tx = conn.transaction()?;
        update_one(
            &tx,
            "UPDATE threads SET name = ?2 WHERE id = ?1",
            params![id, name],
        )?;
        tx.commit()?;
        self.append_session_index(id, name)?;
        Ok(CodexChange {
            id: id.into(),
            rollout,
        })
    }

    /// Archives the thread and its Child Sessions the way Codex does: the
    /// rollout moves to `archived_sessions/` under the same file name.
    pub fn archive(&self, id: &str) -> Result<CodexChange> {
        let ids = self.family(id)?;
        let _locks = ids
            .iter()
            .map(|id| self.lock(id))
            .collect::<Result<Vec<_>>>()?;
        let mut conn = open_state_db(&self.home, true)?;
        let archived_dir = self.home.archived_dir();
        fs::create_dir_all(&archived_dir)?;

        let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
        let result = (|| -> Result<()> {
            let tx = conn.transaction()?;
            for thread in &ids {
                let Ok((from, _)) = self.rollout_of(&tx, thread) else {
                    continue;
                };
                if from.starts_with(&archived_dir) {
                    continue;
                }
                let to = archived_dir.join(file_name(&from)?);
                if existing_rollout(&to).is_some() {
                    return Err(HistoryError::DestinationExists(to));
                }
                fs::rename(&from, &to)?;
                moves.push((from, to.clone()));
                update_one(
                    &tx,
                    "UPDATE threads SET archived = 1, archived_at = ?2, rollout_path = ?3 WHERE id = ?1",
                    params![thread, Utc::now().timestamp(), to.display().to_string()],
                )?;
            }
            tx.commit()?;
            Ok(())
        })();
        if result.is_err() {
            undo_moves(&moves);
        }
        result?;
        Ok(CodexChange {
            id: id.into(),
            rollout: moves.first().map(|(_, to)| to.clone()).unwrap_or_default(),
        })
    }

    /// Restores the thread and its Child Sessions to `sessions/YYYY/MM/DD/`,
    /// decompressing rollouts Codex has already compressed.
    pub fn unarchive(&self, id: &str) -> Result<CodexChange> {
        let ids = self.family(id)?;
        let _locks = ids
            .iter()
            .map(|id| self.lock(id))
            .collect::<Result<Vec<_>>>()?;
        let mut conn = open_state_db(&self.home, true)?;

        let mut created: Vec<(PathBuf, PathBuf)> = Vec::new();
        let result = (|| -> Result<()> {
            let tx = conn.transaction()?;
            for thread in &ids {
                let Ok((from, _)) = self.rollout_of(&tx, thread) else {
                    continue;
                };
                if !from.starts_with(self.home.archived_dir()) {
                    continue;
                }
                let to = self.live_rollout_path(&from)?;
                if to.exists() {
                    return Err(HistoryError::DestinationExists(to));
                }
                fs::create_dir_all(to.parent().expect("dated directory"))?;
                restore_rollout(&from, &to)?;
                created.push((from, to.clone()));
                update_one(
                    &tx,
                    "UPDATE threads SET archived = 0, archived_at = NULL, rollout_path = ?2 WHERE id = ?1",
                    params![thread, to.display().to_string()],
                )?;
            }
            tx.commit()?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                for (from, _) in &created {
                    let _ = fs::remove_file(from);
                }
            }
            Err(error) => {
                for (_, to) in &created {
                    let _ = fs::remove_file(to);
                }
                return Err(error);
            }
        }
        Ok(CodexChange {
            id: id.into(),
            rollout: created
                .first()
                .map(|(_, to)| to.clone())
                .unwrap_or_default(),
        })
    }

    /// Copies the thread into a new one with a fresh id. The copy keeps its
    /// links to the original's Child Sessions rather than copying them.
    pub fn duplicate(&self, id: &str) -> Result<CodexChange> {
        let _lock = self.lock(id)?;
        let mut conn = open_state_db(&self.home, true)?;
        let (source, _) = self.rollout_of(&conn, id)?;
        let new_id = uuid::Uuid::now_v7().to_string();
        let now = Utc::now();
        let target = self
            .home
            .sessions_dir()
            .join(now.format("%Y/%m/%d").to_string())
            .join(format!(
                "rollout-{}-{new_id}.jsonl",
                now.format("%Y-%m-%dT%H-%M-%S")
            ));
        fs::create_dir_all(target.parent().expect("dated directory"))?;
        rewrite_rollout(&source, &target, |line| line.replace(id, &new_id))?;

        let result = (|| -> Result<()> {
            let tx = conn.transaction()?;
            copy_thread_row(&tx, id, &new_id, &target, now.timestamp_millis())?;
            tx.commit()?;
            Ok(())
        })();
        if let Err(error) = result {
            let _ = fs::remove_file(&target);
            return Err(error);
        }
        Ok(CodexChange {
            id: new_id,
            rollout: target,
        })
    }

    /// Moves the thread (and its Child Sessions) to a new Working directory,
    /// keeping its id.
    pub fn repath(&self, id: &str, new_cwd: &str) -> Result<CodexChange> {
        let new_cwd = new_cwd.trim();
        if new_cwd.is_empty() {
            return Err(HistoryError::EmptyPath);
        }
        let ids = self.family(id)?;
        let _locks = ids
            .iter()
            .map(|id| self.lock(id))
            .collect::<Result<Vec<_>>>()?;
        let mut conn = open_state_db(&self.home, true)?;

        let mut rewritten: Vec<(PathBuf, PathBuf)> = Vec::new();
        let result = (|| -> Result<()> {
            let tx = conn.transaction()?;
            for thread in &ids {
                let (rollout, archived) = self.rollout_of(&tx, thread)?;
                if archived || rollout.starts_with(self.home.archived_dir()) {
                    let session = if thread == id {
                        "this session".to_owned()
                    } else {
                        format!("child session {thread}")
                    };
                    return Err(HistoryError::Unsupported(format!(
                        "unarchive {session} before changing the working directory"
                    )));
                }
                let staged = stage_repath(&rollout, thread, new_cwd)?;
                let backup = self.backup(thread, &rollout)?;
                staged.persist(&rollout).map_err(|e| e.error)?;
                rewritten.push((backup, rollout));
                update_one(
                    &tx,
                    "UPDATE threads SET cwd = ?2 WHERE id = ?1",
                    params![thread, new_cwd],
                )?;
            }
            tx.commit()?;
            Ok(())
        })();
        if let Err(error) = result {
            let mut rollback = Ok(());
            for (backup, rollout) in &rewritten {
                rollback = rollback.and(restore_rollout(backup, rollout));
            }
            rollback?;
            return Err(error);
        }
        Ok(CodexChange {
            id: id.into(),
            rollout: rewritten
                .into_iter()
                .next()
                .expect("family includes the selected session")
                .1,
        })
    }

    /// Whether Codex has the thread, or a Child Session that moves with it,
    /// open now, so changes to it would be refused.
    pub fn is_open(&self, id: &str) -> Result<bool> {
        // Rollout-only sessions can have a writer even without a usable state database.
        if self.lock_held(id)? {
            return Ok(true);
        }
        if !self.home.state_db().exists() {
            return Ok(false);
        }
        for thread in self.family(id)?.into_iter().skip(1) {
            if self.lock_held(&thread)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn lock_held(&self, id: &str) -> Result<bool> {
        match self.lock(id) {
            Ok(_) => Ok(false),
            Err(HistoryError::SessionOpen(_)) => Ok(true),
            Err(error) => Err(error),
        }
    }

    fn lock(&self, id: &str) -> Result<Option<File>> {
        let path = self.home.writer_lock(id);
        if !path.exists() {
            return Ok(None);
        }
        let file = OpenOptions::new().read(true).write(true).open(&path)?;
        file.try_lock_exclusive()
            .map_err(|_| HistoryError::SessionOpen("Codex"))?;
        Ok(Some(file))
    }

    /// The thread plus its Child Sessions, which move with it.
    fn family(&self, id: &str) -> Result<Vec<String>> {
        let conn = open_state_db(&self.home, false)?;
        let mut ids = vec![id.to_string()];
        let mut frontier = vec![id.to_string()];
        while let Some(parent) = frontier.pop() {
            let mut stmt = conn.prepare(
                "SELECT child_thread_id FROM thread_spawn_edges WHERE parent_thread_id = ?1",
            )?;
            let children: Vec<String> = stmt
                .query_map([&parent], |row| row.get(0))?
                .collect::<std::result::Result<_, _>>()?;
            for child in children {
                if !ids.contains(&child) {
                    ids.push(child.clone());
                    frontier.push(child);
                }
            }
        }
        Ok(ids)
    }

    fn rollout_of(&self, conn: &Connection, id: &str) -> Result<(PathBuf, bool)> {
        let (recorded, archived): (String, bool) = conn
            .query_row(
                "SELECT rollout_path, archived FROM threads WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| HistoryError::SessionNotFound(PathBuf::from(id)))?;
        let rollout = existing_rollout(Path::new(&recorded))
            .ok_or_else(|| HistoryError::SessionNotFound(PathBuf::from(recorded)))?;
        Ok((rollout, archived))
    }

    fn live_rollout_path(&self, archived: &Path) -> Result<PathBuf> {
        let name = file_name(archived)?;
        let name = name.trim_end_matches(".zst");
        // rollout-YYYY-MM-DDTHH-MM-SS-<id>.jsonl
        let date = name
            .strip_prefix("rollout-")
            .and_then(|rest| rest.get(..10))
            .ok_or_else(|| HistoryError::InvalidPath(archived.to_path_buf()))?;
        let mut dir = self.home.sessions_dir();
        for component in date.split('-') {
            dir = dir.join(component);
        }
        Ok(dir.join(name))
    }

    fn backup(&self, id: &str, rollout: &Path) -> Result<PathBuf> {
        let dir = self.backup_root.join("codex").join(id);
        fs::create_dir_all(&dir)?;
        let suffix = if is_compressed(rollout) {
            "jsonl.zst"
        } else {
            "jsonl"
        };
        let backup = dir.join(format!(
            "{}.{suffix}",
            Utc::now().format("%Y%m%dT%H%M%S%.3fZ")
        ));
        fs::copy(rollout, &backup)?;
        Ok(backup)
    }

    fn append_session_index(&self, id: &str, name: &str) -> Result<()> {
        let mut index = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.home.session_index())?;
        let entry = serde_json::json!({
            "id": id,
            "thread_name": name,
            "updated_at": Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true),
        });
        writeln!(index, "{entry}")?;
        Ok(())
    }
}

fn update_one(tx: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<()> {
    match tx.execute(sql, params)? {
        1 => Ok(()),
        _ => Err(HistoryError::UnrecognisedStorage(
            "Codex",
            "thread row not found while updating".into(),
        )),
    }
}

fn file_name(path: &Path) -> Result<String> {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(String::from)
        .ok_or_else(|| HistoryError::InvalidPath(path.to_path_buf()))
}

fn undo_moves(moves: &[(PathBuf, PathBuf)]) {
    for (from, to) in moves.iter().rev() {
        let _ = fs::rename(to, from);
    }
}

fn stage_rollout(target: &Path) -> Result<tempfile::NamedTempFile> {
    let dir = target
        .parent()
        .ok_or_else(|| HistoryError::InvalidPath(target.into()))?;
    Ok(tempfile::NamedTempFile::new_in(dir)?)
}

fn restore_rollout(from: &Path, to: &Path) -> Result<()> {
    let mut staged = stage_rollout(to)?;
    let mut source = File::open(from)?;
    if is_compressed(from) && !is_compressed(to) {
        std::io::copy(&mut zstd::Decoder::new(source)?, staged.as_file_mut())?;
    } else {
        std::io::copy(&mut source, staged.as_file_mut())?;
    }
    staged.as_file().sync_all()?;
    staged.persist(to).map_err(|e| e.error)?;
    Ok(())
}

/// Writes `target` from `source` line by line through `map`, then syncs it.
fn rewrite_rollout(source: &Path, target: &Path, map: impl Fn(&str) -> String) -> Result<()> {
    let reader = crate::codex_store::rollout_lines(source)?;
    let mut out = File::create(target)?;
    for line in lossy_lines(reader) {
        writeln!(out, "{}", map(&line))?;
    }
    out.sync_all()?;
    Ok(())
}

fn stage_repath(rollout: &Path, id: &str, new_cwd: &str) -> Result<tempfile::NamedTempFile> {
    let mut staged = stage_rollout(rollout)?;
    if is_compressed(rollout) {
        let mut encoder = zstd::Encoder::new(staged.as_file_mut(), 3)?;
        write_repathed(rollout, id, new_cwd, &mut encoder)?;
        encoder.finish()?;
    } else {
        write_repathed(rollout, id, new_cwd, staged.as_file_mut())?;
    }
    staged.as_file().sync_all()?;
    Ok(staged)
}

fn write_repathed(rollout: &Path, id: &str, new_cwd: &str, out: &mut impl Write) -> Result<()> {
    let mut header = false;
    for line in crate::codex_store::rollout_lines(rollout)?.lines() {
        let line = line?;
        let mut record: Value = serde_json::from_str(&line)?;
        let kind = record["type"].as_str();
        if !header {
            if kind != Some("session_meta") || record["payload"]["id"].as_str() != Some(id) {
                return Err(HistoryError::UnrecognisedStorage(
                    "Codex",
                    "session header does not match the selected session".into(),
                ));
            }
            header = true;
        }
        if !matches!(kind, Some("session_meta" | "turn_context")) {
            writeln!(out, "{line}")?;
            continue;
        }
        let Some(old) = record["payload"]["cwd"].as_str().map(String::from) else {
            return Err(HistoryError::UnrecognisedStorage(
                "Codex",
                "missing working directory".into(),
            ));
        };
        let payload = &mut record["payload"];
        payload["cwd"] = new_cwd.into();
        if let Some(roots) = payload
            .get_mut("runtime_workspace_roots")
            .and_then(Value::as_array_mut)
        {
            for root in roots {
                if root.as_str() == Some(&old) {
                    *root = new_cwd.into();
                }
            }
        }
        writeln!(out, "{record}")?;
    }
    if !header {
        return Err(HistoryError::UnrecognisedStorage(
            "Codex",
            "empty rollout".into(),
        ));
    }
    Ok(())
}

/// Inserts a copy of a `threads` row, carrying over every column Codex has,
/// including ones added after this code was written.
fn copy_thread_row(
    tx: &Transaction,
    id: &str,
    new_id: &str,
    rollout: &Path,
    now_ms: i64,
) -> Result<()> {
    let columns: Vec<String> = tx
        .prepare("SELECT name FROM pragma_table_info('threads')")?
        .query_map([], |row| row.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    let select: Vec<String> = columns
        .iter()
        .map(|column| match column.as_str() {
            "id" => "?2".into(),
            "rollout_path" => "?3".into(),
            "name" => {
                "CASE WHEN name IS NULL OR name = '' THEN NULL ELSE name || ' (copy)' END".into()
            }
            "created_at" | "updated_at" => "?4 / 1000".into(),
            "created_at_ms" | "updated_at_ms" | "recency_at_ms" => "?4".into(),
            "recency_at" => "?4 / 1000".into(),
            "archived" => "0".into(),
            "archived_at" => "NULL".into(),
            "is_pinned" => "0".into(),
            // Codex rebuilds its paginated projection from the rollout.
            "history_mode" => "'legacy'".into(),
            other => format!("\"{other}\""),
        })
        .collect();
    let quoted: Vec<String> = columns.iter().map(|c| format!("\"{c}\"")).collect();
    let sql = format!(
        "INSERT INTO threads ({}) SELECT {} FROM threads WHERE id = ?1",
        quoted.join(", "),
        select.join(", ")
    );
    update_one(
        tx,
        &sql,
        params![id, new_id, rollout.display().to_string(), now_ms],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex_store::test_support::{create_state_db, insert_thread};
    use crate::codex_store::{read_thread, read_threads};
    use tempfile::TempDir;

    struct Fixture {
        _temp: TempDir,
        home: CodexHome,
        writer: CodexWriter,
        rollout: PathBuf,
        conn: Connection,
    }

    const ID: &str = "01a00000-0000-7000-8000-000000000001";

    fn fixture() -> Fixture {
        let temp = TempDir::new().expect("tempdir");
        let home = CodexHome::at(temp.path().join(".codex"));
        let day = home.sessions_dir().join("2026/01/02");
        fs::create_dir_all(&day).expect("day dir");
        let rollout = day.join(format!("rollout-2026-01-02T10-00-00-{ID}.jsonl"));
        fs::write(
            &rollout,
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{ID}\",\"cwd\":\"/old\",\"runtime_workspace_roots\":[\"/old\"]}}}}\n\
                 {{\"type\":\"turn_context\",\"payload\":{{\"cwd\":\"/old\",\"model\":\"gpt\"}}}}\n\
                 {{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"hi /old\"}}]}}}}\n"
            ),
        )
        .expect("write rollout");
        let conn = create_state_db(&home);
        insert_thread(&conn, ID, &rollout, "/old", "hi");
        let writer = CodexWriter::new(home.clone(), temp.path().join("backups"));
        Fixture {
            _temp: temp,
            home,
            writer,
            rollout,
            conn,
        }
    }

    fn compress_rollout(plain: &Path) -> PathBuf {
        let compressed = plain.with_extension("jsonl.zst");
        let data = zstd::encode_all(File::open(plain).unwrap(), 3).unwrap();
        fs::write(&compressed, data).unwrap();
        fs::remove_file(plain).unwrap();
        compressed
    }

    #[test]
    fn rename_sets_name_and_appends_session_index() {
        let f = fixture();
        f.writer.rename(ID, "New name").expect("rename");
        let row = read_thread(&f.home, ID).expect("row");
        assert_eq!(row.name.as_deref(), Some("New name"));
        let index = fs::read_to_string(f.home.session_index()).expect("index");
        assert!(index.contains("\"thread_name\":\"New name\""));
    }

    #[test]
    fn archive_then_unarchive_round_trips_including_compressed() {
        let f = fixture();
        let archived = f.writer.archive(ID).expect("archive").rollout;
        assert!(!f.rollout.exists());
        assert!(archived.starts_with(f.home.archived_dir()));
        assert!(read_thread(&f.home, ID).expect("row").archived);

        let compressed = compress_rollout(&archived);

        let restored = f.writer.unarchive(ID).expect("unarchive").rollout;
        assert_eq!(restored, f.rollout, "back in its dated directory");
        assert!(fs::read_to_string(&restored)
            .expect("read")
            .contains("session_meta"));
        assert!(!compressed.exists());
        assert!(!read_thread(&f.home, ID).expect("row").archived);
    }

    #[test]
    fn archive_takes_child_sessions_along() {
        let f = fixture();
        let child_rollout = f
            .rollout
            .with_file_name("rollout-2026-01-02T10-01-00-child.jsonl");
        fs::write(&child_rollout, "{}\n").expect("child rollout");
        insert_thread(&f.conn, "child", &child_rollout, "/old", "sub");
        f.conn
            .execute(
                "INSERT INTO thread_spawn_edges VALUES (?1, 'child', 'done')",
                [ID],
            )
            .expect("edge");

        f.writer.archive(ID).expect("archive");
        assert!(read_thread(&f.home, "child").expect("child").archived);
        assert!(!child_rollout.exists());
    }

    #[test]
    fn repath_rewrites_meta_and_context_but_not_messages() {
        let f = fixture();
        f.writer.repath(ID, "/new").expect("repath");
        let text = fs::read_to_string(&f.rollout).expect("read");
        assert!(text.contains("\"cwd\":\"/new\""));
        assert!(!text.contains("\"cwd\":\"/old\""));
        assert!(text.contains("hi /old"), "message text untouched");
        assert!(text.contains("\"runtime_workspace_roots\":[\"/new\"]"));
        assert_eq!(read_thread(&f.home, ID).expect("row").cwd, "/new");
        let backups: Vec<_> = fs::read_dir(f._temp.path().join("backups/codex").join(ID))
            .expect("backup dir")
            .collect();
        assert_eq!(backups.len(), 1, "original rollout backed up");
    }

    #[test]
    fn repath_preserves_compressed_live_rollouts_and_their_recorded_paths() {
        let f = fixture();
        let child = f.rollout.with_file_name("child.jsonl");
        let header = r#"{"type":"session_meta","payload":{"id":"child","cwd":"/old"}}"#;
        let history = fs::read_to_string(&f.rollout).unwrap();
        fs::write(&child, format!("{header}\n{history}")).unwrap();
        insert_thread(&f.conn, "child", &child, "/old", "sub");
        f.conn
            .execute(
                "INSERT INTO thread_spawn_edges VALUES (?1, 'child', 'done')",
                [ID],
            )
            .unwrap();
        let compressed = compress_rollout(&f.rollout);
        let compressed_child = compress_rollout(&child);
        let original = fs::read(&compressed).unwrap();

        let change = f.writer.repath(ID, "/new").unwrap();
        assert_eq!(change.rollout, compressed);
        for (id, plain, file) in [
            (ID, &f.rollout, &compressed),
            ("child", &child, &compressed_child),
        ] {
            let row = read_thread(&f.home, id).unwrap();
            assert!(!row.archived);
            assert_eq!(row.cwd, "/new");
            assert_eq!(&row.rollout_path, plain);
            assert_eq!(row.existing_rollout().as_ref(), Some(file));
            assert!(!plain.exists());
            let text =
                String::from_utf8(zstd::decode_all(File::open(file).unwrap()).unwrap()).unwrap();
            assert!(text.contains(r#""cwd":"/new""#));
            assert!(!text.contains(r#""cwd":"/old""#));
            assert!(text.contains(r#""runtime_workspace_roots":["/new"]"#));
            assert!(text.contains("hi /old"));
        }
        let backup = fs::read_dir(f.writer.backup_root.join("codex").join(ID))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(backup.extension().unwrap(), "zst");
        assert_eq!(fs::read(backup).unwrap(), original);
    }

    #[test]
    fn failed_repath_restores_the_original_compressed_bytes() {
        let f = fixture();
        let compressed = compress_rollout(&f.rollout);
        let original = fs::read(&compressed).unwrap();
        f.conn.execute_batch(
            "CREATE TRIGGER refuse BEFORE UPDATE OF cwd ON threads BEGIN SELECT RAISE(ABORT, 'no'); END;",
        ).unwrap();
        assert!(matches!(
            f.writer.repath(ID, "/new"),
            Err(HistoryError::Sqlite(_))
        ));
        assert_eq!(fs::read(compressed).unwrap(), original);
        assert_eq!(read_thread(&f.home, ID).unwrap().cwd, "/old");
    }

    #[test]
    fn repath_refuses_archived_rows_and_rollouts_in_the_archive() {
        let f = fixture();
        f.conn
            .execute("UPDATE threads SET archived = 1", [])
            .unwrap();
        assert!(matches!(
            f.writer.repath(ID, "/new"),
            Err(HistoryError::Unsupported(_))
        ));
        f.conn
            .execute("UPDATE threads SET archived = 0", [])
            .unwrap();
        let archived = f.writer.archive(ID).unwrap().rollout;
        let original = fs::read(&archived).unwrap();
        f.conn
            .execute("UPDATE threads SET archived = 0", [])
            .unwrap();
        assert!(matches!(
            f.writer.repath(ID, "/new"),
            Err(HistoryError::Unsupported(_))
        ));
        assert_eq!(fs::read(archived).unwrap(), original);
        assert_eq!(read_thread(&f.home, ID).unwrap().cwd, "/old");
    }

    #[test]
    fn repath_refuses_a_missing_or_mismatched_rollout() {
        let f = fixture();
        assert!(f.writer.repath("unknown", "/new").is_err());
        let unrelated = r#"{"type":"session_meta","payload":{"id":"other","cwd":"/old"}}"#;
        fs::write(&f.rollout, unrelated).unwrap();
        assert!(f.writer.repath(ID, "/new").is_err());
        assert_eq!(fs::read_to_string(&f.rollout).unwrap(), unrelated);
        assert_eq!(read_thread(&f.home, ID).unwrap().cwd, "/old");
    }

    #[test]
    fn repath_rolls_back_the_parent_when_a_child_is_unreadable() {
        let f = fixture();
        let original = fs::read(&f.rollout).unwrap();
        let child = f.rollout.with_file_name("child.jsonl");
        fs::write(&child, "torn record").unwrap();
        insert_thread(&f.conn, "child", &child, "/old", "sub");
        f.conn
            .execute(
                "INSERT INTO thread_spawn_edges VALUES (?1, 'child', 'done')",
                [ID],
            )
            .unwrap();
        assert!(f.writer.repath(ID, "/new").is_err());
        assert_eq!(fs::read(&f.rollout).unwrap(), original);
        assert_eq!(read_thread(&f.home, ID).unwrap().cwd, "/old");
        assert_eq!(read_thread(&f.home, "child").unwrap().cwd, "/old");
    }

    #[test]
    fn duplicate_creates_new_thread_with_new_id_everywhere() {
        let f = fixture();
        f.conn
            .execute("UPDATE threads SET name = 'Orig' WHERE id = ?1", [ID])
            .expect("name");
        let change = f.writer.duplicate(ID).expect("duplicate");
        assert_ne!(change.id, ID);
        let text = fs::read_to_string(&change.rollout).expect("read copy");
        assert!(text.contains(&change.id));
        assert!(!text.contains(ID));
        let row = read_thread(&f.home, &change.id).expect("new row");
        assert_eq!(row.name.as_deref(), Some("Orig (copy)"));
        assert_eq!(row.cwd, "/old");
        assert_eq!(read_threads(&f.home).expect("rows").len(), 2);
    }

    #[test]
    fn refuses_when_codex_holds_the_writer_lock() {
        let f = fixture();
        let lock_path = f.home.writer_lock(ID);
        fs::create_dir_all(lock_path.parent().expect("lock dir")).expect("mkdir");
        let held = File::create(&lock_path).expect("lock file");
        held.lock_exclusive().expect("hold lock");

        let error = f.writer.rename(ID, "x").expect_err("locked");
        assert!(matches!(error, HistoryError::SessionOpen("Codex")));
        assert!(read_thread(&f.home, ID).expect("row").name.is_none());
    }

    #[test]
    fn reports_threads_codex_has_open_including_through_children() {
        let f = fixture();
        insert_thread(&f.conn, "child", &f.rollout, "/old", "sub");
        f.conn
            .execute(
                "INSERT INTO thread_spawn_edges VALUES (?1, 'child', 'done')",
                [ID],
            )
            .expect("edge");
        assert!(!f.writer.is_open(ID).expect("check"), "no lock files yet");

        let lock_path = f.home.writer_lock("child");
        fs::create_dir_all(lock_path.parent().expect("lock dir")).expect("mkdir");
        let held = File::create(&lock_path).expect("lock file");
        held.lock_exclusive().expect("hold lock");
        assert!(
            f.writer.is_open(ID).expect("check"),
            "a held Child Session blocks the parent"
        );

        FileExt::unlock(&held).expect("release");
        assert!(!f.writer.is_open(ID).expect("check"), "released");
        assert!(
            f.writer.archive(ID).is_ok(),
            "checking never leaves a lock behind"
        );
    }

    #[test]
    fn refuses_unrecognised_schema_without_touching_files() {
        let f = fixture();
        f.conn
            .execute_batch("ALTER TABLE threads DROP COLUMN archived_at;")
            .expect("drop column");
        let error = f.writer.archive(ID).expect_err("schema");
        assert!(matches!(error, HistoryError::UnrecognisedStorage(..)));
        assert!(f.rollout.exists(), "rollout not moved");
    }

    #[test]
    fn failed_database_update_moves_rollout_back() {
        let f = fixture();
        f.conn
            .execute_batch(
                "CREATE TRIGGER refuse BEFORE UPDATE ON threads BEGIN SELECT RAISE(ABORT, 'no'); END;",
            )
            .expect("trigger");
        f.writer.archive(ID).expect_err("db refuses");
        assert!(f.rollout.exists(), "rollout restored");
        assert!(!f
            .home
            .archived_dir()
            .join(file_name(&f.rollout).unwrap())
            .exists());
    }
}
