//! The window's state and everything that changes it.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use agent_history_lib::{
    AgentHistory, Blocker, ConversationMeta, FoundBy, Harness, HistoryRoots, IndexProgress,
    LabelBook, Part, SearchHit, SemanticSearch, SessionOperation, SessionScope, Settings,
    TailChange, Transcript,
};
use interlinked_host::source::trees::Layout;
use rune::TextEdit;
use rune_kit::shell::PaneState;
use serde_json::{json, Map, Value};

use crate::blocks::{self, Block, BlockKind};
use crate::catalog::{self, Catalog, Entry, RecentOrder, SessionKey, SidebarItem, SidebarMode};
use crate::labeling::{LabelFilter, LabelMatch, LabelPicker, PaletteQuery};
use crate::semantic::SemanticView;
use crate::workers::{ActionOutcome, Message, RenameFailure, SearchRequest, Selection, Workers};

/// The sidebar re-sorts only after this long without pointer or keys on it.
pub const SIDEBAR_IDLE_SECONDS: f64 = 0.6;
const TOAST_SECONDS: f64 = 4.0;
/// Failures, and toasts with an Undo button, stay up longer.
const LONG_TOAST_SECONDS: f64 = 10.0;
pub(crate) const SETTINGS_SECTION: &str = "desktop";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    System,
    Light,
    Dark,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    fn setting(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn from_setting(value: &str) -> Self {
        match value {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }
}

pub enum ChildState {
    Loading,
    Loaded(Arc<Transcript>),
    Failed(String),
}

#[derive(Default)]
pub struct Split {
    pub other: Option<OpenSession>,
    pub second: bool,
    pub stacked: bool,
    pub offset: f32,
    pub extent: f32,
}

pub struct OpenSession {
    peer: Option<(crate::handoff::Pair, Vec<agent_history_lib::SessionLocator>)>,
    pub key: SessionKey,
    pub meta: ConversationMeta,
    pub generation: u64,
    pub missing_directory: Option<String>,
    pub transcript: Option<Arc<Transcript>>,
    pub visible_tokens: u64,
    pub blocks: Vec<Block>,
    pub error: Option<anyhow::Error>,
    /// Blocks whose open/closed state differs from their default.
    pub toggled: HashSet<String>,
    pub children: HashMap<String, ChildState>,
    pub details: HashMap<String, Result<agent_history_lib::ToolCall, String>>,
    pub detail_revision: u64,
    pub(crate) reading: crate::remote::reader::Viewport,
}

impl OpenSession {
    pub fn set_transcript(&mut self, transcript: Arc<Transcript>) {
        self.blocks = blocks::blocks(&transcript);
        let bytes = transcript
            .turns
            .iter()
            .flat_map(|t| &t.parts)
            .map(|p| match p {
                Part::Text { text, .. } => text.len(),
                _ => 0,
            })
            .sum::<usize>();
        self.visible_tokens = bytes.div_ceil(4) as u64;
        self.transcript = Some(transcript);
    }

    pub fn is_expanded(&self, block: &Block) -> bool {
        self.toggled.contains(&block.key)
    }

    pub fn part(&self, block: &Block, index: usize) -> Option<&Part> {
        self.transcript
            .as_ref()?
            .turns
            .get(block.turn)?
            .parts
            .get(index)
    }
}

pub struct PaletteHit {
    pub key: SessionKey,
    pub snippet: Option<(String, Vec<std::ops::Range<usize>>)>,
    /// Found by meaning only, not by the query's words (ADR 0006).
    pub by_meaning: bool,
}

pub struct ProjectPicker {
    pub edit: TextEdit,
    pub selected: usize,
}

pub struct Palette {
    pub edit: TextEdit,
    pub hits: Vec<PaletteHit>,
    pub selected: usize,
    /// Labels the `label:` word being typed could complete to.
    pub suggestions: Vec<String>,
    /// The query the shown index hits answer.
    pub answered: String,
    /// Sessions read so far, of all, by the tool-output scan for `answered`.
    pub scanned: Option<(usize, usize)>,
    /// Lists the Sessions closest in meaning to this one, until a query is
    /// typed.
    pub similar_to: Option<SessionKey>,
}

pub struct Find {
    pub edit: TextEdit,
    pub matches: Vec<String>,
    pub current: usize,
}

pub enum Dialog {
    Group {
        key: SessionKey,
        edit: TextEdit,
    },
    Rename {
        key: SessionKey,
        edit: TextEdit,
    },
    Repath {
        key: SessionKey,
        edit: TextEdit,
        checking: Option<u64>,
        error: Option<String>,
    },
    Settings(SettingsForm),
    Shortcuts,
}

pub struct SettingsForm {
    pub commands: Vec<(Harness, TextEdit)>,
    /// Each Label's name as stored, and its name being edited.
    pub labels: Vec<(String, TextEdit)>,
    /// The Label whose delete waits for a second click.
    pub confirm_delete: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub id: u64,
    pub title: String,
    pub detail: Option<String>,
    pub failed: bool,
    pub until: f64,
    pub undo: Option<Undo>,
    pub session: Option<SessionKey>,
}

/// What a toast's Undo button does: the reverse of the archive or restore
/// it reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undo {
    pub key: SessionKey,
    pub title: String,
    /// The scope the Session is in now, to find it there.
    pub from: SessionScope,
}

pub enum IndexStatus {
    Starting,
    Building(IndexProgress),
    Ready,
    Failed(String),
}

pub struct App {
    pub remote: crate::remote::Remote,
    pub external: crate::remote::external::Access,
    pub providers: crate::providers::Providers,
    pub boards: crate::boards::Boards,
    pub work: crate::workspace::Workspace,
    pub panel: Option<crate::workspace::Panel>,
    pub models: crate::models::Models,
    pub shortcuts: crate::shortcuts::Shortcuts,
    pub default_mode: crate::workspace::Mode,
    pub pairs: crate::handoff::Pairs,
    pub composers: HashMap<SessionKey, crate::conversation::Composer>,
    pub watches: crate::pr_watch::Watches,
    pub quick: crate::quick::State,
    pub scratch: crate::scratch::State,
    pub lab: Option<crate::lab::Lab>,
    pub snoozes: crate::snooze::Snoozes,
    pub workers: Workers,
    pub roots: HistoryRoots,
    pub settings: Settings,
    pub memory: crate::context::Memory,
    pub computers: crate::computers::Computers,
    pub jira: crate::jira::Jira,
    pub browser: crate::browser::Browser,
    pub live_apps: HashMap<u64, crate::visual::resource::Binding>,
    pub voice: crate::native::Voice,
    pub service: crate::service::Service,
    pub followups: crate::followup::Preferences,
    #[cfg(target_os = "macos")]
    pub disk_access: crate::disk_access::Access,
    pub dashboard: crate::dashboard::Dashboard,
    pub demo: Option<tempfile::TempDir>,
    /// Fixed "now" for demo snapshots; real time otherwise.
    pub fixed_now_ms: Option<i64>,

    pub scope: SessionScope,
    pub catalog: Catalog,
    pub mode: SidebarMode,
    /// What the Recent list goes by; By Project always shows latest activity.
    pub recent_order: RecentOrder,
    pub filter: Option<Harness>,
    pub project_filter: Option<String>,
    pub pinned_projects: std::collections::BTreeSet<String>,
    pub project_picker: Option<ProjectPicker>,
    pub collapsed: HashSet<String>,
    pub sidebar: PaneState,
    pub agent_pane: PaneState,
    pub sidebar_busy_until: f64,
    pub sidebar_hovered: bool,
    pub clock: f64,
    items: Vec<SidebarItem>,

    pub tabs: Vec<SessionKey>,
    pub tab_width: f32,
    pub commands: Option<crate::shortcuts::Commands>,
    pub compact: bool,
    pub show_labels: bool,
    pub worktree_layout: Layout,
    pub selected: Option<SessionKey>,
    pub open: Option<OpenSession>,
    pub pictures: crate::visual::Pictures,
    pub split: Split,
    #[cfg(target_os = "macos")]
    pub terminals: crate::terminal::Terminals,
    pub palette: Option<Palette>,
    pub find: Option<Find>,
    pub dialog: Option<Dialog>,
    pub toasts: Vec<Toast>,
    next_toast: u64,
    pub stars: HashSet<SessionKey>,
    pub labels: LabelBook,
    /// How many Sessions in the list have each Label.
    pub label_counts: HashMap<String, usize>,
    pub label_filter: LabelFilter,
    /// Whether the sidebar's Labels section is expanded.
    pub labels_open: bool,
    pub label_picker: Option<LabelPicker>,
    /// What keeps each Session from being changed, as last checked.
    pub blockers: HashMap<SessionKey, Option<Blocker>>,
    pub live: crate::presence::Live,
    pub theme: Theme,
    /// Whether search also reads Tool call output (ADR 0004: opt-in).
    pub search_tool_output: bool,
    pub index: IndexStatus,
    /// Where semantic search keeps its model and index (ADR 0006).
    pub semantic_search: SemanticSearch,
    pub semantic: SemanticView,
    /// The first-start card offering semantic search.
    pub semantic_prompt: bool,
    /// Remove was clicked once in Settings; the next click deletes.
    pub semantic_confirm_remove: bool,
    /// Turned on from this window: say so once it's ready.
    pub semantic_announce: bool,
    /// Session to select once a refreshed list contains it.
    pub(crate) pending_select: Option<Selection>,
    pub(crate) pending_notification: Option<(String, f64)>,
    pub(crate) reveal_row: Option<String>,
    copied_message: Option<(SessionKey, String, rune_kit::CopyButtonState)>,
    /// Renames currently executing on a worker thread, by Session key.
    pub(crate) renaming: HashMap<SessionKey, String>,
    /// Earliest `clock` time to retry a queued rename that hit a busy lock.
    pub(crate) rename_retry_after: HashMap<SessionKey, f64>,
}

impl App {
    pub fn new(
        roots: HistoryRoots,
        demo: Option<tempfile::TempDir>,
        fixed_now_ms: Option<i64>,
        background: bool,
    ) -> Self {
        let settings = match &demo {
            Some(dir) => Settings::at(dir.path().join("config.json")),
            None => Settings::discover(),
        };
        let mut roots = roots;
        let (providers, settings) = crate::providers::Providers::load(settings, &mut roots);
        let section = settings.section(SETTINGS_SECTION);
        let text = |name: &str| {
            section
                .get(name)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let filter = Harness::all()
            .iter()
            .copied()
            .find(|h| h.badge() == text("harness_filter"));
        let history = Arc::new(AgentHistory::with_roots(roots.clone()));
        let semantic_search = match &demo {
            Some(_) => SemanticSearch::with_stand_in_model(history.data_dir()),
            None => SemanticSearch::for_history(&history),
        };
        let semantic = SemanticView::initial(&semantic_search);
        let semantic_prompt = semantic == SemanticView::Off
            && !section
                .get(crate::semantic::PROMPT_DISMISSED)
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let scope = SessionScope::Live;
        let mode = SidebarMode::from_setting(&text("sidebar_mode"));
        let recent_order = RecentOrder::from_setting(&text("recent_order"));
        let stars = star_keys(&history);
        let labels = history.labels().read();
        let label_filter = LabelFilter {
            names: section
                .get("label_filter")
                .and_then(Value::as_array)
                .map(|names| {
                    names
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|name| labels.label(name).is_some())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            matching: LabelMatch::from_setting(&text("label_match")),
        };
        let labels_open = section
            .get("labels_open")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let mut computers = crate::computers::Computers::load(&settings);
        computers.filter = text("computer_filter")
            .parse::<uuid::Uuid>()
            .ok()
            .filter(|id| {
                id.is_nil()
                    || computers
                        .hosts
                        .values()
                        .any(|c| c.host.id == *id && c.host.enabled)
            });
        let project_filter = section
            .get("project_filter")
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty() && computers.accepts_project(path))
            .map(str::to_owned);
        let pinned_projects = section
            .get("pinned_projects")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let workers = Workers::start(history, &roots, scope, background, semantic_search.clone());
        let mut boards = crate::boards::Boards::load(&roots.data_dir);
        boards.inspector_layout =
            crate::boards::InspectorLayout::from_setting(&text("card_drawer"));
        let size = |name: &str| section.get(name).and_then(Value::as_f64).map(|v| v as f32);
        if let Some(height) = size("card_drawer_height") {
            boards.drawer_height = height;
        }
        if let Some(width) = size("card_drawer_width") {
            boards.side_width = width;
        }
        let work = crate::workspace::Workspace::load(&roots.data_dir, workers.outbox());
        Self {
            remote: Default::default(),
            external: crate::remote::external::Access::load(
                &settings,
                &roots.data_dir,
                workers.outbox(),
                background && demo.is_none(),
            ),
            providers,
            boards,
            work,
            panel: None,
            computers,
            jira: crate::jira::Jira::load(&settings),
            browser: Default::default(),
            live_apps: HashMap::new(),
            voice: crate::native::Voice::load(&settings),
            service: crate::service::Service::load(&settings),
            followups: crate::followup::Preferences::load(&settings),
            #[cfg(target_os = "macos")]
            disk_access: Default::default(),
            dashboard: crate::dashboard::Dashboard::load(&settings),
            pairs: crate::handoff::Pairs::load(&settings),
            models: crate::models::Models::load(&settings, demo.is_some()),
            memory: crate::context::Memory::load(&settings),
            shortcuts: crate::shortcuts::Shortcuts::load(&settings),
            default_mode: section
                .get("default_permissions")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or_default(),
            composers: HashMap::new(),
            watches: Default::default(),
            quick: Default::default(),
            scratch: crate::scratch::State::load(&settings),
            lab: None,
            snoozes: crate::snooze::Snoozes::load(
                &settings,
                fixed_now_ms.unwrap_or_else(|| chrono::Utc::now().timestamp_millis()),
            ),
            workers,
            roots,
            settings,
            demo,
            fixed_now_ms,
            scope,
            catalog: Catalog::ordered_by(order_for(mode, recent_order)),
            mode,
            recent_order,
            filter,
            project_filter,
            pinned_projects,
            project_picker: None,
            collapsed: HashSet::new(),
            sidebar: PaneState::new(300.0).range(220.0, 520.0),
            agent_pane: PaneState::new(268.).range(220., 420.).collapsed(),
            sidebar_busy_until: 0.0,
            sidebar_hovered: false,
            clock: 0.0,
            items: Vec::new(),
            tabs: vec![],
            tab_width: 0.,
            commands: None,
            compact: section
                .get("compact")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            show_labels: section
                .get("show_labels")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            worktree_layout: Layout::from_setting(&text("worktree_layout")),
            selected: None,
            open: None,
            pictures: Default::default(),
            split: Split::default(),
            #[cfg(target_os = "macos")]
            terminals: Default::default(),
            palette: None,
            find: None,
            dialog: None,
            toasts: Vec::new(),
            next_toast: 0,
            stars,
            labels,
            label_counts: HashMap::new(),
            label_filter,
            labels_open,
            label_picker: None,
            blockers: HashMap::new(),
            live: Default::default(),
            theme: Theme::from_setting(&text("theme")),
            search_tool_output: section
                .get("search_tool_output")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            index: IndexStatus::Starting,
            semantic_search,
            semantic,
            semantic_prompt,
            semantic_confirm_remove: false,
            semantic_announce: false,
            pending_select: None,
            pending_notification: None,
            reveal_row: None,
            copied_message: None,
            renaming: HashMap::new(),
            rename_retry_after: HashMap::new(),
        }
    }

    pub fn history(&self) -> &AgentHistory {
        &self.workers.history
    }

    pub fn now_ms(&self) -> i64 {
        self.fixed_now_ms
            .unwrap_or_else(|| chrono::Utc::now().timestamp_millis())
    }

    /// Loads the list and opens the newest Session on this thread, for
    /// deterministic demo snapshots.
    pub fn load_now(&mut self) {
        let mut entries = catalog::load(
            self.history(),
            &catalog::Projects::default(),
            &mut catalog::PreviewCache::default(),
            self.scope,
        );
        if self.scope == SessionScope::Live {
            self.promote(&entries);
            self.work.include(&mut entries);
        }
        self.pairs.sync_activity(&mut entries);
        self.catalog.merge(entries);
        self.rebuild_items();
        if let Some(first) = self.first_visible() {
            self.select(first);
            self.read_selected_now();
        }
    }

    pub fn read_selected_now(&mut self) {
        if self.selected.as_ref().is_some_and(|k| self.work.local(k)) {
            return;
        }
        let history = self.workers.history.clone();
        if let Some(open) = &mut self.open {
            match crate::handoff::read(&history, &open.meta, open.peer.as_ref()) {
                Ok(transcript) => {
                    open.set_transcript(Arc::new(transcript));
                }
                Err(error) => open.error = Some(error.into()),
            }
        }
    }

    /// Re-reads the session list in place of the catalog worker, which
    /// headless tests run without.
    #[cfg(test)]
    pub fn reload_catalog_now(&mut self) {
        let entries = catalog::load(
            self.history(),
            &catalog::Projects::default(),
            &mut catalog::PreviewCache::default(),
            self.scope,
        );
        let stars = star_keys(self.history());
        let labels = self.history().labels().read();
        self.apply(Message::Catalog {
            scope: self.scope,
            entries,
            stars,
            labels,
        });
    }

    // ----- background results -----

    /// Applies everything the workers sent. Returns whether state changed.
    pub fn drain(&mut self) -> bool {
        let mut changed = false;
        #[cfg(target_os = "macos")]
        {
            changed |= self.terminals.drain();
        }
        while let Ok(message) = self.workers.inbox.try_recv() {
            let detail_only = matches!(
                &message,
                Message::Transcript { .. }
                    | Message::Turn {
                        update: crate::runner::Update::Delta(_)
                            | crate::runner::Update::Text(_)
                            | crate::runner::Update::Working(_),
                        ..
                    }
            );
            if self.apply(message) {
                self.remote.notify(detail_only);
                changed = true;
            }
        }
        changed
    }

    fn prepare_live(&mut self, entries: &mut Vec<Entry>) {
        self.computers.include(entries, false);
        self.promote(entries);
        self.work.include(entries);
        entries.retain(|e| self.computers.visible(e, false));
    }

    fn apply(&mut self, message: Message) -> bool {
        match message {
            Message::PullUpdate(event) => {
                self.pull_update(*event);
                true
            }
            Message::Browser(event) => {
                self.browser_event(*event);
                true
            }
            Message::Source(event) => {
                self.source_result(*event);
                true
            }
            Message::CardDirectoryChecked {
                generation,
                missing,
            } => {
                if let Some(open) = self.pane_generation(generation) {
                    open.missing_directory = missing;
                }
                true
            }
            Message::BoardWorktree(event) => {
                self.board_worktree_created(*event);
                true
            }
            Message::BoardScratch(event) => {
                self.board_scratch_created(*event);
                true
            }
            Message::BoardsChanged => {
                self.boards.reload();
                true
            }
            Message::BoardJira(event) => {
                self.board_jira(*event);
                true
            }
            Message::CardImagesAdded { card_id, errors } => {
                self.card_images_added(&card_id, errors);
                true
            }
            Message::CardThumbnail(path, image) => {
                self.boards.thumbnails.finish(path, image);
                true
            }
            Message::BoardCleanup(event) => {
                self.board_cleanup_finished(*event);
                true
            }
            Message::Rewind(id, restoring, result) => self.checkpoint_ready(id, restoring, result),
            Message::Folders(id, result) => self.folders_loaded(id, result),
            Message::Copied(plan, result) => {
                self.copy_received(plan, result);
                true
            }
            Message::TransferFinished(plan, result) => {
                self.transfer_finished(&plan, result);
                true
            }
            Message::Tailnet(result) => {
                self.computers.discovering = false;
                match result {
                    Ok(peers) => self.computers.peers = Some(peers),
                    Err(e) => self.computers.error = Some(e),
                }
                true
            }
            Message::ComputerModels {
                id,
                harness,
                result,
            } => {
                let Some(models) = self.models.remote.get_mut(&(id, harness)) else {
                    return false;
                };
                models.loading = false;
                match result {
                    Ok(list) => models.data = Some(list),
                    Err(e) => models.error = Some(e),
                }
                self.models.ensure_selection();
                true
            }
            Message::Computer { name, id, result } => {
                self.computer_loaded(name, id, result);
                true
            }
            Message::Jira(result) => {
                self.jira_update(result);
                true
            }
            Message::Mcp(event) => event.apply(self),
            Message::McpApp(event) => event.apply(self),
            Message::Native(event) => {
                self.native_event(event);
                true
            }
            #[cfg(target_os = "macos")]
            Message::DiskAccess(id, report) => self.apply_disk_access(id, report),
            #[cfg(target_os = "macos")]
            Message::ProjectAccess(id, result) => self.apply_project_access(id, result),
            Message::Usage(update) => {
                self.dashboard.apply(update);
                matches!(self.panel, Some(crate::workspace::Panel::Usage))
            }
            Message::QuickReady(done) => {
                self.quick_ready(*done);
                true
            }
            Message::Scratch(done) => {
                self.scratch_done(*done);
                true
            }
            Message::ProjectFolder(id, result) => {
                self.checked_folder(id, result);
                true
            }
            Message::Lab(found) => self.found_lab(found),
            Message::LabCreated(id, result) => {
                self.lab_created(id, result);
                true
            }
            Message::RepathChecked(id, result) => {
                crate::actions::finish_repath_check(self, id, result);
                true
            }
            Message::OpenVisual(result, dark) => {
                crate::visual::show_visual(self, result, dark);
                true
            }
            Message::Picture(path, result) => {
                self.pictures.finish(path, result);
                true
            }
            Message::Widget(key, result) => {
                let changed = self.pictures.widgets.get_mut().finish(key, result);
                if changed {
                    self.pictures.revision += 1;
                }
                changed
            }
            Message::Remote(event) => event.handle(self),
            Message::External(event) => event.handle(self),
            Message::DirectPair(name, result) => {
                self.show_direct(name, result);
                true
            }
            Message::Health { harness, result } => {
                self.providers.loading.remove(&harness);
                self.providers.checks.insert(harness, result);
                true
            }
            Message::ProfileReady(id, result) => {
                if let Err(e) =
                    result.and_then(|_| self.finish_profile_switch(id).map_err(|e| e.to_string()))
                {
                    self.providers.error = Some(e);
                }
                true
            }
            Message::AccountStatus(message) => {
                self.providers.error = Some(message);
                true
            }
            Message::Background(enabled, result) => {
                self.service.configuring = false;
                match result {
                    Ok(()) => {
                        self.service.background = enabled;
                        self.toast(
                            if enabled {
                                "Background service enabled"
                            } else {
                                "Background service disabled"
                            },
                            None,
                            false,
                        );
                    }
                    Err(e) => self.toast("Couldn't change background service", Some(e), true),
                }
                true
            }
            Message::StorageError(error) => {
                self.toast("Couldn't save drafts", Some(error), true);
                true
            }
            Message::Attached { key, file } => {
                self.attach_files(&key, vec![file]);
                true
            }
            Message::Suggestions { key, request, rows } => {
                self.receive_suggestions(key, request, rows);
                true
            }
            Message::FollowUp(id, result) => self.receive_suggestion(id, result),
            Message::CardTitle(written) => self.card_title_written(written),
            Message::DeviceModel(profile, status) => {
                if profile == self.service.profile
                    && self.followups.model == crate::followup::Model::OnDevice
                {
                    self.followups.status = Some(status);
                    return true;
                }
                false
            }
            Message::CodexDefault(choice) => {
                self.models.codex_default = Some(choice);
                true
            }
            Message::Models { harness, result } => {
                self.received_models(harness, result);
                true
            }
            Message::Turn {
                key,
                generation,
                update,
            } => self.turn_update(key, generation, update),
            Message::LiveCatalog(mut entries) => {
                if self.scope != SessionScope::Archive {
                    return false;
                }
                self.prepare_live(&mut entries);
                self.pairs.sync_activity(&mut entries);
                let changed = self.catalog.live_mut().merge(entries);
                self.rejoin_turns();
                self.recover_interrupted();
                self.link_recorded_sessions();
                self.drain_queues();
                self.drain_pending_renames();
                changed
            }
            Message::Catalog {
                scope,
                mut entries,
                stars,
                labels,
            } => {
                if scope != self.scope {
                    return false;
                }
                if scope == SessionScope::Live {
                    self.prepare_live(&mut entries);
                } else {
                    self.computers.include(&mut entries, true);
                    for entry in &mut entries {
                        entry.meta.archived = true;
                    }
                }
                let stars_changed = stars != self.stars;
                self.stars = stars;
                let stars_changed = self.set_labels(labels) | stars_changed;
                startup_trace!("Catalog received ({} sessions)", entries.len());
                let first_load = !self.catalog.is_loaded();
                let selected_at = self.selected_position();
                self.pairs.sync_activity(&mut entries);
                self.catalog.refresh_time(self.now_ms());
                let changed = self.catalog.merge(entries);
                self.rejoin_turns();
                self.recover_interrupted();
                self.link_recorded_sessions();
                if first_load || !self.sidebar_is_busy() {
                    self.catalog.resort();
                }
                if changed || first_load || stars_changed {
                    self.rebuild_items();
                }
                self.refresh_open_meta();
                self.follow_pair();
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|key| self.catalog.get(key).is_none())
                {
                    self.select_in_place_of_gone(selected_at);
                }
                self.resolve_notification();
                let selected = self.resolve_selection();
                if self.pending_select.is_none() && self.selected.is_none() {
                    if let Some(first) = self.first_visible() {
                        self.select(first);
                    }
                }
                self.drain_queues();
                if scope == SessionScope::Live {
                    self.drain_pending_renames();
                }
                changed || first_load || selected
            }
            Message::Transcript {
                generation,
                transcript,
                change,
                remote_blocker,
            } => {
                let Some(open) = self.pane_generation(generation) else {
                    return false;
                };
                if change == TailChange::Unchanged {
                    return false;
                }
                open.set_transcript(transcript);
                startup_trace!("Transcript received ({} blocks)", open.blocks.len());
                open.error = None;
                if open
                    .meta
                    .path
                    .as_deref()
                    .and_then(crate::computers::split)
                    .is_some()
                {
                    let key = open.key.clone();
                    self.blockers.insert(key, remote_blocker);
                }
                self.refresh_find();
                true
            }
            Message::TranscriptFailed { generation, error } => {
                match self.pane_generation(generation) {
                    Some(open) => {
                        open.error = Some(error);
                        true
                    }
                    None => false,
                }
            }
            Message::Detail {
                generation,
                key,
                result,
            } => {
                let Some(open) = self.pane_generation(generation) else {
                    return false;
                };
                if open.toggled.contains(&key) {
                    open.details.insert(key, *result);
                    open.detail_revision += 1;
                }
                true
            }
            Message::Child {
                generation,
                call,
                transcript,
            } => {
                let Some(open) = self.pane_generation(generation) else {
                    return false;
                };
                let state = match transcript {
                    Ok(transcript) => ChildState::Loaded(transcript),
                    Err(error) => ChildState::Failed(error),
                };
                open.children.insert(call, state);
                true
            }
            Message::IndexProgress(progress) => {
                self.index = IndexStatus::Building(progress);
                true
            }
            Message::IndexReady(result) => {
                let was_ready = matches!(self.index, IndexStatus::Ready);
                self.index = match result {
                    Ok(_) => IndexStatus::Ready,
                    Err(error) => IndexStatus::Failed(error),
                };
                if !was_ready && self.palette.is_some() {
                    self.update_palette();
                }
                true
            }
            Message::SearchResults { query, hits } => self.apply_search_results(query, hits),
            Message::SimilarResults { key, hits } => self.apply_similar_results(key, hits),
            Message::Semantic(event) => self.apply_semantic_event(event),
            Message::ToolOutputScan {
                query,
                scanned,
                total,
            } => match &mut self.palette {
                Some(palette) if PaletteQuery::parse(&palette.edit.text).text == query => {
                    palette.scanned = Some((scanned, total));
                    true
                }
                _ => false,
            },
            Message::Presence(sample) => self.apply_presence(sample),
            Message::Blocker { key, blocker } => {
                let changed = !self.running(self.pairs.root(&key))
                    && self.blockers.insert(key, blocker) != Some(blocker);
                if blocker.is_none() {
                    self.drain_pending_renames();
                }
                changed
            }
            Message::RenameDone {
                key,
                name,
                queued,
                silent,
                result,
            } => self.apply_rename_done(key, name, queued, silent, result),
            Message::RemoteMove { name, id, outcome } => {
                if self
                    .computers
                    .hosts
                    .get(&name)
                    .is_some_and(|c| c.host.id == id && c.host.enabled)
                {
                    self.refresh_computer(&name);
                    self.apply(Message::ActionDone(outcome))
                } else {
                    false
                }
            }
            Message::ActionDone(outcome) => {
                if let Some(undo) = &outcome.undo {
                    self.scratch_moved(&undo.key, undo.from);
                    self.set_snooze(&undo.key, None);
                }
                self.toast(&outcome.message, outcome.detail.clone(), outcome.failed);
                if let (Some(undo), Some(toast)) = (&outcome.undo, self.toasts.last_mut()) {
                    toast.undo = Some(undo.clone());
                    toast.until = self.clock + LONG_TOAST_SECONDS;
                }
                let restored = matches!(outcome.select, Some(Selection::Restored(_)));
                if restored {
                    self.pending_notification = None;
                }
                if restored && self.scope != SessionScope::Live {
                    self.set_scope(SessionScope::Live);
                } else if outcome.refresh {
                    self.workers.refresh_catalog(self.scope);
                }
                if outcome.select.is_some() {
                    self.pending_select = outcome.select;
                }
                true
            }
        }
    }

    pub fn paired_locator(
        &self,
        key: &SessionKey,
    ) -> Option<(crate::handoff::Pair, Vec<agent_history_lib::SessionLocator>)> {
        let pair = self.pairs.pair(key)?;
        let locators = pair
            .peers()
            .map(|k| self.catalog.any(k).map(|e| e.meta.locator()))
            .collect::<Option<_>>()?;
        Some((pair.clone(), locators))
    }

    fn pane_generation(&mut self, generation: u64) -> Option<&mut OpenSession> {
        self.open
            .iter_mut()
            .chain(&mut self.split.other)
            .find(|o| o.generation == generation)
    }

    pub fn pane(&self, second: bool) -> Option<&OpenSession> {
        if self.split.second == second {
            self.open.as_ref()
        } else {
            self.split.other.as_ref()
        }
    }

    pub(crate) fn focus_prompt(&mut self, key: &SessionKey) {
        if self.selected.as_ref() == Some(key) && self.can_send(key) {
            if let Some(composer) = self.composers.get_mut(key) {
                composer.draft.focused = true;
            }
        }
    }

    fn resume_composer(&mut self) {
        if let Some(c) = self
            .selected
            .as_ref()
            .and_then(|k| self.composers.get_mut(k))
        {
            if std::mem::take(&mut c.resume_focus) {
                c.draft.focused = true;
            }
        }
    }

    pub(crate) fn blur_composer(&mut self) {
        if let Some(c) = self
            .selected
            .as_ref()
            .and_then(|k| self.composers.get_mut(k))
        {
            c.resume_focus |= c.draft.focused;
            c.draft.focused = false;
        }
    }

    pub fn focus_other(&mut self) {
        if self.split.other.is_none() {
            return;
        }
        self.blur_composer();
        self.workers.swap_tails();
        std::mem::swap(&mut self.open, &mut self.split.other);
        self.selected = self.open.as_ref().map(|o| o.key.clone());
        self.card_drawer_follow_session();
        self.resume_composer();
        if !self.tabs.is_empty() {
            self.keep_tab();
        }
        #[cfg(target_os = "macos")]
        if let Some(key) = &self.selected {
            self.terminals.follow(key);
        }
        self.split.second = !self.split.second;
        self.find = None;
        self.models.picker = None;
        if !self.source_pinned() {
            self.panel = None;
        }
    }

    pub fn close_split(&mut self) {
        self.workers.close(true);
        self.split = Split::default();
    }

    pub fn toggle_split(&mut self, stacked: bool) {
        if self.split.other.is_some() {
            if self.split.stacked == stacked {
                self.close_split();
            } else {
                self.split.stacked = stacked;
                self.split.offset = 0.;
            }
            return;
        }
        let Some(current) = &self.selected else {
            return;
        };
        let next = Catalog::neighbour(self.items(), Some(current), true)
            .filter(|k| k != current)
            .or_else(|| Catalog::neighbour(self.items(), Some(current), false))
            .filter(|k| k != current);
        let Some(next) = next else {
            self.toast("Open another session to split the view", None, false);
            return;
        };
        self.blur_composer();
        self.split.other = self.open.take();
        self.workers.swap_tails();
        self.split.stacked = stacked;
        self.split.second = true;
        self.select(next);
    }

    fn bound_start(&self, key: &SessionKey) -> Option<(SessionKey, String)> {
        let start = self
            .composers
            .get(key)
            .and_then(|c| c.record.start.as_ref())
            .or_else(|| {
                self.work
                    .records
                    .get(&key.row_key())
                    .and_then(|r| r.start.as_ref())
            })?;
        Some((start.bound.clone()?, start.cwd.clone()))
    }

    fn bound_route(&self, key: &SessionKey, bound: &SessionKey) -> Option<crate::computers::Route> {
        let mut route = self.session_route(key).ok()??;
        route.native = Some(route.native_key(bound).ok()?);
        Some(route)
    }

    fn open_bound_tail(
        &self,
        companion: bool,
        key: &SessionKey,
        bound: &SessionKey,
        cwd: &str,
    ) -> u64 {
        if self.is_ssh(key) {
            let Some(route) = self.bound_route(key, bound) else {
                return 0;
            };
            self.workers.open_ssh(companion, route)
        } else {
            self.workers.open_bound(
                companion,
                bound.harness,
                bound.id.clone(),
                Some(cwd.to_owned()),
            )
        }
    }

    pub(crate) fn follow_bound(&mut self, key: &SessionKey) {
        let Some((bound, cwd)) = self.bound_start(key) else {
            return;
        };
        for companion in [false, true] {
            let needs_tail = if companion {
                self.split
                    .other
                    .as_ref()
                    .is_some_and(|o| o.key == *key && o.generation == 0)
            } else {
                self.open
                    .as_ref()
                    .is_some_and(|o| o.key == *key && o.generation == 0)
            };
            if !needs_tail {
                continue;
            }
            let generation = self.open_bound_tail(companion, key, &bound, &cwd);
            if generation == 0 {
                continue;
            }
            let slot = if companion {
                &mut self.split.other
            } else {
                &mut self.open
            };
            if let Some(open) = slot {
                open.generation = generation;
            }
        }
    }

    pub fn follow_pair(&mut self) {
        for companion in [false, true] {
            let Some(open) = self.pane(self.split.second ^ companion) else {
                continue;
            };
            let peer = self.paired_locator(&open.key);
            if peer != open.peer
                || (open.generation == 0
                    && !self.work.local(&open.key)
                    && open.transcript.is_none())
            {
                let generation = if self.is_ssh(&open.key) {
                    let Ok(Some(route)) = self.session_route(&open.key) else {
                        continue;
                    };
                    self.workers.open_ssh(companion, route)
                } else {
                    self.workers
                        .open(companion, open.meta.locator(), peer.clone())
                };
                let slot = if companion {
                    &mut self.split.other
                } else {
                    &mut self.open
                };
                if let Some(open) = slot {
                    open.generation = generation;
                    open.peer = peer;
                }
            }
        }
    }

    pub(crate) fn hide_offline_sessions(&mut self) {
        let position = self.selected_position();
        self.catalog
            .retain(|entry| self.computers.visible(entry, false));
        if let Some(palette) = &mut self.palette {
            palette
                .hits
                .retain(|hit| self.catalog.get(&hit.key).is_some());
            palette.selected = palette.selected.min(palette.hits.len().saturating_sub(1));
        }
        self.rebuild_items();
        self.refresh_open_meta();
        if self
            .selected
            .as_ref()
            .is_some_and(|key| self.catalog.get(key).is_none())
        {
            self.select_in_place_of_gone(position);
        }
    }

    fn refresh_open_meta(&mut self) {
        if self
            .split
            .other
            .as_ref()
            .is_some_and(|o| self.catalog.get(&o.key).is_none())
        {
            self.close_split();
        }
        for (companion, pane) in [(false, &mut self.open), (true, &mut self.split.other)] {
            let Some(open) = pane else { continue };
            if let Some(entry) = self.catalog.get(&open.key) {
                if open.meta.file != entry.meta.file
                    && open.meta.harness == Harness::Claude
                    && open.generation != 0
                    && entry
                        .meta
                        .path
                        .as_deref()
                        .and_then(crate::computers::split)
                        .is_none()
                {
                    open.generation =
                        self.workers
                            .open(companion, entry.meta.locator(), open.peer.clone());
                }
                open.meta = entry.meta.clone();
            }
        }
    }

    // ----- sidebar -----

    pub fn items(&self) -> &[SidebarItem] {
        match self.items.as_slice() {
            [SidebarItem::Group {
                key,
                collapsed: false,
                ..
            }, sessions @ ..]
                if self.project_filter.as_ref() == Some(key) =>
            {
                sessions
            }
            items => items,
        }
    }

    pub fn row_for<'a>(&'a self, key: &'a SessionKey) -> &'a SessionKey {
        let root = self.pairs.root(key);
        if root != key && self.catalog.get(root).is_none() {
            return key;
        }
        root
    }

    pub(crate) fn matches_location(&self, entry: &Entry) -> bool {
        self.computers.matches_filter(&entry.key())
            && self
                .project_filter
                .as_deref()
                .is_none_or(|key| entry.project_key() == key)
    }

    pub fn filter_project(&mut self, project: Option<String>) {
        if let Some(key) = &project {
            self.collapsed.remove(key);
        }
        self.project_picker = None;
        self.project_filter = project;
        self.save_view_settings();
        self.rebuild_items();
        if self.first_visible().is_none() && self.project_filter.is_some() {
            if let Some(SidebarItem::Group { key, .. }) = self.items.first() {
                self.collapsed.remove(key);
                self.rebuild_items();
            }
        }
        if self.selected_position().is_none() {
            if let Some(first) = self.first_visible() {
                self.select(first);
            }
        }
    }

    pub fn rebuild_items(&mut self) {
        self.tabs.retain(|key| {
            self.catalog.get(key).is_some()
                && self.snoozes.visible(key)
                && self.pairs.root(key) == key
        });
        if self
            .split
            .other
            .as_ref()
            .is_some_and(|o| self.scope == SessionScope::Live && !self.snoozes.visible(&o.key))
        {
            self.close_split();
        }
        self.remote.notify(false);
        let (harness, labels, filter) = (self.filter, &self.labels, &self.label_filter);
        let keep = |entry: &Entry| {
            let key = entry.key();
            self.matches_location(entry)
                && (!self.scratch.only
                    || self.scope != SessionScope::Archive
                    || self.scratch_session(&key).is_some())
                && self.row_for(&key) == &key
                && (self.scope == SessionScope::Archive || self.snoozes.visible(&entry.key()))
                && harness.is_none_or(|h| self.pairs.active(&entry.key()) == h)
                && filter.keeps(labels, entry)
        };
        self.items = self.catalog.items(
            self.mode,
            &keep,
            &self.collapsed,
            self.now_ms(),
            (self.scope == SessionScope::Live).then_some(&self.stars),
            &self.work.records,
        );
        let mut counts = HashMap::new();
        for entry in self.catalog.entries().filter(|e| self.matches_location(e)) {
            for label in labels.of(entry.meta.harness, &entry.meta.id) {
                *counts.entry(label.name.clone()).or_insert(0) += 1;
            }
        }
        self.label_counts = counts;
    }

    fn session_keys(&self) -> impl Iterator<Item = &SessionKey> {
        self.items.iter().filter_map(|item| match item {
            SidebarItem::Session(key) => Some(key),
            SidebarItem::Group { .. } => None,
        })
    }

    pub(crate) fn selected_position(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.session_keys().position(|key| key == selected)
    }

    /// The selected Session left the list (archived, restored or deleted,
    /// here or elsewhere): open the row that took its place, or nothing.
    pub(crate) fn select_in_place_of_gone(&mut self, position: Option<usize>) {
        if self.split.other.is_some() {
            self.focus_other();
            self.close_split();
            return;
        }
        let keys: Vec<SessionKey> = self.session_keys().cloned().collect();
        let replacement = position
            .and_then(|at| keys.get(at.min(keys.len().saturating_sub(1))))
            .or(keys.first())
            .cloned();
        match replacement {
            Some(key) => self.select(key),
            None => {
                self.selected = None;
                self.open = None;
                self.workers.close(false);
                #[cfg(target_os = "macos")]
                {
                    self.terminals.visible = None;
                }
            }
        }
    }

    pub(crate) fn first_visible(&self) -> Option<SessionKey> {
        Catalog::neighbour(self.items(), None, true)
    }

    pub fn sidebar_is_busy(&self) -> bool {
        self.sidebar_hovered || self.clock < self.sidebar_busy_until
    }

    pub fn hover_sidebar(&mut self, inside: bool, clock: f64) {
        self.sidebar_hovered = inside;
        self.touch_sidebar(clock);
    }

    pub fn touch_sidebar(&mut self, clock: f64) {
        self.clock = clock;
        if self.voice.recording.is_some()
            && !matches!(self.panel, Some(crate::workspace::Panel::Voice))
        {
            self.stop_voice(true);
        }
        self.sidebar_busy_until = clock + SIDEBAR_IDLE_SECONDS;
    }

    pub(crate) fn mark_active(&mut self, key: &SessionKey) {
        let now = self.now_ms();
        let key = self.row_for(key).clone();
        self.catalog.live_mut().touch(&key, now);
        if self.scope == SessionScope::Live
            && !self.sidebar_is_busy()
            && self.catalog.needs_resort()
        {
            self.catalog.resort();
            self.rebuild_items();
        }
    }

    pub(crate) fn copied_message(&self, session: &SessionKey) -> Option<&str> {
        let (key, message, _) = self.copied_message.as_ref()?;
        (key == session).then_some(message)
    }

    pub(crate) fn confirm_copy(
        &mut self,
        session: SessionKey,
        message_id: String,
        tx: &mut rune::Tx,
    ) {
        let mut feedback = rune_kit::CopyButtonState::new();
        feedback.trigger_tx(rune_kit::CopyButton::DEFAULT_DURATION, tx);
        self.copied_message = Some((session, message_id, feedback));
    }

    /// Re-sorts the sidebar if it has been idle long enough. Returns whether rows moved.
    pub fn tick(&mut self, clock: f64) -> bool {
        self.clock = clock;
        let mut changed = self.wake_due() | self.poll_pulls();
        if self.agent_pane.is_open()
            && !self
                .subagent_parents()
                .any(|key| !self.live_work(key).is_empty())
        {
            self.agent_pane.set_open(false);
            changed = true;
        }
        if self
            .copied_message
            .as_mut()
            .is_some_and(|(_, _, feedback)| feedback.poll(clock))
        {
            self.copied_message = None;
            changed = true;
        }
        let now = self.now_ms();
        if self.scope == SessionScope::Live && self.catalog.refresh_time(now) {
            for (key, c) in &self.composers {
                if c.running() {
                    self.catalog.touch(key, now);
                }
            }
            for (key, owner) in &self.live.owners {
                if matches!(
                    owner.activity,
                    agent_history_lib::Activity::Working
                        | agent_history_lib::Activity::Waiting
                        | agent_history_lib::Activity::Interlinked
                ) {
                    self.catalog.touch(self.pairs.root(key), now);
                }
            }
            changed |= self.items.iter().any(|item| matches!(item,SidebarItem::Session(key) if self.catalog.heat(key, now-2500)>0.));
        }
        if !self.sidebar_is_busy() && self.catalog.needs_resort() {
            self.catalog.resort();
            self.rebuild_items();
            changed = true;
        }
        let before = self.toasts.len();
        self.toasts.retain(|toast| toast.until > clock);
        if self.rename_retry_after.values().any(|&at| clock >= at) {
            self.rename_retry_after.retain(|_, at| clock < *at);
            self.drain_pending_renames();
        }
        changed | (self.toasts.len() != before)
    }

    pub fn set_mode(&mut self, mode: SidebarMode) {
        self.mode = mode;
        self.apply_order();
    }

    pub fn set_recent_order(&mut self, order: RecentOrder) {
        self.recent_order = order;
        self.apply_order();
    }

    fn apply_order(&mut self) {
        self.catalog
            .set_order_by(order_for(self.mode, self.recent_order));
        self.rebuild_items();
        self.save_view_settings();
    }

    pub fn set_filter(&mut self, filter: Option<Harness>) {
        self.filter = filter;
        self.rebuild_items();
        self.save_view_settings();
    }

    pub fn set_scope(&mut self, scope: SessionScope) {
        if scope == SessionScope::Live {
            self.scratch.only = false;
        }
        if self.scope == scope {
            return;
        }
        self.models.picker = None;
        self.snoozes.showing = false;
        if matches!(
            self.pending_select,
            Some(Selection::Restored(_) | Selection::Repathed(..))
        ) {
            self.pending_select = None;
        }
        self.scope = scope;
        self.catalog.switch(scope);
        self.items.clear();
        self.tabs.clear();
        self.selected = None;
        self.open = None;
        self.workers.close(false);
        self.close_split();
        #[cfg(target_os = "macos")]
        {
            self.terminals.visible = None;
        }
        if self.catalog.is_loaded() {
            self.rebuild_items();
        }
        self.workers.refresh_catalog(scope);
    }

    pub fn toggle_group(&mut self, key: &str) {
        if !self.collapsed.remove(key) {
            self.collapsed.insert(key.to_string());
        }
        self.rebuild_items();
    }

    pub fn ensure_composer(&mut self, key: &SessionKey) {
        if self.composers.contains_key(key) || !self.supports(key, SessionOperation::Continue) {
            return;
        }
        let choice = self.models.saved(key, self.pairs.active(key));
        let record = self
            .work
            .records
            .get(&key.row_key())
            .cloned()
            .unwrap_or_default();
        let unfinished = record.unfinished();
        self.composers.insert(
            key.clone(),
            crate::conversation::Composer::restore(record, choice),
        );
        if unfinished {
            self.save_draft(key);
        }
    }

    pub(crate) fn reveal_session(&mut self, key: &SessionKey) {
        self.snoozes.showing = self.snoozes.until(key).is_some();
        if let Some(entry) = self.catalog.get(key) {
            if !self.computers.matches_filter(key) {
                self.computers.filter = None;
            }
            if self
                .project_filter
                .as_deref()
                .is_some_and(|p| entry.project_key() != p)
            {
                self.project_filter = None;
            }
            if !self.label_filter.keeps(&self.labels, entry) {
                self.label_filter.names.clear();
            }
            if self.filter.is_some_and(|h| h != self.pairs.active(key)) {
                self.filter = None;
            }
            if !self.collapsed.is_empty() {
                let rows = self.catalog.items(
                    self.mode,
                    &|e| e.key() == *key,
                    &Default::default(),
                    self.now_ms(),
                    Some(&self.stars),
                    &self.work.records,
                );
                if let Some(SidebarItem::Group { key, .. }) = rows.first() {
                    self.collapsed.remove(key);
                }
            }
        }
        self.rebuild_items();
        self.select_and_reveal_request(key);
        self.reveal_row = Some(key.row_key());
    }

    fn resolve_selection(&mut self) -> bool {
        let Some(selection) = self.pending_select.take_if(|target| {
            self.catalog
                .get(target.key())
                .is_some_and(|entry| match target {
                    Selection::Repathed(_, directory) => {
                        entry.meta.path.as_ref() == Some(directory)
                    }
                    _ => true,
                })
        }) else {
            return false;
        };
        match selection {
            Selection::Repathed(key, _) => self.reveal_session(&key),
            Selection::Restored(key) => {
                let key = self.row_for(&key).clone();
                self.reveal_session(&key);
                self.focus_prompt(&key);
            }
            Selection::Session(key) => {
                if self.scope == SessionScope::Live && !self.snoozes.visible(&key) {
                    self.snoozes.showing = self.snoozes.until(&key).is_some();
                    self.rebuild_items();
                }
                self.select(key);
            }
        }
        true
    }

    fn check_card_directory(&self) {
        let Some(open) = &self.open else { return };
        let Some(directory) = open.meta.path.as_deref() else {
            return;
        };
        if self.supports(&open.key, SessionOperation::Repath)
            && self.demo_path(std::path::Path::new(directory))
            && self.boards.board_for_session(&open.key).is_some()
        {
            self.workers
                .check_card_directory(open.generation, directory.to_owned());
        }
    }

    pub fn select(&mut self, key: SessionKey) {
        if self.boards.active_board.is_some() {
            self.save_inspector_edits();
            self.boards.active_board = None;
            self.boards.inspector = None;
            self.boards.drag = None;
        }
        if self.split.other.as_ref().is_some_and(|o| o.key == key) {
            self.focus_other();
            self.check_card_directory();
            return;
        }
        if self.selected.as_ref() == Some(&key) && self.open.is_some() {
            self.check_card_directory();
            return;
        }
        self.models.picker = None;
        if !self.source_pinned() {
            self.panel = None;
        }
        let Some(entry) = self.catalog.get(&key) else {
            return;
        };
        let meta = entry.meta.clone();
        if matches!(
            self.pending_select,
            Some(Selection::Restored(_) | Selection::Repathed(..))
        ) {
            self.pending_select = None;
        }
        self.blur_composer();
        self.pictures.clear();
        self.ensure_composer(&key);
        self.check_blocker(&key);
        let peer = self.paired_locator(&key);
        let local = self.work.local(&key);
        let generation = if local {
            if let Some((bound, cwd)) = self.bound_start(&key) {
                self.open_bound_tail(false, &key, &bound, &cwd)
            } else {
                self.workers.close(false);
                0
            }
        } else if self.is_ssh(&key) {
            let Ok(Some(route)) = self.session_route(&key) else {
                return;
            };
            self.workers.open_ssh(false, route)
        } else {
            self.workers.open(false, meta.locator(), peer.clone())
        };
        self.find = None;
        self.open = Some(OpenSession {
            missing_directory: None,
            peer,
            key: key.clone(),
            meta,
            generation,
            transcript: local.then(|| Arc::new(Transcript::default())),
            visible_tokens: 0,
            blocks: Vec::new(),
            error: None,
            toggled: HashSet::new(),
            children: HashMap::new(),
            details: HashMap::new(),
            detail_revision: 0,
            reading: Default::default(),
        });
        #[cfg(target_os = "macos")]
        self.terminals.follow(&key);
        self.selected = Some(key);
        self.check_card_directory();
        self.card_drawer_follow_session();
        self.resume_composer();
        if !self.tabs.is_empty() {
            self.keep_tab();
        }
    }

    #[cfg(target_os = "macos")]
    pub fn retry_local_session(&mut self, key: &SessionKey) {
        if self.is_ssh(key) {
            return;
        }
        let companion = self.split.other.as_ref().is_some_and(|o| &o.key == key);
        let pane = if companion {
            self.split.other.as_mut()
        } else {
            self.open.as_mut()
        };
        if let Some(open) = pane.filter(|o| &o.key == key && o.error.is_some()) {
            open.generation = self
                .workers
                .open(companion, open.meta.locator(), open.peer.clone());
            open.error = None;
        }
    }

    pub fn select_neighbour(&mut self, forward: bool) -> Option<SessionKey> {
        let next = Catalog::neighbour(self.items(), self.selected.as_ref(), forward)?;
        self.select(next.clone());
        Some(next)
    }

    pub fn selected_entry(&self) -> Option<&Entry> {
        self.catalog.get(self.selected.as_ref()?)
    }

    // ----- transcript -----

    pub fn toggle_block(&mut self, key: &str) {
        let Some(open) = &mut self.open else { return };
        if !open.toggled.remove(key) {
            open.toggled.insert(key.to_string());
        }
    }

    pub fn load_detail(
        &mut self,
        key: String,
        parent: Option<String>,
        mut call: agent_history_lib::ToolCall,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if !open.toggled.contains(&key) {
            open.details.remove(&key);
            return;
        }
        let generation = open.generation;
        let session = open.key.clone();
        let route = if let Some((bound, _)) = self.bound_start(&session) {
            Ok(self.bound_route(&session, &bound))
        } else {
            self.session_route(&session)
        };
        let outbox = self.workers.outbox();
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<_> {
                let route = route?.ok_or_else(|| anyhow::anyhow!("Computer unavailable"))?;
                route.detail(parent.as_deref(), &call.key)?.apply(&mut call);
                Ok(call)
            })()
            .map_err(|e| e.to_string());
            outbox.send(Message::Detail {
                generation,
                key,
                result: Box::new(result),
            });
        });
    }

    /// A Claude Child Session can grow again after a later SendMessage.
    pub fn toggle_child(&mut self, block_key: &str, turn: usize, part: usize) {
        self.toggle_block(block_key);
        let history = self.workers.history.clone();
        let bound_harness = self
            .open
            .as_ref()
            .and_then(|o| self.bound_start(&o.key))
            .map(|(bound, _)| bound.harness);
        let Some(open) = &mut self.open else { return };
        let Some(call) = open
            .transcript
            .as_ref()
            .and_then(|t| t.turns.get(turn))
            .and_then(|turn| turn.parts.get(part))
            .and_then(Part::as_tool_call)
        else {
            return;
        };
        if !open.toggled.contains(block_key)
            || matches!(open.children.get(&call.key), Some(ChildState::Loading))
            || (open.children.contains_key(&call.key)
                && !matches!(call.name.as_str(), "Agent" | "Task" | "SendMessage"))
        {
            return;
        }
        let Some(child) = &call.child else { return };
        if open.key.id.starts_with("ssh-") {
            let key = open.key.clone();
            let call = call.key.clone();
            let generation = open.generation;
            open.children.insert(call.clone(), ChildState::Loading);
            let route = if let Some((bound, _)) = self.bound_start(&key) {
                Ok(self.bound_route(&key, &bound))
            } else {
                self.session_route(&key)
            };
            let outbox = self.workers.outbox();
            std::thread::spawn(move || {
                let transcript = route
                    .and_then(|r| {
                        r.ok_or_else(|| anyhow::anyhow!("Computer unavailable"))?
                            .child(&call)
                    })
                    .map_err(|e| e.to_string());
                outbox.send(Message::Child {
                    generation,
                    call,
                    transcript,
                });
            });
            return;
        }
        let bound_parent = bound_harness.map(|harness| {
            let mut meta = open.meta.clone();
            meta.harness = harness;
            meta
        });
        let parent = self
            .pairs
            .pair(&open.key)
            .and_then(|p| {
                p.peers()
                    .find(|k| call.key.starts_with(&format!("{}/", k.harness.badge())))
            })
            .and_then(|k| self.catalog.get(k))
            .map(|e| &e.meta)
            .or(bound_parent.as_ref())
            .unwrap_or(&open.meta);
        match history.child_locator(parent, child) {
            Some(locator) => {
                open.children.insert(call.key.clone(), ChildState::Loading);
                self.workers
                    .load_child(open.generation, call.key.clone(), locator);
            }
            None => {
                open.children.insert(
                    call.key.clone(),
                    ChildState::Failed("The sub-agent's transcript was not found".into()),
                );
            }
        }
    }

    // ----- find in transcript -----

    pub fn open_find(&mut self) {
        if self.find.is_none() {
            let mut edit = TextEdit::new("");
            edit.focused = true;
            self.find = Some(Find {
                edit,
                matches: Vec::new(),
                current: 0,
            });
        }
    }

    pub fn refresh_find(&mut self) {
        let (Some(find), Some(open)) = (&mut self.find, &self.open) else {
            return;
        };
        let query = find.edit.text.trim().to_lowercase();
        find.matches = if query.is_empty() {
            Vec::new()
        } else {
            open.blocks
                .iter()
                .filter(|block| block_text(open, block).to_lowercase().contains(&query))
                .map(|block| block.key.clone())
                .collect()
        };
        find.current = find.current.min(find.matches.len().saturating_sub(1));
    }

    pub fn step_find(&mut self, forward: bool) -> Option<String> {
        let find = self.find.as_mut()?;
        if find.matches.is_empty() {
            return None;
        }
        let len = find.matches.len();
        find.current = if forward {
            (find.current + 1) % len
        } else {
            (find.current + len - 1) % len
        };
        Some(find.matches[find.current].clone())
    }

    pub fn current_find_match(&self) -> Option<&str> {
        let find = self.find.as_ref()?;
        find.matches.get(find.current).map(String::as_str)
    }

    // ----- search palette -----

    pub fn open_palette(&mut self) {
        let mut edit = TextEdit::new("");
        edit.focused = true;
        self.palette = Some(Palette {
            edit,
            hits: Vec::new(),
            selected: 0,
            suggestions: Vec::new(),
            answered: String::new(),
            scanned: None,
            similar_to: None,
        });
        self.update_palette();
    }

    pub fn update_palette(&mut self) {
        let Some(palette) = &self.palette else { return };
        if palette.similar_to.is_some() && palette.edit.text.is_empty() {
            return;
        }
        let parsed = PaletteQuery::parse(&palette.edit.text);
        let query = parsed.text.clone();
        let title_hits = self.title_hits(&parsed);
        let suggestions = parsed
            .partial
            .as_ref()
            .map(|partial| {
                self.labels
                    .labels()
                    .iter()
                    .filter(|label| label.name.starts_with(partial.as_str()))
                    .filter(|label| label.name != *partial)
                    .map(|label| label.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        if let Some(palette) = &mut self.palette {
            palette.hits = title_hits;
            palette.suggestions = suggestions;
            palette.selected = 0;
            palette.scanned = None;
            palette.similar_to = None;
        }
        if query.chars().count() >= 3 {
            let tool_output = self.search_tool_output.then(|| {
                let sessions = self
                    .catalog
                    .entries()
                    .filter(|entry| {
                        let native = entry.key();
                        let key = self.row_for(&native);
                        self.filter.is_none_or(|h| self.pairs.active(key) == h)
                            && self.catalog.get(key).is_some_and(|root| {
                                self.matches_location(root) && parsed.keeps(&self.labels, root)
                            })
                    })
                    .map(|entry| entry.meta.clone())
                    .collect();
                Arc::new(sessions)
            });
            self.workers.search(SearchRequest {
                query,
                similar_to: None,
                tool_output,
            });
        }
    }

    /// Sessions whose title or Project contains the query, led by any whose
    /// id contains it when the query looks like a Session id.
    fn title_hits(&self, query: &PaletteQuery) -> Vec<PaletteHit> {
        let needle = query.text.trim().to_lowercase();
        let by_id = agent_history_lib::looks_like_session_id(&needle);
        let id_match = |entry: &Entry| -> Option<(String, Vec<std::ops::Range<usize>>)> {
            let at = by_id.then(|| entry.meta.id.to_lowercase().find(&needle))??;
            let label = "Session id ";
            let start = label.len() + at;
            let matched = start..start + needle.len();
            Some((format!("{label}{}", entry.meta.id), vec![matched]))
        };
        let mut hits: Vec<PaletteHit> = self
            .catalog
            .entries()
            .filter(|entry| {
                let key = entry.key();
                self.matches_location(entry) && self.row_for(&key) == &key
            })
            .filter(|entry| {
                self.filter
                    .is_none_or(|h| self.pairs.active(&entry.key()) == h)
            })
            .filter(|entry| query.keeps(&self.labels, entry))
            .filter_map(|entry| {
                let snippet = id_match(entry).or_else(|| {
                    self.pairs
                        .pair(&entry.key())
                        .into_iter()
                        .flat_map(|p| p.peers())
                        .filter_map(|k| self.catalog.get(k))
                        .find_map(id_match)
                });
                let matches = needle.is_empty()
                    || snippet.is_some()
                    || entry.title.to_lowercase().contains(&needle)
                    || entry.project.name().to_lowercase().contains(&needle)
                    || self.computers.matches_computer(entry, &needle);
                matches.then(|| PaletteHit {
                    key: entry.key(),
                    snippet,
                    by_meaning: false,
                })
            })
            .take(if needle.is_empty() { 12 } else { 50 })
            .collect();
        hits.sort_by_key(|hit| hit.snippet.is_none());
        hits
    }

    pub fn apply_search_results(&mut self, query: String, hits: Vec<SearchHit>) -> bool {
        let Some(palette) = &self.palette else {
            return false;
        };
        let parsed = PaletteQuery::parse(&palette.edit.text);
        if parsed.text != query {
            return false;
        }
        let mut seen: HashSet<SessionKey> =
            palette.hits.iter().map(|hit| hit.key.clone()).collect();
        let content_hits: Vec<PaletteHit> = hits
            .into_iter()
            .filter_map(|hit| {
                let native = self.catalog.find_id(hit.harness, &hit.id)?;
                let entry = self.catalog.get(self.row_for(&native.key()))?;
                if !self.matches_location(entry)
                    || !parsed.keeps(&self.labels, entry)
                    || self
                        .filter
                        .is_some_and(|h| self.pairs.active(&entry.key()) != h)
                {
                    return None;
                }
                let key = entry.key();
                seen.insert(key.clone()).then_some(PaletteHit {
                    key,
                    snippet: Some((hit.snippet, hit.matches)),
                    by_meaning: hit.found_by == FoundBy::Meaning,
                })
            })
            .collect();
        let palette = self.palette.as_mut().expect("checked above");
        palette.hits.extend(content_hits);
        palette.answered = query;
        true
    }

    pub fn pick_palette(&mut self, index: usize) -> Option<SessionKey> {
        let palette = self.palette.take()?;
        let key = palette.hits.into_iter().nth(index)?.key;
        if self.filter.is_some_and(|h| h != self.pairs.active(&key)) {
            self.filter = None;
        }
        if self.scope == SessionScope::Live {
            self.snoozes.showing = self.snoozes.until(&key).is_some();
        }
        let hidden_by_labels = self
            .catalog
            .get(&key)
            .is_some_and(|entry| !self.label_filter.keeps(&self.labels, entry));
        if hidden_by_labels {
            self.label_filter.names.clear();
        }
        if let Some(entry) = self.catalog.get(&key) {
            self.collapsed.remove(entry.project_key().as_ref());
        }
        self.rebuild_items();
        self.select(key.clone());
        Some(key)
    }

    // ----- toasts -----

    pub fn session_toast(
        &mut self,
        key: &SessionKey,
        title: &str,
        detail: Option<String>,
        failed: bool,
    ) {
        self.toast(title, detail, failed);
        if let Some(toast) = self.toasts.last_mut() {
            toast.session = Some(key.clone());
        }
    }

    pub fn toast(&mut self, title: &str, detail: Option<String>, failed: bool) {
        self.next_toast += 1;
        self.toasts.push(Toast {
            id: self.next_toast,
            title: title.to_string(),
            detail,
            failed,
            until: self.clock
                + if failed {
                    LONG_TOAST_SECONDS
                } else {
                    TOAST_SECONDS
                },
            undo: None,
            session: None,
        });
    }

    /// The Undo toast `id` offers, or the newest one's, taken off its toast.
    pub fn take_undo(&mut self, id: Option<u64>) -> Option<Undo> {
        let toast = self
            .toasts
            .iter_mut()
            .rev()
            .find(|t| t.undo.is_some() && id.is_none_or(|id| t.id == id))?;
        toast.until = self.clock;
        toast.undo.take()
    }

    // ----- stars -----

    pub fn is_starred(&self, key: &SessionKey) -> bool {
        self.stars.contains(key)
    }

    pub fn toggle_star(&mut self, key: &SessionKey) {
        let starred = !self.is_starred(key);
        match self.history().stars().set(key.harness, &key.id, starred) {
            Ok(()) => {
                if starred {
                    self.stars.insert(key.clone());
                } else {
                    self.stars.remove(key);
                }
                self.remote.notify(false);
                self.rebuild_items();
            }
            Err(error) => self.toast("Couldn't change the star", Some(error.to_string()), true),
        }
    }

    /// Starts checking what keeps the row under the pointer from being
    /// changed, off the UI thread so the hover follows the pointer at once.
    pub fn hover_row(&mut self, key: &SessionKey, inside: bool) {
        if inside {
            self.check_blocker(key);
        }
    }

    /// Writer locks can change without any write to the Transcript.
    pub(crate) fn check_blocker(&mut self, key: &SessionKey) {
        if self.work.local(key) || self.is_ssh(key) || self.running(key) {
            return;
        }
        let keys =
            std::iter::once(key).chain(self.pairs.pair(key).into_iter().flat_map(|p| p.peers()));
        for native in keys {
            if let Some(entry) = self.catalog.any(native) {
                if let Some(blocker) = self
                    .workers
                    .check_blocker(native.clone(), entry.meta.clone())
                {
                    self.blockers.insert(native.clone(), blocker);
                }
            }
        }
    }

    /// Only the destination will be resumed. A handoff can still read a busy source.
    pub fn resume_blocker(&self, key: &SessionKey, harness: Harness) -> Option<Blocker> {
        if self.running(key) || self.work.local(key) {
            return None;
        }
        let target = if harness == key.harness {
            key
        } else {
            self.pairs.pair(key)?.member(harness)?
        };
        self.native_blocker(target)
    }

    /// Changes to a linked row must be safe for both native Sessions.
    pub fn blocker(&self, key: &SessionKey) -> Option<Blocker> {
        if self.running(key) {
            return Some(Blocker::RunningIn("Interlinked"));
        }
        self.native_blocker(key).or_else(|| {
            self.pairs
                .pair(key)?
                .peers()
                .find_map(|k| self.native_blocker(k))
        })
    }

    /// Renaming can queue through an in-progress run or local draft, but stays
    /// refused while another app holds the Session open.
    pub fn rename_blocker(&self, key: &SessionKey) -> Option<Blocker> {
        if self.work.local(key) {
            return None;
        }
        match self.blocker(key) {
            Some(Blocker::RunningIn(_)) => None,
            other => other,
        }
    }

    /// Whether a rename for `key` must wait until the Session settles.
    pub fn rename_waits(&self, key: &SessionKey) -> bool {
        self.work.local(key)
            || self.running(key)
            || self
                .work
                .records
                .get(&key.row_key())
                .is_some_and(|r| r.job.is_some())
            || self.blocker(key).is_some()
            || self.renaming.contains_key(key)
            || self.catalog.live().get(key).is_none()
    }

    pub fn pending_rename(&self, key: &SessionKey) -> Option<&str> {
        self.work
            .records
            .get(&key.row_key())
            .and_then(|r| r.pending_rename.as_deref())
            .map(str::trim)
            .filter(|name| !name.is_empty())
    }

    fn pending_rename_silent(&self, key: &SessionKey) -> bool {
        self.work
            .records
            .get(&key.row_key())
            .is_some_and(|r| r.pending_rename_silent)
    }

    pub(crate) fn set_pending_rename(&mut self, key: &SessionKey, name: Option<String>) {
        self.set_pending_rename_with(key, name, false);
    }

    fn set_pending_rename_with(&mut self, key: &SessionKey, name: Option<String>, silent: bool) {
        let silent = name.is_some() && silent;
        self.rename_retry_after.remove(key);
        if let Some(c) = self.composers.get_mut(key) {
            c.record.pending_rename = name;
            c.record.pending_rename_silent = silent;
            self.save_draft(key);
        } else {
            let mut record = self
                .work
                .records
                .get(&key.row_key())
                .cloned()
                .unwrap_or_default();
            record.pending_rename = name;
            record.pending_rename_silent = silent;
            self.work.set(key, Some(record));
            self.remote.notify(false);
        }
    }

    /// Gives a newly created local Session an initial title and queues it to
    /// persist once the native Session settles, without a rename toast.
    pub(crate) fn set_initial_title(&mut self, key: &SessionKey, title: &str) {
        let title = title.trim();
        if title.is_empty() || !self.supports(key, SessionOperation::Rename) {
            return;
        }
        self.set_pending_rename_with(key, Some(title.to_string()), true);
        if self.catalog.set_title(key, title) {
            self.refresh_open_meta();
        }
    }

    pub fn request_rename(&mut self, key: &SessionKey, name: &str) {
        let name = name.trim().to_string();
        if name.is_empty() || !self.supports(key, SessionOperation::Rename) {
            return;
        }
        if self.rename_waits(key) {
            self.set_pending_rename(key, Some(name.clone()));
            if self.catalog.set_title(key, &name) {
                self.refresh_open_meta();
            }
            self.toast(
                "Rename queued",
                Some(format!("Will rename to “{name}” once settled")),
                false,
            );
            return;
        }
        let Some(meta) = self.catalog.live().get(key).map(|e| e.meta.clone()) else {
            return;
        };
        if self.pending_rename(key).is_some() {
            self.set_pending_rename(key, None);
        }
        self.rename_retry_after.remove(key);
        self.renaming.insert(key.clone(), name.clone());
        self.workers.rename(key.clone(), meta, name, false, false);
    }

    pub fn drain_pending_renames(&mut self) {
        let ready: Vec<_> = self
            .catalog
            .live()
            .entries()
            .filter_map(|entry| {
                let key = entry.key();
                let name = self.pending_rename(&key)?.to_string();
                let silent = self.pending_rename_silent(&key);
                (!self.rename_waits(&key)
                    && self.supports(&key, SessionOperation::Rename)
                    && self
                        .rename_retry_after
                        .get(&key)
                        .is_none_or(|&at| self.clock >= at))
                .then(|| (key, name, silent, entry.meta.clone()))
            })
            .collect();
        for (key, name, silent, meta) in ready {
            self.rename_retry_after.remove(&key);
            self.renaming.insert(key.clone(), name.clone());
            self.workers.rename(key, meta, name, true, silent);
        }
    }

    fn apply_rename_done(
        &mut self,
        key: SessionKey,
        name: String,
        queued: bool,
        silent: bool,
        result: Result<(), RenameFailure>,
    ) -> bool {
        self.renaming.remove(&key);
        let pending = self.pending_rename(&key).map(str::to_owned);
        let announce = !silent || !self.pending_rename_silent(&key);
        match result {
            Ok(()) => {
                if pending.is_some() && pending.as_deref() != Some(name.as_str()) {
                    self.drain_pending_renames();
                    return true;
                }
                if pending.is_some() {
                    self.set_pending_rename(&key, None);
                }
                if self.catalog.set_title(&key, &name) {
                    self.refresh_open_meta();
                }
                if announce {
                    self.toast(&format!("Renamed to “{name}”"), None, false);
                }
                self.workers.refresh_catalog(self.scope);
            }
            Err(error) => {
                if queued && error.retryable && pending.is_some() {
                    self.rename_retry_after
                        .insert(key.clone(), self.clock + 2.0);
                    self.check_blocker(&key);
                    return true;
                }
                if pending.is_some() && pending.as_deref() != Some(name.as_str()) {
                    self.drain_pending_renames();
                    return true;
                }
                if pending.as_deref() == Some(name.as_str()) {
                    self.set_pending_rename(&key, None);
                }
                self.toast("Couldn't rename", Some(error.detail), true);
                self.workers.refresh_catalog(self.scope);
            }
        }
        true
    }

    // ----- settings -----

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
        self.save_view_settings();
    }

    pub(crate) fn save_view_settings(&mut self) {
        let mode = self.mode.setting();
        let recent_order = self.recent_order.setting();
        let filter = self.filter.map(Harness::badge).unwrap_or("all");
        let theme = self.theme.setting();
        let search_tool_output = self.search_tool_output;
        let label_filter = self.label_filter.names.clone();
        let label_match = self.label_filter.matching.setting();
        let labels_open = self.labels_open;
        let compact = self.compact;
        let show_labels = self.show_labels;
        let worktree_layout = self.worktree_layout.setting();
        let card_drawer = self.boards.inspector_layout.setting();
        let card_drawer_height = self.boards.drawer_height;
        let card_drawer_width = self.boards.side_width;
        let result =
            self.settings
                .update_section(SETTINGS_SECTION, |section: &mut Map<String, Value>| {
                    section.insert("computer_filter".into(), json!(self.computers.filter));
                    section.insert("project_filter".into(), json!(self.project_filter));
                    section.insert("pinned_projects".into(), json!(self.pinned_projects));
                    section.insert("sidebar_mode".into(), json!(mode));
                    section.insert("recent_order".into(), json!(recent_order));
                    section.insert("harness_filter".into(), json!(filter));
                    section.insert("theme".into(), json!(theme));
                    section.insert("search_tool_output".into(), json!(search_tool_output));
                    section.insert("label_filter".into(), json!(label_filter));
                    section.insert("label_match".into(), json!(label_match));
                    section.insert("labels_open".into(), json!(labels_open));
                    section.insert("compact".into(), json!(compact));
                    section.insert("show_labels".into(), json!(show_labels));
                    section.insert("worktree_layout".into(), json!(worktree_layout));
                    section.insert("card_drawer".into(), json!(card_drawer));
                    section.insert("card_drawer_height".into(), json!(card_drawer_height));
                    section.insert("card_drawer_width".into(), json!(card_drawer_width));
                });
        if let Err(error) = result {
            self.toast("Couldn't save settings", Some(error.to_string()), true);
        }
    }

    pub fn open_settings(&mut self) {
        self.check_on_device();
        let commands = Harness::all()
            .iter()
            .map(|&harness| {
                (
                    harness,
                    TextEdit::new(self.settings.harness_command(harness)),
                )
            })
            .collect();
        self.dialog = Some(Dialog::Settings(SettingsForm {
            commands,
            labels: self.label_edits(),
            confirm_delete: None,
        }));
    }

    pub fn save_harness_command(&mut self, harness: Harness) {
        let Some(Dialog::Settings(form)) = &self.dialog else {
            return;
        };
        let Some((_, edit)) = form.commands.iter().find(|(h, _)| *h == harness) else {
            return;
        };
        let command = edit.text.trim().to_string();
        if command.is_empty() {
            return;
        }
        if let Err(error) = self.settings.set_harness_command(harness, &command) {
            self.toast("Couldn't save settings", Some(error.to_string()), true);
        }
    }

    pub fn toggle_tool_output_search(&mut self) {
        self.search_tool_output = !self.search_tool_output;
        self.save_view_settings();
    }

    pub fn toggle_wtm_worktrees(&mut self) {
        self.worktree_layout = match self.worktree_layout {
            Layout::Interlinked => Layout::Wtm,
            Layout::Wtm => Layout::Interlinked,
        };
        self.save_view_settings();
    }

    pub fn rebuild_index(&mut self) {
        self.index = IndexStatus::Starting;
        self.workers.rebuild_index();
    }

    /// `path` for display: under the home directory as `~/…` (the fixture
    /// home in the demo, so snapshots don't show a temporary directory).
    pub fn display_path(&self, path: &str) -> String {
        if let Some((name, cwd)) = crate::computers::split(path) {
            return format!("{name} · {cwd}");
        }
        if let Some(home) = &self.demo {
            if let Ok(rest) = std::path::Path::new(path).strip_prefix(home.path()) {
                return format!("~/{}", rest.display());
            }
        }
        agent_history_lib::short_path(path)
    }

    pub fn terminal(&self) -> agent_history_lib::Terminal {
        let preferred = self
            .settings
            .terminal()
            .as_deref()
            .and_then(agent_history_lib::Terminal::from_setting);
        if self.demo.is_some() {
            preferred.unwrap_or(agent_history_lib::Terminal::Apple)
        } else {
            agent_history_lib::Terminal::choose(preferred)
        }
    }

    pub fn set_terminal(&mut self, terminal: agent_history_lib::Terminal) {
        if let Err(error) = self.settings.set_terminal(Some(terminal.setting())) {
            self.toast("Couldn't save settings", Some(error.to_string()), true);
        }
    }

    pub fn supports(&self, key: &SessionKey, operation: SessionOperation) -> bool {
        if self.is_ssh(key) {
            let Some(entry) = self.catalog.any(key) else {
                return false;
            };
            let local = self.work.local(key);
            let Ok(Some(route)) = self.computers.route(entry, local) else {
                return false;
            };
            return match operation {
                SessionOperation::Continue => !entry.meta.archived,
                SessionOperation::Archive => route.jobs && !local && !entry.meta.archived,
                SessionOperation::Unarchive => route.jobs && !local && entry.meta.archived,
                _ => false,
            };
        }
        if self.work.local(key) {
            return match operation {
                SessionOperation::Continue => true,
                SessionOperation::Rename => self
                    .catalog
                    .any(key)
                    .is_some_and(|entry| self.history().supports(&entry.meta, operation)),
                _ => false,
            };
        }
        if self.pairs.pair(key).is_some()
            && matches!(
                operation,
                SessionOperation::Repath | SessionOperation::Duplicate
            )
        {
            return false;
        }
        self.catalog
            .any(key)
            .is_some_and(|entry| self.history().supports(&entry.meta, operation))
    }

    pub fn exports_dir(&self) -> PathBuf {
        self.history().data_dir().join("exports")
    }

    pub fn run_action(&self, work: impl FnOnce(&AgentHistory) -> ActionOutcome + Send + 'static) {
        self.workers.run(work);
    }
}

pub fn star_keys(history: &AgentHistory) -> HashSet<SessionKey> {
    history
        .stars()
        .read()
        .into_iter()
        .map(|(harness, id)| SessionKey { harness, id })
        .collect()
}

/// The text a block shows, for find-in-transcript.
pub fn block_text(open: &OpenSession, block: &Block) -> String {
    let Some(transcript) = &open.transcript else {
        return String::new();
    };
    transcript_text(transcript, block)
}

pub(crate) fn transcript_text(transcript: &Transcript, block: &Block) -> String {
    let Some(turn) = transcript.turns.get(block.turn) else {
        return String::new();
    };
    let part_text = |part: &Part| -> String {
        match part {
            Part::Text { text, .. } | Part::Thinking { text, .. } | Part::Notice { text, .. } => {
                text.clone()
            }
            Part::Answer {
                question, answer, ..
            } => format!("{question}\n{answer}"),
            Part::ToolCall(call) if crate::visual::widget::source(call).is_some() => {
                crate::visual::widget::title(call)
            }
            Part::ToolCall(call) => format!("{} {}", call.name, call.target),
        }
    };
    match &block.kind {
        BlockKind::User => turn
            .parts
            .iter()
            .filter(|part| matches!(part, Part::Text { .. } | Part::Answer { .. }))
            .map(part_text)
            .collect::<Vec<_>>()
            .join("\n\n"),
        BlockKind::Steps(indices) => indices
            .iter()
            .filter_map(|i| turn.parts.get(*i))
            .map(part_text)
            .collect::<Vec<_>>()
            .join("\n"),
        BlockKind::Prose(i)
        | BlockKind::Widget(i)
        | BlockKind::Thinking(i)
        | BlockKind::Notice(i)
        | BlockKind::SubAgent(i) => turn.parts.get(*i).map(part_text).unwrap_or_default(),
    }
}

fn order_for(mode: SidebarMode, recent_order: RecentOrder) -> RecentOrder {
    match mode {
        SidebarMode::ByDate => recent_order,
        SidebarMode::ByProject => RecentOrder::Updated,
    }
}

#[cfg(test)]
mod split_tests {
    use super::*;
    #[test]
    fn snoozing_one_pane_keeps_the_other_and_changing_lists_closes_the_split() {
        let mut s = crate::demo_app(false);
        crate::scenes::open(&mut s, "Retry billing client");
        let first = s.selected.clone().unwrap();
        s.toggle_split(false);
        crate::scenes::open(&mut s, "Fix flaky webhook");
        let other = s.selected.clone().unwrap();
        s.set_snooze(&first, Some(s.now_ms() + 1000));
        assert!(s.split.other.is_none());
        assert_eq!(s.selected, Some(other));
        s.toggle_split(false);
        s.toggle_snoozed();
        assert_eq!(s.selected, Some(first));
        assert!(s.split.other.is_none());
    }
    #[test]
    fn both_panes_keep_drafts_and_only_accept_their_own_tail() {
        let mut s = crate::demo_app(false);
        crate::scenes::open(&mut s, "Retry billing client");
        let first = s.selected.clone().unwrap();
        s.composers.get_mut(&first).unwrap().draft.text = "unsent".into();
        s.toggle_split(false);
        crate::scenes::open(&mut s, "Fix flaky webhook");
        let other = s.selected.clone().unwrap();
        let generation = s.open.as_ref().unwrap().generation;
        assert_ne!(s.split.other.as_ref().unwrap().generation, generation);
        s.select(first.clone());
        assert_eq!(s.composers[&first].draft.text, "unsent");
        assert!(s.apply(Message::TranscriptFailed {
            generation,
            error: anyhow::anyhow!("peer")
        }));
        assert!(s.open.as_ref().unwrap().error.is_none());
        assert_eq!(
            s.split
                .other
                .as_ref()
                .unwrap()
                .error
                .as_ref()
                .unwrap()
                .to_string(),
            "peer"
        );
        assert_eq!(s.pane(true).unwrap().key, other);
        s.toggle_split(true);
        assert!(s.split.stacked);
        s.toggle_split(true);
        assert!(!s.apply(Message::TranscriptFailed {
            generation,
            error: anyhow::anyhow!("late")
        }));
        assert!(s.split.other.is_none());
        assert_eq!(s.selected, Some(first));
        s.toggle_split(true);
        s.set_scope(SessionScope::Archive);
        assert!(s.split.other.is_none());
    }
}
