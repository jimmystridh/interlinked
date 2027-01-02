//! SSH destinations are independent of the Harness's native session IDs.
//! Only the helper resolves native paths and invokes a remote CLI.
pub(crate) mod ssh;
mod tailnet;
pub mod transfer;
pub use tailnet::Peer;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use agent_history_lib::{
    Blocker, ConversationMeta, Harness, Part, Project, Role, SessionKind, Settings, Transcript,
    Turn,
};
use anyhow::{bail, ensure, Context, Result};
use interlinked_host::protocol::{Event, Request, Target};
use rune::TextEdit;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::catalog::{Entry, SessionKey};
use crate::runner::{Channel, RunSpec};
use crate::state::App;
use crate::workers::Message;
use crate::workspace::Panel;

const SECTION: &str = "ssh_computers";
const SCHEME: &str = "ssh://";

#[derive(Clone, Serialize, Deserialize)]
pub struct Host {
    pub id: Uuid,
    pub destination: String,
    pub shared: bool,
    pub enabled: bool,
}

impl Host {
    pub(crate) fn scope(&self, id: &str) -> String {
        format!("ssh-{}-{id}", self.id.simple())
    }
    pub fn location(&self, cwd: &str) -> String {
        format!("{SCHEME}{}/{cwd}", self.destination)
    }
}

pub fn split(path: &str) -> Option<(&str, &str)> {
    path.strip_prefix(SCHEME)?.split_once('/')
}

pub fn project_title(path: &str) -> Option<String> {
    let (destination, cwd) = split(path)?;
    Some(format!("{destination} · {}", project_folder(cwd)))
}

pub fn project_folder(cwd: &str) -> &str {
    cwd.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(cwd)
}

pub fn is_valid_remote_path(os: &str, path: &str) -> bool {
    if os == "windows" {
        path.starts_with(r"\\")
            || matches!(
                path.as_bytes(),
                [b'a'..=b'z' | b'A'..=b'Z', b':', b'\\' | b'/', ..]
            )
    } else {
        path.starts_with('/')
    }
}

type Snapshot = (Arc<Transcript>, Option<Blocker>);
type Cache = Arc<Mutex<Option<(Option<Instant>, Snapshot)>>>;

#[derive(Clone)]
pub struct Route {
    pub(crate) host: Host,
    pub(crate) cwd: String,
    pub(crate) native: Option<SessionKey>,
    pub jobs: bool,
    pub lifecycle: bool,
    pub team_turns: bool,
    pub archived: bool,
    pub pair: Option<(crate::handoff::Pair, Vec<Route>)>,
    cache: Cache,
}

impl Route {
    pub(crate) fn archive_request(
        &self,
        pair: Option<&crate::handoff::Pair>,
        archive: bool,
    ) -> Result<Request> {
        let peers = pair
            .into_iter()
            .flat_map(|p| p.peers())
            .map(|k| self.native_key(k))
            .collect::<Result<Vec<_>>>()?;
        let key = self.native.clone().context("Missing native session")?;
        let cwd = self.cwd.clone();
        Ok(if peers.len() > 1 {
            Request::ArchiveGroup {
                key,
                cwd,
                peers,
                archive,
            }
        } else {
            Request::Archive {
                key,
                cwd,
                peer: peers.into_iter().next(),
                archive,
            }
        })
    }

    pub fn read(&self) -> Result<Arc<Transcript>> {
        Ok(self.snapshot()?.0)
    }

    pub fn snapshot(&self) -> Result<Snapshot> {
        let own = self.single()?;
        if let Some((pair, peer)) = &self.pair {
            let snapshots = peer.iter().map(Route::single).collect::<Result<Vec<_>>>()?;
            let active = pair
                .peers()
                .position(|k| Some(k) == pair.member(pair.active))
                .map_or(own.1, |i| snapshots[i].1);
            return Ok((
                Arc::new(crate::handoff::merge_all(
                    pair,
                    &own.0,
                    snapshots.iter().map(|s| s.0.as_ref()),
                )),
                active,
            ));
        }
        Ok(own)
    }

    fn single(&self) -> Result<Snapshot> {
        let mut cache = self.cache.lock().unwrap();
        if let Some((expires, t)) = cache.as_ref() {
            if expires.is_none_or(|deadline| Instant::now() < deadline) {
                return Ok(t.clone());
            }
        }
        let t = self.read_page_set(None)?;
        *cache = Some((Some(Instant::now() + Duration::from_secs(4)), t.clone()));
        Ok(t)
    }

    fn source<'a>(&'a self, key: &'a str) -> (&'a Route, &'a str) {
        if let Some((pair, peer)) = &self.pair {
            for (native, r) in pair.peers().zip(peer) {
                if let Some(raw) = key.strip_prefix(&format!("{}/", pair.prefix(native))) {
                    return (r, raw);
                }
            }
            if let Some(raw) = key.strip_prefix(&format!("{}/", pair.root.harness.badge())) {
                return (self, raw);
            }
        }
        (self, key)
    }

    pub fn detail(
        &self,
        parent: Option<&str>,
        call: &str,
    ) -> Result<interlinked_host::protocol::Detail> {
        let (route, raw) = self.source(parent.unwrap_or(call));
        let request = Request::Detail {
            key: route.native.clone().context("Missing session")?,
            cwd: route.cwd.clone(),
            archived: route.archived,
            call: if parent.is_some() { call } else { raw }.into(),
            child: parent.map(|_| raw.into()),
        };
        let Event::Detail(detail) = ssh::fetch(&route.host.destination, request)? else {
            bail!("Missing tool detail")
        };
        Ok(*detail)
    }

    pub fn child(&self, call: &str) -> Result<Arc<Transcript>> {
        let (source, raw) = self.source(call);
        Ok(source.read_page_set(Some(raw))?.0)
    }

    fn read_page_set(&self, child: Option<&str>) -> Result<Snapshot> {
        let key = self.native.clone().context("Waiting for the first turn")?;
        let mut t = Transcript::default();
        let mut before = None;
        let mut blocker = None;
        let mut bytes = 0;
        loop {
            let Event::Transcript {
                runtime,
                messages,
                older,
                busy,
            } = ssh::fetch(
                &self.host.destination,
                if let Some(call) = child {
                    Request::Child {
                        key: key.clone(),
                        cwd: self.cwd.clone(),
                        archived: self.archived,
                        call: call.into(),
                        before,
                    }
                } else if self.archived {
                    Request::ReadArchive {
                        key: key.clone(),
                        cwd: self.cwd.clone(),
                        before,
                        structured: true,
                    }
                } else {
                    Request::Read {
                        key: key.clone(),
                        cwd: self.cwd.clone(),
                        before,
                        structured: true,
                    }
                },
            )?
            else {
                bail!("Expected a remote transcript")
            };
            if before.is_none() {
                blocker = busy.map(|b| b.blocker(key.harness));
                t.runtime = runtime.unwrap_or_default();
            }
            let mut turns = Vec::new();
            for message in messages {
                bytes += message.size();
                if let Some(turn) = remote_turn(key.harness, message) {
                    turns.push(turn);
                }
            }
            turns.append(&mut t.turns);
            t.turns = turns;
            if older.is_none() {
                break;
            }
            if bytes >= 8_000_000 || t.turns.len() >= 1200 {
                t.turns.insert(0,Turn{key:"earlier".into(),role:Role::Assistant,model:None,timestamp_ms:None,
                    parts:vec![Part::Notice{key:"limit".into(),text:"Showing recent remote messages. Earlier history remains on the host.".into()}]});
                break;
            }
            ensure!(older < before || before.is_none(), "Invalid remote page");
            before = older;
        }
        Ok((Arc::new(t), blocker))
    }

    pub fn native_key(&self, key: &SessionKey) -> Result<SessionKey> {
        let id = key
            .id
            .strip_prefix(&self.host.scope(""))
            .context("Session belongs to a different computer")?;
        Ok(SessionKey {
            harness: key.harness,
            id: id.into(),
        })
    }

    pub fn run(mut self, spec: RunSpec, channel: Channel, ticket: Option<Uuid>) -> Result<()> {
        ensure!(
            ticket.is_some() && self.team_turns
                || (!spec.draft.plan
                    && !spec.draft.guidance.without_managed_tools
                    && spec.draft.guidance.instructions.is_empty()
                    && !(spec.compact && !spec.draft.text.is_empty())),
            "Update the remote helper for this turn. Nothing was sent."
        );
        ensure!(
            spec.draft.skills.is_empty(),
            "Use skills installed on the remote computer"
        );
        let cwd = self.cwd.clone();
        let same_folder =
            |m: &ConversationMeta| m.path.as_deref() == Some(self.host.location(&cwd).as_str());
        ensure!(
            same_folder(&spec.source) && spec.target.as_ref().is_none_or(same_folder),
            "Session moved to another project"
        );
        let source = self.native_key(&SessionKey::of(&spec.source))?;
        let destination = spec
            .target
            .as_ref()
            .map(|m| self.native_key(&SessionKey::of(m)))
            .transpose()?;
        let target = if let Some(start) = spec.start {
            ensure!(
                self.native.is_none() && start.bound.is_none(),
                "Cannot replace a missing session"
            );
            let fork = start
                .fork
                .filter(|key| key.harness == spec.choice.id.harness)
                .as_ref()
                .map(|key| self.native_key(key))
                .transpose()?;
            if fork.is_some() || start.seed.is_some() {
                Target::Branch {
                    cwd,
                    seed: start.seed,
                    fork,
                }
            } else {
                Target::New { cwd }
            }
        } else if source.harness != spec.choice.id.harness {
            Target::Switch {
                linked: spec
                    .linked
                    .iter()
                    .map(|k| self.native_key(k))
                    .collect::<Result<_>>()?,
                cwd,
                source,
                destination: destination.clone(),
            }
        } else {
            ensure!(
                destination.as_ref() == Some(&source),
                "Cannot replace a missing session"
            );
            Target::Resume { key: source, cwd }
        };
        self.native = destination;
        if let Some(id) = ticket {
            let files = pack(&spec.draft.files)?;
            let request = Request::Start {
                id,
                live_permissions: true,
                live_agents: true,
                lifecycle: self.lifecycle,
                job: Box::new(interlinked_host::protocol::Job {
                    plan: spec.draft.plan,
                    guidance: spec.draft.guidance,
                    browser: spec.browser,
                    target,
                    choice: spec.choice,
                    mode: spec.mode,
                    text: spec.draft.text,
                    files,
                    usage: spec.usage,
                    compact: spec.compact,
                }),
            };
            interlinked_host::protocol::encode(&request)?;
            ssh::monitor(Some(&self), id, Some(request), &channel, spec.commands)
        } else {
            ensure!(
                !spec.compact
                    && !spec.draft.plan
                    && spec.draft.files.is_empty()
                    && matches!(target, Target::New { .. } | Target::Resume { .. }),
                "Update interlinked-host for this action"
            );
            ssh::run(
                &self,
                Request::Turn {
                    target,
                    choice: spec.choice,
                    mode: spec.mode,
                    text: spec.draft.text,
                },
                &channel,
            )
        }
    }
}

fn pack(paths: &[std::path::PathBuf]) -> Result<Vec<interlinked_host::protocol::Attachment>> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use std::io::Read;
    ensure!(paths.len() <= 16, "Attach up to 16 files");
    let mut left = 32 * 1024 * 1024;
    paths
        .iter()
        .map(|p| {
            ensure!(
                p.is_absolute() && p.is_file(),
                "Attach individual files, not folders"
            );
            let name = p
                .file_name()
                .and_then(|f| f.to_str())
                .context("Invalid filename")?
                .to_owned();
            let mut bytes = Vec::new();
            std::fs::File::open(p)?
                .take(left + 1)
                .read_to_end(&mut bytes)?;
            left = left
                .checked_sub(bytes.len() as u64)
                .context("Attachments exceed 32 MiB")?;
            Ok(interlinked_host::protocol::Attachment {
                name,
                base64: STANDARD.encode(bytes),
            })
        })
        .collect()
}

pub struct Computer {
    pub codex_default: Option<crate::models::Choice>,
    pub host: Host,
    pub os: String,
    pub home: String,
    pub providers: Vec<Harness>,
    pub connected: bool,
    pub presence: bool,
    pub transfers: bool,
    pub jobs: bool,
    pub lifecycle: bool,
    pub team_turns: bool,
    pub retry_at: Option<Instant>,
    pub failures: u32,
    pub loading: bool,
    refresh_again: bool,
    pub error: Option<String>,
    entries: Vec<Entry>,
    caches: HashMap<SessionKey, Cache>,
}

impl Computer {
    pub fn system_name(&self) -> &'static str {
        match self.os.as_str() {
            "linux" => "Linux",
            "windows" => "Windows",
            "macos" => "macOS",
            _ => "Remote",
        }
    }

    fn new(host: Host) -> Self {
        Self {
            codex_default: None,
            host,
            os: String::new(),
            home: String::new(),
            providers: vec![],
            entries: vec![],
            caches: HashMap::new(),
            connected: false,
            presence: false,
            transfers: false,
            jobs: false,
            lifecycle: false,
            team_turns: false,
            retry_at: None,
            failures: 0,
            loading: false,
            refresh_again: false,
            error: None,
        }
    }

    pub fn online(&self) -> bool {
        self.host.enabled && self.connected && self.failures == 0
    }

    fn apply(&mut self, data: Event) -> Result<bool> {
        let Event::Catalog {
            codex_default,
            transfers,
            presence,
            jobs,
            lifecycle,
            team_turns,
            archived,
            os,
            home,
            available,
            sessions,
        } = data
        else {
            bail!("Expected a session list");
        };
        let capabilities_changed = !self.online()
            || self.codex_default != codex_default
            || self.transfers != transfers
            || self.jobs != jobs
            || self.team_turns != team_turns
            || self.presence != presence
            || self.providers != available;
        self.codex_default = codex_default;
        self.presence = presence;
        self.transfers = transfers;
        self.jobs = jobs;
        self.lifecycle = lifecycle;
        self.team_turns = team_turns;
        self.os = os;
        self.home = home;
        self.providers = available;
        let mut entries = vec![];
        let mut old = std::mem::take(&mut self.caches);
        for (session, archived) in sessions
            .into_iter()
            .map(|s| (s, false))
            .chain(archived.into_iter().map(|s| (s, true)))
        {
            let path = self.host.location(&session.cwd);
            let meta = ConversationMeta {
                id: self.host.scope(&session.key.id),
                harness: session.key.harness,
                path: Some(path.clone()),
                created_at: Some(session.updated),
                updated_at: Some(session.updated),
                file: Default::default(),
                summary: None,
                custom_title: None,
                git_branch: None,
                model: None,
                kind: SessionKind::File,
                archived,
            };
            let key = SessionKey::of(&meta);
            let cache = old.remove(&key).unwrap_or_default();
            self.caches.insert(key, cache);
            entries.push(Entry {
                meta,
                project: Project::Directory(path.into()),
                title: session.title,
                activity_ms: session.updated,
                created_ms: session.updated,
            });
        }
        let changed = capabilities_changed
            || self.entries.len() != entries.len()
            || self.entries.iter().zip(&entries).any(|(a, b)| {
                a.meta.id != b.meta.id
                    || a.meta.harness != b.meta.harness
                    || a.meta.archived != b.meta.archived
                    || a.meta.path != b.meta.path
                    || a.title != b.title
                    || a.activity_ms != b.activity_ms
            });
        self.entries = entries;
        self.connected = true;
        self.error = None;
        self.failures = 0;
        self.retry_at = Some(Instant::now() + Duration::from_secs(60));
        Ok(changed)
    }

    pub(crate) fn invalidate(&mut self, key: &SessionKey) {
        if let Some(cache) = self.caches.get_mut(key) {
            *cache = Cache::default();
        }
    }

    pub fn count(&self) -> usize {
        self.entries.iter().filter(|e| !e.meta.archived).count()
    }
}

#[derive(Default)]
pub struct Computers {
    pub peers: Option<Vec<Peer>>,
    pub filter: Option<Uuid>,
    pub discovering: bool,
    pub hosts: BTreeMap<String, Computer>,
    pub direct: Option<crate::remote::direct::Card>,
    pub address: TextEdit,
    pub error: Option<String>,
    pub new_on: Option<String>,
    pub transferring: Option<SessionKey>,
}

impl Computers {
    pub fn load(settings: &Settings) -> Self {
        let mut state = Self::default();
        for value in settings.section(SECTION).into_values() {
            if let Ok(host) = serde_json::from_value::<Host>(value) {
                if ssh::validate(&host.destination).is_ok() {
                    state
                        .hosts
                        .insert(host.destination.clone(), Computer::new(host));
                }
            }
        }
        state
    }

    pub fn include(&self, entries: &mut Vec<Entry>, archived: bool) {
        for c in self.hosts.values().filter(|c| c.online()) {
            entries.extend(
                c.entries
                    .iter()
                    .filter(|e| e.meta.archived == archived)
                    .cloned(),
            );
        }
    }

    pub fn reachable(&self, key: &SessionKey) -> bool {
        !key.id.starts_with("ssh-")
            || self
                .hosts
                .values()
                .any(|c| c.online() && key.id.starts_with(&c.host.scope("")))
    }

    pub(crate) fn accepts_project(&self, path: &str) -> bool {
        match split(path) {
            Some((name, _)) => self
                .hosts
                .get(name)
                .is_some_and(|c| c.host.enabled && self.filter.is_none_or(|id| c.host.id == id)),
            None => self.filter.is_none_or(|id| id.is_nil()),
        }
    }

    pub fn matches_filter(&self, key: &SessionKey) -> bool {
        match self.filter {
            None => true,
            Some(id) if id.is_nil() => !key.id.starts_with("ssh-"),
            Some(id) => key.id.starts_with(&format!("ssh-{}-", id.simple())),
        }
    }

    pub fn matches_computer(&self, entry: &Entry, needle: &str) -> bool {
        let Some((destination, _)) = entry.meta.path.as_deref().and_then(split) else {
            return false;
        };
        self.hosts.get(destination).is_some_and(|c| {
            c.system_name().to_ascii_lowercase().contains(needle)
                || destination.to_ascii_lowercase().contains(needle)
        })
    }

    pub fn draft_id(&self, path: &str) -> String {
        let id = format!("draft-{}", Uuid::new_v4());
        match split(path).and_then(|(dest, _)| self.hosts.get(dest)) {
            Some(c) => c.host.scope(&id),
            None => id,
        }
    }

    pub fn visible(&self, entry: &Entry, phone: bool) -> bool {
        let path = entry.meta.path.as_deref().unwrap_or_default();
        if !path.starts_with(SCHEME) {
            return true;
        }
        split(path)
            .and_then(|(dest, _)| self.hosts.get(dest))
            .is_some_and(|c| {
                c.online()
                    && (!phone || c.host.shared)
                    && entry.meta.id.starts_with(&c.host.scope(""))
            })
    }

    pub fn route(&self, entry: &Entry, draft: bool) -> Result<Option<Route>> {
        let Some(path) = entry.meta.path.as_deref().filter(|p| p.starts_with(SCHEME)) else {
            return Ok(None);
        };
        let (dest, cwd) = split(path).context("Invalid remote location")?;
        let c = self
            .hosts
            .get(dest)
            .filter(|c| c.online())
            .context("Computer offline")?;
        let key = entry.key();
        let id = key
            .id
            .strip_prefix(&c.host.scope(""))
            .context("Mismatched remote computer")?;
        let (native, cache) = if draft {
            (None, Cache::default())
        } else {
            (
                Some(SessionKey {
                    harness: key.harness,
                    id: id.into(),
                }),
                c.caches
                    .get(&key)
                    .cloned()
                    .context("Missing session on remote computer")?,
            )
        };
        Ok(Some(Route {
            host: c.host.clone(),
            jobs: c.jobs,
            lifecycle: c.lifecycle,
            team_turns: c.team_turns,
            archived: entry.meta.archived,
            pair: None,
            cwd: cwd.into(),
            native,
            cache,
        }))
    }
}

impl App {
    pub fn is_ssh(&self, key: &SessionKey) -> bool {
        self.catalog
            .any(key)
            .and_then(|e| e.meta.path.as_deref())
            .is_some_and(|p| p.starts_with(SCHEME))
    }

    pub fn session_route(&self, key: &SessionKey) -> Result<Option<Route>> {
        let entry = self.catalog.any(key).context("Missing session")?;
        let Some(mut route) = self.computers.route(entry, self.work.local(key))? else {
            return Ok(None);
        };
        if let Some(pair) = self.pairs.pair(key) {
            let mut routes = Vec::new();
            for k in pair.peers() {
                let other = self.catalog.any(k).context("Missing linked session")?;
                let peer = self
                    .computers
                    .route(other, false)?
                    .context("Missing remote peer")?;
                ensure!(
                    peer.host.id == route.host.id && peer.cwd == route.cwd,
                    "Linked session moved"
                );
                routes.push(peer);
            }
            route.pair = Some((pair.clone(), routes));
        }
        Ok(Some(route))
    }

    pub fn move_remote(&mut self, key: SessionKey, title: String, archive: bool, undoable: bool) {
        let Some(c) = self
            .computers
            .hosts
            .values()
            .find(|c| c.online() && c.jobs && key.id.starts_with(&c.host.scope("")))
        else {
            self.toast(
                "Reconnect the computer or update interlinked-host",
                None,
                true,
            );
            return;
        };
        let Some(entry) = c.entries.iter().find(|e| e.key() == key) else {
            return;
        };
        let Ok(Some(route)) = self.computers.route(entry, false) else {
            return;
        };
        let Ok(request) = route.archive_request(self.pairs.pair(&key), archive) else {
            self.toast("Linked session belongs to another computer", None, true);
            return;
        };
        if self.demo.is_some() || self.running(&key) {
            return;
        }
        let name = route.host.destination;
        let id = route.host.id;
        let out = self.workers.outbox();
        thread::spawn(move || {
            let result = ssh::fetch(&name, request).and_then(|event| {
                ensure!(
                    matches!(event, Event::Archived),
                    "Unexpected archive response"
                );
                Ok(())
            });
            let mut outcome = crate::actions::archive_outcome(
                key,
                title,
                archive,
                result.map_err(|e| format!("{e:#}")),
            );
            outcome.refresh = false;
            if !undoable {
                outcome.undo = None;
            }
            out.send(Message::RemoteMove { name, id, outcome });
        });
    }

    pub fn filter_computer(&mut self, filter: Option<Uuid>) {
        self.computers.filter = filter;
        if self
            .project_filter
            .as_deref()
            .is_some_and(|path| !self.computers.accepts_project(path))
        {
            self.project_filter = None;
        }
        self.save_view_settings();
        self.rebuild_items();
        if self
            .selected
            .as_ref()
            .is_none_or(|key| !self.computers.matches_filter(key))
        {
            if let Some(first) = self.first_visible() {
                self.select(first);
            }
        }
    }

    pub fn poll_computers(&mut self) {
        let now = Instant::now();
        let due: Vec<_> = self
            .computers
            .hosts
            .iter()
            .filter(|(_, c)| c.host.enabled && !c.loading && c.retry_at.is_some_and(|t| t <= now))
            .map(|(name, _)| name.clone())
            .collect();
        for dest in due {
            self.refresh_computer(&dest);
        }
    }

    pub fn show_computers(&mut self) {
        self.dialog = None;
        self.panel = Some(Panel::Computers);
    }

    pub fn restore_computers(&mut self) {
        if self.demo.is_some() {
            return;
        }
        let names: Vec<_> = self
            .computers
            .hosts
            .values()
            .filter(|c| c.host.enabled)
            .map(|c| c.host.destination.clone())
            .collect();
        for name in names {
            self.refresh_computer(&name);
        }
    }

    fn save_computer(&mut self, name: &str) {
        let host = self
            .computers
            .hosts
            .get(name)
            .map(|c| serde_json::json!(c.host));
        if let Err(e) = self.settings.update_section(SECTION, |values| {
            if let Some(host) = host {
                values.insert(name.to_string(), host);
            } else {
                values.remove(name);
            }
        }) {
            self.computers.error = Some(e.to_string());
        }
    }

    pub fn connect_computer(&mut self) {
        let name = self.computers.address.text.trim().to_owned();
        if self.demo.is_some() {
            self.computers.error = Some("SSH is disabled in demo mode.".into());
            return;
        }
        if let Err(e) = ssh::validate(&name) {
            self.computers.error = Some(e.to_string());
            return;
        }
        self.computers.error = None;
        self.computers.address = TextEdit::default();
        self.computers.peers = None;
        let c = self.computers.hosts.entry(name.clone()).or_insert_with(|| {
            Computer::new(Host {
                id: Uuid::new_v4(),
                destination: name.clone(),
                shared: false,
                enabled: true,
            })
        });
        c.host.enabled = true;
        self.refresh_computer(&name);
    }

    pub fn refresh_computer(&mut self, dest: &str) {
        if self.demo.is_some() {
            return;
        }
        let Some(c) = self.computers.hosts.get_mut(dest) else {
            return;
        };
        if c.loading {
            c.refresh_again = true;
            return;
        }
        c.loading = true;
        c.retry_at = None;
        c.host.enabled = true;
        let name = dest.to_string();
        let id = c.host.id;
        let out = self.workers.outbox();
        thread::spawn(move || {
            let result = ssh::fetch(&name, Request::List).map_err(|e| format!("{e:#}"));
            out.send(Message::Computer { name, id, result });
        });
    }

    pub fn computer_loaded(&mut self, name: String, id: Uuid, result: Result<Event, String>) {
        let Some(c) = self
            .computers
            .hosts
            .get_mut(&name)
            .filter(|c| c.host.id == id && c.host.enabled)
        else {
            return;
        };
        c.loading = false;
        let refresh_again = std::mem::take(&mut c.refresh_again);
        let first = !c.connected;
        let changed = match result.and_then(|data| c.apply(data).map_err(|e| e.to_string())) {
            Ok(changed) => changed,
            Err(e) => {
                let report = c.error.is_none();
                c.error = Some(e.clone());
                let delay = (3 << c.failures.min(5)).min(60);
                c.retry_at = Some(Instant::now() + Duration::from_secs(delay));
                c.failures = c.failures.saturating_add(1);
                if c.failures == 1 {
                    self.hide_offline_sessions();
                }
                if report {
                    self.toast(
                        "Remote computer unavailable",
                        Some(format!("{name} · {e}")),
                        true,
                    );
                }
                return;
            }
        };
        if first {
            self.save_computer(&name);
        }
        if refresh_again {
            self.refresh_computer(&name);
        }
        if changed {
            self.load_shared_models();
            self.workers.refresh_catalog(self.scope);
            self.remote.notify(false);
        }
    }

    pub fn load_shared_models(&mut self) {
        if !self.remote.started() {
            return;
        }
        let targets = self
            .computers
            .hosts
            .values()
            .filter(|c| c.online() && c.host.shared)
            .flat_map(|c| c.providers.iter().map(|h| (c.host.id, *h)))
            .collect::<Vec<_>>();
        for (host, harness) in targets {
            self.fetch_computer_models(host, harness, false);
        }
    }

    pub fn fetch_computer_models(&mut self, id: Uuid, harness: Harness, force: bool) {
        if self.demo.is_some() {
            return;
        }
        let Some(c) = self
            .computers
            .hosts
            .values()
            .find(|c| c.host.id == id && c.online())
        else {
            return;
        };
        let models = self.models.remote.entry((id, harness)).or_default();
        if models.loading || (!force && (models.data.is_some() || models.error.is_some())) {
            return;
        }
        models.loading = true;
        models.error = None;
        let dest = c.host.destination.clone();
        let out = self.workers.outbox();
        thread::spawn(move || {
            let result = ssh::fetch(&dest, Request::Models(harness))
                .and_then(|event| match event {
                    Event::Models(models) if models.iter().all(|m| m.id.harness == harness) => {
                        Ok(models)
                    }
                    _ => bail!("Unexpected remote model list"),
                })
                .map_err(|e| format!("{e:#}"));
            out.send(Message::ComputerModels {
                id,
                harness,
                result,
            });
        });
    }

    pub fn share_computer(&mut self, name: &str) {
        if let Some(c) = self.computers.hosts.get_mut(name) {
            c.host.shared = !c.host.shared;
            self.save_computer(name);
            self.load_shared_models();
            self.remote.notify(false);
        }
    }

    pub fn disconnect_computer(&mut self, name: &str, forget: bool) {
        let Some(c) = self.computers.hosts.get(name) else {
            return;
        };
        let prefix = c.host.scope("");
        if self
            .composers
            .iter()
            .any(|(key, composer)| key.id.starts_with(&prefix) && composer.running())
        {
            self.computers.error = Some("Stop running turns on this computer first.".into());
            return;
        }
        if self.computers.filter == Some(c.host.id) {
            self.computers.filter = None;
        }
        if self
            .project_filter
            .as_deref()
            .and_then(split)
            .is_some_and(|(host, _)| host == name)
        {
            self.project_filter = None;
        }
        self.live.disconnect(c.host.id);
        self.models.remote.retain(|(id, _), _| *id != c.host.id);
        if forget {
            self.computers.hosts.remove(name);
        } else if let Some(c) = self.computers.hosts.get_mut(name) {
            c.host.enabled = false;
            c.connected = false;
            c.loading = false;
            c.refresh_again = false;
            c.entries.clear();
            c.caches.clear();
        }
        self.computers.error = None;
        if forget {
            self.pinned_projects
                .retain(|p| split(p).is_none_or(|(host, _)| host != name));
        }
        self.save_view_settings();
        self.save_computer(name);
        self.hide_offline_sessions();
    }

    /// Finds the most recently used folder on `dest` (or This Mac when `None`)
    /// whose project folder name matches `reference_path`.
    pub fn matching_folder_on(&self, reference_path: &str, dest: Option<&str>) -> Option<String> {
        let needle = project_folder(split(reference_path).map_or(reference_path, |(_, cwd)| cwd));
        if needle.is_empty() {
            return None;
        }
        let mut seen = std::collections::HashSet::new();
        let mut matches: Vec<(&str, i64)> = self
            .catalog
            .entries()
            .filter_map(|entry| {
                let path = entry.meta.path.as_deref()?;
                let cwd = match (split(path), dest) {
                    (Some((host, cwd)), Some(target)) if host == target => cwd,
                    (None, None) => path,
                    _ => return None,
                };
                (!cwd.is_empty()
                    && project_folder(cwd).eq_ignore_ascii_case(needle)
                    && seen.insert(cwd))
                .then_some((cwd, entry.activity_ms))
            })
            .collect();
        matches.sort_by_key(|(_, time)| std::cmp::Reverse(*time));
        matches.first().map(|(cwd, _)| (*cwd).to_owned())
    }

    pub fn new_on(&mut self, name: Option<String>) {
        let current_path = match &self.panel {
            Some(Panel::New { path, .. }) => path.text.trim().to_owned(),
            _ => String::new(),
        };
        let matched = (!current_path.is_empty())
            .then(|| self.matching_folder_on(&current_path, name.as_deref()))
            .flatten();
        let (path, harness) = name
            .as_deref()
            .and_then(|n| self.computers.hosts.get(n))
            .map(|c| {
                let cwd = matched
                    .as_deref()
                    .or_else(|| {
                        self.selected_entry()
                            .and_then(|e| e.meta.path.as_deref())
                            .and_then(split)
                            .filter(|(n, _)| *n == c.host.destination)
                            .map(|(_, cwd)| cwd)
                    })
                    .unwrap_or(&c.home);
                (
                    cwd.to_string(),
                    c.providers.first().copied().unwrap_or(Harness::Codex),
                )
            })
            .unwrap_or_else(|| (matched.unwrap_or_default(), Harness::Codex));
        self.computers.new_on = name;
        let mut path = TextEdit::new(path);
        path.focused = true;
        self.panel = Some(Panel::New {
            path,
            harness,
            lab: None,
            preview: crate::workspace::FolderPreview::Ready,
        });
        if self.computers.new_on.is_none() {
            self.find_lab();
        }
        self.folder_changed();
    }
}

pub fn demo(s: &mut App) {
    if s.demo.is_none() {
        return;
    }
    for (number, os, dest, cwd, title, shared) in [
        (
            1,
            "windows",
            "office-pc",
            r"C:\Users\Sam\code\billing",
            "Windows invoicing tests",
            true,
        ),
        (
            2,
            "linux",
            "dev-linux",
            "/home/sam/code/billing",
            "Linux billing server",
            false,
        ),
    ] {
        let host = Host {
            id: Uuid::from_u128(number),
            destination: dest.into(),
            enabled: true,
            shared,
        };
        let mut c = Computer::new(host);
        c.apply(Event::Catalog {
            codex_default: None,
            transfers: true,
            presence: true,
            jobs: true,
            lifecycle: true,
            team_turns: true,
            archived: vec![],
            os: os.into(),
            home: cwd.into(),
            available: vec![Harness::Codex, Harness::Claude],
            sessions: vec![interlinked_host::protocol::Session {
                key: SessionKey {
                    harness: Harness::Codex,
                    id: "same-id".into(),
                },
                cwd: cwd.into(),
                title: title.into(),
                updated: s.now_ms() - 720_000,
            }],
        })
        .unwrap();
        let entry = &c.entries[0];
        let mut transcript = Transcript::default();
        for (role, text) in [
            (Role::User, "Run the billing tests on this computer."),
            (Role::Assistant, "All 18 billing tests passed."),
        ] {
            let key = format!("remote-{}", transcript.turns.len());
            let mut parts = Vec::new();
            if role == Role::Assistant {
                let commands: &[&str] = if os == "windows" {
                    &["cargo test billing"]
                } else {
                    &["cargo check", "cargo test billing"]
                };
                for (i, command) in commands.iter().enumerate() {
                    let mut call = agent_history_lib::ToolCall::new(
                        format!("{key}/command-{i}"),
                        "exec_command",
                        serde_json::json!({"cmd":command}),
                    );
                    call.finish(None, false);
                    parts.push(Part::ToolCall(call));
                }
            }
            parts.push(Part::Text {
                key: format!("{key}/text"),
                text: text.into(),
            });
            let turn = Turn {
                key,
                role,
                model: None,
                timestamp_ms: Some(entry.activity_ms),
                parts,
            };
            let message = interlinked_host::protocol::Message::from_turn(&turn, true).unwrap();
            transcript.turns.push(message.into_turn());
        }
        *c.caches[&entry.key()].lock().unwrap() = Some((None, (Arc::new(transcript), None)));
        s.catalog.insert_local(entry.clone());
        s.computers.hosts.insert(dest.into(), c);
    }
    s.rebuild_items();
}

// Older SSH helpers can still send browser markers as ordinary assistant Parts.
fn remote_turn(harness: Harness, message: interlinked_host::protocol::Message) -> Option<Turn> {
    let mut turn = message.into_turn();
    if harness == Harness::Codex && turn.role == Role::Assistant {
        turn.parts.retain(|part| {
            !matches!(part, Part::Text { text, .. } if agent_history_lib::is_codex_browser_completion(text, false))
        });
    }
    (!turn.parts.is_empty()).then_some(turn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_history_lib::SessionOperation;

    #[test]
    fn older_hosts_hide_only_standalone_codex_browser_markers() {
        use interlinked_host::protocol::Message;
        let mut turn = Turn {
            key: "t".into(),
            role: Role::Assistant,
            timestamp_ms: None,
            model: None,
            parts: vec![Part::Text {
                key: "marker".into(),
                text: r#"::browser-complete{title="Checked the page"}"#.into(),
            }],
        };
        for structured in [false, true] {
            let message = || Message::from_turn(&turn, structured).unwrap();
            assert!(remote_turn(Harness::Codex, message()).is_none());
            assert!(remote_turn(Harness::Claude, message()).is_some());
        }
        turn.parts.push(Part::Text {
            key: "reply".into(),
            text: "Done".into(),
        });
        let message = Message::from_turn(&turn, true).unwrap();
        let reply = remote_turn(Harness::Codex, message).unwrap();
        assert_eq!(reply.parts.len(), 1);
        assert_eq!(reply.parts[0].key(), "reply");
    }

    #[test]
    fn computer_filter_scopes_sessions_search_and_drafts() {
        let mut s = crate::demo_app(false);
        demo(&mut s);
        let id = s.computers.hosts["dev-linux"].host.id;
        let key = s.computers.hosts["dev-linux"].entries[0].key();
        s.filter_computer(Some(id));
        assert_eq!(s.first_visible().as_ref(), Some(&key));
        assert_eq!(s.selected.as_ref(), Some(&key));
        s.open_palette();
        s.palette.as_mut().unwrap().edit.text = "Windows".into();
        s.update_palette();
        assert!(s.palette.as_ref().unwrap().hits.is_empty());
        s.filter_computer(Some(Uuid::nil()));
        assert!(!s.computers.matches_filter(&key));
        assert!(!s.first_visible().unwrap().id.starts_with("ssh-"));
        s.filter_computer(None);
        assert!(s.computers.matches_filter(&key));
    }

    #[test]
    fn retries_hide_cached_sessions_and_never_reenable_a_disconnected_host() {
        let mut s = crate::demo_app(false);
        demo(&mut s);
        let host = s.computers.hosts["dev-linux"].host.clone();
        let key = s.computers.hosts["dev-linux"].entries[0].key();
        s.select(key.clone());
        s.insert_text(&key, "saved");
        for _ in 0..10 {
            s.computer_loaded(host.destination.clone(), host.id, Err("offline".into()));
        }
        let c = &s.computers.hosts["dev-linux"];
        assert!(!c.online());
        assert!(
            c.retry_at
                .unwrap()
                .saturating_duration_since(Instant::now())
                <= Duration::from_secs(60)
        );
        assert!(!s.computers.visible(&c.entries[0], false));
        assert!(s.computers.route(&c.entries[0], false).is_err());
        assert!(s.catalog.get(&key).is_none());
        assert_ne!(s.selected.as_ref(), Some(&key));
        assert_eq!(s.composers[&key].draft.text, "saved");
        s.disconnect_computer("dev-linux", false);
        s.computer_loaded(host.destination.clone(), host.id, Err("late".into()));
        assert!(!s.computers.hosts["dev-linux"].host.enabled);
    }

    fn windows_catalog() -> Event {
        let session = |id: &str| interlinked_host::protocol::Session {
            key: SessionKey {
                harness: Harness::Codex,
                id: id.into(),
            },
            cwd: r"C:\Users\Sam\code\billing".into(),
            title: id.into(),
            updated: 10,
        };
        Event::Catalog {
            codex_default: None,
            transfers: true,
            presence: true,
            jobs: true,
            lifecycle: true,
            team_turns: true,
            os: "windows".into(),
            home: r"C:\Users\Sam".into(),
            available: vec![Harness::Codex, Harness::Claude],
            sessions: vec![session("same-id")],
            archived: vec![session("old-id")],
        }
    }

    #[test]
    fn offline_rows_leave_search_tabs_and_drafts_until_the_computer_returns() {
        let mut s = crate::demo_app(false);
        demo(&mut s);
        let host = s.computers.hosts["office-pc"].host.clone();
        let other = s.computers.hosts["dev-linux"].entries[0].key();
        let key = s.computers.hosts["office-pc"].entries[0].key();
        s.filter_computer(Some(host.id));
        s.keep_tab();
        s.new_on(Some(host.destination.clone()));
        s.start_new();
        let draft = s.selected.clone().unwrap();
        assert_ne!(draft, key);
        s.insert_text(&draft, "keep this draft");
        s.open_palette();
        assert!(s
            .palette
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .any(|hit| hit.key == key));
        s.computer_loaded(host.destination.clone(), host.id, Err("asleep".into()));
        assert!(s.items().is_empty());
        assert!(s.selected.is_none());
        assert!(s.tabs.is_empty());
        assert!(s.palette.as_ref().unwrap().hits.is_empty());
        assert!(s.catalog.get(&other).is_some());
        assert!(!s
            .computers
            .visible(&s.computers.hosts["office-pc"].entries[0], true));
        s.reload_catalog_now();
        assert!(s.catalog.get(&key).is_none());
        assert!(s.catalog.get(&draft).is_none());
        assert!(s.work.local(&draft));
        s.computer_loaded(host.destination, host.id, Ok(windows_catalog()));
        s.reload_catalog_now();
        assert!(s.catalog.get(&key).is_some());
        assert!(s.catalog.get(&draft).is_some());
        assert_eq!(s.composers[&draft].draft.text, "keep this draft");
        assert!(s.computers.visible(s.catalog.get(&key).unwrap(), true));
        assert_eq!(s.computers.filter, Some(host.id));
    }

    #[test]
    fn restore_waits_for_the_remote_live_list_and_leaves_failures_in_archive() {
        use agent_history_lib::SessionScope;

        let mut s = crate::demo_app(false);
        demo(&mut s);
        let host = s.computers.hosts["office-pc"].host.clone();
        let key = SessionKey {
            harness: Harness::Codex,
            id: host.scope("old-id"),
        };
        s.set_scope(SessionScope::Archive);
        s.computer_loaded(host.destination.clone(), host.id, Ok(windows_catalog()));
        *s.computers.hosts["office-pc"].caches[&key].lock().unwrap() =
            Some((None, (Arc::new(Transcript::default()), None)));
        s.reload_catalog_now();
        s.select(key.clone());
        let reply = |result| Message::RemoteMove {
            name: host.destination.clone(),
            id: host.id,
            outcome: crate::actions::archive_outcome(key.clone(), "Old".into(), false, result),
        };
        s.workers.outbox().send(reply(Err("busy".into())));
        s.drain();
        assert_eq!(s.scope, SessionScope::Archive);
        assert_eq!(s.selected.as_ref(), Some(&key));
        assert!(s.pending_select.is_none());

        s.workers.outbox().send(reply(Ok(())));
        s.drain();
        s.reload_catalog_now();
        assert_eq!(s.scope, SessionScope::Live);
        assert!(s.pending_select.is_some());
        assert!(s.selected.is_none());
        let mut updated = windows_catalog();
        if let Event::Catalog {
            sessions, archived, ..
        } = &mut updated
        {
            sessions.append(archived);
        }
        s.computer_loaded(host.destination.clone(), host.id, Ok(updated));
        s.reload_catalog_now();
        assert_eq!(s.selected.as_ref(), Some(&key));
        assert_eq!(s.reveal_row, Some(key.row_key()));
        assert!(s.composers[&key].draft.focused);
        assert!(s.pending_select.is_none());
    }

    #[test]
    fn archived_sessions_also_follow_connectivity() {
        let mut s = crate::demo_app(false);
        demo(&mut s);
        let host = s.computers.hosts["office-pc"].host.clone();
        let archived = SessionKey {
            harness: Harness::Codex,
            id: host.scope("old-id"),
        };
        s.set_scope(agent_history_lib::SessionScope::Archive);
        s.computer_loaded(host.destination.clone(), host.id, Ok(windows_catalog()));
        s.reload_catalog_now();
        assert!(s.catalog.get(&archived).is_some());
        s.computer_loaded(host.destination.clone(), host.id, Err("offline".into()));
        assert!(s.catalog.get(&archived).is_none());
        s.reload_catalog_now();
        assert!(s.catalog.get(&archived).is_none());
        s.computer_loaded(host.destination, host.id, Ok(windows_catalog()));
        s.reload_catalog_now();
        assert!(s.catalog.get(&archived).is_some());
    }

    #[test]
    fn search_finds_the_computer_even_when_the_session_title_omits_it() {
        let mut s = crate::demo_app(false);
        demo(&mut s);
        let entry = s.computers.hosts["office-pc"].entries[0].clone();
        s.catalog.get_mut_for_tests(&entry.key()).unwrap().title = "Invoicing tests".into();
        s.open_palette();
        for term in ["Windows", "office-pc"] {
            s.palette.as_mut().unwrap().edit.text = term.into();
            s.update_palette();
            assert!(s
                .palette
                .as_ref()
                .unwrap()
                .hits
                .iter()
                .any(|hit| hit.key == entry.key()));
        }
    }

    #[test]
    fn host_keys_isolate_identical_native_ids_and_paths_survive_round_trips() {
        let mut s = crate::demo_app(false);
        demo(&mut s);
        let mut keys = vec![];
        for (name, cwd) in [
            ("office-pc", r"C:\Users\Sam\code\billing"),
            ("dev-linux", "/home/sam/code/billing"),
        ] {
            let entry = s.computers.hosts[name].entries[0].clone();
            let key = entry.key();
            let route = s.computers.route(&entry, false).unwrap().unwrap();
            assert_eq!(route.cwd, cwd);
            assert_eq!(route.native.unwrap().id, "same-id");
            assert!(s.supports(&key, SessionOperation::Continue));
            assert!(s.supports(&key, SessionOperation::Archive));
            assert!(s.can_link(&key, Harness::Claude));
            s.select(key.clone());
            s.insert_text(&key, name);
            keys.push(key);
        }
        s.reload_catalog_now();
        assert_ne!(keys[0], keys[1]);
        assert_eq!(s.composers[&keys[0]].draft.text, "office-pc");
        assert_eq!(s.composers[&keys[1]].draft.text, "dev-linux");
        s.disconnect_computer("dev-linux", false);
        s.reload_catalog_now();
        assert!(s.catalog.get(&keys[1]).is_none());
        assert!(s.catalog.get(&keys[0]).is_some());
    }

    #[test]
    fn reusing_an_ssh_alias_does_not_expose_a_forgotten_computers_drafts() {
        let mut s = crate::demo_app(false);
        demo(&mut s);
        s.new_on(Some("office-pc".into()));
        s.start_new();
        let entry = s.selected_entry().unwrap().clone();
        assert!(s.computers.visible(&entry, true));
        s.computers.hosts.get_mut("office-pc").unwrap().host.id = Uuid::new_v4();
        assert!(!s.computers.visible(&entry, false));
        assert!(!s.computers.visible(&entry, true));
        assert!(s.computers.route(&entry, true).is_err());
    }

    #[test]
    fn picker_uses_the_current_computers_providers_and_models() {
        use crate::models::{Model, ModelId, RemoteModels, Tab};
        let mut s = crate::demo_app(false);
        demo(&mut s);
        for name in ["dev-linux", "office-pc"] {
            let c = &s.computers.hosts[name];
            let key = c.entries[0].key();
            let id = ModelId {
                harness: key.harness,
                slug: format!("{name}-custom"),
            };
            s.models.remote.insert(
                (c.host.id, key.harness),
                RemoteModels {
                    data: Some(vec![Model::fallback(id.clone())]),
                    ..Default::default()
                },
            );
            s.select(key.clone());
            assert!(s.open_models());
            let rows = s.models.rows();
            assert!(rows.iter().any(|m| m.id == id));
            assert!(rows.iter().all(|m| m.id.harness == key.harness));
            assert!(!rows.iter().any(|m| m.id.slug.starts_with("gpt-")));
            s.models.tab(Tab::Provider(Harness::Claude));
            assert!(s.models.picker.as_ref().unwrap().tab == Tab::Provider(Harness::Claude));
            assert!(s
                .models
                .rows()
                .iter()
                .all(|m| m.id.harness == Harness::Claude));
            s.models.tab(Tab::Provider(key.harness));
            s.models.highlight(id.clone());
            s.choose_model(false);
            assert_eq!(s.choice(&key).id, id);
        }
    }

    #[test]
    fn a_remote_draft_promotes_only_when_the_same_host_lists_the_bound_id() {
        let mut s = crate::demo_app(false);
        demo(&mut s);
        s.new_on(Some("office-pc".into()));
        s.start_new();
        let draft = s.selected.clone().unwrap();
        assert!(s.work.local(&draft));
        let route = s
            .computers
            .route(s.selected_entry().unwrap(), true)
            .unwrap()
            .unwrap();
        assert!(route.native.is_none());
        let target = s.computers.hosts["office-pc"].entries[0].key();
        let c = s.composers.get_mut(&draft).unwrap();
        c.record.remote_id = Some("mobile-id".into());
        c.record.start.as_mut().unwrap().bound = Some(target.clone());
        s.save_draft(&draft);
        s.reload_catalog_now();
        assert_eq!(s.selected.as_ref(), Some(&target));
        assert_eq!(
            s.composers[&target].record.remote_id.as_deref(),
            Some("mobile-id")
        );
        assert!(!s.work.local(&draft));
    }
}
