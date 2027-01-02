//! Work that runs off the UI thread. Each worker sends its results to the
//! app's inbox and wakes the window; `App::drain` applies them in `poll`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use agent_history_lib::semantic::{
    self, Meaning, SearchMode, SemanticEvent, SemanticRequest, SemanticWorker,
};
use agent_history_lib::{
    AgentHistory, AntigravityReader, Blocker, ConversationMeta, HistoryRoots, IndexProgress,
    SearchHit, SearchIndex, SemanticSearch, SemanticStatus, SessionLocator, SessionScope,
    SyncStats, TailChange, Transcript, TranscriptTail,
};
use rune::Waker;

use crate::catalog::{self, Entry, SessionKey};

/// The session list is re-read when the history changes on disk, at most
/// this often while it keeps changing (an agent writing every second).
const CATALOG_MIN_INTERVAL: Duration = Duration::from_secs(3);
/// Between reloads the worker rests at least this many times as long as the
/// last reload took, so a slow history never keeps a core busy.
const CATALOG_REST_FACTOR: u32 = 5;
/// And at least this often, in case a change was not reported.
const CATALOG_FALLBACK: Duration = Duration::from_secs(60);
/// How often the open Transcript checks for new lines. Bursts of appends
/// within one interval arrive as one update, so a busy agent re-lays the
/// transcript at most this often.
const TAIL_INTERVAL: Duration = Duration::from_millis(250);
/// How often the search index catches up with the history.
const INDEX_INTERVAL: Duration = Duration::from_secs(60);
/// How often the semantic index embeds new and changed Sessions.
const SEMANTIC_INTERVAL: Duration = Duration::from_secs(120);
/// Search hits asked of each index.
const SEARCH_HITS: usize = 50;

pub enum Message {
    #[cfg(target_os = "macos")]
    DiskAccess(u64, crate::disk_access::Report),
    #[cfg(target_os = "macos")]
    ProjectAccess(u64, Result<(), String>),
    CodexDefault(crate::models::Choice),
    FollowUp(uuid::Uuid, Result<Option<String>, &'static str>),
    DeviceModel(u64, &'static str),
    CardTitle(crate::ideas::WrittenTitle),
    Browser(Box<crate::browser::Event>),
    PullUpdate(Box<crate::pr_watch::Update>),
    Source(Box<crate::source::ResultEvent>),
    BoardWorktree(Box<crate::boards::WorktreeCreated>),
    CardDirectoryChecked {
        generation: u64,
        missing: Option<String>,
    },
    BoardScratch(Box<crate::boards::BoardScratchCreated>),
    BoardCleanup(Box<crate::boards::WorktreeRemoved>),
    BoardsChanged,
    BoardJira(Box<crate::jira::board::Event>),
    CardImagesAdded {
        card_id: String,
        errors: Vec<String>,
    },
    CardThumbnail(std::path::PathBuf, Option<crate::visual::Bitmap>),
    Rewind(
        uuid::Uuid,
        bool,
        Result<interlinked_host::rewind::Preview, String>,
    ),
    Folders(
        uuid::Uuid,
        Result<interlinked_host::transfer::Folders, String>,
    ),
    Copied(
        Box<crate::computers::transfer::Plan>,
        Result<crate::computers::transfer::Receipt, String>,
    ),
    TransferFinished(Box<crate::computers::transfer::Plan>, Result<(), String>),
    Presence(crate::presence::Sample),
    Tailnet(Result<Vec<crate::computers::Peer>, String>),
    ComputerModels {
        id: uuid::Uuid,
        harness: agent_history_lib::Harness,
        result: Result<Vec<crate::models::Model>, String>,
    },
    Computer {
        name: String,
        id: uuid::Uuid,
        result: Result<interlinked_host::protocol::Event, String>,
    },
    Jira(Result<crate::jira::Response, String>),
    Native(crate::native::Event),
    Mcp(crate::mcp::Event),
    McpApp(Box<crate::visual::resource::Event>),
    Usage(crate::dashboard::Update),
    Picture(std::path::PathBuf, Option<crate::visual::Bitmap>),
    Widget(
        crate::visual::widget::Key,
        Option<crate::visual::widget::Rendered>,
    ),
    Remote(crate::remote::Event),
    External(crate::remote::external::Event),
    DirectPair(String, Result<(String, String), String>),
    Health {
        harness: agent_history_lib::Harness,
        result: Result<crate::providers::Health, String>,
    },
    AccountStatus(String),
    ProfileReady(String, Result<(), String>),
    Attached {
        key: SessionKey,
        file: std::path::PathBuf,
    },
    Suggestions {
        key: SessionKey,
        request: u64,
        rows: Vec<crate::compose::Suggestion>,
    },
    StorageError(String),
    QuickReady(Box<crate::quick::Ready>),
    Scratch(Box<crate::scratch::Done>),
    ProjectFolder(u64, anyhow::Result<bool>),
    Lab(Option<crate::lab::Lab>),
    LabCreated(u64, anyhow::Result<String>),
    RepathChecked(u64, anyhow::Result<String>),
    OpenVisual(Result<String, String>, bool),
    Background(bool, Result<(), String>),
    Models {
        harness: agent_history_lib::Harness,
        result: Result<Vec<crate::models::Model>, String>,
    },
    Turn {
        key: SessionKey,
        generation: u64,
        update: crate::runner::Update,
    },
    LiveCatalog(Vec<Entry>),
    Catalog {
        scope: SessionScope,
        entries: Vec<Entry>,
        stars: std::collections::HashSet<crate::catalog::SessionKey>,
        labels: agent_history_lib::LabelBook,
    },
    Transcript {
        generation: u64,
        transcript: Arc<Transcript>,
        change: TailChange,
        remote_blocker: Option<Blocker>,
    },
    TranscriptFailed {
        generation: u64,
        error: anyhow::Error,
    },
    Detail {
        generation: u64,
        key: String,
        result: Box<Result<agent_history_lib::ToolCall, String>>,
    },
    Child {
        generation: u64,
        call: String,
        transcript: Result<Arc<Transcript>, String>,
    },
    IndexProgress(IndexProgress),
    IndexReady(Result<SyncStats, String>),
    SearchResults {
        query: String,
        hits: Vec<SearchHit>,
    },
    /// Sessions closest in meaning to `key`.
    SimilarResults {
        key: SessionKey,
        hits: Vec<SearchHit>,
    },
    Semantic(SemanticEvent),
    ToolOutputScan {
        query: String,
        scanned: usize,
        total: usize,
    },
    RemoteMove {
        name: String,
        id: uuid::Uuid,
        outcome: ActionOutcome,
    },
    ActionDone(ActionOutcome),
    RenameDone {
        key: SessionKey,
        name: String,
        queued: bool,
        silent: bool,
        result: Result<(), RenameFailure>,
    },
    Blocker {
        key: SessionKey,
        blocker: Option<Blocker>,
    },
}

pub struct SearchRequest {
    pub query: String,
    /// Asks for the Sessions closest in meaning to this one instead.
    pub similar_to: Option<SessionKey>,
    /// Sessions to read for matches in Tool call output, most relevant
    /// first; `None` searches the index only.
    pub tool_output: Option<Arc<Vec<ConversationMeta>>>,
}

const SCAN_REPORT_INTERVAL: Duration = Duration::from_millis(200);

/// Streams hits from Tool call output until every Session is read or a
/// newer request arrives, which it hands back.
fn scan_tool_output(
    history: &AgentHistory,
    query: &str,
    sessions: &[ConversationMeta],
    requests: &Receiver<SearchRequest>,
    outbox: &Outbox,
) -> Option<SearchRequest> {
    let mut found = Vec::new();
    let mut reported = Instant::now();
    for (index, meta) in sessions.iter().enumerate() {
        if let Ok(newer) = requests.try_recv() {
            return Some(newer);
        }
        if let Ok(transcript) = history.get_transcript_for(&meta.locator()) {
            found.extend(agent_history_lib::tool_output::hit(
                meta,
                &transcript,
                query,
            ));
        }
        let scanned = index + 1;
        if reported.elapsed() >= SCAN_REPORT_INTERVAL || scanned == sessions.len() {
            reported = Instant::now();
            let hits = std::mem::take(&mut found);
            let (query, total) = (query.to_string(), sessions.len());
            if !hits.is_empty()
                && !outbox.send(Message::SearchResults {
                    query: query.clone(),
                    hits,
                })
            {
                return None;
            }
            if !outbox.send(Message::ToolOutputScan {
                query,
                scanned,
                total,
            }) {
                return None;
            }
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    Session(SessionKey),
    Repathed(SessionKey, String),
    Restored(SessionKey),
}

impl Selection {
    pub fn key(&self) -> &SessionKey {
        match self {
            Self::Session(key) | Self::Restored(key) | Self::Repathed(key, _) => key,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RenameFailure {
    pub detail: String,
    pub retryable: bool,
}

#[derive(Debug, Clone)]
pub struct ActionOutcome {
    pub message: String,
    pub detail: Option<String>,
    pub failed: bool,
    /// Session to select once the list has the result.
    pub select: Option<Selection>,
    /// Whether the session list should be re-read now.
    pub refresh: bool,
    /// What the toast's Undo button reverses, if it has one.
    pub undo: Option<crate::state::Undo>,
}

#[derive(Clone)]
pub struct Outbox {
    tx: Sender<Message>,
    waker: Arc<OnceLock<Waker>>,
}

impl Outbox {
    pub fn send(&self, message: Message) -> bool {
        let sent = self.tx.send(message).is_ok();
        if let Some(wake) = self.waker.get() {
            wake();
        }
        sent
    }
}

enum CatalogEvent {
    Scope(SessionScope),
    Changed,
}

pub struct Workers {
    pub history: Arc<AgentHistory>,
    outbox: Outbox,
    pub inbox: Receiver<Message>,
    waker: Arc<OnceLock<Waker>>,
    catalog: Arc<Sender<CatalogEvent>>,
    pub projects: Arc<catalog::Projects>,
    _watcher: Option<notify::RecommendedWatcher>,
    tail_generation: [Arc<AtomicU64>; 2],
    search: Option<Sender<SearchRequest>>,
    blockers: Option<Sender<(SessionKey, ConversationMeta)>>,
    rebuild: Option<Sender<()>>,
    index: Arc<Mutex<Option<Arc<SearchIndex>>>>,
    semantic: Option<Arc<SemanticWorker>>,
    /// Whether an open Session keeps following appends after its first read.
    pub follow: bool,
}

impl Drop for Workers {
    fn drop(&mut self) {
        self.close(false);
        self.close(true);
    }
}

fn combined(
    root: &TranscriptTail,
    peer: &Option<(crate::handoff::Pair, Vec<TranscriptTail>)>,
) -> Arc<Transcript> {
    Arc::new(match peer {
        Some((pair, stream)) => crate::handoff::merge_all(
            pair,
            root.transcript(),
            stream.iter().map(|t| t.transcript()),
        ),
        None => crate::handoff::clean(root.transcript().clone()),
    })
}

impl Workers {
    pub fn start(
        history: Arc<AgentHistory>,
        roots: &HistoryRoots,
        scope: SessionScope,
        background: bool,
        semantic: SemanticSearch,
    ) -> Self {
        let (tx, inbox) = mpsc::channel();
        let waker = Arc::new(OnceLock::new());
        let outbox = Outbox {
            tx,
            waker: waker.clone(),
        };
        let (catalog, catalog_requests) = mpsc::channel();
        let catalog = Arc::new(catalog);
        let projects = if background {
            let events = Arc::downgrade(&catalog);
            catalog::Projects::background(move || {
                if let Some(sender) = events.upgrade() {
                    let _ = sender.send(CatalogEvent::Changed);
                }
            })
        } else {
            catalog::Projects::default()
        };
        let (board_store, board_outbox) = (history.boards(), outbox.clone());
        let mut workers = Self {
            projects: Arc::new(projects),
            history,
            outbox,
            inbox,
            waker,
            _watcher: if background {
                let boards = follow_boards(board_store, board_outbox);
                watch(roots, (*catalog).clone(), boards)
            } else {
                None
            },
            catalog,
            tail_generation: std::array::from_fn(|i| Arc::new(AtomicU64::new(i as u64))),
            search: None,
            blockers: None,
            rebuild: None,
            index: Arc::new(Mutex::new(None)),
            semantic: None,
            follow: true,
        };
        if background {
            let home = roots.codex_home.clone();
            let outbox = workers.outbox();
            thread::spawn(move || {
                if let Some(choice) = crate::models::Choice::configured_codex(&home) {
                    outbox.send(Message::CodexDefault(choice));
                }
            });
            let (send, first_live) = mpsc::channel();
            workers.spawn_catalog(scope, catalog_requests, send);
            workers.spawn_index(first_live);
            if semantic.status() != SemanticStatus::Unavailable {
                workers.spawn_semantic(semantic);
            }
            workers.spawn_search();
            workers.spawn_blockers();
        }
        workers
    }

    pub fn set_waker(&self, waker: Waker) {
        let _ = self.waker.set(waker);
    }

    pub fn waker(&self) -> Option<Waker> {
        self.waker.get().cloned()
    }

    pub fn outbox(&self) -> Outbox {
        self.outbox.clone()
    }

    /// Re-reads the session list for `scope` now.
    pub fn refresh_catalog(&self, scope: SessionScope) {
        let _ = self.catalog.send(CatalogEvent::Scope(scope));
    }

    fn spawn_catalog(
        &self,
        initial: SessionScope,
        events: Receiver<CatalogEvent>,
        first_live: Sender<Vec<ConversationMeta>>,
    ) {
        let history = self.history.clone();
        let outbox = self.outbox();
        let resolver = self.projects.clone();
        thread::Builder::new()
            .name("catalog".into())
            .spawn(move || {
                let mut previews = catalog::PreviewCache::restore(&history);
                let mut archive = catalog::PreviewCache::default();
                let mut first_live = Some(first_live);
                let mut start_index = |entries: &[Entry]| {
                    if let Some(send) = first_live.take() {
                        let _ = send.send(entries.iter().map(|e| e.meta.clone()).collect());
                    }
                };
                let mut last_save = None::<Instant>;
                let mut scope = initial;
                let mut changed_since: Option<Instant> = None;
                loop {
                    let loaded_at = Instant::now();
                    let cache = match scope {
                        SessionScope::Live => &mut previews,
                        SessionScope::Archive => &mut archive,
                    };
                    let entries = catalog::load(&history, &resolver, cache, scope);
                    if scope == SessionScope::Live {
                        start_index(&entries);
                    }
                    let stars = crate::state::star_keys(&history);
                    let labels = history.labels().read();
                    let min_interval =
                        CATALOG_MIN_INTERVAL.max(loaded_at.elapsed() * CATALOG_REST_FACTOR);
                    if !outbox.send(Message::Catalog {
                        scope,
                        entries,
                        stars,
                        labels,
                    }) {
                        return;
                    }
                    if scope == SessionScope::Archive {
                        let entries =
                            catalog::load(&history, &resolver, &mut previews, SessionScope::Live);
                        start_index(&entries);
                        if !outbox.send(Message::LiveCatalog(entries)) {
                            return;
                        }
                    }
                    if last_save.is_none_or(|t| t.elapsed() >= CATALOG_FALLBACK) {
                        let _ = previews.save(&history);
                        last_save = Some(Instant::now());
                    }
                    changed_since = changed_since.filter(|at| *at > loaded_at);
                    loop {
                        let wait = match changed_since {
                            Some(_) => min_interval.saturating_sub(loaded_at.elapsed()),
                            None => CATALOG_FALLBACK,
                        };
                        match events.recv_timeout(wait) {
                            Ok(CatalogEvent::Scope(next)) => {
                                scope = next;
                                break;
                            }
                            Ok(CatalogEvent::Changed) => {
                                changed_since.get_or_insert_with(Instant::now);
                            }
                            Err(RecvTimeoutError::Timeout) => break,
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                    }
                }
            })
            .expect("spawn catalog worker");
    }

    /// Drops the search index and builds it again from the whole history.
    pub fn rebuild_index(&self) {
        if let Some(rebuild) = &self.rebuild {
            let _ = rebuild.send(());
        }
    }

    fn spawn_index(&mut self, first_live: Receiver<Vec<ConversationMeta>>) {
        let (rebuild, rebuilds) = mpsc::channel::<()>();
        self.rebuild = Some(rebuild);
        let history = self.history.clone();
        let outbox = self.outbox();
        let shared = self.index.clone();
        thread::Builder::new()
            .name("search-index".into())
            .spawn(move || {
                let index = match SearchIndex::open_for(&history) {
                    Ok(index) => Arc::new(index),
                    Err(error) => {
                        outbox.send(Message::IndexReady(Err(error.to_string())));
                        return;
                    }
                };
                *shared.lock().unwrap() = Some(index.clone());
                let Ok(live) = first_live.recv() else { return };
                let mut first = Some(live);
                loop {
                    let mut sessions = first.take().unwrap_or_else(|| history.list_sessions(None));
                    sessions.extend(history.list_archived_sessions(None));
                    let mut last_progress = Instant::now();
                    let result = index.sync(&history, &sessions, |progress| {
                        if last_progress.elapsed() > Duration::from_millis(200) {
                            last_progress = Instant::now();
                            outbox.send(Message::IndexProgress(progress));
                        }
                    });
                    if !outbox.send(Message::IndexReady(result.map_err(|e| e.to_string()))) {
                        return;
                    }
                    match rebuilds.recv_timeout(INDEX_INTERVAL) {
                        Ok(()) => {
                            if let Err(error) = index.clear() {
                                outbox.send(Message::IndexReady(Err(error.to_string())));
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            })
            .expect("spawn index worker");
    }

    fn spawn_semantic(&mut self, semantic: SemanticSearch) {
        let outbox = self.outbox();
        self.semantic = Some(Arc::new(SemanticWorker::spawn(
            self.history.clone(),
            semantic,
            SEMANTIC_INTERVAL,
            move |event| {
                outbox.send(Message::Semantic(event));
            },
        )));
    }

    /// Turns semantic search on or off, or rebuilds its index; progress and
    /// results arrive as `Message::Semantic`.
    pub fn semantic(&self, request: SemanticRequest) {
        if let Some(worker) = &self.semantic {
            worker.request(request);
        }
    }

    pub(crate) fn spawn_search(&mut self) {
        let (tx, requests) = mpsc::channel::<SearchRequest>();
        self.search = Some(tx);
        let outbox = self.outbox();
        let shared = self.index.clone();
        let semantic = self.semantic.clone();
        let history = self.history.clone();
        thread::Builder::new()
            .name("search".into())
            .spawn(move || {
                let mut next = None;
                loop {
                    let Some(mut request) = next.take().or_else(|| requests.recv().ok()) else {
                        return;
                    };
                    while let Ok(newer) = requests.try_recv() {
                        request = newer;
                    }
                    let handles = semantic.as_ref().and_then(|worker| worker.handles());
                    if let Some(key) = request.similar_to {
                        let hits = handles
                            .and_then(|handles| {
                                handles
                                    .index
                                    .similar(key.harness, &key.id, SEARCH_HITS)
                                    .ok()
                            })
                            .map(semantic::hybrid::meaning_hits)
                            .unwrap_or_default();
                        if !outbox.send(Message::SimilarResults { key, hits }) {
                            return;
                        }
                        continue;
                    }
                    let index = shared.lock().unwrap().clone();
                    let hits = match index {
                        Some(index) => {
                            let mut embedder = handles.as_ref().map(|h| h.embedder.clone());
                            let meaning = handles.as_ref().zip(embedder.as_mut()).map(
                                |(handles, embedder)| Meaning {
                                    index: &handles.index,
                                    embedder,
                                },
                            );
                            semantic::hybrid::search(
                                &index,
                                meaning,
                                &request.query,
                                SearchMode::Both,
                                SEARCH_HITS,
                                None,
                            )
                            .unwrap_or_default()
                        }
                        None => Vec::new(),
                    };
                    let query = request.query.clone();
                    if !outbox.send(Message::SearchResults { query, hits }) {
                        return;
                    }
                    if let Some(sessions) = &request.tool_output {
                        next = scan_tool_output(
                            &history,
                            &request.query,
                            sessions,
                            &requests,
                            &outbox,
                        );
                    }
                }
            })
            .expect("spawn search worker");
    }

    /// Coalesce repeated checks of the same Session without dropping the other
    /// half of a linked pair or a selection followed by a hover.
    fn spawn_blockers(&mut self) {
        let (tx, requests) = mpsc::channel::<(SessionKey, ConversationMeta)>();
        self.blockers = Some(tx);
        let outbox = self.outbox();
        let history = self.history.clone();
        thread::Builder::new()
            .name("blockers".into())
            .spawn(move || {
                while let Ok(request) = requests.recv() {
                    let pending = std::iter::once(request)
                        .chain(requests.try_iter())
                        .collect::<std::collections::HashMap<_, _>>();
                    for (key, meta) in pending {
                        let blocker = history.admission_blocker(&meta);
                        if !outbox.send(Message::Blocker { key, blocker }) {
                            return;
                        }
                    }
                }
            })
            .expect("spawn blocker worker");
    }

    /// What keeps `meta` from being changed: reported later as
    /// `Message::Blocker`, or answered now when no workers run.
    pub fn check_blocker(
        &self,
        key: SessionKey,
        meta: ConversationMeta,
    ) -> Option<Option<Blocker>> {
        match &self.blockers {
            Some(blockers) => {
                let _ = blockers.send((key, meta));
                None
            }
            None => Some(self.history.admission_blocker(&meta)),
        }
    }

    pub fn search(&self, request: SearchRequest) {
        if let Some(search) = &self.search {
            let _ = search.send(request);
        }
    }

    pub fn open_ssh(&self, companion: bool, route: crate::computers::Route) -> u64 {
        let current = self.tail_generation[usize::from(companion)].clone();
        let generation = current.fetch_add(2, Ordering::SeqCst) + 2;
        let follow = self.follow && !route.archived;
        let out = self.outbox();
        thread::spawn(move || {
            let mut last = None;
            let mut failures = 0u32;
            while current.load(Ordering::SeqCst) == generation {
                match route.snapshot() {
                    Ok(snapshot) => {
                        failures = 0;
                        if last.as_ref() != Some(&snapshot) {
                            if !out.send(Message::Transcript {
                                remote_blocker: snapshot.1,
                                generation,
                                transcript: snapshot.0.clone(),
                                change: TailChange::Reloaded,
                            }) {
                                break;
                            }
                            last = Some(snapshot);
                        }
                    }
                    Err(e) => {
                        if last.is_none()
                            && failures == 0
                            && !out.send(Message::TranscriptFailed {
                                generation,
                                error: e,
                            })
                        {
                            break;
                        }
                        failures = failures.saturating_add(1);
                    }
                }
                if !follow || Arc::strong_count(&current) == 1 {
                    break;
                }
                thread::sleep(Duration::from_secs((5 << failures.min(3)).min(30)));
            }
        });
        generation
    }

    /// Each pane owns a disjoint sequence of generations, even across focus changes.
    pub fn open(
        &self,
        companion: bool,
        locator: SessionLocator,
        peer: Option<(crate::handoff::Pair, Vec<SessionLocator>)>,
    ) -> u64 {
        let current = self.tail_generation[usize::from(companion)].clone();
        let generation = current.fetch_add(2, Ordering::SeqCst) + 2;
        let history = self.history.clone();
        let outbox = self.outbox();
        let follow = self.follow;
        thread::Builder::new()
            .name("tail".into())
            .spawn(move || {
                let mut tail = match history.tail(&locator) {
                    Ok(tail) => tail,
                    Err(error) => {
                        outbox.send(Message::TranscriptFailed {
                            generation,
                            error: error.into(),
                        });
                        return;
                    }
                };
                let mut other = match peer {
                    Some((pair, locators)) => match locators
                        .iter()
                        .map(|l| history.tail(l))
                        .collect::<agent_history_lib::Result<Vec<_>>>()
                    {
                        Ok(stream) => Some((pair, stream)),
                        Err(error) => {
                            outbox.send(Message::TranscriptFailed {
                                generation,
                                error: error.into(),
                            });
                            return;
                        }
                    },
                    None => None,
                };
                outbox.send(Message::Transcript {
                    generation,
                    remote_blocker: None,
                    transcript: combined(&tail, &other),
                    change: TailChange::Reloaded,
                });
                while follow && current.load(Ordering::SeqCst) == generation {
                    thread::sleep(TAIL_INTERVAL);
                    if current.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    let change = tail.poll(&history).and_then(|own| {
                        for stream in other.iter_mut().flat_map(|(_, streams)| streams.iter_mut()) {
                            let theirs = stream.poll(&history)?;
                            if theirs != TailChange::Unchanged {
                                return Ok(theirs);
                            }
                        }
                        Ok(own)
                    });
                    match change {
                        Ok(TailChange::Unchanged) => {}
                        Ok(change) => {
                            let transcript = combined(&tail, &other);
                            if !outbox.send(Message::Transcript {
                                generation,
                                transcript,
                                change,
                                remote_blocker: None,
                            }) {
                                return;
                            }
                        }
                        Err(agent_history_lib::HistoryError::Sqlite(_))
                            if tail.locator().file().exists() => {}
                        Err(error) => {
                            outbox.send(Message::TranscriptFailed {
                                generation,
                                error: error.into(),
                            });
                            return;
                        }
                    }
                }
            })
            .expect("spawn tail worker");
        generation
    }

    /// Follows a newly bound local Session before catalog promotion rekeys it,
    /// polling until the Harness creates the native transcript on disk.
    pub fn open_bound(
        &self,
        companion: bool,
        harness: agent_history_lib::Harness,
        id: String,
        cwd: Option<String>,
    ) -> u64 {
        let current = self.tail_generation[usize::from(companion)].clone();
        let generation = current.fetch_add(2, Ordering::SeqCst) + 2;
        let history = self.history.clone();
        let outbox = self.outbox();
        let follow = self.follow;
        thread::Builder::new()
            .name("tail".into())
            .spawn(move || {
                let mut tail = loop {
                    if current.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    if let Some(locator) = history.locate_session(harness, &id, cwd.as_deref()) {
                        if let Ok(tail) = history.tail(&locator) {
                            break tail;
                        }
                    }
                    if !follow {
                        return;
                    }
                    thread::sleep(TAIL_INTERVAL);
                };
                if !outbox.send(Message::Transcript {
                    generation,
                    remote_blocker: None,
                    transcript: Arc::new(tail.transcript().clone()),
                    change: TailChange::Reloaded,
                }) {
                    return;
                }
                while follow && current.load(Ordering::SeqCst) == generation {
                    thread::sleep(TAIL_INTERVAL);
                    if current.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    match tail.poll(&history) {
                        Ok(TailChange::Unchanged) => {}
                        Ok(change) => {
                            if !outbox.send(Message::Transcript {
                                generation,
                                transcript: Arc::new(tail.transcript().clone()),
                                change,
                                remote_blocker: None,
                            }) {
                                return;
                            }
                        }
                        Err(agent_history_lib::HistoryError::Sqlite(_))
                            if tail.locator().file().exists() => {}
                        Err(error) => {
                            outbox.send(Message::TranscriptFailed {
                                generation,
                                error: error.into(),
                            });
                            return;
                        }
                    }
                }
            })
            .expect("spawn tail worker");
        generation
    }

    pub fn swap_tails(&mut self) {
        self.tail_generation.swap(0, 1);
    }

    pub fn close(&self, companion: bool) {
        self.tail_generation[usize::from(companion)].fetch_add(2, Ordering::SeqCst);
    }

    pub fn load_child(&self, generation: u64, call: String, locator: SessionLocator) {
        let history = self.history.clone();
        let outbox = self.outbox();
        thread::spawn(move || {
            let transcript = history
                .get_transcript_for(&locator)
                .map(Arc::new)
                .map_err(|error| error.to_string());
            outbox.send(Message::Child {
                generation,
                call,
                transcript,
            });
        });
    }

    pub fn run(&self, work: impl FnOnce(&AgentHistory) -> ActionOutcome + Send + 'static) {
        let history = self.history.clone();
        let outbox = self.outbox();
        thread::spawn(move || {
            let outcome = work(&history);
            outbox.send(Message::ActionDone(outcome));
        });
    }

    pub fn check_card_directory(&self, generation: u64, directory: String) {
        let outbox = self.outbox();
        thread::spawn(move || {
            let path = std::path::Path::new(&directory);
            let missing = path.is_absolute() && matches!(path.try_exists(), Ok(false));
            outbox.send(Message::CardDirectoryChecked {
                generation,
                missing: missing.then_some(directory),
            });
        });
    }

    pub fn check_repath(&self, id: u64, input: String, demo: Option<std::path::PathBuf>) {
        let outbox = self.outbox();
        thread::spawn(move || {
            let result = crate::actions::working_directory(&input, demo.as_deref());
            outbox.send(Message::RepathChecked(id, result));
        });
    }

    pub fn rename(
        &self,
        key: SessionKey,
        meta: ConversationMeta,
        name: String,
        queued: bool,
        silent: bool,
    ) {
        let history = self.history.clone();
        let outbox = self.outbox();
        thread::spawn(move || {
            let result = history.rename(&meta, &name).map(|_| ()).map_err(|error| {
                let retryable = matches!(
                    error,
                    agent_history_lib::HistoryError::SessionRunning(_)
                        | agent_history_lib::HistoryError::SessionOpen(_)
                );
                RenameFailure {
                    detail: error.to_string(),
                    retryable,
                }
            });
            outbox.send(Message::RenameDone {
                key,
                name,
                queued,
                silent,
                result,
            });
        });
    }
}

/// Reports changes under the history's roots to the catalog worker.
/// Reports Board changes written by `ah` or another app. Send on the returned
/// channel when the database files change.
fn follow_boards(store: agent_history_lib::BoardStore, outbox: Outbox) -> Sender<()> {
    let (touched, files) = mpsc::channel();
    thread::spawn(move || {
        let Ok(mut changes) = store.changes() else {
            return;
        };
        while files.recv().is_ok() {
            thread::sleep(Duration::from_millis(50));
            while files.try_recv().is_ok() {}
            if changes.any().unwrap_or(false) {
                outbox.send(Message::BoardsChanged);
            }
        }
    });
    touched
}

fn is_boards_file(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(agent_history_lib::BOARDS_FILE))
        .is_some_and(|suffix| suffix.is_empty() || suffix == "-wal")
}

fn watch(
    roots: &HistoryRoots,
    catalog: Sender<CatalogEvent>,
    boards: Sender<()>,
) -> Option<notify::RecommendedWatcher> {
    use notify::{RecursiveMode, Watcher};
    // agent-history's own data directory changes constantly while the search
    // index builds; of its files only the Stars and Labels describe sessions.
    // The Claude desktop app's sessions also keep VM caches and outputs; only
    // its session records and transcripts describe sessions.
    let data_dir = roots.data_dir.clone();
    let desktop_dir = roots.claude_desktop.clone();
    let gemini_home = roots.gemini_home.clone();
    let describes_sessions = move |path: &std::path::Path| {
        if path.starts_with(&data_dir) {
            return path.file_name().is_some_and(|name| {
                name == agent_history_lib::STARS_FILE || name == agent_history_lib::LABELS_FILE
            });
        }
        if path.starts_with(&desktop_dir) {
            return path
                .extension()
                .is_some_and(|ext| ext == "json" || ext == "jsonl");
        }
        // Reading Antigravity's WAL index can update it on every catalog scan.
        if path.starts_with(&gemini_home) {
            return path.extension().is_none_or(|ext| ext != "db-shm");
        }
        true
    };
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else {
            return;
        };
        if event.kind.is_access() {
            return;
        }
        if event.paths.iter().any(|path| is_boards_file(path)) {
            let _ = boards.send(());
        }
        if event.paths.iter().any(|path| describes_sessions(path)) {
            let _ = catalog.send(CatalogEvent::Changed);
        }
    })
    .ok()?;
    let desktop = agent_history_lib::ClaudeDesktop::at(roots.claude_desktop.clone());
    let directories = [
        roots.claude_projects.clone(),
        roots.codex_home.clone(),
        roots.factory_home.clone(),
        desktop.code_dir(),
        desktop.cowork_dir(),
        roots
            .opencode_db
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default(),
    ];
    for directory in directories.iter().filter(|dir| dir.is_dir()) {
        let _ = watcher.watch(directory, RecursiveMode::Recursive);
    }
    // `~/.gemini` also holds caches and logs that change constantly; only the
    // conversation files, their annotations and the summaries database
    // describe sessions.
    let antigravity = AntigravityReader::with_home(roots.gemini_home.clone());
    let summaries = antigravity.summaries_db();
    for directory in antigravity
        .conversation_dirs()
        .into_iter()
        .chain(antigravity.annotation_dirs())
        .chain(summaries.parent().map(std::path::Path::to_path_buf))
        .chain([roots.data_dir.clone()])
        .filter(|dir| dir.is_dir())
    {
        let _ = watcher.watch(&directory, RecursiveMode::NonRecursive);
    }
    Some(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_changes_by_another_process_are_reported_once() {
        let home = tempfile::tempdir().unwrap();
        let store = agent_history_lib::BoardStore::at(home.path().join("boards.sqlite"));
        let board = |name: &str| agent_history_lib::BoardConfig {
            name: name.into(),
            ..Default::default()
        };
        store.create_board(board("Mine"), 1).unwrap();
        let (tx, inbox) = mpsc::channel();
        let outbox = Outbox {
            tx,
            waker: Arc::new(OnceLock::new()),
        };
        let touched = follow_boards(store.clone(), outbox);
        let wait = Duration::from_millis(400);
        touched.send(()).unwrap();
        assert!(inbox.recv_timeout(wait).is_err());

        store.create_board(board("Theirs"), 2).unwrap();
        touched.send(()).unwrap();
        let message = inbox.recv_timeout(Duration::from_secs(5));
        assert!(matches!(message, Ok(Message::BoardsChanged)));
        touched.send(()).unwrap();
        assert!(inbox.recv_timeout(wait).is_err());
    }
}
