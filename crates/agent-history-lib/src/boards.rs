//! User-defined Boards (Kanban workspaces) backed by a profile-scoped SQLite
//! database (`boards.sqlite`).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{HistoryError, Result};
use crate::harness::Harness;
use crate::settings::Settings;

pub const BOARDS_FILE: &str = "boards.sqlite";
const IMAGES_DIR: &str = "card-images";
const SCHEMA_VERSION: i64 = 4;
const IMAGES_SCHEMA_VERSION: i64 = 2;
const COMPUTER_SCHEMA_VERSION: i64 = 3;
const JIRA_SCHEMA_VERSION: i64 = 4;
pub const MAX_CARD_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnKind {
    Backlog,
    InProgress,
    Review,
    Done,
    Custom,
}

impl ColumnKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Backlog => "backlog",
            Self::InProgress => "in_progress",
            Self::Review => "review",
            Self::Done => "done",
            Self::Custom => "custom",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "backlog" => Self::Backlog,
            "in_progress" => Self::InProgress,
            "review" => Self::Review,
            "done" => Self::Done,
            _ => Self::Custom,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardSession {
    pub harness: Harness,
    pub session_id: String,
    pub is_primary: bool,
    pub linked_ms: i64,
}

/// A picture on a Card, copied into Interlinked's own data so it outlives the
/// file or clipboard it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardImage {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub added_ms: i64,
}

/// The Jira Cloud project a Board imports issues from, and the account that
/// reads it. The account's token stays in the Keychain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JiraProject {
    pub site: String,
    pub email: String,
    pub key: String,
    pub name: String,
}

/// The Jira issue a Card was imported from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JiraIssue {
    pub key: String,
    pub url: String,
}

/// New values for a Card's text. Fields left out keep what another frontend
/// may have written meanwhile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardEdit {
    pub title: Option<String>,
    pub notes: Option<NotesEdit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotesEdit {
    Replace(String),
    Append(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardCard {
    pub id: String,
    pub board_id: String,
    pub column_id: String,
    pub title: String,
    pub notes: String,
    pub folder_override: Option<String>,
    pub worktree_id: Option<String>,
    pub worktree_path: Option<String>,
    pub worktree_branch: Option<String>,
    pub position: i64,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub sessions: Vec<CardSession>,
    pub images: Vec<CardImage>,
    pub issue: Option<JiraIssue>,
}

impl BoardCard {
    pub fn primary_session(&self) -> Option<&CardSession> {
        self.sessions
            .iter()
            .find(|s| s.is_primary)
            .or_else(|| self.sessions.first())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardColumn {
    pub id: String,
    pub board_id: String,
    pub name: String,
    pub kind: ColumnKind,
    pub position: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Board {
    pub id: String,
    pub name: String,
    pub folders: Vec<String>,
    pub default_folder: Option<String>,
    pub default_computer: Option<String>,
    pub default_worktree: bool,
    pub default_harness: Option<Harness>,
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
    pub jira: Option<JiraProject>,
    pub position: i64,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub columns: Vec<BoardColumn>,
    pub cards: Vec<BoardCard>,
}

impl Board {
    pub fn backlog_column(&self) -> Option<&BoardColumn> {
        self.columns
            .iter()
            .find(|c| c.kind == ColumnKind::Backlog)
            .or_else(|| self.columns.first())
    }

    pub fn in_progress_column(&self) -> Option<&BoardColumn> {
        self.columns
            .iter()
            .find(|c| c.kind == ColumnKind::InProgress)
            .or_else(|| self.columns.get(1))
            .or_else(|| self.columns.first())
    }

    /// Picks the column on this board that best matches `source` when moving a
    /// card from another board, falling back to Backlog (or the first column).
    pub fn matching_column(&self, source: &BoardColumn) -> Option<&BoardColumn> {
        if source.kind != ColumnKind::Custom {
            if let Some(col) = self.columns.iter().find(|c| c.kind == source.kind) {
                return Some(col);
            }
        }
        let wanted = source.name.trim();
        self.columns
            .iter()
            .find(|c| c.name.trim().eq_ignore_ascii_case(wanted))
            .or_else(|| self.backlog_column())
    }

    pub fn cards_in_column<'a>(&'a self, column_id: &'a str) -> Vec<&'a BoardCard> {
        let mut list: Vec<&BoardCard> = self
            .cards
            .iter()
            .filter(|c| c.column_id == column_id)
            .collect();
        list.sort_by_key(|c| (c.position, c.created_ms));
        list
    }

    pub fn card_for_issue(&self, url: &str) -> Option<&BoardCard> {
        self.cards
            .iter()
            .find(|card| card.issue.as_ref().is_some_and(|issue| issue.url == url))
    }

    pub fn effective_folder<'a>(&'a self, card: &'a BoardCard) -> Option<&'a str> {
        card.folder_override
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .or_else(|| {
                self.default_folder
                    .as_deref()
                    .filter(|p| !p.trim().is_empty())
            })
            .or_else(|| self.folders.first().map(String::as_str))
    }
}

#[derive(Debug, Clone, Default)]
pub struct BoardConfig {
    pub name: String,
    pub folders: Vec<String>,
    pub default_folder: Option<String>,
    pub default_computer: Option<String>,
    pub default_worktree: bool,
    pub default_harness: Option<Harness>,
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
    pub jira: Option<JiraProject>,
}

#[derive(Debug, Clone)]
pub struct BoardStore {
    path: PathBuf,
}

impl BoardStore {
    pub fn at(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn connect(&self) -> Result<Connection> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&self.path)?;
        conn.busy_timeout(Duration::from_secs(10))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version == 0 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS boards (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    default_folder TEXT,
                    default_computer TEXT,
                    default_worktree INTEGER NOT NULL DEFAULT 1,
                    default_harness TEXT,
                    default_model TEXT,
                    default_effort TEXT,
                    position INTEGER NOT NULL,
                    created_ms INTEGER NOT NULL,
                    updated_ms INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS board_folders (
                    board_id TEXT NOT NULL REFERENCES boards(id) ON DELETE CASCADE,
                    path TEXT NOT NULL,
                    position INTEGER NOT NULL,
                    PRIMARY KEY (board_id, path)
                );
                CREATE TABLE IF NOT EXISTS board_columns (
                    id TEXT PRIMARY KEY,
                    board_id TEXT NOT NULL REFERENCES boards(id) ON DELETE CASCADE,
                    name TEXT NOT NULL,
                    kind TEXT NOT NULL DEFAULT 'custom',
                    position INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS board_cards (
                    id TEXT PRIMARY KEY,
                    board_id TEXT NOT NULL REFERENCES boards(id) ON DELETE CASCADE,
                    column_id TEXT NOT NULL REFERENCES board_columns(id) ON DELETE CASCADE,
                    title TEXT NOT NULL,
                    notes TEXT NOT NULL DEFAULT '',
                    folder_override TEXT,
                    worktree_id TEXT,
                    worktree_path TEXT,
                    worktree_branch TEXT,
                    position INTEGER NOT NULL,
                    created_ms INTEGER NOT NULL,
                    updated_ms INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS board_card_sessions (
                    card_id TEXT NOT NULL REFERENCES board_cards(id) ON DELETE CASCADE,
                    harness TEXT NOT NULL,
                    session_id TEXT NOT NULL,
                    is_primary INTEGER NOT NULL DEFAULT 0,
                    linked_ms INTEGER NOT NULL,
                    PRIMARY KEY (card_id, harness, session_id)
                );
                CREATE INDEX IF NOT EXISTS idx_board_columns_board
                    ON board_columns(board_id, position);
                CREATE INDEX IF NOT EXISTS idx_board_cards_col
                    ON board_cards(board_id, column_id, position);
                CREATE INDEX IF NOT EXISTS idx_board_card_sessions_session
                    ON board_card_sessions(harness, session_id);",
            )?;
        }
        if version < IMAGES_SCHEMA_VERSION {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS board_card_images (
                    id TEXT PRIMARY KEY,
                    card_id TEXT NOT NULL REFERENCES board_cards(id) ON DELETE CASCADE,
                    name TEXT NOT NULL,
                    file TEXT NOT NULL,
                    added_ms INTEGER NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_board_card_images_card
                    ON board_card_images(card_id, added_ms);",
            )?;
        }
        if version < COMPUTER_SCHEMA_VERSION && !has_column(&conn, "boards", "default_computer")? {
            conn.execute_batch("ALTER TABLE boards ADD COLUMN default_computer TEXT;")?;
        }
        if version < JIRA_SCHEMA_VERSION {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS board_jira_projects (
                    board_id TEXT PRIMARY KEY REFERENCES boards(id) ON DELETE CASCADE,
                    site TEXT NOT NULL,
                    email TEXT NOT NULL,
                    project_key TEXT NOT NULL,
                    project_name TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS board_card_issues (
                    card_id TEXT PRIMARY KEY REFERENCES board_cards(id) ON DELETE CASCADE,
                    issue_key TEXT NOT NULL,
                    url TEXT NOT NULL
                );",
            )?;
        }
        if version < SCHEMA_VERSION {
            conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
        }
        Ok(conn)
    }

    /// A connection for reading. An agent's sandbox may forbid writes outside
    /// its project, which SQLite otherwise needs to open a WAL database.
    fn connect_for_reading(&self) -> Result<Connection> {
        let error = match self.connect() {
            Ok(conn) => return Ok(conn),
            Err(error) => error,
        };
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI;
        let Some(path) = self.path.to_str() else {
            return Err(error);
        };
        let encoded = path
            .replace('%', "%25")
            .replace('?', "%3f")
            .replace('#', "%23");
        let pending_writes = fs::metadata(format!("{path}-wal")).is_ok_and(|m| m.len() > 0);
        let options: &[&str] = if pending_writes {
            &["mode=ro"]
        } else {
            &["mode=ro", "mode=ro&immutable=1"]
        };
        options
            .iter()
            .find_map(|options| {
                let conn =
                    Connection::open_with_flags(format!("file:{encoded}?{options}"), flags).ok()?;
                conn.query_row("SELECT COUNT(*) FROM boards", [], |r| r.get::<_, i64>(0))
                    .ok()?;
                Some(conn)
            })
            .ok_or(error)
    }

    /// Follows writes to this store made through any other connection.
    pub fn changes(&self) -> Result<BoardChanges> {
        let conn = self.connect()?;
        let version = data_version(&conn)?;
        Ok(BoardChanges { conn, version })
    }

    fn images_dir(&self, card_id: &str) -> PathBuf {
        self.path.with_file_name(IMAGES_DIR).join(card_id)
    }

    pub fn load_all(&self) -> Result<Vec<Board>> {
        let conn = self.connect_for_reading()?;
        let has_default_computer = has_column(&conn, "boards", "default_computer")?;
        let mut boards = Vec::new();
        {
            let sql = if has_default_computer {
                "SELECT id, name, default_folder, default_worktree, default_harness,
                        default_model, default_effort, position, created_ms, updated_ms,
                        default_computer
                 FROM boards
                 ORDER BY position ASC, created_ms ASC"
            } else {
                "SELECT id, name, default_folder, default_worktree, default_harness,
                        default_model, default_effort, position, created_ms, updated_ms,
                        NULL
                 FROM boards
                 ORDER BY position ASC, created_ms ASC"
            };
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], |row| {
                let harness: Option<String> = row.get(4)?;
                Ok(Board {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    folders: Vec::new(),
                    default_folder: row.get(2)?,
                    default_computer: row.get(10)?,
                    default_worktree: row.get::<_, i64>(3)? != 0,
                    default_harness: harness.as_deref().and_then(parse_harness),
                    default_model: row.get(5)?,
                    default_effort: row.get(6)?,
                    jira: None,
                    position: row.get(7)?,
                    created_ms: row.get(8)?,
                    updated_ms: row.get(9)?,
                    columns: Vec::new(),
                    cards: Vec::new(),
                })
            })?;
            for row in rows {
                boards.push(row?);
            }
        }
        if boards.is_empty() {
            return Ok(boards);
        }

        let mut folders_by_board: HashMap<String, Vec<String>> = HashMap::new();
        {
            let mut stmt = conn.prepare(
                "SELECT board_id, path FROM board_folders ORDER BY position ASC, path ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (board_id, path) = row?;
                folders_by_board.entry(board_id).or_default().push(path);
            }
        }

        let mut cols_by_board: HashMap<String, Vec<BoardColumn>> = HashMap::new();
        {
            let mut stmt = conn.prepare(
                "SELECT id, board_id, name, kind, position
                 FROM board_columns
                 ORDER BY position ASC, rowid ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                let kind: String = row.get(3)?;
                Ok(BoardColumn {
                    id: row.get(0)?,
                    board_id: row.get(1)?,
                    name: row.get(2)?,
                    kind: ColumnKind::parse(&kind),
                    position: row.get(4)?,
                })
            })?;
            for row in rows {
                let col = row?;
                cols_by_board
                    .entry(col.board_id.clone())
                    .or_default()
                    .push(col);
            }
        }

        let mut sessions_by_card: HashMap<String, Vec<CardSession>> = HashMap::new();
        {
            let mut stmt = conn.prepare(
                "SELECT card_id, harness, session_id, is_primary, linked_ms
                 FROM board_card_sessions
                 ORDER BY is_primary DESC, linked_ms ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                let harness: String = row.get(1)?;
                Ok((
                    row.get::<_, String>(0)?,
                    harness,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)? != 0,
                    row.get::<_, i64>(4)?,
                ))
            })?;
            for row in rows {
                let (card_id, harness_str, session_id, is_primary, linked_ms) = row?;
                if let Some(harness) = parse_harness(&harness_str) {
                    sessions_by_card
                        .entry(card_id)
                        .or_default()
                        .push(CardSession {
                            harness,
                            session_id,
                            is_primary,
                            linked_ms,
                        });
                }
            }
        }

        let mut images_by_card: HashMap<String, Vec<CardImage>> = HashMap::new();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version >= IMAGES_SCHEMA_VERSION {
            let mut stmt = conn.prepare(
                "SELECT card_id, id, name, file, added_ms
                 FROM board_card_images
                 ORDER BY added_ms ASC, rowid ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                let card_id: String = row.get(0)?;
                let file: String = row.get(3)?;
                let image = CardImage {
                    id: row.get(1)?,
                    name: row.get(2)?,
                    path: self.images_dir(&card_id).join(file),
                    added_ms: row.get(4)?,
                };
                Ok((card_id, image))
            })?;
            for row in rows {
                let (card_id, image) = row?;
                images_by_card.entry(card_id).or_default().push(image);
            }
        }

        let mut projects_by_board: HashMap<String, JiraProject> = HashMap::new();
        let mut issues_by_card: HashMap<String, JiraIssue> = HashMap::new();
        if version >= JIRA_SCHEMA_VERSION {
            let mut stmt = conn.prepare(
                "SELECT board_id, site, email, project_key, project_name FROM board_jira_projects",
            )?;
            let rows = stmt.query_map([], |row| {
                let project = JiraProject {
                    site: row.get(1)?,
                    email: row.get(2)?,
                    key: row.get(3)?,
                    name: row.get(4)?,
                };
                Ok((row.get::<_, String>(0)?, project))
            })?;
            projects_by_board.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);

            let mut stmt = conn.prepare("SELECT card_id, issue_key, url FROM board_card_issues")?;
            let rows = stmt.query_map([], |row| {
                let issue = JiraIssue {
                    key: row.get(1)?,
                    url: row.get(2)?,
                };
                Ok((row.get::<_, String>(0)?, issue))
            })?;
            issues_by_card.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
        }

        let mut cards_by_board: HashMap<String, Vec<BoardCard>> = HashMap::new();
        {
            let mut stmt = conn.prepare(
                "SELECT id, board_id, column_id, title, notes, folder_override,
                        worktree_id, worktree_path, worktree_branch, position,
                        created_ms, updated_ms
                 FROM board_cards
                 ORDER BY position ASC, created_ms ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(BoardCard {
                    id: row.get(0)?,
                    board_id: row.get(1)?,
                    column_id: row.get(2)?,
                    title: row.get(3)?,
                    notes: row.get(4)?,
                    folder_override: row.get(5)?,
                    worktree_id: row.get(6)?,
                    worktree_path: row.get(7)?,
                    worktree_branch: row.get(8)?,
                    position: row.get(9)?,
                    created_ms: row.get(10)?,
                    updated_ms: row.get(11)?,
                    sessions: Vec::new(),
                    images: Vec::new(),
                    issue: None,
                })
            })?;
            for row in rows {
                let mut card = row?;
                if let Some(sessions) = sessions_by_card.remove(&card.id) {
                    card.sessions = sessions;
                }
                card.images = images_by_card.remove(&card.id).unwrap_or_default();
                card.issue = issues_by_card.remove(&card.id);
                cards_by_board
                    .entry(card.board_id.clone())
                    .or_default()
                    .push(card);
            }
        }

        for board in &mut boards {
            if let Some(folders) = folders_by_board.remove(&board.id) {
                board.folders = folders;
            }
            if let Some(columns) = cols_by_board.remove(&board.id) {
                board.columns = columns;
            }
            if let Some(cards) = cards_by_board.remove(&board.id) {
                board.cards = cards;
            }
            board.jira = projects_by_board.remove(&board.id);
        }

        Ok(boards)
    }

    pub fn create_board(&self, config: BoardConfig, now_ms: i64) -> Result<Board> {
        let name = validate_name(&config.name, "Board name")?;
        let (folders, default_folder) = normalize_folders(config.folders, config.default_folder);
        let default_computer = clean_opt(config.default_computer.as_deref());
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let next_pos: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM boards",
            [],
            |r| r.get(0),
        )?;
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO boards (
                id, name, default_folder, default_computer, default_worktree, default_harness,
                default_model, default_effort, position, created_ms, updated_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                &id,
                &name,
                &default_folder,
                &default_computer,
                i64::from(config.default_worktree),
                config.default_harness.map(Harness::badge),
                clean_opt(config.default_model.as_deref()),
                clean_opt(config.default_effort.as_deref()),
                next_pos,
                now_ms,
                now_ms,
            ],
        )?;
        for (pos, path) in folders.iter().enumerate() {
            tx.execute(
                "INSERT INTO board_folders (board_id, path, position) VALUES (?1, ?2, ?3)",
                params![&id, path, pos as i64],
            )?;
        }
        link_jira_project(&tx, &id, config.jira.as_ref())?;
        let defaults = [
            ("Backlog", ColumnKind::Backlog),
            ("In Progress", ColumnKind::InProgress),
            ("Review", ColumnKind::Review),
            ("Done", ColumnKind::Done),
        ];
        let mut columns = Vec::with_capacity(defaults.len());
        for (pos, (col_name, kind)) in defaults.into_iter().enumerate() {
            let col_id = Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO board_columns (id, board_id, name, kind, position)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![&col_id, &id, col_name, kind.as_str(), pos as i64],
            )?;
            columns.push(BoardColumn {
                id: col_id,
                board_id: id.clone(),
                name: col_name.to_owned(),
                kind,
                position: pos as i64,
            });
        }
        tx.commit()?;
        Ok(Board {
            id,
            name,
            folders,
            default_folder,
            default_computer,
            default_worktree: config.default_worktree,
            default_harness: config.default_harness,
            default_model: clean_opt(config.default_model.as_deref()),
            default_effort: clean_opt(config.default_effort.as_deref()),
            jira: config.jira,
            position: next_pos,
            created_ms: now_ms,
            updated_ms: now_ms,
            columns,
            cards: Vec::new(),
        })
    }

    pub fn update_board(&self, board_id: &str, config: BoardConfig, now_ms: i64) -> Result<()> {
        let name = validate_name(&config.name, "Board name")?;
        let (folders, default_folder) = normalize_folders(config.folders, config.default_folder);
        let default_computer = clean_opt(config.default_computer.as_deref());
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE boards
             SET name = ?1, default_folder = ?2, default_computer = ?3, default_worktree = ?4,
                 default_harness = ?5, default_model = ?6, default_effort = ?7,
                 updated_ms = ?8
             WHERE id = ?9",
            params![
                &name,
                &default_folder,
                &default_computer,
                i64::from(config.default_worktree),
                config.default_harness.map(Harness::badge),
                clean_opt(config.default_model.as_deref()),
                clean_opt(config.default_effort.as_deref()),
                now_ms,
                board_id,
            ],
        )?;
        tx.execute("DELETE FROM board_folders WHERE board_id = ?1", [board_id])?;
        for (pos, path) in folders.iter().enumerate() {
            tx.execute(
                "INSERT INTO board_folders (board_id, path, position) VALUES (?1, ?2, ?3)",
                params![board_id, path, pos as i64],
            )?;
        }
        link_jira_project(&tx, board_id, config.jira.as_ref())?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_board(&self, board_id: &str) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let cards: Vec<String> = tx
            .prepare("SELECT id FROM board_cards WHERE board_id = ?1")?
            .query_map([board_id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        tx.execute("DELETE FROM boards WHERE id = ?1", [board_id])?;
        tx.commit()?;
        for card_id in cards {
            self.delete_images_dir(&card_id)?;
        }
        Ok(())
    }

    pub fn add_column(&self, board_id: &str, name: &str, kind: ColumnKind) -> Result<BoardColumn> {
        let name = validate_name(name, "Column name")?;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let pos: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM board_columns WHERE board_id = ?1",
            [board_id],
            |r| r.get(0),
        )?;
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO board_columns (id, board_id, name, kind, position)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![&id, board_id, &name, kind.as_str(), pos],
        )?;
        tx.commit()?;
        Ok(BoardColumn {
            id,
            board_id: board_id.to_owned(),
            name,
            kind,
            position: pos,
        })
    }

    pub fn rename_column(&self, column_id: &str, name: &str) -> Result<()> {
        let name = validate_name(name, "Column name")?;
        let conn = self.connect()?;
        conn.execute(
            "UPDATE board_columns SET name = ?1 WHERE id = ?2",
            params![&name, column_id],
        )?;
        Ok(())
    }

    pub fn move_column(&self, board_id: &str, column_id: &str, target_index: usize) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let mut ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM board_columns WHERE board_id = ?1 ORDER BY position ASC, rowid ASC",
            )?;
            let rows = stmt.query_map([board_id], |r| r.get(0))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            out
        };
        let Some(from) = ids.iter().position(|id| id == column_id) else {
            return Ok(());
        };
        let item = ids.remove(from);
        let to = target_index.min(ids.len());
        ids.insert(to, item);
        for (pos, id) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE board_columns SET position = ?1 WHERE id = ?2",
                params![pos as i64, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_column(&self, board_id: &str, column_id: &str, now_ms: i64) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM board_columns WHERE board_id = ?1 ORDER BY position ASC, rowid ASC",
            )?;
            let rows = stmt.query_map([board_id], |r| r.get(0))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            out
        };
        if ids.len() <= 1 {
            return Err(HistoryError::Unsupported(
                "A board must keep at least one column.".into(),
            ));
        }
        let Some(index) = ids.iter().position(|id| id == column_id) else {
            return Ok(());
        };
        let fallback = if index > 0 { &ids[index - 1] } else { &ids[1] };
        let base_pos: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM board_cards WHERE column_id = ?1",
            [fallback],
            |r| r.get(0),
        )?;
        let moving: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM board_cards WHERE column_id = ?1 ORDER BY position ASC, created_ms ASC",
            )?;
            let rows = stmt.query_map([column_id], |r| r.get(0))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            out
        };
        for (offset, card_id) in moving.iter().enumerate() {
            tx.execute(
                "UPDATE board_cards SET column_id = ?1, position = ?2, updated_ms = ?3 WHERE id = ?4",
                params![fallback, base_pos + offset as i64, now_ms, card_id],
            )?;
        }
        tx.execute("DELETE FROM board_columns WHERE id = ?1", [column_id])?;
        let remaining: Vec<String> = ids.into_iter().filter(|id| id != column_id).collect();
        for (pos, id) in remaining.iter().enumerate() {
            tx.execute(
                "UPDATE board_columns SET position = ?1 WHERE id = ?2",
                params![pos as i64, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_card(
        &self,
        board_id: &str,
        column_id: &str,
        title: &str,
        notes: &str,
        folder_override: Option<&str>,
        prepend: bool,
        now_ms: i64,
    ) -> Result<BoardCard> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let card = insert_card(
            &tx,
            board_id,
            column_id,
            title,
            notes,
            folder_override,
            prepend,
            now_ms,
        )?;
        tx.commit()?;
        Ok(card)
    }

    /// Adds a Card for a Jira issue at the top of a column. `None` when the
    /// Board already has one.
    pub fn import_issue(
        &self,
        board_id: &str,
        column_id: &str,
        title: &str,
        notes: &str,
        issue: JiraIssue,
        now_ms: i64,
    ) -> Result<Option<BoardCard>> {
        let mut conn = self.connect()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let imported: bool = tx.query_row(
            "SELECT EXISTS (
                SELECT 1 FROM board_card_issues AS issues
                JOIN board_cards AS cards ON cards.id = issues.card_id
                WHERE cards.board_id = ?1 AND issues.url = ?2
             )",
            [board_id, &issue.url],
            |r| r.get(0),
        )?;
        if imported {
            return Ok(None);
        }
        let mut card = insert_card(&tx, board_id, column_id, title, notes, None, true, now_ms)?;
        tx.execute(
            "INSERT INTO board_card_issues (card_id, issue_key, url) VALUES (?1, ?2, ?3)",
            params![&card.id, &issue.key, &issue.url],
        )?;
        tx.commit()?;
        card.issue = Some(issue);
        Ok(Some(card))
    }

    pub fn edit_card(&self, card_id: &str, edit: CardEdit, now_ms: i64) -> Result<()> {
        let title = edit
            .title
            .map(|title| validate_name(&title, "Card title"))
            .transpose()?;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        touch_card(&tx, card_id, now_ms)?;
        if let Some(title) = title {
            tx.execute(
                "UPDATE board_cards SET title = ?1 WHERE id = ?2",
                params![title, card_id],
            )?;
        }
        match edit.notes {
            Some(NotesEdit::Replace(notes)) => tx.execute(
                "UPDATE board_cards SET notes = ?1 WHERE id = ?2",
                params![notes, card_id],
            )?,
            Some(NotesEdit::Append(notes)) => tx.execute(
                "UPDATE board_cards
                 SET notes = CASE WHEN TRIM(notes) = '' THEN ?1
                                  ELSE notes || char(10) || char(10) || ?1 END
                 WHERE id = ?2",
                params![notes, card_id],
            )?,
            None => 0,
        };
        tx.commit()?;
        Ok(())
    }

    pub fn set_card_worktree(
        &self,
        card_id: &str,
        worktree_id: Option<&str>,
        worktree_path: Option<&str>,
        worktree_branch: Option<&str>,
        now_ms: i64,
    ) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "UPDATE board_cards
             SET worktree_id = ?1, worktree_path = ?2, worktree_branch = ?3, updated_ms = ?4
             WHERE id = ?5",
            params![
                clean_opt(worktree_id),
                clean_opt(worktree_path),
                clean_opt(worktree_branch),
                now_ms,
                card_id,
            ],
        )?;
        Ok(())
    }

    pub fn move_card(
        &self,
        card_id: &str,
        target_column_id: &str,
        target_index: usize,
        now_ms: i64,
    ) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let current_col: Option<String> = tx
            .query_row(
                "SELECT column_id FROM board_cards WHERE id = ?1",
                [card_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(source_col) = current_col else {
            return Ok(());
        };
        let target_board_id: Option<String> = tx
            .query_row(
                "SELECT board_id FROM board_columns WHERE id = ?1",
                [target_column_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(target_board_id) = target_board_id else {
            return Err(HistoryError::Unsupported(
                "Target column no longer exists.".into(),
            ));
        };

        if source_col == target_column_id {
            let mut ids = column_card_ids(&tx, target_column_id)?;
            if let Some(from) = ids.iter().position(|id| id == card_id) {
                let item = ids.remove(from);
                let to = target_index.min(ids.len());
                ids.insert(to, item);
                reindex_column_cards(&tx, &ids)?;
                tx.execute(
                    "UPDATE board_cards SET updated_ms = ?1 WHERE id = ?2",
                    params![now_ms, card_id],
                )?;
            }
        } else {
            let mut src_ids = column_card_ids(&tx, &source_col)?;
            src_ids.retain(|id| id != card_id);
            reindex_column_cards(&tx, &src_ids)?;

            let mut dst_ids = column_card_ids(&tx, target_column_id)?;
            dst_ids.retain(|id| id != card_id);
            let to = target_index.min(dst_ids.len());
            dst_ids.insert(to, card_id.to_owned());
            tx.execute(
                "UPDATE board_cards SET board_id = ?1, column_id = ?2, updated_ms = ?3 WHERE id = ?4",
                params![&target_board_id, target_column_id, now_ms, card_id],
            )?;
            reindex_column_cards(&tx, &dst_ids)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_card(&self, card_id: &str) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let column_id: Option<String> = tx
            .query_row(
                "SELECT column_id FROM board_cards WHERE id = ?1",
                [card_id],
                |r| r.get(0),
            )
            .optional()?;
        tx.execute("DELETE FROM board_cards WHERE id = ?1", [card_id])?;
        if let Some(column_id) = column_id {
            let ids = column_card_ids(&tx, &column_id)?;
            reindex_column_cards(&tx, &ids)?;
        }
        tx.commit()?;
        self.delete_images_dir(card_id)
    }

    fn delete_images_dir(&self, card_id: &str) -> Result<()> {
        if Uuid::parse_str(card_id).is_err() {
            return Ok(());
        }
        match fs::remove_dir_all(self.images_dir(card_id)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// Copies an image file onto a Card, under its own file name.
    pub fn add_card_image_file(
        &self,
        card_id: &str,
        source: &Path,
        now_ms: i64,
    ) -> Result<CardImage> {
        let name = source
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| HistoryError::InvalidPath(source.to_owned()))?;
        let metadata = fs::metadata(source)?;
        if !metadata.is_file() {
            return Err(HistoryError::InvalidPath(source.to_owned()));
        }
        if metadata.len() > MAX_CARD_IMAGE_BYTES {
            return Err(image_too_large(name));
        }
        self.add_card_image(card_id, name, &fs::read(source)?, now_ms)
    }

    pub fn add_card_image(
        &self,
        card_id: &str,
        name: &str,
        bytes: &[u8],
        now_ms: i64,
    ) -> Result<CardImage> {
        let extension = image_extension(bytes).ok_or_else(|| {
            HistoryError::Unsupported(format!("{name} is not a PNG, JPEG, GIF or WebP image."))
        })?;
        if bytes.len() as u64 > MAX_CARD_IMAGE_BYTES {
            return Err(image_too_large(name));
        }
        let name = validate_name(name, "Image name")?;
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        touch_card(&tx, card_id, now_ms)?;
        let id = Uuid::new_v4().to_string();
        let file = format!("{id}.{extension}");
        let dir = self.images_dir(card_id);
        create_private_dir(&dir)?;
        let path = dir.join(&file);
        fs::write(&path, bytes)?;
        let saved = tx
            .execute(
                "INSERT INTO board_card_images (id, card_id, name, file, added_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![&id, card_id, &name, &file, now_ms],
            )
            .and_then(|_| tx.commit());
        if let Err(error) = saved {
            let _ = fs::remove_file(&path);
            return Err(error.into());
        }
        Ok(CardImage {
            id,
            name,
            path,
            added_ms: now_ms,
        })
    }

    pub fn remove_card_image(&self, card_id: &str, image_id: &str, now_ms: i64) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let file: Option<String> = tx
            .query_row(
                "SELECT file FROM board_card_images WHERE id = ?1 AND card_id = ?2",
                [image_id, card_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(file) = file else {
            return Err(HistoryError::Unsupported(format!(
                "No image {image_id} on this card."
            )));
        };
        tx.execute("DELETE FROM board_card_images WHERE id = ?1", [image_id])?;
        touch_card(&tx, card_id, now_ms)?;
        tx.commit()?;
        match fs::remove_file(self.images_dir(card_id).join(file)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    pub fn attach_session(
        &self,
        card_id: &str,
        harness: Harness,
        session_id: &str,
        make_primary: bool,
        now_ms: i64,
    ) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let existing_count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM board_card_sessions WHERE card_id = ?1",
            [card_id],
            |r| r.get(0),
        )?;
        let primary = make_primary || existing_count == 0;
        if primary {
            tx.execute(
                "UPDATE board_card_sessions SET is_primary = 0 WHERE card_id = ?1",
                [card_id],
            )?;
        }
        tx.execute(
            "INSERT INTO board_card_sessions (card_id, harness, session_id, is_primary, linked_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(card_id, harness, session_id)
             DO UPDATE SET is_primary = CASE WHEN excluded.is_primary = 1 THEN 1 ELSE board_card_sessions.is_primary END",
            params![
                card_id,
                harness.badge(),
                session_id,
                i64::from(primary),
                now_ms
            ],
        )?;
        tx.execute(
            "UPDATE board_cards SET updated_ms = ?1 WHERE id = ?2",
            params![now_ms, card_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_primary_session(
        &self,
        card_id: &str,
        harness: Harness,
        session_id: &str,
        now_ms: i64,
    ) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE board_card_sessions SET is_primary = 0 WHERE card_id = ?1",
            [card_id],
        )?;
        tx.execute(
            "UPDATE board_card_sessions
             SET is_primary = 1
             WHERE card_id = ?1 AND harness = ?2 AND session_id = ?3",
            params![card_id, harness.badge(), session_id],
        )?;
        tx.execute(
            "UPDATE board_cards SET updated_ms = ?1 WHERE id = ?2",
            params![now_ms, card_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn detach_session(
        &self,
        card_id: &str,
        harness: Harness,
        session_id: &str,
        now_ms: i64,
    ) -> Result<()> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM board_card_sessions
             WHERE card_id = ?1 AND harness = ?2 AND session_id = ?3",
            params![card_id, harness.badge(), session_id],
        )?;
        let has_primary: i64 = tx.query_row(
            "SELECT COUNT(*) FROM board_card_sessions WHERE card_id = ?1 AND is_primary = 1",
            [card_id],
            |r| r.get(0),
        )?;
        if has_primary == 0 {
            let next: Option<(String, String)> = tx
                .query_row(
                    "SELECT harness, session_id FROM board_card_sessions
                     WHERE card_id = ?1 ORDER BY linked_ms ASC LIMIT 1",
                    [card_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((h, sid)) = next {
                tx.execute(
                    "UPDATE board_card_sessions SET is_primary = 1
                     WHERE card_id = ?1 AND harness = ?2 AND session_id = ?3",
                    params![card_id, h, sid],
                )?;
            }
        }
        tx.execute(
            "UPDATE board_cards SET updated_ms = ?1 WHERE id = ?2",
            params![now_ms, card_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Updates linked session references when a local draft acquires its native ID.
    pub fn rebind_session(&self, harness: Harness, old_id: &str, new_id: &str) -> Result<bool> {
        let mut conn = self.connect()?;
        let tx = conn.transaction()?;
        let rows: Vec<(String, i64, i64)> = {
            let mut stmt = tx.prepare(
                "SELECT card_id, is_primary, linked_ms
                 FROM board_card_sessions
                 WHERE harness = ?1 AND session_id = ?2",
            )?;
            let mapped = stmt.query_map(params![harness.badge(), old_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
            let mut out = Vec::new();
            for row in mapped {
                out.push(row?);
            }
            out
        };
        if rows.is_empty() {
            return Ok(false);
        }
        for (card_id, is_primary, linked_ms) in rows {
            tx.execute(
                "DELETE FROM board_card_sessions
                 WHERE card_id = ?1 AND harness = ?2 AND session_id = ?3",
                params![&card_id, harness.badge(), old_id],
            )?;
            tx.execute(
                "INSERT INTO board_card_sessions (card_id, harness, session_id, is_primary, linked_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(card_id, harness, session_id)
                 DO UPDATE SET is_primary = MAX(board_card_sessions.is_primary, excluded.is_primary)",
                params![&card_id, harness.badge(), new_id, is_primary, linked_ms],
            )?;
        }
        tx.commit()?;
        Ok(true)
    }
}

/// Notices commits by other connections, e.g. an agent's `ah card`. Keeping its
/// connection open also stops plain reads from touching the files on disk.
pub struct BoardChanges {
    conn: Connection,
    version: i64,
}

impl BoardChanges {
    pub fn any(&mut self) -> Result<bool> {
        let version = data_version(&self.conn)?;
        Ok(std::mem::replace(&mut self.version, version) != version)
    }
}

fn data_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA data_version", [], |row| row.get(0))?)
}

/// The Boards of one desktop Profile.
#[derive(Debug, Clone)]
pub struct ProfileBoards {
    /// Empty for the default Profile.
    pub profile: String,
    pub store: BoardStore,
}

/// Every Profile's Boards that exist, the active Profile first. `settings` and
/// `data_dir` are the shared ones, not a Profile's own.
pub fn profile_boards(settings: &Settings, data_dir: &Path) -> Vec<ProfileBoards> {
    let accounts = settings.section("accounts");
    let text = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let chosen = accounts
        .get("chosen")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let mut profiles = vec![(String::new(), String::new(), data_dir.to_owned())];
    for saved in accounts
        .get("saved")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let id = text(saved, "id");
        if Uuid::parse_str(&id).is_ok() {
            let dir = data_dir.join("profiles").join(&id);
            profiles.push((id, text(saved, "name"), dir));
        }
    }
    profiles.sort_by_key(|(id, _, _)| id != chosen);
    profiles
        .into_iter()
        .map(|(_, profile, dir)| ProfileBoards {
            profile,
            store: BoardStore::at(dir.join(BOARDS_FILE)),
        })
        .filter(|boards| boards.store.path().is_file())
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn insert_card(
    tx: &rusqlite::Transaction<'_>,
    board_id: &str,
    column_id: &str,
    title: &str,
    notes: &str,
    folder_override: Option<&str>,
    prepend: bool,
    now_ms: i64,
) -> Result<BoardCard> {
    let title = validate_name(title, "Card title")?;
    let folder_override = clean_opt(folder_override);
    let position = if prepend {
        tx.execute(
            "UPDATE board_cards SET position = position + 1 WHERE column_id = ?1",
            [column_id],
        )?;
        0
    } else {
        tx.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM board_cards WHERE column_id = ?1",
            [column_id],
            |r| r.get(0),
        )?
    };
    let id = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO board_cards (
            id, board_id, column_id, title, notes, folder_override,
            position, created_ms, updated_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            &id,
            board_id,
            column_id,
            &title,
            notes,
            &folder_override,
            position,
            now_ms,
            now_ms,
        ],
    )?;
    Ok(BoardCard {
        id,
        board_id: board_id.to_owned(),
        column_id: column_id.to_owned(),
        title,
        notes: notes.to_owned(),
        folder_override,
        worktree_id: None,
        worktree_path: None,
        worktree_branch: None,
        position,
        created_ms: now_ms,
        updated_ms: now_ms,
        sessions: Vec::new(),
        images: Vec::new(),
        issue: None,
    })
}

fn link_jira_project(
    tx: &rusqlite::Transaction<'_>,
    board_id: &str,
    project: Option<&JiraProject>,
) -> Result<()> {
    tx.execute(
        "DELETE FROM board_jira_projects WHERE board_id = ?1",
        [board_id],
    )?;
    if let Some(project) = project {
        tx.execute(
            "INSERT INTO board_jira_projects (board_id, site, email, project_key, project_name)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                board_id,
                &project.site,
                &project.email,
                &project.key,
                &project.name
            ],
        )?;
    }
    Ok(())
}

fn touch_card(tx: &rusqlite::Transaction<'_>, card_id: &str, now_ms: i64) -> Result<()> {
    let found = tx.execute(
        "UPDATE board_cards SET updated_ms = ?1 WHERE id = ?2",
        params![now_ms, card_id],
    )?;
    if found == 0 {
        return Err(HistoryError::Unsupported(
            "This card no longer exists.".into(),
        ));
    }
    Ok(())
}

fn image_too_large(name: &str) -> HistoryError {
    HistoryError::Unsupported(format!(
        "{name} is larger than {} MB.",
        MAX_CARD_IMAGE_BYTES / (1024 * 1024)
    ))
}

fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("png"),
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        [b'G', b'I', b'F', b'8', ..] => Some("gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("webp"),
        _ => None,
    }
}

fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    Ok(builder.create(dir)?)
}

fn column_card_ids(tx: &rusqlite::Transaction<'_>, column_id: &str) -> Result<Vec<String>> {
    let mut stmt = tx.prepare(
        "SELECT id FROM board_cards WHERE column_id = ?1 ORDER BY position ASC, created_ms ASC",
    )?;
    let rows = stmt.query_map([column_id], |r| r.get(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn reindex_column_cards(tx: &rusqlite::Transaction<'_>, ids: &[String]) -> Result<()> {
    for (pos, id) in ids.iter().enumerate() {
        tx.execute(
            "UPDATE board_cards SET position = ?1 WHERE id = ?2",
            params![pos as i64, id],
        )?;
    }
    Ok(())
}

fn validate_name(value: &str, field: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(HistoryError::Unsupported(format!(
            "{field} cannot be empty."
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(HistoryError::Unsupported(format!(
            "{field} cannot contain control characters."
        )));
    }
    Ok(trimmed.to_owned())
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn clean_opt(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn normalize_folders(
    folders: Vec<String>,
    default_folder: Option<String>,
) -> (Vec<String>, Option<String>) {
    let mut out = Vec::new();
    for folder in folders {
        let trimmed = folder.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    let default = clean_opt(default_folder.as_deref());
    if let Some(ref def) = default {
        if !out.iter().any(|existing| existing == def) {
            out.insert(0, def.clone());
        }
    }
    (out, default)
}

fn parse_harness(badge: &str) -> Option<Harness> {
    Harness::all()
        .iter()
        .copied()
        .find(|h| h.badge().eq_ignore_ascii_case(badge))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store() -> (tempfile::TempDir, BoardStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = BoardStore::at(dir.path().join(BOARDS_FILE));
        (dir, store)
    }

    #[test]
    fn board_crud_columns_cards_and_sessions_round_trip() {
        let (_dir, store) = temp_store();
        let board = store
            .create_board(
                BoardConfig {
                    name: "Interlinked".into(),
                    folders: vec!["/tmp/interlinked".into(), "/tmp/extra".into()],
                    default_folder: Some("/tmp/interlinked".into()),
                    default_computer: None,
                    default_worktree: true,
                    default_harness: Some(Harness::Codex),
                    default_model: Some("gpt-5".into()),
                    default_effort: Some("high".into()),
                    jira: None,
                },
                1000,
            )
            .unwrap();
        assert_eq!(board.columns.len(), 4);
        assert_eq!(board.columns[0].kind, ColumnKind::Backlog);

        let custom = store
            .add_column(&board.id, "Blocked", ColumnKind::Custom)
            .unwrap();
        store.rename_column(&custom.id, "Waiting").unwrap();
        store.move_column(&board.id, &custom.id, 1).unwrap();

        let backlog = &board.columns[0].id;
        let in_progress = &board.columns[1].id;
        let c1 = store
            .create_card(&board.id, backlog, "Idea one", "Details", None, true, 1001)
            .unwrap();
        let c2 = store
            .create_card(&board.id, backlog, "Idea two", "", None, true, 1002)
            .unwrap();

        let loaded = store.load_all().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].columns[1].name, "Waiting");
        let backlog_cards = loaded[0].cards_in_column(backlog);
        assert_eq!(backlog_cards[0].id, c2.id);
        assert_eq!(backlog_cards[1].id, c1.id);

        store.move_card(&c1.id, in_progress, 0, 1003).unwrap();
        store
            .set_card_worktree(
                &c1.id,
                Some("wt-1"),
                Some("/tmp/wt-1"),
                Some("board/idea-one"),
                1004,
            )
            .unwrap();
        store
            .attach_session(&c1.id, Harness::Codex, "draft-1", true, 1005)
            .unwrap();
        store
            .attach_session(&c1.id, Harness::Claude, "claude-2", false, 1006)
            .unwrap();
        assert!(store
            .rebind_session(Harness::Codex, "draft-1", "native-1")
            .unwrap());

        let loaded = store.load_all().unwrap();
        let moved = loaded[0].cards.iter().find(|c| c.id == c1.id).unwrap();
        assert_eq!(moved.column_id, *in_progress);
        assert_eq!(moved.worktree_branch.as_deref(), Some("board/idea-one"));
        assert_eq!(moved.sessions.len(), 2);
        assert_eq!(moved.primary_session().unwrap().session_id, "native-1");

        store
            .detach_session(&c1.id, Harness::Codex, "native-1", 1007)
            .unwrap();
        let loaded = store.load_all().unwrap();
        let moved = loaded[0].cards.iter().find(|c| c.id == c1.id).unwrap();
        assert_eq!(moved.primary_session().unwrap().session_id, "claude-2");

        // Deleting a column relocates its cards to an adjacent column.
        store.delete_column(&board.id, in_progress, 1008).unwrap();
        let loaded = store.load_all().unwrap();
        assert_eq!(loaded[0].columns.len(), 4);
        assert!(loaded[0].cards.iter().any(|c| c.id == c1.id));
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    fn board_with_card(store: &BoardStore) -> (Board, BoardCard) {
        let board = store
            .create_board(
                BoardConfig {
                    name: "Board".into(),
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        let card = store
            .create_card(&board.id, &board.columns[0].id, "Card", "", None, true, 1)
            .unwrap();
        (board, card)
    }

    fn only_card(store: &BoardStore) -> BoardCard {
        store.load_all().unwrap().remove(0).cards.remove(0)
    }

    #[test]
    fn card_images_are_copied_in_and_leave_with_the_card() {
        let (dir, store) = temp_store();
        let (_, card) = board_with_card(&store);
        let source = dir.path().join("Screenshot 1.jpeg");
        fs::write(&source, PNG).unwrap();

        let attached = store.add_card_image_file(&card.id, &source, 2).unwrap();
        let pasted = store.add_card_image(&card.id, "Pasted", PNG, 3).unwrap();
        fs::remove_file(&source).unwrap();
        assert_eq!(attached.name, "Screenshot 1.jpeg");
        assert_eq!(attached.path.extension().unwrap(), "png");
        assert_eq!(fs::read(&attached.path).unwrap(), PNG);
        assert_eq!(only_card(&store).images, [attached.clone(), pasted.clone()]);

        store.remove_card_image(&card.id, &attached.id, 4).unwrap();
        assert!(!attached.path.exists());
        assert!(store.remove_card_image(&card.id, &attached.id, 4).is_err());
        assert_eq!(only_card(&store).images, std::slice::from_ref(&pasted));

        store.delete_card(&card.id).unwrap();
        assert!(!pasted.path.parent().unwrap().exists());
    }

    #[test]
    fn only_images_are_accepted_and_only_on_existing_cards() {
        let (_dir, store) = temp_store();
        let (board, card) = board_with_card(&store);
        assert!(store
            .add_card_image(&card.id, "notes.png", b"plain text", 2)
            .is_err());
        let missing = Uuid::new_v4().to_string();
        assert!(store.add_card_image(&missing, "a.png", PNG, 2).is_err());
        assert!(!store.images_dir(&missing).exists());

        let image = store.add_card_image(&card.id, "a.png", PNG, 2).unwrap();
        store.delete_board(&board.id).unwrap();
        assert!(!image.path.exists());
    }

    #[test]
    fn edits_leave_the_other_fields_alone() {
        let (_dir, store) = temp_store();
        let (_, card) = board_with_card(&store);
        let notes = |edit| CardEdit {
            notes: Some(edit),
            ..Default::default()
        };
        store
            .edit_card(&card.id, notes(NotesEdit::Append("First".into())), 2)
            .unwrap();
        store
            .edit_card(&card.id, notes(NotesEdit::Append("Second".into())), 3)
            .unwrap();
        let title = CardEdit {
            title: Some("Renamed".into()),
            ..Default::default()
        };
        store.edit_card(&card.id, title, 4).unwrap();
        let card = only_card(&store);
        assert_eq!(
            (card.title.as_str(), card.notes.as_str()),
            ("Renamed", "First\n\nSecond")
        );
        assert!(store.edit_card("gone", CardEdit::default(), 5).is_err());
    }

    #[test]
    fn changes_hear_other_connections_but_not_reads() {
        let (_dir, store) = temp_store();
        let (_, card) = board_with_card(&store);
        let mut changes = store.changes().unwrap();
        store.load_all().unwrap();
        assert!(!changes.any().unwrap());
        store.add_card_image(&card.id, "a.png", PNG, 2).unwrap();
        assert!(changes.any().unwrap());
        assert!(!changes.any().unwrap());
    }

    fn issue(key: &str) -> JiraIssue {
        JiraIssue {
            key: key.into(),
            url: format!("https://team.atlassian.net/browse/{key}"),
        }
    }

    #[test]
    fn a_board_keeps_its_jira_project_until_unlinked() {
        let (_dir, store) = temp_store();
        let (board, _) = board_with_card(&store);
        let project = JiraProject {
            site: "team.atlassian.net".into(),
            email: "sam@example.org".into(),
            key: "API".into(),
            name: "Payments API".into(),
        };
        let config = |jira| BoardConfig {
            name: "Board".into(),
            jira,
            ..Default::default()
        };
        let linked = || store.load_all().unwrap().remove(0).jira;
        assert_eq!(linked(), None);
        store
            .update_board(&board.id, config(Some(project.clone())), 2)
            .unwrap();
        assert_eq!(linked(), Some(project.clone()));
        store.update_board(&board.id, config(None), 3).unwrap();
        assert_eq!(linked(), None);

        store.delete_board(&board.id).unwrap();
        store
            .create_board(config(Some(project.clone())), 4)
            .unwrap();
        assert_eq!(linked(), Some(project));
    }

    #[test]
    fn an_issue_is_imported_once_per_board_until_its_card_is_deleted() {
        let (_dir, store) = temp_store();
        let (board, existing) = board_with_card(&store);
        let (other, _) = board_with_card(&store);
        let import = |board: &Board| {
            store
                .import_issue(
                    &board.id,
                    &board.columns[0].id,
                    "API-1 Retry",
                    "Notes",
                    issue("API-1"),
                    2,
                )
                .unwrap()
        };
        let card = import(&board).unwrap();
        assert_eq!(import(&board), None);
        assert!(import(&other).is_some());

        let loaded = store.load_all().unwrap().remove(0);
        let order: Vec<_> = loaded
            .cards_in_column(&board.columns[0].id)
            .iter()
            .map(|card| card.id.clone())
            .collect();
        assert_eq!(order, [card.id.clone(), existing.id]);
        let found = loaded.card_for_issue(&issue("API-1").url).unwrap();
        assert_eq!(found, &card);

        store.delete_card(&card.id).unwrap();
        assert!(import(&board).is_some());
    }

    #[test]
    fn boards_from_before_jira_are_upgraded() {
        let (_dir, store) = temp_store();
        let (board, _) = board_with_card(&store);
        store
            .connect()
            .unwrap()
            .execute_batch(
                "DROP TABLE board_jira_projects; DROP TABLE board_card_issues;
                 PRAGMA user_version = 3;",
            )
            .unwrap();
        assert_eq!(only_card(&store).issue, None);
        store
            .import_issue(
                &board.id,
                &board.columns[0].id,
                "API-1 Retry",
                "",
                issue("API-1"),
                2,
            )
            .unwrap();
        assert_eq!(only_card(&store).issue, Some(issue("API-1")));
    }

    #[test]
    fn moving_a_card_to_another_board_preserves_its_links_and_images() {
        let (_dir, store) = temp_store();
        let first = store
            .create_board(
                BoardConfig {
                    name: "First".into(),
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        let second = store
            .create_board(
                BoardConfig {
                    name: "Second".into(),
                    ..Default::default()
                },
                2,
            )
            .unwrap();
        let card = store
            .create_card(
                &first.id,
                &first.columns[1].id,
                "Migrate me",
                "Keep these notes",
                None,
                true,
                3,
            )
            .unwrap();
        store
            .set_card_worktree(
                &card.id,
                Some("wt-1"),
                Some("/tmp/wt"),
                Some("board/migrate-me"),
                4,
            )
            .unwrap();
        store
            .attach_session(&card.id, Harness::Claude, "sess-1", true, 5)
            .unwrap();
        let image = store.add_card_image(&card.id, "shot.png", PNG, 6).unwrap();

        let target_col = second.matching_column(&first.columns[1]).unwrap();
        assert_eq!(target_col.kind, ColumnKind::InProgress);

        store.move_card(&card.id, &target_col.id, 0, 7).unwrap();

        let loaded = store.load_all().unwrap();
        let loaded_first = loaded.iter().find(|b| b.id == first.id).unwrap();
        let loaded_second = loaded.iter().find(|b| b.id == second.id).unwrap();
        assert!(loaded_first.cards.is_empty());
        assert_eq!(loaded_second.cards.len(), 1);
        let moved = &loaded_second.cards[0];
        assert_eq!(moved.id, card.id);
        assert_eq!(moved.board_id, second.id);
        assert_eq!(moved.column_id, target_col.id);
        assert_eq!(moved.notes, "Keep these notes");
        assert_eq!(moved.worktree_branch.as_deref(), Some("board/migrate-me"));
        assert_eq!(moved.sessions.len(), 1);
        assert_eq!(moved.images, [image]);

        assert!(store.move_card(&card.id, "missing-col", 0, 8).is_err());
    }

    #[test]
    fn boards_from_before_images_are_upgraded() {
        let (_dir, store) = temp_store();
        let (_, card) = board_with_card(&store);
        store
            .connect()
            .unwrap()
            .execute_batch("DROP TABLE board_card_images; PRAGMA user_version = 1;")
            .unwrap();
        assert!(only_card(&store).images.is_empty());
        store.add_card_image(&card.id, "a.png", PNG, 2).unwrap();
        assert_eq!(only_card(&store).images.len(), 1);
    }

    #[test]
    fn board_default_computer_round_trips_and_upgrades_older_databases() {
        let (_dir, store) = temp_store();
        let board = store
            .create_board(
                BoardConfig {
                    name: "Billing".into(),
                    folders: vec![
                        "/tmp/billing".into(),
                        "ssh://dev-linux/home/sam/code/billing".into(),
                    ],
                    default_folder: Some("ssh://dev-linux/home/sam/code/billing".into()),
                    default_computer: Some("dev-linux".into()),
                    default_worktree: true,
                    default_harness: Some(Harness::Codex),
                    default_model: None,
                    default_effort: None,
                    jira: None,
                },
                1000,
            )
            .unwrap();
        assert_eq!(board.default_computer.as_deref(), Some("dev-linux"));

        let loaded = store.load_all().unwrap();
        assert_eq!(loaded[0].default_computer.as_deref(), Some("dev-linux"));

        store
            .update_board(
                &board.id,
                BoardConfig {
                    name: "Billing".into(),
                    folders: vec!["/tmp/billing".into()],
                    default_folder: Some("/tmp/billing".into()),
                    default_computer: None,
                    default_worktree: false,
                    default_harness: None,
                    default_model: None,
                    default_effort: None,
                    jira: None,
                },
                2000,
            )
            .unwrap();
        assert_eq!(store.load_all().unwrap()[0].default_computer, None);
    }

    #[cfg(unix)]
    #[test]
    fn boards_stay_readable_when_their_folder_is_not_writable() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, store) = temp_store();
        board_with_card(&store);
        let mode = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap()
        };
        mode(store.path(), 0o400);
        mode(dir.path(), 0o500);
        let loaded = store.load_all();
        mode(dir.path(), 0o700);
        assert_eq!(loaded.unwrap()[0].cards.len(), 1);
    }

    #[test]
    fn the_active_profile_comes_first() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::at(dir.path().join("config.json"));
        let work = Uuid::new_v4().to_string();
        settings
            .update(|root| {
                root.insert(
                    "accounts".into(),
                    serde_json::json!({
                        "chosen": work,
                        "saved": [
                            {"id": work, "name": "Work"},
                            {"id": "../escape", "name": "Bad"},
                        ],
                    }),
                );
            })
            .unwrap();
        let names = || -> Vec<String> {
            profile_boards(&settings, dir.path())
                .into_iter()
                .map(|boards| boards.profile)
                .collect()
        };
        assert!(names().is_empty());
        for folder in [
            dir.path().to_owned(),
            dir.path().join("profiles").join(&work),
        ] {
            board_with_card(&BoardStore::at(folder.join(BOARDS_FILE)));
        }
        assert_eq!(names(), ["Work", ""]);
    }
}
