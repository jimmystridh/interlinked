//! User-defined Boards (Kanban workspaces) integrated with Sessions and managed
//! Git worktrees.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use agent_history_lib::{
    Activity, AgentHistory, Board, BoardCard, BoardConfig, BoardStore, CardEdit, CardImage,
    CardSession, ColumnKind, Harness, JiraProject, NotesEdit, SessionOperation, SessionScope,
    BOARDS_FILE, MAX_CARD_IMAGE_BYTES,
};
use interlinked_host::source::{self, trees, Request, Response};
use rune::{Key, KeyEvent, Mods, TextEdit, Tx};
use uuid::Uuid;

use crate::catalog::SessionKey;
use crate::ideas::{QuickCapture, Titles};
use crate::jira::board::{ImportDialog, ProjectPicker};
use crate::models::{Choice, ModelId};
use crate::state::App;
use crate::visual::{self, Bitmap, Picture};
use crate::workers::{Message, Outbox};

pub const COLUMN_WIDTH: f32 = 226.0;
pub const COLUMN_GAP: f32 = 10.0;
pub const DEFAULT_DRAWER_HEIGHT: f32 = 300.0;
pub const DEFAULT_SIDE_WIDTH: f32 = 400.0;
const MIN_DRAWER_HEIGHT: f32 = 200.0;
const MIN_SIDE_WIDTH: f32 = 320.0;
const MAX_DRAWER_SHARE: f32 = 0.6;
const MAX_SIDE_SHARE: f32 = 0.45;
const AUTOSAVE_DELAY_SECS: f64 = 0.8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InspectorLayout {
    #[default]
    Bottom,
    Side,
}

impl InspectorLayout {
    pub fn toggle(self) -> Self {
        match self {
            Self::Bottom => Self::Side,
            Self::Side => Self::Bottom,
        }
    }

    pub fn toggle_label(self) -> &'static str {
        match self {
            Self::Bottom => "Dock card at the side",
            Self::Side => "Dock card at the bottom",
        }
    }

    pub fn setting(self) -> &'static str {
        match self {
            Self::Bottom => "bottom",
            Self::Side => "side",
        }
    }

    pub fn from_setting(setting: &str) -> Self {
        match setting {
            "side" => Self::Side,
            _ => Self::Bottom,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardLiveState {
    NeedsInput(String),
    Running(String),
    Idle,
    None,
}

impl CardLiveState {
    pub fn rank(&self) -> u8 {
        match self {
            Self::NeedsInput(_) => 3,
            Self::Running(_) => 2,
            Self::Idle => 1,
            Self::None => 0,
        }
    }
}

pub struct CardInspector {
    pub card_id: String,
    pub title: TextEdit,
    pub notes: TextEdit,
    saved_title: String,
    saved_notes: String,
    pub start_open: bool,
    pub start_computer: Option<String>,
    pub start_folder: TextEdit,
    pub start_use_worktree: bool,
    pub start_reuse_worktree: bool,
    pub start_branch: TextEdit,
    pub start_harness: Harness,
    pub start_model: Option<Choice>,
    pub starting: Option<Uuid>,
    pub cleaning: Option<Uuid>,
    pub attach_open: bool,
    pub attach_query: TextEdit,
    pub confirm_delete: bool,
    pub edited_at: Option<f64>,
    pub confirm_image: Option<String>,
}

impl CardInspector {
    /// What the user changed since the card was last read or saved.
    fn edit(&self) -> CardEdit {
        let title = self.title.text.trim();
        CardEdit {
            title: (!title.is_empty() && title != self.saved_title).then(|| title.to_owned()),
            notes: (self.notes.text != self.saved_notes)
                .then(|| NotesEdit::Replace(self.notes.text.clone())),
        }
    }

    fn saved(&mut self, edit: CardEdit) {
        if let Some(title) = edit.title {
            self.saved_title = title;
        }
        if let Some(NotesEdit::Replace(notes)) = edit.notes {
            self.saved_notes = notes;
        }
    }

    /// Takes in a title the app wrote, as one step that Undo takes back.
    pub fn retitle(&mut self, title: &str) {
        if self.start_branch.text == branch_slug(&self.saved_title) {
            self.start_branch = TextEdit::new(branch_slug(title));
        }
        self.title.replace_text_recorded(title);
    }

    /// Shows what an agent wrote, without dropping what the user is typing.
    fn take_in(&mut self, card: &BoardCard) {
        if card.title != self.saved_title {
            if self.title.text.trim() == self.saved_title {
                set_text(&mut self.title, card.title.clone());
            }
            self.saved_title = card.title.clone();
        }
        if card.notes != self.saved_notes {
            if self.notes.text == self.saved_notes {
                set_text(&mut self.notes, card.notes.clone());
            } else if let Some(added) = card.notes.strip_prefix(&self.saved_notes) {
                let merged = format!("{}{added}", self.notes.text);
                set_text(&mut self.notes, merged);
            }
            self.saved_notes = card.notes.clone();
        }
    }
}

/// Replaces a field's text and leaves the caret where it was when it still fits.
fn set_text(edit: &mut TextEdit, text: String) {
    let within = |at: usize| {
        let at = at.min(text.len());
        (0..=at)
            .rev()
            .find(|i| text.is_char_boundary(*i))
            .unwrap_or(0)
    };
    (edit.anchor, edit.focus) = (within(edit.anchor), within(edit.focus));
    edit.text = text;
}

pub fn is_cmd_return(event: &KeyEvent) -> bool {
    let cmd = Mods {
        cmd: true,
        ..Default::default()
    };
    event.key == Key::Enter && event.mods == cmd
}

pub enum NewImage {
    File(PathBuf),
    Pasted(Vec<u8>),
}

const PASTED_IMAGE_NAME: &str = "Pasted image.png";
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];

fn is_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            IMAGE_EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
        })
}

/// Small versions of the open card's images, decoded off the UI thread.
#[derive(Default)]
pub struct Thumbnails(RefCell<HashMap<PathBuf, Option<Picture>>>);

impl Thumbnails {
    /// The thumbnail, if it is ready; asks for it the first time.
    pub fn get(&self, path: &Path, out: &Outbox) -> Option<Picture> {
        let mut cache = self.0.borrow_mut();
        if let Some(found) = cache.get(path) {
            return found.clone();
        }
        cache.insert(path.to_owned(), None);
        let (path, out) = (path.to_owned(), out.clone());
        std::thread::spawn(move || {
            let image = read_thumbnail(&path);
            out.send(Message::CardThumbnail(path, image));
        });
        None
    }

    pub fn finish(&mut self, path: PathBuf, image: Option<Bitmap>) {
        self.0.get_mut().insert(path, image.map(Bitmap::picture));
    }

    /// Decodes at once, for snapshots that can't wait for a worker.
    pub fn load_now(&mut self, images: &[CardImage]) {
        for image in images {
            self.finish(image.path.clone(), read_thumbnail(&image.path));
        }
    }

    fn keep_only(&mut self, images: &[CardImage]) {
        self.0
            .get_mut()
            .retain(|path, _| images.iter().any(|image| &image.path == path));
    }
}

/// A bar chart of webhook delivery times with two timeouts standing out.
fn demo_chart() -> Option<Vec<u8>> {
    const BARS: [u32; 16] = [
        22, 30, 26, 34, 28, 120, 31, 24, 36, 29, 33, 27, 112, 38, 25, 30,
    ];
    let mut chart = image::RgbImage::from_pixel(320, 160, image::Rgb([248, 248, 250]));
    for (i, height) in BARS.into_iter().enumerate() {
        let color = if height > 100 {
            [214, 72, 62]
        } else {
            [92, 124, 196]
        };
        for x in 0..12 {
            for y in 0..height {
                chart.put_pixel(12 + i as u32 * 19 + x, 147 - y, image::Rgb(color));
            }
        }
    }
    let mut png = std::io::Cursor::new(Vec::new());
    chart.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

fn read_thumbnail(path: &Path) -> Option<Bitmap> {
    visual::read_scaled(path.parent()?, path, MAX_CARD_IMAGE_BYTES, (480, 240))
}

pub struct BoardEditor {
    pub board_id: Option<String>,
    pub name: TextEdit,
    pub folders: Vec<String>,
    pub new_folder: TextEdit,
    pub new_folder_computer: Option<String>,
    pub default_folder: Option<String>,
    pub default_computer: Option<String>,
    pub default_worktree: bool,
    pub default_harness: Option<Harness>,
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
    pub jira: Option<JiraProject>,
    pub project_picker: Option<ProjectPicker>,
    pub error: Option<String>,
    pub confirm_delete: bool,
}

pub struct LinkSessionPicker {
    pub session_key: SessionKey,
    pub query: TextEdit,
    pub selected_board: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CardDrag {
    pub card_id: String,
    pub source_col: String,
    pub source_col_index: usize,
    pub source_card_index: usize,
    pub hover_col: String,
    pub hover_index: usize,
}

pub struct WorktreeCreated {
    pub token: Uuid,
    pub board_id: String,
    pub card_id: String,
    pub computer: Option<String>,
    pub choice: Choice,
    pub immediate: bool,
    pub result: Result<trees::Tree, String>,
}

pub struct BoardScratchCreated {
    pub token: Uuid,
    pub board_id: String,
    pub card_id: String,
    pub scratch_id: Uuid,
    pub computer: String,
    pub choice: Choice,
    pub immediate: bool,
    pub result: Result<String, String>,
}

pub struct WorktreeRemoved {
    pub token: Uuid,
    pub card_id: String,
    pub result: Result<(), String>,
}

pub struct Boards {
    pub store: BoardStore,
    pub list: Vec<Board>,
    pub sidebar_open: bool,
    pub demo_visible: bool,
    pub active_board: Option<String>,
    pub return_board: Option<String>,
    pub return_card: Option<String>,
    pub selected_card: Option<String>,
    pub inspector: Option<CardInspector>,
    pub inspector_layout: InspectorLayout,
    pub drawer_height: f32,
    pub side_width: f32,
    pub quick_add: TextEdit,
    pub column_add: Option<TextEdit>,
    pub column_rename: Option<(String, TextEdit)>,
    pub drag: Option<CardDrag>,
    pub editor: Option<BoardEditor>,
    pub capture: Option<QuickCapture>,
    pub titles: Titles,
    pub link_picker: Option<LinkSessionPicker>,
    pub import: Option<ImportDialog>,
    pub thumbnails: Thumbnails,
    /// The card, or the drawer, that a file drag is over.
    pub drop_target: Option<String>,
}

impl Boards {
    pub fn load(data_dir: &Path) -> Self {
        let store = BoardStore::at(data_dir.join(BOARDS_FILE));
        let list = store.load_all().unwrap_or_default();
        Self {
            store,
            list,
            sidebar_open: true,
            demo_visible: false,
            active_board: None,
            return_board: None,
            return_card: None,
            selected_card: None,
            inspector: None,
            inspector_layout: InspectorLayout::Bottom,
            drawer_height: DEFAULT_DRAWER_HEIGHT,
            side_width: DEFAULT_SIDE_WIDTH,
            quick_add: TextEdit::new(""),
            column_add: None,
            column_rename: None,
            drag: None,
            editor: None,
            capture: None,
            titles: Titles::default(),
            link_picker: None,
            import: None,
            thumbnails: Thumbnails::default(),
            drop_target: None,
        }
    }

    pub fn reload(&mut self) {
        if let Ok(list) = self.store.load_all() {
            self.list = list;
        }
        if let Some(active) = &self.active_board {
            if !self.list.iter().any(|b| &b.id == active) {
                self.active_board = None;
                self.inspector = None;
                self.selected_card = None;
            }
        }
        if let Some(import) = &self.import {
            if self.board(&import.board_id).is_none() {
                self.import = None;
            }
        }
        if let Some(ret) = &self.return_board {
            if !self.list.iter().any(|b| &b.id == ret) {
                self.return_board = None;
                self.return_card = None;
            }
        }
        if let Some(ret_card) = &self.return_card {
            if self.find_card(ret_card).is_none() {
                self.return_card = None;
            }
        }
        if let Some(inspector) = &mut self.inspector {
            let card = self
                .list
                .iter()
                .flat_map(|board| &board.cards)
                .find(|card| card.id == inspector.card_id);
            match card {
                Some(card) => inspector.take_in(card),
                None => self.inspector = None,
            }
        }
    }

    /// Whether a Board dialog takes the keyboard.
    pub fn dialog_open(&self) -> bool {
        self.editor.is_some()
            || self.capture.is_some()
            || self.link_picker.is_some()
            || self.import.is_some()
    }

    /// The drawer's height or width, kept small enough to leave the board or
    /// Session usable in this window.
    pub fn drawer_size(&self, window: (f32, f32)) -> f32 {
        let wanted = match self.inspector_layout {
            InspectorLayout::Bottom => self.drawer_height,
            InspectorLayout::Side => self.side_width,
        };
        self.clamp_drawer(wanted, window)
    }

    pub fn resize_drawer(&mut self, size: f32, window: (f32, f32)) {
        let size = self.clamp_drawer(size, window);
        match self.inspector_layout {
            InspectorLayout::Bottom => self.drawer_height = size,
            InspectorLayout::Side => self.side_width = size,
        }
    }

    fn clamp_drawer(&self, size: f32, (width, height): (f32, f32)) -> f32 {
        let (min, max) = match self.inspector_layout {
            InspectorLayout::Bottom => (MIN_DRAWER_HEIGHT, height * MAX_DRAWER_SHARE),
            InspectorLayout::Side => (MIN_SIDE_WIDTH, width * MAX_SIDE_SHARE),
        };
        size.clamp(min, max.max(min))
    }

    pub fn active(&self) -> Option<&Board> {
        let id = self.active_board.as_deref()?;
        self.list.iter().find(|b| b.id == id)
    }

    pub fn board(&self, id: &str) -> Option<&Board> {
        self.list.iter().find(|b| b.id == id)
    }

    pub fn find_card(&self, card_id: &str) -> Option<(&Board, &BoardCard)> {
        for board in &self.list {
            if let Some(card) = board.cards.iter().find(|c| c.id == card_id) {
                return Some((board, card));
            }
        }
        None
    }

    pub fn board_for_session(&self, key: &SessionKey) -> Option<(&Board, &BoardCard)> {
        for board in &self.list {
            for card in &board.cards {
                if card
                    .sessions
                    .iter()
                    .any(|s| s.harness == key.harness && s.session_id == key.id)
                {
                    return Some((board, card));
                }
            }
        }
        None
    }
}

pub fn session_key(cs: &CardSession) -> SessionKey {
    SessionKey {
        harness: cs.harness,
        id: cs.session_id.clone(),
    }
}

pub fn is_git_repo(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut current = Some(Path::new(trimmed));
    while let Some(dir) = current {
        if dir.join(".git").exists() {
            return true;
        }
        current = dir.parent();
    }
    false
}

pub fn branch_slug(title: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 36 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        format!("board/{}", &Uuid::new_v4().simple().to_string()[..8])
    } else {
        format!("board/{slug}")
    }
}

fn pasted_images(data: &rune::ClipboardContent) -> Vec<NewImage> {
    if !data.files().is_empty() {
        return data
            .files()
            .iter()
            .filter(|path| is_image_file(path))
            .cloned()
            .map(NewImage::File)
            .collect();
    }
    // Spreadsheets and documents offer a picture of the text they copy.
    if !data.text().is_empty() {
        return Vec::new();
    }
    data.image()
        .map(|image| NewImage::Pasted(image.png().to_vec()))
        .into_iter()
        .collect()
}

pub fn location_for(computer: Option<&str>, folder: &str) -> String {
    let trimmed = folder.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if crate::computers::split(trimmed).is_some() {
        return trimmed.to_owned();
    }
    match computer {
        Some(dest) => format!("ssh://{dest}/{trimmed}"),
        None => trimmed.to_owned(),
    }
}

pub fn board_default_computer(board: &Board, card: Option<&BoardCard>) -> Option<String> {
    if let Some(override_folder) = card
        .and_then(|c| c.folder_override.as_deref())
        .filter(|p| !p.trim().is_empty())
    {
        return crate::computers::split(override_folder).map(|(host, _)| host.to_owned());
    }
    board.default_computer.clone().or_else(|| {
        board
            .default_folder
            .as_deref()
            .or_else(|| board.folders.first().map(String::as_str))
            .and_then(crate::computers::split)
            .map(|(host, _)| host.to_owned())
    })
}

/// A discarded draft keeps its worktree in use until the save reaches the disk.
fn remove_card_worktree(
    history: &AgentHistory,
    drafts_saved: &mpsc::Receiver<Result<(), String>>,
    id: Uuid,
) -> anyhow::Result<()> {
    drafts_saved.recv()?.map_err(anyhow::Error::msg)?;
    trees::discard(history, id)
}

/// The card's text, then where the agent finds the card itself.
fn card_prompt(board: &Board, card: &BoardCard, remote: bool) -> String {
    let id = card.id.get(..8).unwrap_or(&card.id);
    let reference = if remote {
        format!(
            "This is card {id} on my Interlinked board “{}”.",
            board.name
        )
    } else {
        format!(
            "This is card {id} on my Interlinked board “{}” (`ah card show {id}`).",
            board.name
        )
    };
    [card.title.as_str(), card.notes.trim(), &reference]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

impl App {
    pub fn show_boards_in_sidebar(&self) -> bool {
        self.demo.is_none() || self.boards.demo_visible || !self.boards.list.is_empty()
    }

    pub fn seed_demo_boards(&mut self) {
        self.boards.demo_visible = true;
        if !self.boards.list.is_empty() {
            return;
        }
        let now = self.now_ms();
        let demo_repo = self
            .catalog
            .live()
            .entries()
            .find_map(|e| e.meta.path.clone())
            .unwrap_or_else(|| "/tmp/interlinked".into());
        let second_folder = self
            .catalog
            .live()
            .entries()
            .filter_map(|e| e.meta.path.clone())
            .find(|p| p != &demo_repo)
            .unwrap_or_else(|| format!("{demo_repo}-mobile"));

        let find_session = |needle: &str| -> Option<SessionKey> {
            self.catalog
                .live()
                .entries()
                .find(|e| e.title.contains(needle))
                .map(|e| e.key())
        };

        // 1. Interlinked board
        if let Ok(board) = self.boards.store.create_board(
            BoardConfig {
                name: "Interlinked".into(),
                folders: vec![demo_repo.clone()],
                default_folder: Some(demo_repo.clone()),
                default_computer: None,
                default_worktree: true,
                default_harness: Some(Harness::Codex),
                default_model: None,
                default_effort: None,
                jira: None,
            },
            now - 86_400_000,
        ) {
            let backlog = &board.columns[0].id;
            let in_progress = &board.columns[1].id;
            let review = &board.columns[2].id;
            let done = &board.columns[3].id;

            let _ = self.boards.store.create_card(
                &board.id,
                backlog,
                "Auto-pick ready backlog cards with agent workers",
                "Allow opting a column into automatic agent pickup once the manual workflow feels right.\n\n- Respect max concurrency per board\n- Keep approvals routed to Activity",
                None,
                false,
                now - 30_000_000,
            );
            let _ = self.boards.store.create_card(
                &board.id,
                backlog,
                "Keyboard chord to jump straight to active board",
                "Quick bounce between the open transcript and its Kanban board.",
                None,
                false,
                now - 20_000_000,
            );
            let _ = self.boards.store.create_card(
                &board.id,
                backlog,
                "Voice capture directly into a board's backlog",
                "",
                None,
                false,
                now - 10_000_000,
            );

            if let Ok(card) = self.boards.store.create_card(
                &board.id,
                in_progress,
                "Fix flaky webhook retries",
                "Investigate intermittent timeout when webhook deliveries overlap with reconnects.",
                None,
                false,
                now - 45_000_000,
            ) {
                let _ = self.boards.store.set_card_worktree(
                    &card.id,
                    None,
                    Some(&demo_repo),
                    Some("board/fix-flaky-webhook"),
                    now - 44_000_000,
                );
                if let Some(chart) = demo_chart() {
                    let _ = self.boards.store.add_card_image(
                        &card.id,
                        "delivery-times.png",
                        &chart,
                        now - 44_000_000,
                    );
                }
                if let Some(key) = find_session("Fix flaky webhook") {
                    let _ = self.boards.store.attach_session(
                        &card.id,
                        key.harness,
                        &key.id,
                        true,
                        now - 44_000_000,
                    );
                }
            }

            if let Ok(card) = self.boards.store.create_card(
                &board.id,
                review,
                "Retry billing client backoff policy",
                "Verify exponential jitter and idempotency keys before merging.",
                None,
                false,
                now - 60_000_000,
            ) {
                let _ = self.boards.store.set_card_worktree(
                    &card.id,
                    None,
                    Some(&demo_repo),
                    Some("board/retry-billing-client"),
                    now - 59_000_000,
                );
                if let Some(key) = find_session("Retry billing client") {
                    let _ = self.boards.store.attach_session(
                        &card.id,
                        key.harness,
                        &key.id,
                        true,
                        now - 59_000_000,
                    );
                }
            }

            if let Ok(card) = self.boards.store.create_card(
                &board.id,
                done,
                "Audit every icon across light & dark themes",
                "All sidebar and toolbar glyphs verified.",
                None,
                false,
                now - 80_000_000,
            ) {
                if let Some(key) = find_session("Audit every icon") {
                    let _ = self.boards.store.attach_session(
                        &card.id,
                        key.harness,
                        &key.id,
                        true,
                        now - 79_000_000,
                    );
                }
            }
        }

        // 2. Visma administration (non-git / zero folders)
        if let Ok(board) = self.boards.store.create_board(
            BoardConfig {
                name: "Visma administration".into(),
                folders: vec![],
                default_folder: None,
                default_computer: None,
                default_worktree: false,
                default_harness: Some(Harness::Claude),
                default_model: None,
                default_effort: None,
                jira: None,
            },
            now - 70_000_000,
        ) {
            let backlog = &board.columns[0].id;
            let in_progress = &board.columns[1].id;
            let _ = self.boards.store.create_card(
                &board.id,
                backlog,
                "Q1 VAT reconciliation checklist",
                "Cross-check outgoing invoices against bank ledger exports and flag missing receipts.",
                None,
                false,
                now - 25_000_000,
            );
            let _ = self.boards.store.create_card(
                &board.id,
                backlog,
                "Automate monthly supplier invoice categorization",
                "Draft rules for recurring SaaS vendors.",
                None,
                false,
                now - 15_000_000,
            );
            let _ = self.boards.store.create_card(
                &board.id,
                in_progress,
                "Prepare quarterly board summary",
                "Pull revenue & burn figures and draft talking points.",
                None,
                false,
                now - 35_000_000,
            );
        }

        // 3. First Term (multi-folder)
        if let Ok(board) = self.boards.store.create_board(
            BoardConfig {
                name: "First Term".into(),
                folders: vec![demo_repo.clone(), second_folder],
                default_folder: Some(demo_repo),
                default_computer: None,
                default_worktree: true,
                default_harness: None,
                default_model: None,
                default_effort: None,
                jira: None,
            },
            now - 60_000_000,
        ) {
            let backlog = &board.columns[0].id;
            let _ = self.boards.store.create_card(
                &board.id,
                backlog,
                "Prototype onboarding flow for new semester",
                "Compare single-page checklist vs guided wizard.",
                None,
                false,
                now - 12_000_000,
            );
            let _ = self.boards.store.create_card(
                &board.id,
                backlog,
                "Unify design tokens across web and mobile repos",
                "",
                None,
                false,
                now - 8_000_000,
            );
        }

        self.boards.reload();
    }

    pub fn open_board(&mut self, board_id: String) {
        self.open_board_at_card(board_id, None);
    }

    pub fn open_board_at_card(&mut self, board_id: String, card_id: Option<String>) {
        self.blur_composer();
        self.save_inspector_edits();
        self.boards.active_board = Some(board_id.clone());
        self.boards.return_board = Some(board_id);
        self.boards.inspector = None;
        self.boards.column_add = None;
        self.boards.column_rename = None;
        self.boards.drag = None;
        self.boards.quick_add = TextEdit::new("");
        let target_card = card_id
            .filter(|cid| {
                self.boards
                    .active()
                    .is_some_and(|b| b.cards.iter().any(|c| &c.id == cid))
            })
            .or_else(|| {
                self.boards.active().and_then(|b| {
                    b.columns
                        .iter()
                        .find_map(|col| b.cards_in_column(&col.id).first().map(|c| c.id.clone()))
                })
            });
        self.boards.return_card = target_card.clone();
        self.boards.selected_card = target_card.clone();
        if let Some(cid) = target_card {
            self.reveal_row = Some(format!("board-card/{cid}"));
        }
    }

    pub fn close_board_view(&mut self) {
        self.boards.active_board = None;
        self.boards.inspector = None;
        self.boards.drag = None;
    }

    pub fn active_session_card(&self) -> Option<(&Board, &BoardCard)> {
        let key = self.selected.as_ref()?;
        self.boards.board_for_session(key)
    }

    pub fn card_relocation_target(&self, key: &SessionKey) -> Option<&str> {
        let open = self.open.as_ref().filter(|open| &open.key == key)?;
        let missing = open.missing_directory.as_deref()?;
        let current = self.catalog.get(key)?.meta.path.as_deref()?;
        if current != missing || !self.supports(key, SessionOperation::Repath) {
            return None;
        }
        let (board, card) = self.boards.board_for_session(key)?;
        Some(board.effective_folder(card).unwrap_or(""))
    }

    pub fn back_to_board(&mut self) -> bool {
        if let Some((board, card)) = self.active_session_card() {
            let board_id = board.id.clone();
            let card_id = card.id.clone();
            self.open_board_at_card(board_id, Some(card_id));
            return true;
        }
        if let Some(board_id) = self.boards.return_board.clone() {
            if self.boards.board(&board_id).is_some() {
                let card_id = self.boards.return_card.clone();
                self.open_board_at_card(board_id, card_id);
                return true;
            }
        }
        if let Some(first) = self.boards.list.first().map(|b| b.id.clone()) {
            self.open_board(first);
            return true;
        }
        false
    }

    pub fn return_board_for_toolbar(&self) -> Option<(&Board, Option<&BoardCard>)> {
        if let Some((board, card)) = self.active_session_card() {
            return Some((board, Some(card)));
        }
        let id = self.boards.return_board.as_deref()?;
        let board = self.boards.board(id)?;
        let card = self
            .boards
            .return_card
            .as_deref()
            .and_then(|cid| board.cards.iter().find(|c| c.id == cid));
        Some((board, card))
    }

    pub fn session_live_state(&self, key: &SessionKey) -> CardLiveState {
        if let Some(prompt) = self.pending_input(key) {
            let label = if prompt.needs_answer() {
                "Question"
            } else {
                "Approval"
            };
            return CardLiveState::NeedsInput(label.into());
        }
        if let Some(prompt) = crate::remote::continuity::pending_prompt(self, key) {
            let label = if prompt.needs_answer() {
                "Question"
            } else {
                "Approval"
            };
            return CardLiveState::NeedsInput(label.into());
        }
        if let Some(c) = self.composers.get(key).filter(|c| c.running()) {
            let status = c
                .status
                .split_once(" · ")
                .map_or(c.status.as_str(), |(a, _)| a);
            let short = if status.is_empty() { "Running" } else { status };
            return CardLiveState::Running(short.to_owned());
        }
        if self.interrupted(key) {
            return CardLiveState::NeedsInput("Interrupted".into());
        }
        if let Some((_, owner)) = self.owner(key) {
            return match owner.activity {
                Activity::Waiting => CardLiveState::NeedsInput("Input needed".into()),
                Activity::Working => CardLiveState::Running("Running".into()),
                Activity::Idle | Activity::Open | Activity::Interlinked => CardLiveState::Idle,
            };
        }
        CardLiveState::Idle
    }

    pub fn primary_card_live_state(&self, card: &BoardCard) -> CardLiveState {
        let Some(primary) = card.primary_session() else {
            return CardLiveState::None;
        };
        let mut best = self.session_live_state(&session_key(primary));
        // Still surface NeedsInput from any secondary session so you never miss an approval.
        for cs in &card.sessions {
            let st = self.session_live_state(&session_key(cs));
            if matches!(st, CardLiveState::NeedsInput(_)) && st.rank() > best.rank() {
                best = st;
            }
        }
        best
    }

    pub fn board_counts(&self, board: &Board) -> (usize, usize, usize) {
        let mut waiting = 0usize;
        let mut running = 0usize;
        let mut open = 0usize;
        for card in &board.cards {
            let is_done = board
                .columns
                .iter()
                .find(|c| c.id == card.column_id)
                .is_some_and(|c| c.kind == ColumnKind::Done);
            if !is_done {
                open += 1;
            }
            match self.primary_card_live_state(card) {
                CardLiveState::NeedsInput(_) => waiting += 1,
                CardLiveState::Running(_) => running += 1,
                _ => {}
            }
        }
        (waiting, running, open)
    }

    pub fn open_board_editor(&mut self, board_id: Option<&str>) {
        self.blur_composer();
        let editor = if let Some(board) = board_id.and_then(|id| self.boards.board(id)) {
            let mut name = TextEdit::new(&board.name);
            name.focused = true;
            let default_computer = board_default_computer(board, None);
            BoardEditor {
                board_id: Some(board.id.clone()),
                name,
                folders: board.folders.clone(),
                new_folder: TextEdit::new(""),
                new_folder_computer: default_computer.clone(),
                default_folder: board.default_folder.clone(),
                default_computer,
                default_worktree: board.default_worktree,
                default_harness: board.default_harness,
                default_model: board.default_model.clone(),
                default_effort: board.default_effort.clone(),
                jira: board.jira.clone(),
                project_picker: None,
                error: None,
                confirm_delete: false,
            }
        } else {
            let mut name = TextEdit::new("");
            name.focused = true;
            BoardEditor {
                board_id: None,
                name,
                folders: Vec::new(),
                new_folder: TextEdit::new(""),
                new_folder_computer: None,
                default_folder: None,
                default_computer: None,
                default_worktree: true,
                default_harness: None,
                default_model: None,
                default_effort: None,
                jira: None,
                project_picker: None,
                error: None,
                confirm_delete: false,
            }
        };
        self.boards.editor = Some(editor);
    }

    pub fn editor_add_folder(&mut self, path: String) {
        let Some(ed) = self.boards.editor.as_mut() else {
            return;
        };
        let location = location_for(ed.new_folder_computer.as_deref(), &path);
        if location.is_empty() {
            return;
        }
        if !ed.folders.iter().any(|p| p == &location) {
            ed.folders.push(location.clone());
        }
        if ed.default_folder.is_none() {
            ed.default_folder = Some(location.clone());
            if ed.default_computer.is_none() {
                ed.default_computer =
                    crate::computers::split(&location).map(|(host, _)| host.to_owned());
            }
        }
        ed.new_folder = TextEdit::new("");
        ed.error = None;
    }

    pub fn editor_remove_folder(&mut self, path: &str) {
        let Some(ed) = self.boards.editor.as_mut() else {
            return;
        };
        ed.folders.retain(|p| p != path);
        if ed.default_folder.as_deref() == Some(path) {
            ed.default_folder = ed.folders.first().cloned();
        }
    }

    pub fn editor_set_default_folder(&mut self, path: String) {
        let Some(ed) = self.boards.editor.as_mut() else {
            return;
        };
        ed.default_computer = crate::computers::split(&path).map(|(host, _)| host.to_owned());
        ed.default_folder = Some(path);
    }

    pub fn editor_set_default_computer(&mut self, dest: Option<String>) {
        let Some(ed) = self.boards.editor.as_mut() else {
            return;
        };
        ed.default_computer = dest.clone();
        ed.new_folder_computer = dest.clone();
        let current_matches = ed
            .default_folder
            .as_deref()
            .is_some_and(|f| crate::computers::split(f).map(|(host, _)| host) == dest.as_deref());
        if !current_matches {
            if let Some(matching) = ed
                .folders
                .iter()
                .find(|f| crate::computers::split(f).map(|(host, _)| host) == dest.as_deref())
            {
                ed.default_folder = Some(matching.clone());
            }
        }
    }

    pub fn save_board_editor(&mut self) {
        let Some(ed) = self.boards.editor.as_ref() else {
            return;
        };
        let mut folders = ed.folders.clone();
        let pending = location_for(ed.new_folder_computer.as_deref(), &ed.new_folder.text);
        if !pending.is_empty() && !folders.iter().any(|p| p == &pending) {
            folders.push(pending);
        }
        let default_folder = ed
            .default_folder
            .clone()
            .or_else(|| folders.first().cloned());
        let config = BoardConfig {
            name: ed.name.text.clone(),
            folders,
            default_folder,
            default_computer: ed.default_computer.clone(),
            default_worktree: ed.default_worktree,
            default_harness: ed.default_harness,
            default_model: ed.default_model.clone(),
            default_effort: ed.default_effort.clone(),
            jira: ed.jira.clone(),
        };
        let existing_id = ed.board_id.clone();
        let now = self.now_ms();
        let result = match existing_id {
            Some(id) => self
                .boards
                .store
                .update_board(&id, config, now)
                .map(|()| id),
            None => self.boards.store.create_board(config, now).map(|b| b.id),
        };
        match result {
            Ok(id) => {
                self.boards.editor = None;
                self.boards.demo_visible = true;
                self.boards.reload();
                self.open_board(id);
                self.refresh_quick_options();
            }
            Err(e) => {
                if let Some(ed) = self.boards.editor.as_mut() {
                    ed.error = Some(e.to_string());
                }
            }
        }
    }

    pub fn delete_board_from_editor(&mut self) {
        let Some(ed) = self.boards.editor.as_mut() else {
            return;
        };
        let Some(id) = ed.board_id.clone() else {
            return;
        };
        if !ed.confirm_delete {
            ed.confirm_delete = true;
            return;
        }
        match self.boards.store.delete_board(&id) {
            Ok(()) => {
                self.boards.editor = None;
                self.boards.reload();
                self.refresh_quick_options();
                self.toast("Board deleted", None, false);
            }
            Err(e) => self.toast("Couldn't delete board", Some(e.to_string()), true),
        }
    }

    pub fn open_add_column(&mut self) {
        let mut edit = TextEdit::new("");
        edit.focused = true;
        self.boards.column_add = Some(edit);
    }

    pub fn submit_add_column(&mut self) {
        let Some(board_id) = self.boards.active_board.clone() else {
            return;
        };
        let Some(edit) = self.boards.column_add.as_ref() else {
            return;
        };
        let name = edit.text.trim().to_owned();
        if name.is_empty() {
            self.boards.column_add = None;
            return;
        }
        match self
            .boards
            .store
            .add_column(&board_id, &name, ColumnKind::Custom)
        {
            Ok(_) => {
                self.boards.column_add = None;
                self.boards.reload();
            }
            Err(e) => self.toast("Couldn't add column", Some(e.to_string()), true),
        }
    }

    pub fn begin_rename_column(&mut self, column_id: &str, current: &str) {
        let mut edit = TextEdit::new(current);
        edit.focused = true;
        self.boards.column_rename = Some((column_id.to_owned(), edit));
    }

    pub fn submit_rename_column(&mut self) {
        let Some((col_id, edit)) = self.boards.column_rename.take() else {
            return;
        };
        let name = edit.text.trim();
        if name.is_empty() {
            return;
        }
        if let Err(e) = self.boards.store.rename_column(&col_id, name) {
            self.toast("Couldn't rename column", Some(e.to_string()), true);
        } else {
            self.boards.reload();
        }
    }

    pub fn move_column_by(&mut self, column_id: &str, delta: isize) {
        let Some(board) = self.boards.active() else {
            return;
        };
        let Some(pos) = board.columns.iter().position(|c| c.id == column_id) else {
            return;
        };
        let next = pos
            .saturating_add_signed(delta)
            .min(board.columns.len() - 1);
        if next == pos {
            return;
        }
        let board_id = board.id.clone();
        if let Err(e) = self.boards.store.move_column(&board_id, column_id, next) {
            self.toast("Couldn't move column", Some(e.to_string()), true);
        } else {
            self.boards.reload();
        }
    }

    pub fn delete_column(&mut self, column_id: &str) {
        let Some(board_id) = self.boards.active_board.clone() else {
            return;
        };
        if let Err(e) = self
            .boards
            .store
            .delete_column(&board_id, column_id, self.now_ms())
        {
            self.toast("Couldn't delete column", Some(e.to_string()), true);
        } else {
            self.boards.reload();
        }
    }

    fn select_card(&mut self, card_id: String) {
        if self.boards.active_board.is_some() {
            self.reveal_row = Some(format!("board-card/{card_id}"));
        }
        self.boards.selected_card = Some(card_id);
    }

    fn resolve_board_folder_for_computer(
        &self,
        board: &Board,
        card: Option<&BoardCard>,
        dest: Option<&str>,
        current_folder: Option<&str>,
    ) -> String {
        let on_dest = |path: &str| -> Option<String> {
            match (crate::computers::split(path), dest) {
                (Some((host, cwd)), Some(target)) if host == target => Some(cwd.to_owned()),
                (None, None) if !path.trim().is_empty() => Some(path.trim().to_owned()),
                _ => None,
            }
        };
        if let Some(cwd) = card
            .and_then(|c| c.folder_override.as_deref())
            .and_then(on_dest)
        {
            return cwd;
        }
        if let Some(cwd) = board.default_folder.as_deref().and_then(on_dest) {
            return cwd;
        }
        if let Some(cwd) = board.folders.iter().find_map(|f| on_dest(f)) {
            return cwd;
        }
        let reference = current_folder
            .filter(|p| !p.trim().is_empty())
            .or_else(|| card.and_then(|c| board.effective_folder(c)))
            .or(board.default_folder.as_deref())
            .or_else(|| board.folders.first().map(String::as_str));
        if let Some(matched) =
            reference.and_then(|ref_path| self.matching_folder_on(ref_path, dest))
        {
            return matched;
        }
        if !board.folders.is_empty() || reference.is_some() {
            if let Some(host) = dest.and_then(|d| self.computers.hosts.get(d)) {
                return host.home.clone();
            }
        }
        String::new()
    }

    fn card_start_harness(
        &self,
        board: &Board,
        location: &str,
        dest: Option<&str>,
        preferred: Option<Harness>,
    ) -> Harness {
        let model_default = (!location.is_empty())
            .then(|| {
                self.models
                    .default_choice(self.project_folder(location))
                    .map(|c| c.id.harness)
            })
            .flatten();
        let candidates = [
            preferred,
            board.default_harness,
            model_default,
            Some(Harness::Codex),
        ];
        if let Some(providers) = dest
            .and_then(|d| self.computers.hosts.get(d))
            .map(|c| c.providers.as_slice())
            .filter(|p| !p.is_empty())
        {
            candidates
                .into_iter()
                .flatten()
                .find(|h| providers.contains(h))
                .unwrap_or(providers[0])
        } else {
            candidates
                .into_iter()
                .flatten()
                .next()
                .unwrap_or(Harness::Codex)
        }
    }

    pub fn set_card_start_computer(&mut self, dest: Option<String>) {
        let Some((card_id, current_folder, current_harness)) =
            self.boards.inspector.as_ref().map(|i| {
                (
                    i.card_id.clone(),
                    i.start_folder.text.trim().to_owned(),
                    i.start_harness,
                )
            })
        else {
            return;
        };
        let Some((board, card)) = self.boards.find_card(&card_id) else {
            return;
        };
        let board = board.clone();
        let card = card.clone();
        let folder = self.resolve_board_folder_for_computer(
            &board,
            Some(&card),
            dest.as_deref(),
            Some(&current_folder),
        );
        let location = location_for(dest.as_deref(), &folder);
        let harness =
            self.card_start_harness(&board, &location, dest.as_deref(), Some(current_harness));
        let use_wt = if dest.is_some() {
            board.default_worktree && !folder.is_empty()
        } else {
            board.default_worktree && is_git_repo(&folder)
        };
        if let Some(insp) = self.boards.inspector.as_mut() {
            insp.start_computer = dest;
            insp.start_folder = TextEdit::new(&folder);
            insp.start_use_worktree = use_wt;
            insp.start_harness = harness;
        }
    }

    pub fn set_card_start_folder(&mut self, location: &str) {
        let (dest, plain) = match crate::computers::split(location) {
            Some((host, cwd)) => (Some(host.to_owned()), cwd.to_owned()),
            None => (None, location.trim().to_owned()),
        };
        let Some((card_id, current_harness)) = self
            .boards
            .inspector
            .as_ref()
            .map(|i| (i.card_id.clone(), i.start_harness))
        else {
            return;
        };
        let Some((board, _)) = self.boards.find_card(&card_id) else {
            return;
        };
        let board = board.clone();
        let full = location_for(dest.as_deref(), &plain);
        let harness =
            self.card_start_harness(&board, &full, dest.as_deref(), Some(current_harness));
        let use_wt = if dest.is_some() {
            board.default_worktree && !plain.is_empty()
        } else {
            is_git_repo(&plain)
        };
        if let Some(insp) = self.boards.inspector.as_mut() {
            insp.start_computer = dest;
            insp.start_folder = TextEdit::new(&plain);
            insp.start_use_worktree = use_wt;
            insp.start_harness = harness;
        }
    }

    pub fn open_card_inspector(&mut self, card_id: &str, open_start: bool) {
        self.save_inspector_edits();
        let Some((board, card)) = self.boards.find_card(card_id) else {
            return;
        };
        let board = board.clone();
        let card = card.clone();
        let has_existing_wt = card
            .worktree_path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());
        let start_computer = if has_existing_wt {
            card.worktree_path
                .as_deref()
                .and_then(crate::computers::split)
                .map(|(host, _)| host.to_owned())
        } else {
            board_default_computer(&board, Some(&card))
        };
        let start_folder = self.resolve_board_folder_for_computer(
            &board,
            Some(&card),
            start_computer.as_deref(),
            None,
        );
        let location = location_for(start_computer.as_deref(), &start_folder);
        let can_worktree = if start_computer.is_some() {
            !start_folder.is_empty()
        } else {
            is_git_repo(&start_folder)
        };
        let default_harness =
            self.card_start_harness(&board, &location, start_computer.as_deref(), None);
        let default_model = board.default_model.as_ref().map(|slug| Choice {
            id: ModelId {
                harness: default_harness,
                slug: slug.clone(),
            },
            effort: board.default_effort.clone(),
            tier: None,
        });
        let inspector = CardInspector {
            card_id: card.id.clone(),
            title: TextEdit::new(&card.title),
            notes: TextEdit::new(&card.notes),
            saved_title: card.title.clone(),
            saved_notes: card.notes.clone(),
            start_open: open_start,
            start_computer,
            start_folder: TextEdit::new(&start_folder),
            start_use_worktree: board.default_worktree && can_worktree && !has_existing_wt,
            start_reuse_worktree: has_existing_wt,
            start_branch: TextEdit::new(branch_slug(&card.title)),
            start_harness: default_harness,
            start_model: default_model,
            starting: None,
            cleaning: None,
            attach_open: false,
            attach_query: TextEdit::new(""),
            confirm_delete: false,
            edited_at: None,
            confirm_image: None,
        };
        let card_id = card.id.clone();
        let images = card.images.clone();
        self.boards.thumbnails.keep_only(&images);
        self.select_card(card_id);
        self.boards.inspector = Some(inspector);
    }

    pub fn save_inspector_edits(&mut self) {
        let Some(inspector) = self.boards.inspector.as_mut() else {
            return;
        };
        inspector.edited_at = None;
        if inspector.edit() == CardEdit::default() {
            return;
        }
        // Takes in what an agent wrote since, so the edit adds to it.
        self.boards.reload();
        let Some(inspector) = self.boards.inspector.as_mut() else {
            return;
        };
        let edit = inspector.edit();
        let card_id = inspector.card_id.clone();
        let saved = self
            .boards
            .store
            .edit_card(&card_id, edit.clone(), self.now_ms());
        if let Err(e) = saved {
            self.toast("Couldn't save card", Some(e.to_string()), true);
            return;
        }
        if let Some(inspector) = self.boards.inspector.as_mut() {
            inspector.saved(edit);
        }
        self.boards.reload();
    }

    pub fn close_card_inspector(&mut self) {
        self.save_inspector_edits();
        self.boards.inspector = None;
    }

    pub fn close_card_on_cmd_return(&mut self, event: &KeyEvent) -> bool {
        let closes = is_cmd_return(event) && self.boards.inspector.is_some();
        if closes {
            self.close_card_inspector();
        }
        closes
    }

    pub fn toggle_inspector_layout(&mut self) {
        self.boards.inspector_layout = self.boards.inspector_layout.toggle();
        self.save_view_settings();
    }

    /// Opens the card for the board selection or the open Session, or moves an
    /// open drawer to its other edge. False when there is no card to show.
    pub fn show_or_move_card_drawer(&mut self) -> bool {
        if self.boards.inspector.is_some() {
            self.toggle_inspector_layout();
            return true;
        }
        let Some(card_id) = self.drawer_card_id() else {
            return false;
        };
        self.open_card_inspector(&card_id, false);
        true
    }

    /// The card the drawer would show: the board's selection, or the one the
    /// open Session belongs to.
    pub fn drawer_card_id(&self) -> Option<String> {
        if self.boards.active_board.is_some() {
            self.boards.selected_card.clone()
        } else {
            self.active_session_card().map(|(_, card)| card.id.clone())
        }
    }

    /// Keeps an open drawer on the card of the Session now in view.
    pub(crate) fn card_drawer_follow_session(&mut self) {
        let Some(shown) = self.boards.inspector.as_ref().map(|i| i.card_id.clone()) else {
            return;
        };
        match self.active_session_card().map(|(_, card)| card.id.clone()) {
            Some(card_id) if card_id == shown => {}
            Some(card_id) => self.open_card_inspector(&card_id, false),
            None => self.close_card_inspector(),
        }
    }

    pub fn card_edited(&mut self, tx: &mut Tx) {
        if let Some(inspector) = self.boards.inspector.as_mut() {
            inspector.edited_at = Some(tx.t());
            tx.wake_after(Duration::from_secs_f64(AUTOSAVE_DELAY_SECS));
        }
    }

    /// Saves card edits once typing pauses; returns how long is left to wait.
    pub fn poll_card_autosave(&mut self, clock: f64) -> Option<Duration> {
        let edited_at = self.boards.inspector.as_ref()?.edited_at?;
        let left = edited_at + AUTOSAVE_DELAY_SECS - clock;
        if left > 0. {
            return Some(Duration::from_secs_f64(left));
        }
        self.save_inspector_edits();
        None
    }

    pub fn toggle_session_card_inspector(&mut self, card_id: &str) {
        if self
            .boards
            .inspector
            .as_ref()
            .is_some_and(|i| i.card_id == card_id)
        {
            self.close_card_inspector();
        } else {
            self.open_card_inspector(card_id, false);
        }
    }

    /// Copies images onto a card, off the UI thread.
    pub fn add_card_images(&mut self, card_id: &str, images: Vec<NewImage>) {
        let from_files = images.iter().any(|i| matches!(i, NewImage::File(_)));
        if self.demo.is_some() && from_files {
            self.toast(
                "Demo mode can't read your files",
                Some("Paste a copied image or screenshot instead.".into()),
                true,
            );
            return;
        }
        let store = self.boards.store.clone();
        let out = self.workers.outbox();
        let now = self.now_ms();
        let card_id = card_id.to_owned();
        std::thread::spawn(move || {
            let errors = images
                .into_iter()
                .filter_map(|image| {
                    match image {
                        NewImage::File(path) => store.add_card_image_file(&card_id, &path, now),
                        NewImage::Pasted(png) => {
                            store.add_card_image(&card_id, PASTED_IMAGE_NAME, &png, now)
                        }
                    }
                    .err()
                    .map(|error| error.to_string())
                })
                .collect();
            out.send(Message::CardImagesAdded { card_id, errors });
        });
    }

    pub fn card_images_added(&mut self, card_id: &str, errors: Vec<String>) {
        self.boards.reload();
        if !errors.is_empty() {
            self.toast("Couldn't add every image", Some(errors.join("\n")), true);
        }
        if self.boards.active_board.is_some() && self.boards.inspector.is_none() {
            self.open_card_inspector(card_id, false);
        }
    }

    /// Takes images from a paste for the card in the drawer, or else the one
    /// selected on the board. False leaves the paste to the text field.
    pub fn paste_card_images(&mut self, data: &rune::ClipboardContent) -> bool {
        let on_board = self.boards.active_board.is_some();
        let card_id = match &self.boards.inspector {
            Some(inspector) => Some(inspector.card_id.clone()),
            None => self.boards.selected_card.clone().filter(|_| on_board),
        };
        let Some(card_id) = card_id else {
            return false;
        };
        let images = pasted_images(data);
        if images.is_empty() {
            return false;
        }
        self.add_card_images(&card_id, images);
        true
    }

    pub fn drop_card_images(&mut self, card_id: &str, files: &[PathBuf]) {
        self.boards.drop_target = None;
        let images = files.iter().cloned().map(NewImage::File).collect();
        self.add_card_images(card_id, images);
    }

    pub fn choose_card_images(&mut self, tx: &mut Tx) {
        let Some(card_id) = self.boards.inspector.as_ref().map(|i| i.card_id.clone()) else {
            return;
        };
        tx.open_files(
            rune::FileDialogOptions {
                title: "Add images to the card".into(),
                ..Default::default()
            },
            move |s: &mut App, result, _| match result {
                Ok(Some(files)) => {
                    s.add_card_images(&card_id, files.into_iter().map(NewImage::File).collect());
                }
                Err(e) => s.toast("Couldn't add images", Some(e.to_string()), true),
                _ => {}
            },
        );
    }

    /// Asks once before deleting the card's only copy.
    pub fn remove_card_image(&mut self, image_id: &str) {
        let Some(inspector) = self.boards.inspector.as_mut() else {
            return;
        };
        if inspector.confirm_image.as_deref() != Some(image_id) {
            inspector.confirm_image = Some(image_id.to_owned());
            return;
        }
        inspector.confirm_image = None;
        let card_id = inspector.card_id.clone();
        if let Err(e) = self
            .boards
            .store
            .remove_card_image(&card_id, image_id, self.now_ms())
        {
            self.toast("Couldn't remove the image", Some(e.to_string()), true);
        }
        self.boards.reload();
    }

    pub fn open_card_issue(&mut self, card_id: &str, tx: &mut Tx) {
        let Some(issue) = self
            .boards
            .find_card(card_id)
            .and_then(|(_, card)| card.issue.clone())
        else {
            return;
        };
        if self.demo.is_some() {
            self.toast("Demo mode doesn't open other apps", None, false);
        } else if let Err(e) = tx.open_url(&issue.url) {
            self.toast("Couldn't open Jira", Some(e.to_string()), true);
        }
    }

    pub fn open_card_image(&mut self, path: &Path, tx: &mut Tx) {
        if self.demo.is_some() {
            self.toast("Demo mode doesn't open other apps", None, false);
        } else if let Err(e) = tx.open_path(path) {
            self.toast("Couldn't open the image", Some(e.to_string()), true);
        }
    }

    pub fn move_card_to_column(&mut self, card_id: &str, column_id: &str, index: usize) {
        if let Err(e) = self
            .boards
            .store
            .move_card(card_id, column_id, index, self.now_ms())
        {
            self.toast("Couldn't move card", Some(e.to_string()), true);
        } else {
            self.boards.reload();
            self.boards.selected_card = Some(card_id.to_owned());
        }
    }

    pub fn move_card_to_board(&mut self, card_id: &str, target_board_id: &str) {
        self.save_inspector_edits();
        let Some((source_board, card)) = self.boards.find_card(card_id) else {
            return;
        };
        if source_board.id == target_board_id {
            return;
        }
        let Some(target_board) = self.boards.board(target_board_id) else {
            return;
        };
        let target_col = source_board
            .columns
            .iter()
            .find(|c| c.id == card.column_id)
            .and_then(|src| target_board.matching_column(src))
            .or_else(|| target_board.backlog_column());
        let Some(target_col) = target_col else {
            self.toast("Target board has no columns", None, true);
            return;
        };

        let source_board_id = source_board.id.clone();
        let target_board_name = target_board.name.clone();
        let target_col_id = target_col.id.clone();
        let target_col_name = target_col.name.clone();

        if let Err(e) = self
            .boards
            .store
            .move_card(card_id, &target_col_id, 0, self.now_ms())
        {
            self.toast("Couldn't move card", Some(e.to_string()), true);
            return;
        }

        self.boards.reload();
        if self.boards.return_card.as_deref() == Some(card_id) {
            self.boards.return_board = Some(target_board_id.to_owned());
        }
        let viewing_source = self.boards.active_board.as_deref() == Some(source_board_id.as_str());
        let inspecting_card = self
            .boards
            .inspector
            .as_ref()
            .is_some_and(|i| i.card_id == card_id);
        if viewing_source {
            if inspecting_card {
                self.boards.inspector = None;
            }
            if self.boards.selected_card.as_deref() == Some(card_id) {
                self.boards.selected_card = None;
            }
        } else if inspecting_card {
            self.open_card_inspector(card_id, false);
        }
        self.toast(
            &format!("Moved to {target_board_name}"),
            Some(target_col_name),
            false,
        );
    }

    pub fn delete_card(&mut self, card_id: &str) {
        if let Err(e) = self.boards.store.delete_card(card_id) {
            self.toast("Couldn't delete card", Some(e.to_string()), true);
            return;
        }
        if self
            .boards
            .inspector
            .as_ref()
            .is_some_and(|i| i.card_id == card_id)
        {
            self.boards.inspector = None;
        }
        if self.boards.selected_card.as_deref() == Some(card_id) {
            self.boards.selected_card = None;
        }
        self.boards.reload();
    }

    pub fn open_card_session(&mut self, board_id: &str, card_id: Option<&str>, key: &SessionKey) {
        self.save_inspector_edits();
        if self.catalog.get(key).is_none() {
            if self.catalog.live().get(key).is_some() {
                self.set_scope(SessionScope::Live);
            } else {
                self.toast("Session is archived or unavailable", None, true);
                return;
            }
        }
        let resolved_card = card_id.map(str::to_owned).or_else(|| {
            self.boards
                .board_for_session(key)
                .map(|(_, card)| card.id.clone())
        });
        self.boards.return_board = Some(board_id.to_owned());
        self.boards.return_card = resolved_card;
        self.boards.active_board = None;
        self.boards.inspector = None;
        self.snoozes.showing = false;
        self.select_and_reveal_request(key);
        self.focus_prompt(key);
    }

    pub fn open_or_start_card(&mut self, card_id: &str) {
        let Some((board, card)) = self.boards.find_card(card_id) else {
            return;
        };
        let board_id = board.id.clone();
        // Prefer any session waiting for input, otherwise the primary session.
        let waiting = card
            .sessions
            .iter()
            .map(session_key)
            .find(|k| matches!(self.session_live_state(k), CardLiveState::NeedsInput(_)));
        if let Some(key) = waiting.or_else(|| card.primary_session().map(session_key)) {
            self.open_card_session(&board_id, Some(card_id), &key);
        } else {
            self.open_card_inspector(card_id, true);
        }
    }

    pub fn start_card_session(&mut self, immediate: bool) {
        self.save_inspector_edits();
        let Some(insp) = self.boards.inspector.as_ref() else {
            return;
        };
        if insp.starting.is_some() {
            return;
        }
        let card_id = insp.card_id.clone();
        let Some((board, card)) = self.boards.find_card(&card_id) else {
            return;
        };
        let board_id = board.id.clone();
        let reuse_wt = insp.start_reuse_worktree
            && card
                .worktree_path
                .as_deref()
                .is_some_and(|p| !p.trim().is_empty());
        let (computer, folder) = if reuse_wt {
            let wt = card.worktree_path.clone().unwrap_or_default();
            match crate::computers::split(&wt) {
                Some((host, cwd)) => (Some(host.to_owned()), cwd.to_owned()),
                None => (None, wt),
            }
        } else {
            let raw = insp.start_folder.text.trim();
            match crate::computers::split(raw) {
                Some((host, cwd)) => (Some(host.to_owned()), cwd.to_owned()),
                None => (insp.start_computer.clone(), raw.to_owned()),
            }
        };
        let branch = {
            let b = insp.start_branch.text.trim();
            if b.is_empty() {
                branch_slug(&card.title)
            } else {
                b.to_owned()
            }
        };
        let harness = insp.start_harness;
        let location = location_for(computer.as_deref(), &folder);
        let choice = insp
            .start_model
            .clone()
            .filter(|c| c.id.harness == harness)
            .or_else(|| {
                if !location.is_empty() {
                    self.models
                        .default_choice(self.project_folder(&location))
                        .filter(|c| c.id.harness == harness)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| Choice::default_for(harness));

        if let Some(dest) = computer {
            let Some(host) = self.computers.hosts.get(&dest).filter(|c| c.online()) else {
                self.toast("Connect to the remote computer first", None, true);
                return;
            };
            if !host.providers.contains(&harness) {
                self.toast(
                    "Install this agent on the remote computer, then refresh",
                    None,
                    true,
                );
                return;
            }
            if folder.is_empty() {
                if self.demo.is_some() {
                    self.toast("Remote Scratch is unavailable in demo", None, true);
                    return;
                }
                let token = Uuid::new_v4();
                let scratch_id = Uuid::new_v4();
                if let Some(insp) = self.boards.inspector.as_mut() {
                    insp.starting = Some(token);
                }
                let out = self.workers.outbox();
                let computer_name = dest.clone();
                std::thread::spawn(move || {
                    use interlinked_host::protocol::{Event, Request as HostRequest};
                    let res = crate::computers::ssh::fetch(
                        &dest,
                        HostRequest::Scratch(
                            scratch_id,
                            interlinked_host::scratch::Operation::Create,
                        ),
                    )
                    .and_then(|event| match event {
                        Event::Scratch(report) => Ok(report.path),
                        _ => anyhow::bail!("Update the Interlinked helper on this computer"),
                    })
                    .map_err(|e| format!("{e:#}"));
                    out.send(Message::BoardScratch(Box::new(BoardScratchCreated {
                        token,
                        board_id,
                        card_id,
                        scratch_id,
                        computer: computer_name,
                        choice,
                        immediate,
                        result: res,
                    })));
                });
                return;
            }
            if !crate::computers::is_valid_remote_path(&host.os, &folder) {
                self.toast(
                    "Enter an absolute folder on the remote computer",
                    None,
                    true,
                );
                return;
            }
            let target_location = host.host.location(&folder);
            let use_worktree = !reuse_wt && insp.start_use_worktree;
            if use_worktree {
                if self.demo.is_some() {
                    let simulated = trees::Tree {
                        id: Uuid::new_v4(),
                        main: folder,
                        path: target_location.clone(),
                        branch,
                        cleanup: true,
                    };
                    self.finish_start_card_session(
                        &board_id,
                        &card_id,
                        target_location,
                        None,
                        Some(simulated),
                        choice,
                        immediate,
                    );
                    return;
                }
                let token = Uuid::new_v4();
                if let Some(insp) = self.boards.inspector.as_mut() {
                    insp.starting = Some(token);
                }
                let history = self.workers.history.clone();
                let out = self.workers.outbox();
                let layout = self.worktree_layout;
                let computer_name = dest.clone();
                std::thread::spawn(move || {
                    let res = crate::source::run(
                        &history,
                        &target_location,
                        Request::Trees(trees::Request::Create {
                            branch,
                            base: String::new(),
                            cleanup: true,
                            layout,
                        }),
                    )
                    .and_then(|resp| match resp {
                        Response::Trees(trees::Response::Created(tree)) => Ok(tree),
                        _ => anyhow::bail!("Unexpected worktree response"),
                    })
                    .map_err(|e| format!("{e:#}"));
                    out.send(Message::BoardWorktree(Box::new(WorktreeCreated {
                        token,
                        board_id,
                        card_id,
                        computer: Some(computer_name),
                        choice,
                        immediate,
                        result: res,
                    })));
                });
                return;
            }
            self.finish_start_card_session(
                &board_id,
                &card_id,
                target_location,
                None,
                None,
                choice,
                immediate,
            );
            return;
        }

        let use_worktree = !reuse_wt && insp.start_use_worktree && is_git_repo(&folder);

        // If no folder is configured (e.g., Visma administration), spin up a Scratch workspace folder.
        let target_folder = if folder.is_empty() {
            let id = Uuid::new_v4();
            match interlinked_host::scratch::run(
                self.history(),
                id,
                interlinked_host::scratch::Operation::Create,
            ) {
                Ok(created) => {
                    self.finish_start_card_session(
                        &board_id,
                        &card_id,
                        created.path,
                        Some(id),
                        None,
                        choice,
                        immediate,
                    );
                    return;
                }
                Err(e) => {
                    self.toast(
                        "Couldn't prepare workspace folder",
                        Some(e.to_string()),
                        true,
                    );
                    return;
                }
            }
        } else {
            folder
        };

        if !Path::new(&target_folder).is_absolute() {
            self.toast("Choose an absolute target folder", None, true);
            return;
        }
        if !self.demo_path(Path::new(&target_folder)) {
            self.toast("Choose a folder inside the demo workspace", None, true);
            return;
        }

        if use_worktree {
            if self.demo.is_some() {
                // Demo mode simulates a managed worktree cleanly without running git outside fixtures.
                let simulated = trees::Tree {
                    id: Uuid::new_v4(),
                    main: target_folder.clone(),
                    path: target_folder,
                    branch,
                    cleanup: true,
                };
                self.finish_start_card_session(
                    &board_id,
                    &card_id,
                    simulated.path.clone(),
                    None,
                    Some(simulated),
                    choice,
                    immediate,
                );
                return;
            }
            let token = Uuid::new_v4();
            if let Some(insp) = self.boards.inspector.as_mut() {
                insp.starting = Some(token);
            }
            let history = self.workers.history.clone();
            let out = self.workers.outbox();
            let layout = self.worktree_layout;
            std::thread::spawn(move || {
                let res = source::execute(
                    &history,
                    &target_folder,
                    Request::Trees(trees::Request::Create {
                        branch,
                        base: String::new(),
                        cleanup: true,
                        layout,
                    }),
                )
                .and_then(|resp| match resp {
                    Response::Trees(trees::Response::Created(tree)) => Ok(tree),
                    _ => anyhow::bail!("Unexpected worktree response"),
                })
                .map_err(|e| format!("{e:#}"));
                out.send(Message::BoardWorktree(Box::new(WorktreeCreated {
                    token,
                    board_id,
                    card_id,
                    computer: None,
                    choice,
                    immediate,
                    result: res,
                })));
            });
            return;
        }

        self.finish_start_card_session(
            &board_id,
            &card_id,
            target_folder,
            None,
            None,
            choice,
            immediate,
        );
    }

    pub fn board_worktree_created(&mut self, event: WorktreeCreated) {
        if let Some(insp) = self.boards.inspector.as_mut() {
            if insp.starting == Some(event.token) {
                insp.starting = None;
            }
        }
        match event.result {
            Ok(mut tree) => {
                if let Some(dest) = event.computer.as_deref() {
                    tree.path = location_for(Some(dest), &tree.path);
                }
                self.finish_start_card_session(
                    &event.board_id,
                    &event.card_id,
                    tree.path.clone(),
                    None,
                    Some(tree),
                    event.choice,
                    event.immediate,
                );
            }
            Err(err) => {
                self.toast("Couldn't create worktree", Some(err), true);
            }
        }
    }

    pub fn board_scratch_created(&mut self, event: BoardScratchCreated) {
        if let Some(insp) = self.boards.inspector.as_mut() {
            if insp.starting == Some(event.token) {
                insp.starting = None;
            }
        }
        match event.result {
            Ok(path) => {
                let location = location_for(Some(&event.computer), &path);
                self.finish_start_card_session(
                    &event.board_id,
                    &event.card_id,
                    location,
                    Some(event.scratch_id),
                    None,
                    event.choice,
                    event.immediate,
                );
            }
            Err(err) => {
                self.toast("Couldn't prepare workspace folder", Some(err), true);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_start_card_session(
        &mut self,
        board_id: &str,
        card_id: &str,
        cwd: String,
        scratch_id: Option<Uuid>,
        worktree: Option<trees::Tree>,
        choice: Choice,
        immediate: bool,
    ) {
        let Some((board, card)) = self.boards.find_card(card_id) else {
            return;
        };
        let title = card.title.trim().to_owned();
        let prompt = card_prompt(board, card, crate::computers::split(&cwd).is_some());
        let images: Vec<PathBuf> = card.images.iter().map(|image| image.path.clone()).collect();
        let in_backlog = board
            .columns
            .iter()
            .find(|c| c.id == card.column_id)
            .is_some_and(|c| c.kind == ColumnKind::Backlog);
        let in_progress_id = board.in_progress_column().map(|c| c.id.clone());
        let had_sessions = !card.sessions.is_empty();
        let now = self.now_ms();

        if let Some(tree) = worktree {
            let id_str = tree.id.to_string();
            let _ = self.boards.store.set_card_worktree(
                card_id,
                Some(&id_str),
                Some(&tree.path),
                Some(&tree.branch),
                now,
            );
        }

        let key = self.create_local(cwd.clone(), choice, None, None, None, prompt);
        self.set_initial_title(&key, &title);
        if !images.is_empty() {
            self.attach_files(&key, images);
        }
        if let Some(id) = scratch_id {
            self.mark_scratch(cwd, Some(id));
        }

        if let Err(e) =
            self.boards
                .store
                .attach_session(card_id, key.harness, &key.id, !had_sessions, now)
        {
            self.toast(
                "Started session, but couldn't link card",
                Some(e.to_string()),
                true,
            );
        }

        if in_backlog {
            if let Some(col_id) = in_progress_id {
                let _ = self.boards.store.move_card(card_id, &col_id, 0, now);
            }
        }
        self.boards.reload();
        self.boards.return_board = Some(board_id.to_owned());
        self.boards.return_card = Some(card_id.to_owned());
        self.boards.active_board = None;
        self.boards.inspector = None;

        if immediate {
            self.send_prompt(&key);
        }
    }

    pub fn attach_session_to_card(&mut self, card_id: &str, key: &SessionKey, make_primary: bool) {
        if let Err(e) = self.boards.store.attach_session(
            card_id,
            key.harness,
            &key.id,
            make_primary,
            self.now_ms(),
        ) {
            self.toast("Couldn't attach session", Some(e.to_string()), true);
            return;
        }
        self.boards.reload();
        if let Some(insp) = self.boards.inspector.as_mut() {
            insp.attach_open = false;
            insp.attach_query = TextEdit::new("");
        }
    }

    pub fn promote_card_primary_session(&mut self, card_id: &str, key: &SessionKey) {
        if let Err(e) =
            self.boards
                .store
                .set_primary_session(card_id, key.harness, &key.id, self.now_ms())
        {
            self.toast("Couldn't set primary session", Some(e.to_string()), true);
            return;
        }
        self.boards.reload();
    }

    pub fn detach_session_from_card(&mut self, card_id: &str, key: &SessionKey) {
        if let Err(e) =
            self.boards
                .store
                .detach_session(card_id, key.harness, &key.id, self.now_ms())
        {
            self.toast("Couldn't unlink session", Some(e.to_string()), true);
            return;
        }
        self.boards.reload();
    }

    pub fn boards_rebind_session(&mut self, old: &SessionKey, native: &SessionKey) {
        if old.harness != native.harness {
            return;
        }
        if let Ok(true) = self
            .boards
            .store
            .rebind_session(old.harness, &old.id, &native.id)
        {
            self.boards.reload();
        }
    }

    pub fn open_link_session_picker(&mut self, key: SessionKey) {
        self.blur_composer();
        if self.boards.list.is_empty() {
            self.open_board_editor(None);
            self.toast("Create a board first to link sessions", None, false);
            return;
        }
        let selected_board = self
            .boards
            .active_board
            .clone()
            .or_else(|| self.boards.return_board.clone())
            .or_else(|| self.boards.list.first().map(|b| b.id.clone()));
        let mut query = TextEdit::new("");
        query.focused = true;
        self.boards.link_picker = Some(LinkSessionPicker {
            session_key: key,
            query,
            selected_board,
        });
    }

    pub fn link_session_as_new_card(&mut self, board_id: &str, key: &SessionKey) {
        let Some(board) = self.boards.board(board_id) else {
            return;
        };
        let col_id = board
            .in_progress_column()
            .or_else(|| board.backlog_column())
            .map(|c| c.id.clone());
        let Some(col_id) = col_id else {
            return;
        };
        let title = self
            .catalog
            .any(key)
            .map(|e| e.title.clone())
            .unwrap_or_else(|| "Linked session".into());
        let now = self.now_ms();
        match self
            .boards
            .store
            .create_card(board_id, &col_id, &title, "", None, true, now)
        {
            Ok(card) => {
                let _ = self
                    .boards
                    .store
                    .attach_session(&card.id, key.harness, &key.id, true, now);
                self.boards.link_picker = None;
                self.boards.reload();
                self.toast("Created card and linked session", Some(title), false);
            }
            Err(e) => self.toast("Couldn't create card", Some(e.to_string()), true),
        }
    }

    pub fn cleanup_card_sessions_and_worktree(&mut self, card_id: &str) {
        let Some((_, card)) = self.boards.find_card(card_id) else {
            return;
        };
        let keys: Vec<SessionKey> = card.sessions.iter().map(session_key).collect();
        if keys.iter().any(|k| self.running(k)) {
            self.toast(
                "Wait for running sessions on this card to finish",
                None,
                true,
            );
            return;
        }

        let worktree_id = card
            .worktree_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let worktree_path = card.worktree_path.clone();

        // Discard unsent local drafts immediately.
        let mut archived_count = 0usize;
        let mut to_archive = Vec::new();
        let mut remote_archive = Vec::new();
        for key in &keys {
            if self.work.local(key) {
                self.discard_local(key);
                archived_count += 1;
            } else if let Some(entry) = self.catalog.live().get(key) {
                if self.supports(key, SessionOperation::Archive) {
                    if let Ok(Some(route)) = self.session_route(key) {
                        if let Ok(request) = route.archive_request(self.pairs.pair(key), true) {
                            remote_archive.push((
                                entry.meta.id.clone(),
                                route.host.destination,
                                request,
                            ));
                        }
                    } else {
                        to_archive.push((entry.meta.clone(), self.pairs.pair(key).cloned()));
                    }
                }
            }
        }

        let card_id_owned = card_id.to_owned();
        let demo = self.demo.is_some();
        if to_archive.is_empty() && remote_archive.is_empty() && worktree_id.is_none() {
            if archived_count > 0 {
                self.toast("Cleaned up local drafts", None, false);
            } else {
                self.toast("Nothing active to archive or clean up", None, false);
            }
            return;
        }

        let token = Uuid::new_v4();
        if let Some(insp) = self.boards.inspector.as_mut() {
            if insp.card_id == card_id {
                insp.cleaning = Some(token);
            }
        }
        let history = self.workers.history.clone();
        let out = self.workers.outbox();
        let drafts_saved = self.work.checkpoint();
        std::thread::spawn(move || {
            let mut errors = Vec::new();
            for (meta, pair) in to_archive {
                if let Err(e) = crate::actions::move_group(&history, &meta, pair.as_ref(), true) {
                    errors.push(format!("{}: {e}", meta.id));
                }
            }
            for (id, dest, request) in remote_archive {
                if !demo {
                    let result = crate::computers::ssh::fetch(&dest, request).and_then(|event| {
                        anyhow::ensure!(
                            matches!(event, interlinked_host::protocol::Event::Archived),
                            "Unexpected archive response"
                        );
                        Ok(())
                    });
                    if let Err(e) = result {
                        errors.push(format!("{id}: {e:#}"));
                    }
                }
            }
            if let Some(id) = worktree_id.filter(|_| !demo) {
                let removed = if let Some(remote) = worktree_path
                    .as_deref()
                    .filter(|p| crate::computers::split(p).is_some())
                {
                    drafts_saved
                        .recv()
                        .map_err(anyhow::Error::from)
                        .and_then(|res| res.map_err(anyhow::Error::msg))
                        .and_then(|()| {
                            crate::source::run(
                                &history,
                                remote,
                                Request::Trees(trees::Request::Remove { id }),
                            )
                            .map(|_| ())
                        })
                } else {
                    remove_card_worktree(&history, &drafts_saved, id)
                };
                if let Err(e) = removed {
                    errors.push(format!("Worktree: {e:#}"));
                }
            }
            let result = if errors.is_empty() {
                Ok(())
            } else {
                Err(errors.join(" · "))
            };
            out.send(Message::BoardCleanup(Box::new(WorktreeRemoved {
                token,
                card_id: card_id_owned,
                result,
            })));
        });
    }

    pub fn board_cleanup_finished(&mut self, event: WorktreeRemoved) {
        if let Some(insp) = self.boards.inspector.as_mut() {
            if insp.cleaning == Some(event.token) {
                insp.cleaning = None;
            }
        }
        match event.result {
            Ok(()) => {
                let _ = self.boards.store.set_card_worktree(
                    &event.card_id,
                    None,
                    None,
                    None,
                    self.now_ms(),
                );
                self.boards.reload();
                self.workers.refresh_catalog(self.scope);
                self.toast("Archived sessions and cleaned up worktree", None, false);
            }
            Err(err) => {
                self.workers.refresh_catalog(self.scope);
                self.toast("Cleanup partially completed", Some(err), true);
            }
        }
    }

    // --- Pointer drag-and-drop across and within columns ---

    pub fn update_card_drag(&mut self, card_id: &str, dx: f32, dy: f32) {
        let Some(board) = self.boards.active() else {
            return;
        };
        let col_ids: Vec<String> = board.columns.iter().map(|c| c.id.clone()).collect();
        let col_lens: Vec<usize> = col_ids
            .iter()
            .map(|cid| board.cards_in_column(cid).len())
            .collect();
        let initial = if self
            .boards
            .drag
            .as_ref()
            .is_some_and(|d| d.card_id == card_id)
        {
            None
        } else {
            let Some(card) = board.cards.iter().find(|c| c.id == card_id) else {
                return;
            };
            let Some(col_idx) = board.columns.iter().position(|c| c.id == card.column_id) else {
                return;
            };
            let cards = board.cards_in_column(&card.column_id);
            let card_idx = cards
                .iter()
                .position(|c| c.id == card_id)
                .unwrap_or_default();
            Some(CardDrag {
                card_id: card_id.to_owned(),
                source_col: card.column_id.clone(),
                source_col_index: col_idx,
                source_card_index: card_idx,
                hover_col: card.column_id.clone(),
                hover_index: card_idx,
            })
        };
        if let Some(init) = initial {
            self.boards.drag = Some(init);
        }
        let Some(drag) = self.boards.drag.as_mut() else {
            return;
        };
        if col_ids.is_empty() {
            return;
        }
        let col_stride = COLUMN_WIDTH + COLUMN_GAP;
        let col_delta = (dx / col_stride).round() as isize;
        let target_col_idx = drag
            .source_col_index
            .saturating_add_signed(col_delta)
            .min(col_ids.len() - 1);
        let target_col_id = &col_ids[target_col_idx];
        let target_len = col_lens[target_col_idx];
        let row_delta = (dy / 84.0).round() as isize;
        let base_idx = if target_col_id == &drag.source_col {
            drag.source_card_index
        } else {
            drag.source_card_index.min(target_len)
        };
        let max_idx = if target_col_id == &drag.source_col {
            target_len.saturating_sub(1)
        } else {
            target_len
        };
        drag.hover_col = target_col_id.clone();
        drag.hover_index = base_idx.saturating_add_signed(row_delta).min(max_idx);
    }

    pub fn finish_card_drag(&mut self) {
        let Some(drag) = self.boards.drag.take() else {
            return;
        };
        if drag.hover_col == drag.source_col && drag.hover_index == drag.source_card_index {
            return;
        }
        self.move_card_to_column(&drag.card_id, &drag.hover_col, drag.hover_index);
    }

    // --- Board keyboard navigation ---

    pub fn handle_board_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.boards.editor.is_some() {
            if event.key == Key::Escape {
                self.boards.editor = None;
                return true;
            }
            return false;
        }
        if self.boards.capture.is_some() {
            if event.key == Key::Escape {
                self.boards.capture = None;
                return true;
            }
            return false;
        }
        if self.boards.link_picker.is_some() {
            if event.key == Key::Escape {
                self.boards.link_picker = None;
                return true;
            }
            return false;
        }
        if self.boards.import.is_some() {
            if event.key == Key::Escape {
                self.boards.import = None;
                return true;
            }
            return false;
        }
        if event.key == Key::Escape && self.boards.inspector.is_some() {
            self.close_card_inspector();
            return true;
        }
        if self.boards.active_board.is_none() {
            return false;
        }
        if event.key == Key::Escape {
            if self.boards.column_rename.is_some() {
                self.boards.column_rename = None;
                return true;
            }
            if self.boards.column_add.is_some() {
                self.boards.column_add = None;
                return true;
            }
            if self.boards.inspector.is_some() {
                self.close_card_inspector();
                return true;
            }
            return false;
        }
        if tx.text_focused() {
            return false;
        }

        let Some(board) = self.boards.active() else {
            return false;
        };

        // 'n' focuses the Backlog quick-add input.
        if matches!(&event.key, Key::Text(t) if t == "n") && !event.mods.cmd && !event.mods.ctrl {
            self.boards.quick_add.focused = true;
            return true;
        }

        // Enter opens the selected card in the card drawer.
        if event.key == Key::Enter && !event.mods.cmd {
            if let Some(card_id) = self.boards.selected_card.clone() {
                self.open_card_inspector(&card_id, false);
                return true;
            }
        }

        // Space or Cmd+Enter opens or starts the selected card's primary Session.
        if (matches!(&event.key, Key::Text(t) if t == " ") && !event.mods.cmd)
            || (event.key == Key::Enter && event.mods.cmd)
        {
            if let Some(card_id) = self.boards.selected_card.clone() {
                self.open_or_start_card(&card_id);
                return true;
            }
        }

        // Shift + arrows/hjkl moves the selected card; plain arrows/hjkl navigates selection.
        let dir = match &event.key {
            Key::Left => Some((-1isize, 0isize)),
            Key::Right => Some((1, 0)),
            Key::Up => Some((0, -1)),
            Key::Down => Some((0, 1)),
            Key::Text(t) if !event.mods.cmd => match t.as_str() {
                "h" | "H" => Some((-1, 0)),
                "l" | "L" => Some((1, 0)),
                "k" | "K" => Some((0, -1)),
                "j" | "J" => Some((0, 1)),
                _ => None,
            },
            _ => None,
        };
        let Some((dx, dy)) = dir else {
            return false;
        };
        let moving = event.mods.shift
            || matches!(&event.key, Key::Text(t) if matches!(t.as_str(), "H" | "J" | "K" | "L"));

        let columns: Vec<(String, Vec<String>)> = board
            .columns
            .iter()
            .map(|c| {
                (
                    c.id.clone(),
                    board
                        .cards_in_column(&c.id)
                        .into_iter()
                        .map(|card| card.id.clone())
                        .collect(),
                )
            })
            .collect();
        if columns.is_empty() {
            return true;
        }
        let current = self.boards.selected_card.as_deref().and_then(|sel| {
            columns.iter().enumerate().find_map(|(ci, (_, cards))| {
                cards.iter().position(|id| id == sel).map(|ri| (ci, ri))
            })
        });
        let Some((ci, ri)) = current else {
            self.boards.selected_card =
                columns.iter().find_map(|(_, cards)| cards.first().cloned());
            return true;
        };

        if moving {
            let card_id = columns[ci].1[ri].clone();
            if dx != 0 {
                let target_ci = ci
                    .saturating_add_signed(dx)
                    .min(columns.len().saturating_sub(1));
                if target_ci != ci {
                    let target_col = &columns[target_ci].0;
                    self.move_card_to_column(&card_id, target_col, 0);
                }
            } else if dy != 0 {
                let len = columns[ci].1.len();
                let target_ri = ri.saturating_add_signed(dy).min(len.saturating_sub(1));
                if target_ri != ri {
                    let target_col = &columns[ci].0;
                    self.move_card_to_column(&card_id, target_col, target_ri);
                }
            }
            return true;
        }

        if dy != 0 {
            let cards = &columns[ci].1;
            if !cards.is_empty() {
                let next_ri = ri.saturating_add_signed(dy).min(cards.len() - 1);
                let next_id = cards[next_ri].clone();
                self.select_card(next_id.clone());
                if self.boards.inspector.is_some() {
                    self.open_card_inspector(&next_id, false);
                }
            }
        } else if dx != 0 {
            let mut next_ci = ci as isize + dx;
            while next_ci >= 0 && (next_ci as usize) < columns.len() {
                let cards = &columns[next_ci as usize].1;
                if !cards.is_empty() {
                    let next_ri = ri.min(cards.len() - 1);
                    let next_id = cards[next_ri].clone();
                    self.select_card(next_id.clone());
                    if self.boards.inspector.is_some() {
                        self.open_card_inspector(&next_id, false);
                    }
                    break;
                }
                next_ci += dx;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_app;

    #[test]
    fn a_discarded_draft_releases_the_worktree_of_its_card() {
        let mut app = demo_app(false);
        let root = app.demo.as_ref().unwrap().path().join("fresh-repo");
        std::fs::create_dir(&root).unwrap();
        for args in [
            &["init", "--initial-branch=main"][..],
            &[
                "-c",
                "user.name=Example",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-m",
                "base",
            ],
        ] {
            let output = std::process::Command::new("git")
                .current_dir(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        }
        let created = source::execute(
            app.history(),
            root.to_str().unwrap(),
            Request::Trees(trees::Request::Create {
                branch: "board/idea".into(),
                base: String::new(),
                cleanup: true,
                layout: trees::Layout::default(),
            }),
        )
        .unwrap();
        let Response::Trees(trees::Response::Created(tree)) = created else {
            panic!("{created:?}")
        };
        let choice = Choice::default_for(Harness::Codex);
        let draft = app.create_local(tree.path.clone(), choice, None, None, None, "Idea".into());
        let remove = |app: &App| {
            let saved = app.work.checkpoint();
            remove_card_worktree(app.history(), &saved, tree.id)
        };
        assert!(remove(&app).unwrap_err().to_string().contains("draft"));

        app.discard_local(&draft);
        remove(&app).unwrap();
        assert!(!Path::new(&tree.path).exists());
        remove(&app).unwrap();
    }

    #[test]
    fn quick_add_capture_drag_and_start_flow_work_end_to_end() {
        let mut app = demo_app(false);
        app.seed_demo_boards();
        assert_eq!(app.boards.list.len(), 3);

        let interlinked_id = app.boards.list[0].id.clone();
        app.open_board(interlinked_id.clone());
        assert_eq!(
            app.boards.active_board.as_deref(),
            Some(interlinked_id.as_str())
        );

        // Inline Backlog quick-add prepends to Backlog and keeps focus for brain-dumping.
        app.boards.quick_add = TextEdit::new("Polish drag drop targets");
        app.submit_backlog_quick_add();
        assert!(app.boards.quick_add.focused);
        assert!(app.boards.quick_add.text.is_empty());

        let board = app.boards.active().unwrap();
        let backlog_id = board.backlog_column().unwrap().id.clone();
        let in_progress_id = board.in_progress_column().unwrap().id.clone();
        let top_card = board.cards_in_column(&backlog_id)[0].clone();
        assert_eq!(top_card.title, "Polish drag drop targets");

        // A longer idea stays whole in the notes, under a title the model writes.
        let visma_id = app.boards.list[1].id.clone();
        let saved_name = app
            .capture_idea(&visma_id, "Send Q1 receipts\nInclude travel expenses")
            .unwrap();
        assert_eq!(saved_name, "Visma administration");
        app.drain();
        let visma = app.boards.board(&visma_id).unwrap();
        let visma_backlog = visma.backlog_column().unwrap().id.clone();
        let captured = visma.cards_in_column(&visma_backlog)[0];
        assert_eq!(captured.title, "Send Q1 receipts Include travel expenses");
        assert_eq!(captured.notes, "Send Q1 receipts\nInclude travel expenses");
        let visma_card_id = captured.id.clone();

        // Pointer drag moves a card from Backlog to In Progress.
        app.update_card_drag(&top_card.id, COLUMN_WIDTH + COLUMN_GAP, 0.0);
        app.finish_card_drag();
        let moved = app.boards.find_card(&top_card.id).unwrap().1;
        assert_eq!(moved.column_id, in_progress_id);

        // Column customization: add, rename, move, delete.
        app.boards.column_add = Some(TextEdit::new("QA"));
        app.submit_add_column();
        let qa_col = app
            .boards
            .active()
            .unwrap()
            .columns
            .last()
            .unwrap()
            .id
            .clone();
        app.begin_rename_column(&qa_col, "QA");
        app.boards.column_rename.as_mut().unwrap().1 = TextEdit::new("Testing");
        app.submit_rename_column();
        assert_eq!(
            app.boards.active().unwrap().columns.last().unwrap().name,
            "Testing"
        );
        app.move_column_by(&qa_col, -1);
        app.delete_column(&qa_col);
        assert_eq!(app.boards.active().unwrap().columns.len(), 4);

        // Starting a card from Visma (zero folders) falls back cleanly to a Scratch workspace,
        // creates a Draft pre-filled with title+notes, links the session, auto-moves to In Progress,
        // and exposes the return-to-board pill.
        app.open_board(visma_id.clone());
        app.open_card_inspector(&visma_card_id, true);
        app.start_card_session(false);

        let started_key = app.selected.clone().expect("session opened");
        assert!(app.boards.active_board.is_none());
        assert_eq!(
            app.return_board_for_toolbar().map(|(b, _)| b.id.as_str()),
            Some(visma_id.as_str())
        );
        assert_eq!(
            app.active_session_card().map(|(_, c)| c.id.as_str()),
            Some(visma_card_id.as_str())
        );
        assert!(app.composers[&started_key]
            .draft
            .text
            .contains("Send Q1 receipts"));
        assert!(app.composers[&started_key]
            .draft
            .text
            .contains("Include travel expenses"));

        // Rebinding draft session key to a native ID preserves the card link.
        let native_key = SessionKey {
            harness: started_key.harness,
            id: "native-visma-session".into(),
        };
        app.boards_rebind_session(&started_key, &native_key);
        let (_, updated_card) = app.boards.find_card(&visma_card_id).unwrap();
        assert_eq!(
            updated_card.primary_session().unwrap().session_id,
            "native-visma-session"
        );
        let visma = app.boards.board(&visma_id).unwrap();
        assert_eq!(
            updated_card.column_id,
            visma.in_progress_column().unwrap().id
        );

        // Back-to-board returns cleanly to Visma administration with that card active.
        assert!(app.back_to_board());
        assert_eq!(app.boards.active_board.as_deref(), Some(visma_id.as_str()));
        assert_eq!(
            app.boards.selected_card.as_deref(),
            Some(visma_card_id.as_str())
        );
    }

    #[test]
    fn board_and_inspector_render_headlessly_without_panicking() {
        let mut rt = rune::App::new(crate::spec(|| {
            let mut app = demo_app(false);
            app.seed_demo_boards();
            let id = app.boards.list[0].id.clone();
            app.open_board(id);
            app
        }))
        .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        rt.frame(1.0 / 60.0);
        rt.update(|s, _| {
            let cid = s.boards.active().unwrap().cards[0].id.clone();
            s.open_card_inspector(&cid, true);
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.boards.inspector.is_some());
    }

    const WINDOW: (f32, f32) = (1280., 820.);

    fn linked_session(app: &App) -> (SessionKey, String) {
        let card = app.boards.list[0]
            .cards
            .iter()
            .find(|c| !c.sessions.is_empty())
            .expect("a demo card with a session");
        (session_key(&card.sessions[0]), card.id.clone())
    }

    #[test]
    fn right_click_moves_the_session_on_the_card() {
        let mut rt = rune::App::new(crate::spec(|| demo_app(false)))
            .headless_runtime(WINDOW, rune::Env::new(true, 1.));
        rt.state.seed_demo_boards();
        let (key, card) = linked_session(&rt.state);
        rt.update(|s, _| {
            s.open_board(s.boards.list[0].id.clone());
            s.boards.inspector_layout = InspectorLayout::Side;
            s.open_card_inspector(&card, false);
        });
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let (x, y) = rt.find(&format!("card-session/{}", key.row_key())).unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.);
        rt.resolve_popup(Some("repath")).unwrap();
        assert!(
            matches!(&rt.state.dialog, Some(crate::state::Dialog::Repath {key: target, ..}) if target == &key)
        );
    }

    #[test]
    fn missing_worktree_offers_the_card_folder_before_moving() {
        let mut rt = rune::App::new(crate::spec(|| demo_app(false)))
            .headless_runtime(WINDOW, rune::Env::new(true, 1.));
        rt.state.seed_demo_boards();
        let (key, card) = linked_session(&rt.state);
        let original = rt
            .state
            .catalog
            .get(&key)
            .unwrap()
            .meta
            .path
            .clone()
            .unwrap();
        let destination = rt.state.demo.as_ref().unwrap().path().join("moved");
        assert!(rt.state.demo_path(Path::new(&original)));
        std::fs::rename(&original, &destination).unwrap();
        let destination = destination.to_str().unwrap();
        rt.update(|s, _| {
            let board = &mut s.boards.list[0];
            let linked = board.cards.iter_mut().find(|c| c.id == card).unwrap();
            linked.worktree_path = None;
            linked.folder_override = Some(destination.to_owned());
            s.open_or_start_card(&card);
        });
        drain_until(&mut rt.state, |s| s.card_relocation_target(&key).is_some());
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let (x, y) = rt.find("relocate-card-session").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.);
        let expected = rt.state.display_path(destination);
        assert!(
            matches!(&rt.state.dialog, Some(crate::state::Dialog::Repath {key: target, edit, ..}) if target == &key && edit.text == expected)
        );
        assert_eq!(
            rt.state.catalog.get(&key).unwrap().meta.path.as_ref(),
            Some(&original)
        );
    }

    #[test]
    fn the_drawer_moves_between_edges_and_remembers_edge_and_size() {
        let mut app = demo_app(false);
        app.seed_demo_boards();
        app.open_board(app.boards.list[0].id.clone());
        assert!(app.show_or_move_card_drawer());
        assert_eq!(app.boards.inspector_layout, InspectorLayout::Bottom);

        app.boards.inspector.as_mut().unwrap().notes = TextEdit::new("half-typed");
        assert!(app.show_or_move_card_drawer());
        assert_eq!(app.boards.inspector_layout, InspectorLayout::Side);
        assert_eq!(
            app.boards.inspector.as_ref().unwrap().notes.text,
            "half-typed"
        );

        app.boards.resize_drawer(470., WINDOW);
        app.save_view_settings();
        let desktop = app.settings.section("desktop");
        assert_eq!(desktop["card_drawer"], "side");
        assert_eq!(desktop["card_drawer_width"], 470.);
        assert_eq!(app.boards.drawer_height, DEFAULT_DRAWER_HEIGHT);
    }

    #[test]
    fn the_drawer_always_leaves_room_for_the_board() {
        let mut app = demo_app(false);
        app.boards.resize_drawer(5000., WINDOW);
        assert_eq!(app.boards.drawer_size(WINDOW), 820. * MAX_DRAWER_SHARE);
        app.boards.inspector_layout = InspectorLayout::Side;
        app.boards.resize_drawer(5000., WINDOW);
        assert_eq!(app.boards.drawer_size(WINDOW), 1280. * MAX_SIDE_SHARE);
        assert_eq!(app.boards.drawer_size((720., 480.)), 720. * MAX_SIDE_SHARE);
        app.boards.resize_drawer(0., WINDOW);
        assert_eq!(app.boards.drawer_size(WINDOW), MIN_SIDE_WIDTH);
    }

    #[test]
    fn the_drawer_follows_the_session_in_view() {
        let mut app = demo_app(false);
        app.seed_demo_boards();
        let (linked, card_id) = linked_session(&app);
        let unlinked = app
            .catalog
            .live()
            .entries()
            .map(|e| e.key())
            .find(|key| app.boards.board_for_session(key).is_none())
            .expect("a session without a card");

        app.select(linked);
        assert!(app.show_or_move_card_drawer());
        assert_eq!(app.boards.inspector.as_ref().unwrap().card_id, card_id);

        app.select(unlinked);
        assert!(app.boards.inspector.is_none());
        assert!(!app.show_or_move_card_drawer());
    }

    #[test]
    fn card_edits_are_saved_once_typing_pauses() {
        let mut app = demo_app(false);
        app.seed_demo_boards();
        let card_id = app.boards.list[0].cards[0].id.clone();
        app.open_card_inspector(&card_id, false);
        let inspector = app.boards.inspector.as_mut().unwrap();
        inspector.notes = TextEdit::new("Written while the drawer stays open");
        inspector.edited_at = Some(10.);
        let notes = |app: &App| app.boards.find_card(&card_id).unwrap().1.notes.clone();

        assert!(app.poll_card_autosave(10.1).is_some());
        assert_ne!(notes(&app), "Written while the drawer stays open");
        assert!(app.poll_card_autosave(11.).is_none());
        assert_eq!(notes(&app), "Written while the drawer stays open");
    }

    fn copied_picture() -> rune::ClipboardContent {
        rune::ClipboardContent::default()
            .with_image(rune::ClipboardImage::from_rgba(2, 1, &[200; 8]).unwrap())
    }

    fn drain_until(app: &mut App, done: impl Fn(&App) -> bool) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while !done(app) {
            assert!(std::time::Instant::now() < until, "no reply from a worker");
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.drain();
        }
    }

    #[test]
    fn a_picture_pasted_into_the_notes_shows_up_on_the_card() {
        let mut rt = rune::App::new(crate::spec(|| {
            let mut app = demo_app(false);
            app.seed_demo_boards();
            app.open_board(app.boards.list[0].id.clone());
            app.show_or_move_card_drawer();
            app.boards.inspector.as_mut().unwrap().notes.focused = true;
            app
        }))
        .headless_runtime(WINDOW, rune::Env::new(true, 1.));
        rt.frame(1. / 60.);
        let card_id = rt.state.boards.inspector.as_ref().unwrap().card_id.clone();
        let images = |app: &App| app.boards.find_card(&card_id).unwrap().1.images.clone();

        rt.paste_content(rune::ClipboardContent::new("just text"));
        rt.frame(1. / 60.);
        let notes = &rt.state.boards.inspector.as_ref().unwrap().notes.text;
        assert!(notes.contains("just text"));
        assert!(images(&rt.state).is_empty());

        rt.paste_content(copied_picture());
        rt.frame(1. / 60.);
        rt.update(|s, _| drain_until(s, |s| !images(s).is_empty()));
        let image = images(&rt.state).remove(0);
        assert_eq!(image.name, PASTED_IMAGE_NAME);
        rt.frame(1. / 60.);
        rt.update(|s, _| {
            drain_until(s, |s| {
                s.boards
                    .thumbnails
                    .get(&image.path, &s.workers.outbox())
                    .is_some()
            })
        });
        rt.frame(1. / 60.);
        let tile = format!("card-image/{}", image.id);
        assert!(rt.presented(tile.as_str()).is_some());

        rt.update(|s, _| s.remove_card_image(&image.id));
        assert_eq!(images(&rt.state).len(), 1);
        rt.update(|s, _| s.remove_card_image(&image.id));
        assert!(images(&rt.state).is_empty());
    }

    #[test]
    fn a_picture_pasted_on_the_board_goes_to_the_selected_card() {
        let mut app = demo_app(false);
        app.seed_demo_boards();
        assert!(!app.paste_card_images(&copied_picture()));
        app.open_board(app.boards.list[0].id.clone());
        let card_id = app.boards.list[0].cards[1].id.clone();
        app.boards.selected_card = Some(card_id.clone());
        assert!(app.paste_card_images(&copied_picture()));
        drain_until(&mut app, |s| s.boards.inspector.is_some());
        assert_eq!(app.boards.inspector.as_ref().unwrap().card_id, card_id);
        assert_eq!(app.boards.find_card(&card_id).unwrap().1.images.len(), 1);
    }

    #[test]
    fn text_copied_with_a_picture_of_itself_pastes_as_text() {
        let cells = rune::ClipboardContent::new("a\tb")
            .with_image(rune::ClipboardImage::from_rgba(1, 1, &[0; 4]).unwrap());
        assert!(pasted_images(&cells).is_empty());
        let files = rune::ClipboardContent::new("shot.PNG")
            .with_files(["/tmp/shot.PNG".into(), "/tmp/notes.txt".into()]);
        assert!(matches!(
            pasted_images(&files).as_slice(),
            [NewImage::File(path)] if path.ends_with("shot.PNG")
        ));
    }

    #[test]
    fn starting_a_card_hands_its_images_and_id_to_the_agent() {
        let mut app = demo_app(false);
        app.seed_demo_boards();
        let board_id = app.boards.list[1].id.clone();
        let card = app.boards.list[1].cards[0].clone();
        let now = app.now_ms();
        let png = copied_picture().image().unwrap().png().to_vec();
        let image = app
            .boards
            .store
            .add_card_image(&card.id, "mockup.png", &png, now)
            .unwrap();
        app.boards.reload();
        app.open_board(board_id);
        app.open_card_inspector(&card.id, true);
        app.start_card_session(false);

        let draft = &app.composers[app.selected.as_ref().unwrap()].record.draft;
        assert_eq!(draft.files, [image.path]);
        let shown = format!("ah card show {}", &card.id[..8]);
        let typed = &app.composers[app.selected.as_ref().unwrap()].draft.text;
        assert!(typed.starts_with(&card.title) && typed.contains(&shown));
    }

    #[test]
    fn starting_a_card_gives_the_new_session_the_cards_title_and_persists_it() {
        use crate::runner::Update;

        let mut app = demo_app(false);
        app.seed_demo_boards();
        let board_id = app.boards.list[0].id.clone();
        let card = app.boards.list[0].cards[0].clone();
        let target = app
            .catalog
            .live()
            .entries()
            .find(|e| e.meta.harness == Harness::Codex)
            .expect("a demo Codex session")
            .key();

        app.open_board(board_id);
        app.open_card_inspector(&card.id, true);
        app.boards.inspector.as_mut().unwrap().start_harness = Harness::Codex;
        app.start_card_session(false);

        let local = app.selected.clone().expect("session opened");
        assert!(app.work.local(&local));
        assert_eq!(app.pending_rename(&local), Some(card.title.as_str()));
        assert_eq!(
            app.catalog.get(&local).map(|e| e.title.as_str()),
            Some(card.title.as_str())
        );
        assert_eq!(
            app.open.as_ref().and_then(|o| o.meta.title()),
            Some(card.title.as_str())
        );
        assert!(
            app.toasts.is_empty(),
            "starting a card should not toast a queued rename"
        );

        app.work.flush().unwrap();
        let restored = crate::workspace::Workspace::load(&app.roots.data_dir, app.workers.outbox());
        let saved = &restored.records[&local.row_key()];
        assert_eq!(saved.pending_rename.as_deref(), Some(card.title.as_str()));
        assert!(saved.pending_rename_silent);

        let c = app.composers.get_mut(&local).unwrap();
        c.generation = 1;
        c.cancel = Some(tokio::sync::watch::channel(false).0);
        assert!(app.turn_update(local.clone(), 1, Update::Bound(target.id.clone())));
        assert!(app.turn_update(local.clone(), 1, Update::Finished(Ok(()))));

        app.reload_catalog_now();
        assert!(!app.work.local(&local));
        assert_eq!(
            app.catalog.get(&target).map(|e| e.title.as_str()),
            Some(card.title.as_str())
        );
        drain_until(&mut app, |s| {
            !s.renaming.contains_key(&target) && s.pending_rename(&target).is_none()
        });

        let renamed = app
            .history()
            .list_sessions(Some(Harness::Codex))
            .into_iter()
            .find(|m| m.id == target.id)
            .unwrap();
        assert_eq!(renamed.title(), Some(card.title.as_str()));
        assert!(
            app.toasts.iter().all(|t| !t.title.starts_with("Renamed")),
            "automatic card title persistence should not show a rename toast"
        );
    }

    #[test]
    fn manually_renaming_a_card_session_overrides_the_card_title_and_announces() {
        use crate::runner::Update;

        let mut app = demo_app(false);
        app.seed_demo_boards();
        let board_id = app.boards.list[0].id.clone();
        let card = app.boards.list[0].cards[0].clone();
        let target = app
            .catalog
            .live()
            .entries()
            .find(|e| e.meta.harness == Harness::Codex)
            .expect("a demo Codex session")
            .key();

        app.open_board(board_id);
        app.open_card_inspector(&card.id, true);
        app.boards.inspector.as_mut().unwrap().start_harness = Harness::Codex;
        app.start_card_session(false);

        let local = app.selected.clone().expect("session opened");
        app.request_rename(&local, "Custom session title");
        assert_eq!(app.pending_rename(&local), Some("Custom session title"));
        assert_eq!(
            app.catalog.get(&local).map(|e| e.title.as_str()),
            Some("Custom session title")
        );
        assert_eq!(
            app.toasts.last().map(|t| t.title.as_str()),
            Some("Rename queued")
        );

        let c = app.composers.get_mut(&local).unwrap();
        c.generation = 1;
        c.cancel = Some(tokio::sync::watch::channel(false).0);
        assert!(app.turn_update(local.clone(), 1, Update::Bound(target.id.clone())));
        assert!(app.turn_update(local.clone(), 1, Update::Finished(Ok(()))));

        app.reload_catalog_now();
        drain_until(&mut app, |s| {
            !s.renaming.contains_key(&target) && s.pending_rename(&target).is_none()
        });

        let renamed = app
            .history()
            .list_sessions(Some(Harness::Codex))
            .into_iter()
            .find(|m| m.id == target.id)
            .unwrap();
        assert_eq!(renamed.title(), Some("Custom session title"));
        assert!(app
            .toasts
            .iter()
            .any(|t| t.title == "Renamed to “Custom session title”"));
    }

    #[test]
    fn notes_an_agent_adds_join_the_ones_being_typed() {
        let mut app = demo_app(false);
        app.seed_demo_boards();
        let card = app.boards.list[0].cards[0].clone();
        app.open_card_inspector(&card.id, false);
        let agent_adds = |app: &App, text: &str| {
            let edit = CardEdit {
                notes: Some(NotesEdit::Append(text.into())),
                ..Default::default()
            };
            app.boards.store.edit_card(&card.id, edit, 1).unwrap();
        };
        let notes = |app: &App| app.boards.inspector.as_ref().unwrap().notes.text.clone();

        agent_adds(&app, "First finding");
        app.boards.reload();
        assert!(notes(&app).ends_with("First finding"));

        let typing = format!("Mine first. {}", notes(&app));
        app.boards.inspector.as_mut().unwrap().notes = TextEdit::new(&typing);
        agent_adds(&app, "Second finding");
        app.save_inspector_edits();
        let saved = app.boards.find_card(&card.id).unwrap().1.notes.clone();
        assert!(saved.starts_with("Mine first.") && saved.ends_with("Second finding"));
        assert_eq!(notes(&app), saved);
    }

    #[test]
    fn cmd_return_closes_the_card_from_its_fields_and_from_the_board() {
        let mut rt = rune::App::new(crate::spec(|| {
            let mut app = demo_app(false);
            app.seed_demo_boards();
            app.open_board(app.boards.list[0].id.clone());
            app
        }))
        .headless_runtime(WINDOW, rune::Env::new(true, 1.));
        let focus_fields: [fn(&mut CardInspector); 3] = [
            |_| {},
            |card| card.title.focused = true,
            |card| card.notes.focused = true,
        ];
        for focus in focus_fields {
            rt.update(|s, _| {
                s.show_or_move_card_drawer();
                focus(s.boards.inspector.as_mut().unwrap());
            });
            rt.frame(1. / 60.);
            rt.key(cmd_return());
            rt.frame(1. / 60.);
            assert!(rt.state.boards.inspector.is_none());
            assert!(rt.state.boards.active_board.is_some());
        }
    }

    #[test]
    fn cmd_return_in_the_composer_leaves_the_card_beside_it_open() {
        let mut rt = rune::App::new(crate::spec(|| {
            let mut app = demo_app(false);
            app.seed_demo_boards();
            let (key, card_id) = linked_session(&app);
            app.select(key.clone());
            app.open_card_inspector(&card_id, false);
            app.focus_prompt(&key);
            app
        }))
        .headless_runtime(WINDOW, rune::Env::new(true, 1.));
        rt.frame(1. / 60.);
        rt.key(cmd_return());
        rt.frame(1. / 60.);
        assert!(rt.state.boards.inspector.is_some());
    }

    fn cmd_return() -> KeyEvent {
        KeyEvent {
            key: Key::Enter,
            mods: Mods {
                cmd: true,
                ..Default::default()
            },
        }
    }

    #[test]
    fn moving_a_card_to_another_board_updates_board_and_session_state() {
        let mut app = demo_app(false);
        app.seed_demo_boards();
        let source_id = app.boards.list[0].id.clone();
        let target_id = app.boards.list[2].id.clone();
        let (linked_key, linked_card_id) = linked_session(&app);

        // From board view: moving a card closes its drawer and clears selection on the source board.
        app.open_board(source_id.clone());
        let backlog_col_id = app.boards.list[0].backlog_column().unwrap().id.clone();
        let backlog_card_id = app.boards.list[0].cards_in_column(&backlog_col_id)[0]
            .id
            .clone();
        assert_ne!(backlog_card_id, linked_card_id);
        app.open_card_inspector(&backlog_card_id, false);
        app.boards.inspector.as_mut().unwrap().notes = TextEdit::new("Saved before move");
        app.move_card_to_board(&backlog_card_id, &target_id);
        assert!(app.boards.inspector.is_none());
        assert!(app.boards.selected_card.is_none());
        let (new_board, moved) = app.boards.find_card(&backlog_card_id).unwrap();
        assert_eq!(new_board.id, target_id);
        assert_eq!(moved.notes, "Saved before move");

        // From session view: moving the linked card keeps its drawer open and updates return_board.
        let linked_source_kind = app
            .boards
            .find_card(&linked_card_id)
            .and_then(|(b, c)| b.columns.iter().find(|col| col.id == c.column_id))
            .unwrap()
            .kind;
        app.open_card_session(&source_id, Some(&linked_card_id), &linked_key);
        app.show_or_move_card_drawer();
        app.move_card_to_board(&linked_card_id, &target_id);
        assert_eq!(
            app.boards.inspector.as_ref().map(|i| i.card_id.as_str()),
            Some(linked_card_id.as_str())
        );
        assert_eq!(app.boards.return_board.as_deref(), Some(target_id.as_str()));
        let (new_board, moved) = app.boards.find_card(&linked_card_id).unwrap();
        assert_eq!(new_board.id, target_id);
        let moved_kind = new_board
            .columns
            .iter()
            .find(|col| col.id == moved.column_id)
            .unwrap()
            .kind;
        assert_eq!(moved_kind, linked_source_kind);
    }

    #[test]
    fn escape_closes_a_dialog_before_the_drawer_behind_it() {
        let mut rt = rune::App::new(crate::spec(|| {
            let mut app = demo_app(false);
            app.seed_demo_boards();
            app.open_board(app.boards.list[0].id.clone());
            app.show_or_move_card_drawer();
            app.open_settings();
            app
        }))
        .headless_runtime(WINDOW, rune::Env::new(true, 1.));
        rt.frame(1.0 / 60.0);
        let escape = KeyEvent {
            key: Key::Escape,
            mods: Default::default(),
        };
        rt.key(escape.clone());
        rt.frame(1.0 / 60.0);
        assert!(rt.state.boards.inspector.is_some());
        rt.update(|s, _| s.dialog = None);
        rt.frame(1.0 / 60.0);
        rt.key(escape.clone());
        rt.frame(1.0 / 60.0);
        assert!(rt.state.boards.inspector.is_none());
        assert!(rt.state.boards.active_board.is_some());
    }

    #[test]
    fn starting_a_card_on_a_remote_computer_uses_the_boards_default_and_switches_easily() {
        let mut app = demo_app(false);
        crate::computers::demo(&mut app);
        let local_repo = app.demo.as_ref().unwrap().path().join("billing");
        std::fs::create_dir_all(&local_repo).unwrap();
        let local_str = local_repo.to_string_lossy().into_owned();

        // Create a board with a default computer and linked folders on both This Mac and dev-linux.
        app.open_board_editor(None);
        app.boards.editor.as_mut().unwrap().name = TextEdit::new("Billing");
        app.editor_add_folder(local_str.clone());
        app.editor_set_default_computer(Some("dev-linux".into()));
        app.editor_add_folder("/home/sam/code/billing".into());
        app.editor_set_default_folder("ssh://dev-linux//home/sam/code/billing".into());
        app.save_board_editor();

        let board = app.boards.active().unwrap().clone();
        assert_eq!(board.default_computer.as_deref(), Some("dev-linux"));
        assert_eq!(
            board.default_folder.as_deref(),
            Some("ssh://dev-linux//home/sam/code/billing")
        );

        let backlog_id = board.backlog_column().unwrap().id.clone();
        let card = app
            .boards
            .store
            .create_card(
                &board.id,
                &backlog_id,
                "Run billing suite remotely",
                "Verify invoice rounding",
                None,
                true,
                app.now_ms(),
            )
            .unwrap();
        app.boards.reload();

        // Opening the card inspector defaults to the board's default computer and folder.
        app.open_card_inspector(&card.id, true);
        let insp = app.boards.inspector.as_ref().unwrap();
        assert_eq!(insp.start_computer.as_deref(), Some("dev-linux"));
        assert_eq!(insp.start_folder.text, "/home/sam/code/billing");
        assert!(insp.start_use_worktree);

        // Switching computer to office-pc auto-matches the billing folder from its catalog.
        app.set_card_start_computer(Some("office-pc".into()));
        let insp = app.boards.inspector.as_ref().unwrap();
        assert_eq!(insp.start_computer.as_deref(), Some("office-pc"));
        assert_eq!(insp.start_folder.text, r"C:\Users\Sam\code\billing");

        // Switching to This Mac selects the board's linked local folder.
        app.set_card_start_computer(None);
        let insp = app.boards.inspector.as_ref().unwrap();
        assert_eq!(insp.start_computer, None);
        assert_eq!(insp.start_folder.text, local_str);

        // Clicking a remote board folder chip switches both computer and folder.
        app.set_card_start_folder("ssh://dev-linux//home/sam/code/billing");
        let insp = app.boards.inspector.as_ref().unwrap();
        assert_eq!(insp.start_computer.as_deref(), Some("dev-linux"));
        assert_eq!(insp.start_folder.text, "/home/sam/code/billing");

        // Filter the sidebar to This Mac to verify starting a remote card clears the filter.
        app.filter_computer(Some(Uuid::nil()));
        app.start_card_session(false);

        let key = app.selected.clone().expect("remote draft selected");
        let host = &app.computers.hosts["dev-linux"].host;
        assert!(key.id.starts_with(&host.scope("draft-")));
        assert!(app.computers.filter.is_none());
        let entry = app.catalog.get(&key).unwrap();
        assert_eq!(
            entry.meta.path.as_deref(),
            Some("ssh://dev-linux//home/sam/code/billing")
        );
        let prompt = &app.composers[&key].draft.text;
        assert!(prompt.contains("Run billing suite remotely"));
        assert!(!prompt.contains("ah card show"));

        // Switching computers in New session also matches the project folder name across hosts.
        app.new_on(Some("dev-linux".into()));
        if let Some(crate::workspace::Panel::New { path, .. }) = &mut app.panel {
            *path = TextEdit::new("/home/sam/code/billing");
        }
        app.new_on(Some("office-pc".into()));
        let Some(crate::workspace::Panel::New { path, .. }) = &app.panel else {
            panic!("expected New session panel");
        };
        assert_eq!(path.text, r"C:\Users\Sam\code\billing");
    }
}
