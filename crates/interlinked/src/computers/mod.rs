//! SSH destinations are independent of the Harness's native session IDs.
//! Only the helper resolves native paths and invokes a remote CLI.
pub(crate) mod ssh;
mod tailnet;
pub use tailnet::Peer;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::thread;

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

type Snapshot = (Arc<Transcript>, Option<Blocker>);
type Cache = Arc<Mutex<Option<Snapshot>>>;

#[derive(Clone)]
pub struct Route {
    host: Host,
    pub(crate) cwd: String,
    pub(crate) native: Option<SessionKey>,
    cache: Cache,
}

impl Route {
    pub fn read(&self) -> Result<Arc<Transcript>> {
        Ok(self.snapshot()?.0)
    }

    pub fn snapshot(&self) -> Result<Snapshot> {
        let mut cache = self.cache.lock().unwrap();
        if let Some(t) = cache.as_ref() {
            return Ok(t.clone());
        }
        let key = self.native.clone().context("Waiting for the first turn")?;
        let mut t = Transcript::default();
        let mut before = None;
        let mut blocker = None;
        let mut bytes = 0;
        loop {
            let Event::Transcript {
                messages,
                older,
                busy,
            } = ssh::fetch(
                &self.host.destination,
                Request::Read {
                    key: key.clone(),
                    cwd: self.cwd.clone(),
                    before,
                },
            )?
            else {
                bail!("Expected a remote transcript")
            };
            if before.is_none() {
                blocker = busy.map(|b| b.blocker(key.harness));
            }
            let mut turns = Vec::new();
            for message in messages {
                bytes += message.body.len();
                turns.push(Turn {
                    role: if message.assistant {
                        Role::Assistant
                    } else {
                        Role::User
                    },
                    model: None,
                    timestamp_ms: message.at,
                    parts: vec![Part::Text {
                        key: format!("{}/text", message.key),
                        text: message.body,
                    }],
                    key: message.key,
                });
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
        let t = (Arc::new(t), blocker);
        *cache = Some(t.clone());
        Ok(t)
    }

    pub fn run(&self, spec: RunSpec, channel: Channel) -> Result<()> {
        ensure!(
            spec.draft.files.is_empty() && spec.draft.skills.is_empty(),
            "Use paths on the remote computer"
        );
        let target = match &self.native {
            Some(key) => Target::Resume {
                key: key.clone(),
                cwd: self.cwd.clone(),
            },
            None => {
                ensure!(
                    spec.start
                        .is_some_and(|s| s.bound.is_none() && s.fork.is_none()),
                    "Cannot replace a missing remote session"
                );
                Target::New {
                    cwd: self.cwd.clone(),
                }
            }
        };
        let request = Request::Turn {
            target,
            choice: spec.choice,
            mode: spec.mode,
            text: spec.draft.text,
        };
        ssh::run(self, request, &channel)
    }
}

pub struct Computer {
    pub host: Host,
    pub os: String,
    pub home: String,
    pub providers: Vec<Harness>,
    pub connected: bool,
    pub presence: bool,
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
            host,
            os: String::new(),
            home: String::new(),
            providers: vec![],
            entries: vec![],
            caches: HashMap::new(),
            connected: false,
            presence: false,
            loading: false,
            refresh_again: false,
            error: None,
        }
    }

    fn apply(&mut self, data: Event) -> Result<()> {
        let Event::Catalog {
            presence,
            os,
            home,
            available,
            sessions,
        } = data
        else {
            bail!("Expected a session list");
        };
        self.presence = presence;
        self.os = os;
        self.home = home;
        self.providers = available;
        let mut entries = vec![];
        self.caches.clear();
        for session in sessions {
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
                archived: false,
            };
            let key = SessionKey::of(&meta);
            self.caches.insert(key, Cache::default());
            entries.push(Entry {
                meta,
                project: Project::Directory(path.into()),
                title: session.title,
                activity_ms: session.updated,
                created_ms: session.updated,
            });
        }
        self.entries = entries;
        self.connected = true;
        Ok(())
    }

    pub(crate) fn invalidate(&mut self, key: &SessionKey) {
        if let Some(cache) = self.caches.get_mut(key) {
            *cache = Cache::default();
        }
    }

    pub fn count(&self) -> usize {
        self.entries.len()
    }
}

#[derive(Default)]
pub struct Computers {
    pub peers: Option<Vec<Peer>>,
    pub discovering: bool,
    pub hosts: BTreeMap<String, Computer>,
    pub address: TextEdit,
    pub error: Option<String>,
    pub new_on: Option<String>,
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

    pub fn include(&self, entries: &mut Vec<Entry>) {
        for c in self.hosts.values().filter(|c| c.connected) {
            entries.extend(c.entries.iter().cloned());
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
                c.host.enabled
                    && c.connected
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
            .filter(|c| c.connected && c.host.enabled)
            .context("Computer disconnected")?;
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
            cwd: cwd.into(),
            native,
            cache,
        }))
    }
}

impl App {
    pub fn is_ssh(&self, key: &SessionKey) -> bool {
        self.catalog
            .get(key)
            .and_then(|e| e.meta.path.as_deref())
            .is_some_and(|p| p.starts_with(SCHEME))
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
        c.error = None;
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
        if let Err(e) = result.and_then(|data| c.apply(data).map_err(|e| e.to_string())) {
            c.error = Some(e.clone());
            if refresh_again {
                self.refresh_computer(&name);
                return;
            }
            self.toast(
                "Remote computer unavailable",
                Some(format!("{name} · {e}")),
                true,
            );
            return;
        }
        self.save_computer(&name);
        if refresh_again {
            self.refresh_computer(&name);
        }
        self.load_shared_models();
        self.workers.refresh_catalog(self.scope);
        self.remote.notify(false);
        for companion in [false, true] {
            let slot = if companion {
                &mut self.split.other
            } else {
                &mut self.open
            };
            if let Some(open) = slot {
                if open
                    .meta
                    .path
                    .as_deref()
                    .and_then(split)
                    .is_some_and(|(n, _)| n == name)
                    && !self.work.local(&open.key)
                {
                    if let Some(entry) = self.catalog.get(&open.key) {
                        if let Ok(Some(route)) = self.computers.route(entry, false) {
                            open.generation = self.workers.open_ssh(companion, route);
                        }
                    }
                }
            }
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
            .filter(|c| c.connected && c.host.shared)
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
            .find(|c| c.host.id == id && c.connected)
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
        if self.catalog.entries().any(|e| {
            e.meta
                .path
                .as_deref()
                .and_then(split)
                .is_some_and(|(n, _)| n == name)
                && self.running(&e.key())
        }) {
            self.computers.error = Some("Stop running turns on this computer first.".into());
            return;
        }
        if let Some(c) = self.computers.hosts.get(name) {
            self.live.disconnect(c.host.id);
            self.models.remote.retain(|(id, _), _| *id != c.host.id);
        }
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
        self.save_computer(name);
        self.workers.refresh_catalog(self.scope);
        self.remote.notify(false);
    }

    pub fn new_on(&mut self, name: Option<String>) {
        let (path, harness) = name
            .as_deref()
            .and_then(|n| self.computers.hosts.get(n))
            .map(|c| {
                let cwd = self
                    .selected_entry()
                    .and_then(|e| e.meta.path.as_deref())
                    .and_then(split)
                    .filter(|(n, _)| *n == c.host.destination)
                    .map(|(_, cwd)| cwd)
                    .unwrap_or(&c.home);
                (
                    cwd.to_string(),
                    c.providers.first().copied().unwrap_or(Harness::Codex),
                )
            })
            .unwrap_or_else(|| (String::new(), Harness::Codex));
        self.computers.new_on = name;
        let mut path = TextEdit::new(path);
        path.focused = true;
        self.panel = Some(Panel::New { path, harness });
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
            presence: true,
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
            transcript.turns.push(Turn {
                key: key.clone(),
                role,
                model: None,
                timestamp_ms: Some(entry.activity_ms),
                parts: vec![Part::Text {
                    key: format!("{key}/text"),
                    text: text.into(),
                }],
            });
        }
        *c.caches[&entry.key()].lock().unwrap() = Some((Arc::new(transcript), None));
        s.catalog.insert_local(entry.clone());
        s.computers.hosts.insert(dest.into(), c);
    }
    s.rebuild_items();
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_history_lib::SessionOperation;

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
            assert!(!s.supports(&key, SessionOperation::Archive));
            assert!(!s.can_link(&key, Harness::Claude));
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
    fn picker_uses_the_current_computers_models_and_keeps_the_native_provider() {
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
            assert!(s.models.picker.as_ref().unwrap().tab == Tab::Provider(key.harness));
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
