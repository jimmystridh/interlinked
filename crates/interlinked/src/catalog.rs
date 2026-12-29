//! The sidebar's model: every Top-level Session in scope, the Project it
//! belongs to, and the order rows are shown in.
//!
//! The shown order is frozen between re-sorts. New data updates rows in place
//! (title, time, Live dot) and appends unseen Sessions at the end of their
//! group; only `resort` moves rows, and the app calls it when the sidebar has
//! been idle for a while, so an active Session never jumps under the pointer.

mod projects;

pub use interlinked_host::catalog::SessionKey;
pub use projects::Projects;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use agent_history_lib::{
    AgentHistory, ConversationMeta, Harness, ListingHeads, Project, SessionKind, SessionPreview,
    SessionScope,
};
use chrono::{Datelike, Local, TimeZone};

#[derive(Debug, Clone)]
pub struct Entry {
    pub meta: ConversationMeta,
    pub project: Project,
    pub title: String,
    pub activity_ms: i64,
    pub created_ms: i64,
}

impl Entry {
    pub fn key(&self) -> SessionKey {
        SessionKey::of(&self.meta)
    }

    pub fn project_key(&self) -> std::borrow::Cow<'_, str> {
        self.project
            .path()
            .map(|p| p.to_string_lossy())
            .unwrap_or("unknown".into())
    }

    /// What ran the Session: its Harness, or the Claude desktop app (its Code
    /// tab or Cowork).
    pub fn source_label(&self) -> &'static str {
        match self.meta.kind {
            agent_history_lib::SessionKind::Cowork => "Cowork",
            agent_history_lib::SessionKind::ClaudeDesktop => "Claude desktop",
            _ => self.meta.harness.label(),
        }
    }

    /// The time the sidebar orders and dates this row by.
    pub fn time_ms(&self, order: RecentOrder) -> i64 {
        match order {
            RecentOrder::Updated => self.activity_ms,
            RecentOrder::Created => self.created_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarMode {
    ByProject,
    ByDate,
}

impl SidebarMode {
    pub fn setting(self) -> &'static str {
        match self {
            Self::ByProject => "project",
            Self::ByDate => "date",
        }
    }

    pub fn from_setting(value: &str) -> Self {
        if value == "date" {
            Self::ByDate
        } else {
            Self::ByProject
        }
    }
}

/// Which time the Recent list goes by: last activity or when it started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecentOrder {
    #[default]
    Updated,
    Created,
}

impl RecentOrder {
    pub const ALL: [Self; 2] = [Self::Updated, Self::Created];

    pub fn setting(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::Created => "created",
        }
    }

    pub fn from_setting(value: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|order| order.setting() == value)
            .unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Updated => "Updated",
            Self::Created => "Created",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarItem {
    Group {
        key: String,
        title: String,
        count: usize,
        collapsed: bool,
    },
    Session(SessionKey),
}

impl SidebarItem {
    pub fn key(&self) -> String {
        match self {
            Self::Group { key, .. } => format!("group/{key}"),
            Self::Session(session) => session.row_key(),
        }
    }

    pub fn is_session(&self, key: &SessionKey) -> bool {
        matches!(self, Self::Session(session) if session == key)
    }
}

const ACTIVE_MS: i64 = 60_000;
const FADE_MS: i64 = 180_000;

#[derive(Default)]
pub struct Catalog {
    // When the sidebar shows the archive, turns and phone commands still own live sessions.
    background: Option<Box<Catalog>>,
    pending_sort: Option<bool>,
    touched: HashMap<SessionKey, i64>,
    now: Option<i64>,
    entries: HashMap<SessionKey, Entry>,
    /// Shown order, most recent first; changes only in `resort` or `replace`.
    order: Vec<SessionKey>,
    /// Session order inside the shown order, per key, for stable grouping.
    rank: HashMap<SessionKey, usize>,
    loaded: bool,
    order_by: RecentOrder,
}

impl Catalog {
    pub fn ordered_by(order_by: RecentOrder) -> Self {
        Self {
            order_by,
            ..Self::default()
        }
    }

    pub fn switch(&mut self, scope: SessionScope) {
        let order = self.order_by;
        match scope {
            SessionScope::Archive => {
                let live = std::mem::replace(self, Self::ordered_by(order));
                self.background = Some(Box::new(live));
            }
            SessionScope::Live => {
                *self = self.background.take().map(|c| *c).unwrap_or_default();
                self.set_order_by(order);
            }
        }
    }

    pub fn live(&self) -> &Self {
        self.background.as_deref().unwrap_or(self)
    }

    pub fn live_mut(&mut self) -> &mut Self {
        match self.background {
            Some(ref mut live) => live,
            None => self,
        }
    }

    pub fn any(&self, key: &SessionKey) -> Option<&Entry> {
        self.get(key).or_else(|| self.background.as_ref()?.get(key))
    }

    pub fn order_by(&self) -> RecentOrder {
        self.order_by
    }

    /// Asked for by the person, so rows move at once rather than when idle.
    pub fn set_order_by(&mut self, order_by: RecentOrder) {
        if self.order_by != order_by {
            self.order_by = order_by;
            self.resort();
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn get(&self, key: &SessionKey) -> Option<&Entry> {
        self.entries.get(key)
    }

    #[cfg(test)]
    pub fn get_mut_for_tests(&mut self, key: &SessionKey) -> Option<&mut Entry> {
        self.entries.get_mut(key)
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.order.iter().filter_map(|key| self.entries.get(key))
    }

    pub fn find_id(&self, harness: Harness, id: &str) -> Option<&Entry> {
        self.entries.get(&SessionKey {
            harness,
            id: id.to_string(),
        })
    }

    pub fn insert_local(&mut self, entry: Entry) {
        let key = entry.key();
        self.entries.insert(key.clone(), entry);
        self.order.insert(0, key);
        self.rerank();
    }
    pub fn remove_local(&mut self, key: &SessionKey) {
        self.entries.remove(key);
        self.order.retain(|k| k != key);
        self.rerank();
    }
    pub fn set_title(&mut self, key: &SessionKey, title: &str) -> bool {
        let mut changed = false;
        let display = single_line(title, TITLE_CHARS);
        if let Some(entry) = self.entries.get_mut(key) {
            if entry.title != display || entry.meta.custom_title.as_deref() != Some(title) {
                entry.title = display;
                entry.meta.custom_title = Some(title.to_string());
                changed = true;
            }
        }
        if let Some(live) = &mut self.background {
            changed |= live.set_title(key, title);
        }
        changed
    }
    pub fn retain(&mut self, keep: impl Fn(&Entry) -> bool + Copy) {
        if let Some(live) = &mut self.background {
            live.retain(keep);
        }
        self.entries.retain(|_, entry| keep(entry));
        self.order.retain(|key| self.entries.contains_key(key));
        self.rerank();
    }

    /// Keeps existing rows in place until the next sort.
    pub fn merge(&mut self, fresh: Vec<Entry>) -> bool {
        let first_load = !self.loaded;
        self.loaded = true;
        let fresh_keys: HashSet<SessionKey> = fresh.iter().map(Entry::key).collect();
        let mut changed = first_load;
        let before = self.order.len();
        self.order.retain(|key| fresh_keys.contains(key));
        changed |= self.order.len() != before;
        let mut new_keys = Vec::new();
        for entry in fresh {
            let key = entry.key();
            match self.entries.get(&key) {
                Some(old) if same_row(old, &entry) => {}
                Some(_) => {
                    changed = true;
                    self.entries.insert(key, entry);
                }
                None => {
                    changed = true;
                    new_keys.push((entry.time_ms(self.order_by), key.clone()));
                    self.entries.insert(key, entry);
                }
            }
        }
        self.entries.retain(|key, _| fresh_keys.contains(key));
        new_keys.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.order_key().cmp(&b.1.order_key()))
        });
        if first_load {
            self.order = new_keys.into_iter().map(|(_, key)| key).collect();
        } else {
            self.order.extend(new_keys.into_iter().map(|(_, key)| key));
        }
        self.rerank();
        changed
    }

    pub fn touch(&mut self, key: &SessionKey, now: i64) {
        self.now = Some(now);
        self.pending_sort = None;
        self.touched.insert(key.clone(), now);
    }

    pub fn refresh_time(&mut self, now: i64) -> bool {
        if self
            .now
            .is_some_and(|last| now >= last && now - last < 2000)
        {
            return false;
        }
        self.now = Some(now);
        self.pending_sort = None;
        self.touched.retain(|key, _| self.entries.contains_key(key));
        true
    }

    fn timestamp(&self, key: &SessionKey) -> i64 {
        let t = self.entries[key].time_ms(self.order_by);
        if self.order_by == RecentOrder::Updated {
            t.max(self.touched.get(key).copied().unwrap_or(t))
        } else {
            t
        }
    }

    pub fn heat(&self, key: &SessionKey, now: i64) -> f32 {
        let Some(entry) = self.entries.get(key) else {
            return 0.;
        };
        let stamp = entry
            .activity_ms
            .max(self.touched.get(key).copied().unwrap_or(0));
        (1. - now.saturating_sub(stamp) as f32 / FADE_MS as f32).clamp(0., 1.)
    }

    fn rank_time(&self, key: &SessionKey) -> i64 {
        let t = self.timestamp(key);
        if self.order_by == RecentOrder::Updated
            && self.now.is_some_and(|n| n.saturating_sub(t) < ACTIVE_MS)
        {
            i64::MAX
        } else {
            t
        }
    }

    pub fn needs_resort(&mut self) -> bool {
        if let Some(pending) = self.pending_sort {
            return pending;
        }
        let pending = self
            .order
            .windows(2)
            .any(|p| self.rank_time(&p[0]) < self.rank_time(&p[1]));
        self.pending_sort = Some(pending);
        pending
    }

    pub fn resort(&mut self) {
        let mut order = std::mem::take(&mut self.order);
        order.sort_by_cached_key(|k| std::cmp::Reverse(self.rank_time(k)));
        self.order = order;
        self.rerank();
        self.pending_sort = Some(false);
    }

    fn rerank(&mut self) {
        self.pending_sort = None;
        self.rank = self
            .order
            .iter()
            .enumerate()
            .map(|(i, key)| (key.clone(), i))
            .collect();
    }

    /// The rows the sidebar shows, flattened with their group headers.
    pub fn items(
        &self,
        mode: SidebarMode,
        keep: &dyn Fn(&Entry) -> bool,
        collapsed: &HashSet<String>,
        now_ms: i64,
        starred: Option<&HashSet<SessionKey>>,
        records: &HashMap<String, crate::workspace::Record>,
    ) -> Vec<SidebarItem> {
        let visible = self.entries().filter(|entry| keep(entry));
        let mut groups: Vec<(String, String, Vec<SessionKey>)> = Vec::new();
        let mut group_index: HashMap<String, usize> = HashMap::new();
        let mut stars = (STARRED_GROUP.to_string(), "Starred".to_string(), Vec::new());
        for entry in visible {
            if starred.is_some_and(|starred| starred.contains(&entry.key())) {
                stars.2.push(entry.key());
                continue;
            }
            let custom = records
                .get(&entry.key().row_key())
                .and_then(|r| r.group.as_ref());
            let (key, title) = if let Some(g) = custom {
                (g.key(), g.name.clone())
            } else {
                match mode {
                    SidebarMode::ByProject => {
                        let key = entry.project_key();
                        let title = project_title(&key);
                        (key.into_owned(), title)
                    }
                    SidebarMode::ByDate => date_group(self.timestamp(&entry.key()), now_ms),
                }
            };
            let index = *group_index.entry(key.clone()).or_insert_with(|| {
                groups.push((key, title, Vec::new()));
                groups.len() - 1
            });
            groups[index].2.push(entry.key());
        }
        if mode == SidebarMode::ByDate {
            groups.sort_by_key(|(key, _, _)| DATE_GROUPS.iter().position(|(k, _)| k == key));
        }
        groups.sort_by_key(|(k, _, _)| !k.starts_with("custom/"));
        if !stars.2.is_empty() {
            groups.insert(0, stars);
        }
        let mut items = Vec::new();
        for (key, title, mut sessions) in groups {
            sessions.sort_by_cached_key(|k| {
                let rank = records.get(&k.row_key()).and_then(|r| r.order.as_deref());
                (rank.is_none(), rank)
            });
            let is_collapsed = collapsed.contains(&key);
            items.push(SidebarItem::Group {
                key,
                title,
                count: sessions.len(),
                collapsed: is_collapsed,
            });
            if !is_collapsed {
                items.extend(sessions.into_iter().map(SidebarItem::Session));
            }
        }
        items
    }

    /// The Session shown just before or after `current` in `items`.
    pub fn neighbour(
        items: &[SidebarItem],
        current: Option<&SessionKey>,
        forward: bool,
    ) -> Option<SessionKey> {
        let sessions: Vec<&SessionKey> = items
            .iter()
            .filter_map(|item| match item {
                SidebarItem::Session(key) => Some(key),
                SidebarItem::Group { .. } => None,
            })
            .collect();
        let position = current.and_then(|current| sessions.iter().position(|key| *key == current));
        let next = match (position, forward) {
            (None, _) => 0,
            (Some(i), true) => (i + 1).min(sessions.len().saturating_sub(1)),
            (Some(i), false) => i.saturating_sub(1),
        };
        sessions.get(next).map(|key| (*key).clone())
    }
}

fn same_row(a: &Entry, b: &Entry) -> bool {
    a.title == b.title
        && a.activity_ms == b.activity_ms
        && a.created_ms == b.created_ms
        && a.project == b.project
        && a.meta.path == b.meta.path
        && a.meta.file == b.meta.file
        && a.meta.git_branch == b.meta.git_branch
        && a.meta.model == b.meta.model
}

pub fn project_title(key: &str) -> String {
    if key == "unknown" {
        return Project::Unknown.name();
    }
    crate::computers::project_title(key).unwrap_or_else(|| {
        std::path::Path::new(key)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(key)
            .to_owned()
    })
}

/// The group key of the Starred section, kept apart from Project paths
/// (always absolute) and date keys.
const STARRED_GROUP: &str = "starred";

const DATE_GROUPS: [(&str, &str); 5] = [
    ("today", "Today"),
    ("yesterday", "Yesterday"),
    ("week", "This week"),
    ("month", "This month"),
    ("earlier", "Earlier"),
];

fn date_group(activity_ms: i64, now_ms: i64) -> (String, String) {
    let day = |ms: i64| {
        Local
            .timestamp_millis_opt(ms)
            .single()
            .map(|t| t.date_naive())
    };
    let index = match (day(activity_ms), day(now_ms)) {
        (Some(then), Some(today)) => {
            let days = (today - then).num_days();
            if days <= 0 {
                0
            } else if days == 1 {
                1
            } else if days < 7 {
                2
            } else if then.year() == today.year() && then.month() == today.month() {
                3
            } else {
                4
            }
        }
        _ => 4,
    };
    let (key, title) = DATE_GROUPS[index];
    (key.to_string(), title.to_string())
}

const STARTUP_CACHE: &str = "catalog-v1.json";
pub(crate) const TITLE_CHARS: usize = 120;

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct FileStamp {
    size: u64,
    modified: std::time::SystemTime,
    harness: Harness,
    updated_at: Option<i64>,
    has_title: bool,
}

fn file_stamp(meta: &ConversationMeta) -> Option<FileStamp> {
    if meta.kind != SessionKind::File || meta.file.extension()? != "jsonl" {
        return None;
    }
    let metadata = std::fs::metadata(&meta.file).ok()?;
    Some(FileStamp {
        size: metadata.len(),
        modified: metadata.modified().ok()?,
        harness: meta.harness,
        updated_at: meta.updated_at,
        has_title: meta.title().is_some(),
    })
}

type Previews = HashMap<PathBuf, (FileStamp, SessionPreview)>;

#[derive(serde::Serialize, serde::Deserialize)]
struct StartupCache<P = Previews> {
    heads: ListingHeads,
    previews: P,
}

#[derive(Default)]
pub struct PreviewCache {
    previews: Previews,
    dirty: bool,
}

impl PreviewCache {
    pub fn restore(history: &AgentHistory) -> Self {
        let path = history.data_dir().join(STARTUP_CACHE);
        let Some(cache) = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<StartupCache>(&bytes).ok())
        else {
            return Self::default();
        };
        history.seed_listing_heads(cache.heads);
        Self {
            previews: cache.previews,
            dirty: false,
        }
    }

    pub fn save(&mut self, history: &AgentHistory) -> anyhow::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let dir = history.data_dir();
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        let cache = StartupCache {
            heads: history.listing_heads(),
            previews: &self.previews,
        };
        std::io::Write::write_all(&mut file, &serde_json::to_vec(&cache)?)?;
        file.persist(dir.join(STARTUP_CACHE))?;
        self.dirty = false;
        Ok(())
    }

    /// Previews of `sessions`, reading only files that changed, on every core.
    fn previews(
        &mut self,
        history: &AgentHistory,
        sessions: &[ConversationMeta],
    ) -> Vec<SessionPreview> {
        let mut missing = Vec::new();
        let mut out = vec![SessionPreview::default(); sessions.len()];
        let mut seen = HashSet::new();
        for (i, meta) in sessions.iter().enumerate() {
            let Some(stamp) = file_stamp(meta) else {
                out[i] = history.preview(meta);
                continue;
            };
            seen.insert(&meta.file);
            match self.previews.get(&meta.file) {
                Some((old, preview)) if *old == stamp => out[i] = preview.clone(),
                _ => missing.push((i, stamp)),
            }
        }
        let stale: Vec<_> = missing.iter().map(|&(i, _)| &sessions[i]).collect();
        for ((i, stamp), mut preview) in missing.into_iter().zip(history.previews(&stale)) {
            let meta = &sessions[i];
            // Retain only the text needed to display the sidebar title.
            if preview.title.is_some() || stamp.has_title {
                preview.first_prompt = None;
            }
            for text in [&mut preview.title, &mut preview.first_prompt]
                .into_iter()
                .flatten()
            {
                *text = single_line(text, TITLE_CHARS);
            }
            self.previews
                .insert(meta.file.clone(), (stamp, preview.clone()));
            self.dirty = true;
            out[i] = preview;
        }
        let before = self.previews.len();
        self.previews.retain(|path, _| seen.contains(path));
        self.dirty |= self.previews.len() != before;
        out
    }
}

/// Lists every Top-level Session in `scope` with its Project. Runs off the
/// UI thread: it reads file heads and tails and walks the filesystem for git roots.
pub fn load(
    history: &AgentHistory,
    resolver: &Projects,
    previews: &mut PreviewCache,
    scope: SessionScope,
) -> Vec<Entry> {
    let sessions = match scope {
        SessionScope::Live => history.list_sessions(None),
        SessionScope::Archive => history.list_archived_sessions(None),
    };
    let previews = previews.previews(history, &sessions);
    let projects = resolver.resolve(&sessions);
    sessions
        .into_iter()
        .zip(previews)
        .zip(projects)
        .map(|((meta, preview), project)| {
            let created_ms = meta.created_at.unwrap_or(0);
            let activity_ms = preview
                .last_activity_ms
                .or(meta.updated_at)
                .unwrap_or(created_ms);
            let title = [
                meta.custom_title.as_deref(),
                preview.title.as_deref(),
                meta.title(),
                preview.first_prompt.as_deref(),
            ]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|title| !title.is_empty())
            .map_or_else(
                || "Untitled session".to_string(),
                |title| single_line(title, TITLE_CHARS),
            );
            Entry {
                meta,
                project,
                title,
                activity_ms,
                created_ms,
            }
        })
        .collect()
}

pub fn single_line(text: &str, max_chars: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        flat
    } else {
        let cut: String = flat.chars().take(max_chars).collect();
        format!("{}…", cut.trim_end())
    }
}

/// "now", "5m", "3h", "2d", "Mar 4".
pub fn relative_time(ms: i64, now_ms: i64) -> String {
    let seconds = (now_ms - ms).max(0) / 1000;
    match seconds {
        0..=59 => "now".to_string(),
        60..=3599 => format!("{}m", seconds / 60),
        3600..=86_399 => format!("{}h", seconds / 3600),
        86_400..=604_799 => format!("{}d", seconds / 86_400),
        _ => Local
            .timestamp_millis_opt(ms)
            .single()
            .map(|t| {
                let today = Local
                    .timestamp_millis_opt(now_ms)
                    .single()
                    .map(|n| n.year());
                if today == Some(t.year()) {
                    t.format("%b %-d").to_string()
                } else {
                    t.format("%b %Y").to_string()
                }
            })
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_history_lib::SessionKind;
    use std::path::PathBuf;

    fn entry(id: &str, project: &str, activity_ms: i64) -> Entry {
        Entry {
            meta: ConversationMeta {
                id: id.into(),
                harness: Harness::Claude,
                path: Some(project.into()),
                created_at: Some(activity_ms),
                updated_at: Some(activity_ms),
                file: PathBuf::from(format!("/{id}.jsonl")),
                summary: Some(id.into()),
                custom_title: None,
                git_branch: None,
                model: None,
                kind: SessionKind::File,
                archived: false,
            },
            project: Project::Directory(PathBuf::from(project)),
            title: id.into(),
            activity_ms,
            created_ms: activity_ms,
        }
    }

    fn shown(catalog: &Catalog) -> Vec<String> {
        catalog.entries().map(|e| e.meta.id.clone()).collect()
    }

    #[test]
    fn a_directory_change_within_one_project_refreshes_the_session() {
        let mut catalog = Catalog::default();
        let mut session = entry("same", "/repo", 1);
        session.meta.harness = Harness::Codex;
        catalog.merge(vec![session.clone()]);
        session.meta.path = Some("/repo/src".into());
        assert!(catalog.merge(vec![session.clone()]));
        assert_eq!(
            catalog.get(&session.key()).unwrap().meta.path,
            session.meta.path
        );
    }

    #[test]
    fn activity_promotes_immediately_then_stays_stable_and_cools_off() {
        let mut catalog = Catalog::default();
        let a = entry("a", "/p", 300);
        let b = entry("b", "/p", 200);
        let c = entry("c", "/q", 100);
        catalog.merge(vec![a.clone(), b.clone(), c.clone()]);
        let now = 400_000;
        catalog.touch(&c.key(), now);
        assert!(catalog.needs_resort());
        catalog.resort();
        assert_eq!(shown(&catalog), ["c", "a", "b"]);
        catalog.touch(&b.key(), now + 10_000);
        catalog.resort();
        assert_eq!(shown(&catalog), ["c", "b", "a"]);
        catalog.touch(&b.key(), now + 40_000);
        assert!(!catalog.needs_resort());
        assert_eq!(catalog.heat(&c.key(), now), 1.);
        assert_eq!(catalog.heat(&c.key(), now + FADE_MS / 2), 0.5);
        assert_eq!(catalog.heat(&c.key(), now + FADE_MS), 0.);
        catalog.refresh_time(now + ACTIVE_MS);
        assert!(catalog.needs_resort());
        catalog.resort();
        assert_eq!(shown(&catalog), ["b", "c", "a"]);
    }

    #[test]
    fn activity_does_not_move_rows_until_resort() {
        let mut catalog = Catalog::default();
        catalog.merge(vec![
            entry("a", "/p", 300),
            entry("b", "/p", 200),
            entry("c", "/q", 100),
        ]);
        assert_eq!(shown(&catalog), ["a", "b", "c"]);

        let changed = catalog.merge(vec![
            entry("a", "/p", 300),
            entry("b", "/p", 200),
            entry("c", "/q", 900),
        ]);
        assert!(changed);
        assert_eq!(
            shown(&catalog),
            ["a", "b", "c"],
            "c stays put while the sidebar is busy"
        );
        assert!(catalog.needs_resort());

        catalog.resort();
        assert_eq!(shown(&catalog), ["c", "a", "b"]);
        assert!(!catalog.needs_resort());
    }

    #[test]
    fn created_order_ranks_and_dates_rows_by_their_start() {
        let day = 86_400_000;
        let now = 40 * day;
        let started = |id, created_ms, activity_ms| Entry {
            created_ms,
            activity_ms,
            ..entry(id, "/p", activity_ms)
        };
        let mut catalog = Catalog::default();
        catalog.merge(vec![
            started("old-but-busy", now - 20 * day, now),
            started("new-and-quiet", now - 2 * day, now - 2 * day),
        ]);
        assert_eq!(shown(&catalog), ["old-but-busy", "new-and-quiet"]);

        catalog.set_order_by(RecentOrder::Created);

        assert_eq!(shown(&catalog), ["new-and-quiet", "old-but-busy"]);
        let groups: Vec<String> = catalog
            .items(
                SidebarMode::ByDate,
                &|_| true,
                &HashSet::new(),
                now,
                None,
                &HashMap::new(),
            )
            .into_iter()
            .filter_map(|item| match item {
                SidebarItem::Group { title, .. } => Some(title),
                SidebarItem::Session(_) => None,
            })
            .collect();
        assert_eq!(groups, ["This week", "Earlier"]);
    }

    #[test]
    fn new_sessions_append_and_removed_ones_disappear() {
        let mut catalog = Catalog::default();
        catalog.merge(vec![entry("a", "/p", 300), entry("b", "/p", 200)]);
        catalog.merge(vec![entry("b", "/p", 200), entry("n", "/p", 999)]);
        assert_eq!(shown(&catalog), ["b", "n"]);
        assert!(
            !catalog.merge(vec![entry("b", "/p", 200), entry("n", "/p", 999)]),
            "same data is no change"
        );
    }

    #[test]
    fn items_group_by_project_and_collapse() {
        let mut catalog = Catalog::default();
        catalog.merge(vec![
            entry("a", "/p", 300),
            entry("c", "/q", 250),
            entry("b", "/p", 200),
        ]);
        let collapsed: HashSet<String> = ["/q".to_string()].into();
        let items = catalog.items(
            SidebarMode::ByProject,
            &|_| true,
            &collapsed,
            1000,
            None,
            &HashMap::new(),
        );
        let keys: Vec<String> = items.iter().map(SidebarItem::key).collect();
        assert_eq!(
            keys,
            ["group//p", "session/CC/a", "session/CC/b", "group//q"]
        );
        assert_eq!(
            Catalog::neighbour(
                &items,
                Some(&SessionKey {
                    harness: Harness::Claude,
                    id: "a".into()
                }),
                true
            ),
            Some(SessionKey {
                harness: Harness::Claude,
                id: "b".into()
            })
        );
    }

    #[test]
    fn starred_sessions_lead_in_their_own_group() {
        let mut catalog = Catalog::default();
        catalog.merge(vec![
            entry("a", "/p", 300),
            entry("s1", "/p", 250),
            entry("b", "/q", 200),
            entry("s2", "/q", 400),
        ]);
        let starred: HashSet<SessionKey> = ["s1", "s2"]
            .map(|id| SessionKey {
                harness: Harness::Claude,
                id: id.into(),
            })
            .into();
        let keys = |starred: Option<&HashSet<SessionKey>>| -> Vec<String> {
            catalog
                .items(
                    SidebarMode::ByProject,
                    &|_| true,
                    &HashSet::new(),
                    1000,
                    starred,
                    &HashMap::new(),
                )
                .iter()
                .map(SidebarItem::key)
                .collect()
        };
        assert_eq!(
            keys(Some(&starred)),
            [
                "group/starred",
                "session/CC/s2",
                "session/CC/s1",
                "group//p",
                "session/CC/a",
                "group//q",
                "session/CC/b",
            ],
            "newest first, and only there"
        );
        assert_eq!(
            keys(None).len(),
            6,
            "no Starred group outside the live list"
        );
        assert_eq!(
            keys(Some(&HashSet::new()))[0],
            "group//q",
            "absent when nothing is starred"
        );
    }

    #[test]
    fn relative_times_read_short() {
        assert_eq!(relative_time(1_000, 31_000), "now");
        assert_eq!(relative_time(0, 5 * 60_000), "5m");
        assert_eq!(relative_time(0, 3 * 3_600_000), "3h");
        assert_eq!(single_line("a\n  b   c", 3), "a b…");
    }

    #[test]
    fn startup_revalidates_previews_and_rebuilds_a_broken_cache() {
        let home = tempfile::tempdir().unwrap();
        let roots = agent_history_lib::HistoryRoots::under_home(home.path());
        let project = roots.claude_projects.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let file = project.join("a.jsonl");
        let prompt = format!("{}omitted", "x".repeat(150));
        let record = serde_json::json!({"type":"user","message":{"role":"user","content":prompt}});
        std::fs::write(&file, record.to_string()).unwrap();
        let cache = roots.data_dir.join(STARTUP_CACHE);
        let launch = || {
            let history = AgentHistory::with_roots(roots.clone());
            let mut previews = PreviewCache::restore(&history);
            let entries = load(
                &history,
                &Projects::default(),
                &mut previews,
                SessionScope::Live,
            );
            let changed = previews.dirty;
            previews.save(&history).unwrap();
            (
                entries.into_iter().map(|e| e.title).collect::<Vec<_>>(),
                changed,
            )
        };

        let expected = vec![single_line(&prompt, TITLE_CHARS)];
        assert_eq!(launch(), (expected.clone(), true));
        assert!(!std::fs::read_to_string(&cache).unwrap().contains("omitted"));
        assert_eq!(launch(), (expected.clone(), false));
        std::fs::write(&cache, "truncated").unwrap();
        assert_eq!(launch(), (expected, true));
        std::fs::write(&file, r#"{"type":"custom-title","customTitle":"Renamed"}"#).unwrap();
        assert_eq!(launch(), (vec!["Renamed".to_string()], true));
        std::fs::remove_file(file).unwrap();
        assert_eq!(launch(), (vec![], true));
        assert!(!std::fs::read_to_string(cache).unwrap().contains("Renamed"));
    }

    #[test]
    fn startup_rechecks_droid_parent_links_after_restart() {
        let home = tempfile::tempdir().unwrap();
        let roots = agent_history_lib::HistoryRoots::under_home(home.path());
        let sessions = roots.factory_home.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let parent = sessions.join("parent.jsonl");
        std::fs::write(
            &parent,
            r#"{"type":"session_start","id":"parent","title":"Parent"}"#,
        )
        .unwrap();
        std::fs::write(
            sessions.join("child.jsonl"),
            r#"{"type":"session_start","id":"child","callingSessionId":"parent","title":"Child"}"#,
        )
        .unwrap();
        let launch = || {
            let history = AgentHistory::with_roots(roots.clone());
            let mut previews = PreviewCache::restore(&history);
            let entries = load(
                &history,
                &Projects::default(),
                &mut previews,
                SessionScope::Live,
            );
            previews.save(&history).unwrap();
            entries.into_iter().map(|e| e.meta.id).collect::<Vec<_>>()
        };
        assert_eq!(launch(), ["parent"]);
        assert_eq!(launch(), ["parent"]);
        std::fs::remove_file(parent).unwrap();
        assert_eq!(launch(), ["child"]);
    }

    #[test]
    #[ignore = "reads the real history under $HOME"]
    fn loading_the_real_catalog() {
        let history = AgentHistory::new();
        for harness in Harness::all() {
            let started = std::time::Instant::now();
            let n = history.list_sessions(Some(*harness)).len();
            println!("{}: {n} in {:?}", harness.label(), started.elapsed());
        }
        let resolver = Projects::default();
        let mut previews = PreviewCache::default();
        let started = std::time::Instant::now();
        let entries = load(&history, &resolver, &mut previews, SessionScope::Live);
        let first = started.elapsed();
        let started = std::time::Instant::now();
        let again = load(&history, &resolver, &mut previews, SessionScope::Live);
        let second = started.elapsed();
        let untitled = entries
            .iter()
            .filter(|e| e.title == "Untitled session")
            .count();
        println!(
            "{} sessions: first load {first:?}, cached load {second:?}, untitled {untitled}",
            entries.len()
        );
        assert_eq!(entries.len(), again.len());
    }
}
