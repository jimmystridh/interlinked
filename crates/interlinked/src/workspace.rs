//! Local drafts are addressable before either CLI allocates an ID. As soon as
//! the native record is visible, the composer and its children move to that ID.
use crate::catalog::{Entry, SessionKey};
use crate::conversation::Composer;
use crate::models::Choice;
use crate::state::App;
use crate::workers::{Message, Outbox, Selection};
use agent_history_lib::{
    ConversationMeta, Harness, Project, Role, SessionKind, SessionScope, Settings,
};
use anyhow::Result;
pub use interlinked_host::workspace::{ContextUsage, Draft, Mode, Start};
use rune::TextEdit;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    New,
    Fork,
    Rewind,
    Side,
    Delegate,
}
impl Kind {
    pub(crate) fn initial_mode(self, default: Mode, parent: Mode) -> Mode {
        match self {
            Self::Fork => default,
            Self::Side => Mode::ReadOnly,
            Self::New | Self::Delegate | Self::Rewind if parent == Mode::ReadOnly => Mode::ReadOnly,
            Self::New | Self::Delegate | Self::Rewind => Mode::Supervised,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::New => "New session",
            Self::Fork => "Fork",
            Self::Rewind => "Rewind",
            Self::Side => "Side chat",
            Self::Delegate => "Delegate",
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Relation {
    pub kind: Kind,
    pub parent: SessionKey,
    pub name: String,
    pub ceiling: Mode,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BufferedDraft {
    pub draft: Draft,
    pub anchor: usize,
    pub focus: usize,
    pub waiting: bool,
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scratch: Option<crate::scratch::Session>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<crate::team::Task>,
    #[serde(skip_serializing_if = "crate::plan::Plan::empty")]
    pub plan: crate::plan::Plan,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<crate::questions::Question>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub phone_plan: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_review: Option<crate::code_review::Review>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub buffers: Vec<BufferedDraft>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_time: Option<crate::conversation::WorkTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reading: Option<crate::remote::reader::Progress>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pulls: Vec<crate::pr_watch::Link>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub jira: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<crate::groups::Group>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<String>,
    pub goal: Option<crate::goal::Goal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_id: Option<String>,
    #[serde(skip_serializing_if = "VecDeque::is_empty")]
    pub phone_sends: VecDeque<([u8; 32], [u8; 32], String)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) uploads: Vec<crate::remote::Upload>,
    pub draft_at: i64,
    pub draft: Draft,
    pub queue: VecDeque<Draft>,
    pub stashes: Vec<Draft>,
    pub mode: Mode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_mode: Option<Mode>,
    pub choice: Option<Choice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_choice: Option<Choice>,
    pub relation: Option<Relation>,
    pub start: Option<Start>,
    pub usage: HashMap<Harness, ContextUsage>,
    pub linking: Option<SessionKey>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reviews: Vec<crate::runner::Review>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<crate::runner::Activity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted: Option<Draft>,
    pub parent_replied: bool,
    pub active: Option<Draft>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interrupted: Option<Draft>,
    pub job: Option<uuid::Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_worker_job: Option<uuid::Uuid>,
    pub job_goal: bool,
    pub steering: Option<Draft>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_rename: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pending_rename_silent: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steering_index: Option<usize>,
}
impl Record {
    pub fn finish_steering(&mut self, accepted: bool) -> bool {
        let Some(draft) = self.steering.take() else {
            return false;
        };
        let index = self.steering_index.take().unwrap_or_default();
        if !accepted {
            self.queue.insert(index.min(self.queue.len()), draft);
        }
        true
    }

    pub(crate) fn entry(&self) -> Option<Entry> {
        let start = self.start.as_ref()?;
        let pending = self
            .pending_rename
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let title = pending
            .map(|name| crate::catalog::single_line(name, crate::catalog::TITLE_CHARS))
            .or_else(|| {
                self.relation
                    .as_ref()
                    .map(|r| format!("{} · {}", r.kind.label(), r.name))
            })
            .unwrap_or_else(|| "New session".into());
        let meta = ConversationMeta {
            id: start.key.id.clone(),
            harness: start.key.harness,
            path: Some(start.cwd.clone()),
            file: PathBuf::new(),
            kind: SessionKind::File,
            created_at: Some(start.created),
            updated_at: Some(start.created),
            summary: Some(title.clone()),
            custom_title: pending.map(str::to_string),
            git_branch: None,
            model: None,
            archived: false,
        };
        Some(Entry {
            meta,
            project: Project::Directory(start.cwd.clone().into()),
            title,
            activity_ms: start.created,
            created_ms: start.created,
        })
    }

    pub fn allows(&self, mode: Mode) -> bool {
        if self.summary.is_some() {
            return mode == Mode::ReadOnly;
        }
        match self
            .relation
            .as_ref()
            .filter(|r| r.kind == Kind::Delegate)
            .map(|r| r.ceiling)
        {
            None | Some(Mode::Full) => true,
            Some(Mode::ReadOnly) => mode == Mode::ReadOnly,
            Some(limit) => matches!(mode, Mode::ReadOnly | Mode::Supervised) || mode == limit,
        }
    }
}

pub enum FolderPreview {
    Waiting(std::time::Instant),
    Checking(u64),
    Ready,
    Notice(String),
}

pub enum Panel {
    Scratch,
    PreparingScratch(uuid::Uuid),
    #[cfg(target_os = "macos")]
    DiskAccess(Option<Box<Panel>>),
    #[cfg(target_os = "macos")]
    ProjectAccess {
        folder: String,
        id: u64,
        result: Option<Result<(), String>>,
    },
    CheckFolder {
        path: String,
        harness: Harness,
        dest: Option<String>,
        id: u64,
    },
    CreatingLab {
        name: String,
        folder: String,
        harness: Harness,
        id: u64,
    },
    Source(Box<crate::source::Window>),
    Rewind(Box<crate::rewind::Editor>),
    Goal(crate::goal::Editor),
    Plan,
    Question,
    Activity,
    Computers,
    Transfer(Box<crate::computers::transfer::Editor>),
    Voice,
    Jira,
    Usage,
    External,
    Mcp(Box<crate::mcp::Manager>),
    Remote,
    Providers,
    New {
        preview: FolderPreview,
        path: TextEdit,
        harness: Harness,
        /// The name of the lab to create instead of using `path`.
        lab: Option<Box<TextEdit>>,
    },
    Permissions(bool),
    PermissionDefaults(bool),
    Queue,
    Team(Box<crate::team::Board>),
    Related,
    Context(Box<crate::context::Inspector>),
    Memory(Box<crate::context::Editor>),
    Manage(Harness),
    Rename(crate::models::ModelId, TextEdit),
}

enum Write {
    Change(String, Option<Box<Record>>),
    Flush(mpsc::Sender<Result<(), String>>),
}

pub struct Workspace {
    pub records: HashMap<String, Record>,
    tx: Option<mpsc::Sender<Write>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Workspace {
    pub fn load(data: &Path, out: Outbox) -> Self {
        let dir = data.join("workspace");
        let store = Settings::at(dir.join("drafts.json"));
        let records = store
            .section("sessions")
            .into_iter()
            .filter_map(|(key, value)| Some((key, serde_json::from_value(value).ok()?)))
            .collect();
        let (tx, rx) = mpsc::channel::<Write>();
        let thread = thread::spawn(move || {
            let mut dirty = HashMap::new();
            while let Ok(first) = rx.recv() {
                let mut flush = None;
                for change in std::iter::once(first)
                    .chain(std::iter::from_fn(|| {
                        rx.recv_timeout(std::time::Duration::from_millis(32)).ok()
                    }))
                    .take(128)
                {
                    match change {
                        Write::Change(key, record) => {
                            dirty.insert(key, record);
                        }
                        Write::Flush(reply) => {
                            flush = Some(reply);
                            break;
                        }
                    }
                }
                let save = || -> Result<()> {
                    if dirty.is_empty() {
                        return Ok(());
                    }
                    crate::workspace::private_dir().create(&dir)?;
                    store.update_section("sessions", |rows| {
                        for (key, value) in &dirty {
                            if let Some(record) = value {
                                rows.insert(key.clone(), serde_json::json!(record));
                            } else {
                                rows.remove(key);
                            }
                        }
                    })?;
                    Ok(())
                };
                let result = save().map_err(|e| e.to_string());
                if let Err(e) = &result {
                    out.send(Message::StorageError(e.clone()));
                } else {
                    dirty.clear();
                }
                if let Some(reply) = flush {
                    let _ = reply.send(result);
                }
            }
        });
        Self {
            records,
            tx: Some(tx),
            thread: Some(thread),
        }
    }

    pub fn flush(&self) -> Result<()> {
        self.checkpoint().recv()?.map_err(anyhow::Error::msg)
    }

    pub fn checkpoint(&self) -> mpsc::Receiver<Result<(), String>> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.as_ref().unwrap().send(Write::Flush(tx));
        rx
    }

    pub(crate) fn set(&mut self, key: &SessionKey, value: Option<Record>) {
        let key = key.row_key();
        if let Some(record) = &value {
            self.records.insert(key.clone(), record.clone());
        } else {
            self.records.remove(&key);
        }
        let _ = self
            .tx
            .as_ref()
            .unwrap()
            .send(Write::Change(key, value.map(Box::new)));
    }

    pub fn local(&self, key: &SessionKey) -> bool {
        self.records
            .get(&key.row_key())
            .is_some_and(|r| r.start.is_some())
    }

    pub fn include(&self, entries: &mut Vec<Entry>) {
        let hidden: HashSet<_> = self
            .records
            .values()
            .filter_map(|r| r.start.as_ref()?.bound.as_ref())
            .collect();
        if !hidden.is_empty() {
            entries.retain(|e| !hidden.contains(&e.key()));
        }
        entries.extend(self.records.values().filter_map(Record::entry));
        for entry in entries {
            if let Some(name) = self
                .records
                .get(&entry.key().row_key())
                .and_then(|r| r.pending_rename.as_deref())
                .map(str::trim)
                .filter(|name| !name.is_empty())
            {
                entry.title = crate::catalog::single_line(name, crate::catalog::TITLE_CHARS);
                entry.meta.custom_title = Some(name.to_string());
            }
        }
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl App {
    pub fn close_workspace_panel(&mut self) {
        self.stop_voice(true);
        #[cfg(target_os = "macos")]
        if let Some(Panel::DiskAccess(previous)) = self.panel.take() {
            self.panel = previous.map(|panel| *panel);
            return;
        }
        self.panel = None;
    }

    pub fn set_default_permissions(&mut self, mode: Mode) {
        let result = self
            .settings
            .update_section(crate::state::SETTINGS_SECTION, |prefs| {
                prefs.insert("default_permissions".into(), serde_json::json!(mode));
            });
        if let Err(e) = result {
            self.toast(
                "Couldn't save default permissions",
                Some(e.to_string()),
                true,
            );
            return;
        }
        self.default_mode = mode;
        self.panel = None;
    }

    pub fn save_draft(&mut self, key: &SessionKey) {
        self.remote.notify(false);
        if let Some(c) = self.composers.get_mut(key) {
            if self
                .work
                .records
                .get(&key.row_key())
                .map_or("", |r| r.draft.text.as_str())
                != c.draft.text
            {
                c.record.draft_at = chrono::Utc::now()
                    .timestamp_millis()
                    .max(c.record.draft_at + 1);
            }
            c.record.draft.text = c.draft.text.clone();
            c.record.choice = c.choice.clone();
            self.work.set(key, Some(c.record.clone()));
        }
    }

    pub fn open_new(&mut self) {
        if let Some((name, _)) = self
            .selected_entry()
            .and_then(|e| e.meta.path.as_deref())
            .and_then(crate::computers::split)
        {
            self.new_on(Some(name.to_string()));
            return;
        }
        self.computers.new_on = None;
        let path = self
            .selected_entry()
            .and_then(|e| e.meta.path.as_deref())
            .unwrap_or_default();
        let harness = self
            .models
            .default_choice(self.project_folder(path))
            .map(|c| c.id.harness)
            .unwrap_or(Harness::Codex);
        let mut path = TextEdit::new(path);
        path.focused = true;
        self.panel = Some(Panel::New {
            path,
            harness,
            lab: None,
            preview: FolderPreview::Ready,
        });
        self.find_lab();
        self.folder_changed();
    }

    pub fn folder_changed(&mut self) {
        if let Some(Panel::New { path, preview, .. }) = &mut self.panel {
            *preview = FolderPreview::Waiting(std::time::Instant::now());
            let path = path.text.trim().to_owned();
            let computer = self
                .computers
                .new_on
                .as_ref()
                .and_then(|name| self.computers.hosts.get(name));
            let remote = computer.map(|c| c.host.location(path.as_str()));
            let choice = self
                .models
                .default_choice(self.project_folder(remote.as_deref().unwrap_or(path.as_str())))
                .filter(|choice| computer.is_none_or(|c| c.providers.contains(&choice.id.harness)));
            if let (Some(c), Some(Panel::New { harness, .. })) = (choice, &mut self.panel) {
                *harness = c.id.harness;
            }
        }
    }

    pub fn poll_new_folder(&mut self) -> Option<std::time::Duration> {
        let Some(Panel::New {
            path,
            harness,
            preview: FolderPreview::Waiting(at),
            ..
        }) = &self.panel
        else {
            return None;
        };
        if let Some(delay) = std::time::Duration::from_millis(300).checked_sub(at.elapsed()) {
            return Some(delay);
        }
        let path = path.text.trim().to_owned();
        if path.is_empty()
            || (self.computers.new_on.is_none()
                && (!Path::new(&path).is_absolute() || !self.demo_path(Path::new(&path))))
        {
            return None;
        }
        self.check_new_folder(path, *harness, self.computers.new_on.clone(), false);
        None
    }

    pub fn start_new(&mut self) {
        let Some(Panel::New {
            path, harness, lab, ..
        }) = &self.panel
        else {
            return;
        };
        if lab.is_some() {
            self.create_lab();
            return;
        }
        let path = path.text.trim().to_owned();
        if let Some(dest) = &self.computers.new_on {
            let Some(host) = self.computers.hosts.get(dest).filter(|c| c.online()) else {
                self.toast("Connect to the remote computer first", None, true);
                return;
            };
            if !host.providers.contains(harness) {
                self.toast(
                    "Install this agent on the remote computer, then refresh",
                    None,
                    true,
                );
                return;
            }
            let absolute = if host.os == "windows" {
                path.starts_with(r"\\")
                    || matches!(
                        path.as_bytes(),
                        [b'a'..=b'z' | b'A'..=b'Z', b':', b'\\' | b'/', ..]
                    )
            } else {
                path.starts_with('/')
            };
            if !absolute {
                self.toast(
                    "Enter an absolute folder on the remote computer",
                    None,
                    true,
                );
                return;
            }
        } else if !Path::new(&path).is_absolute() || !self.demo_path(Path::new(&path)) {
            self.toast("Choose an absolute project folder", None, true);
            return;
        }
        self.check_new_folder(path, *harness, self.computers.new_on.clone(), true);
    }

    fn check_new_folder(
        &mut self,
        path: String,
        harness: Harness,
        dest: Option<String>,
        create: bool,
    ) {
        let id = crate::native::id();
        #[cfg(target_os = "macos")]
        {
            self.disk_access.denied_folder = None;
        }
        if create {
            self.panel = Some(Panel::CheckFolder {
                path: path.clone(),
                harness,
                dest: dest.clone(),
                id,
            });
        } else if let Some(Panel::New { preview, .. }) = &mut self.panel {
            *preview = FolderPreview::Checking(id);
        }
        if self.scratch.project_next {
            self.scratch.project_token = Some(id);
            self.scratch.project_next = false;
        }
        if let Some(demo) = self.demo.as_ref() {
            let result = if dest.is_some() {
                Ok(true)
            } else if self.demo_path(Path::new(&path))
                && Path::new(&path)
                    .ancestors()
                    .find(|p| p.exists())
                    .and_then(|p| p.canonicalize().ok())
                    .is_some_and(|p| p.starts_with(demo.path().canonicalize().unwrap_or_default()))
            {
                interlinked_host::workspace::project_folder(Path::new(&path), create)
            } else {
                Err(anyhow::anyhow!("Choose a folder inside the demo"))
            };
            self.checked_folder(id, result);
            return;
        }
        let out = self.workers.outbox();
        std::thread::spawn(move || {
            use interlinked_host::protocol::{Event, Request};
            let result = if let Some(dest) = dest {
                crate::computers::ssh::fetch(&dest, Request::ProjectFolder { cwd: path, create })
                    .and_then(|response| match response {
                        Event::ProjectFolder(ok) => Ok(ok),
                        _ => anyhow::bail!(
                            "Update the Interlinked helper on this computer to check folders"
                        ),
                    })
            } else {
                interlinked_host::workspace::project_folder(Path::new(&path), create)
            };
            out.send(crate::workers::Message::ProjectFolder(id, result));
        });
    }

    fn restore_new_folder(&mut self, message: String) {
        let Some(Panel::CheckFolder { path, harness, .. }) = &self.panel else {
            return;
        };
        let mut path = TextEdit::new(path);
        path.focused = true;
        self.panel = Some(Panel::New {
            path,
            harness: *harness,
            lab: None,
            preview: FolderPreview::Notice(message),
        });
    }

    pub fn checked_folder(&mut self, token: u64, result: Result<bool>) {
        if let Some(Panel::New { preview, .. }) = &mut self.panel {
            if matches!(preview, FolderPreview::Checking(id) if *id == token) {
                *preview = match result {
                    Ok(true) => FolderPreview::Ready,
                    Ok(false) => FolderPreview::Notice("This folder doesn’t exist. It will be created with any missing parent folders.".into()),
                    Err(error) => FolderPreview::Notice(error.to_string()),
                };
            }
            return;
        }
        let Some(Panel::CheckFolder {
            path,
            harness,
            dest,
            id,
        }) = &self.panel
        else {
            return;
        };
        if *id != token {
            return;
        }
        match result {
            Err(message) => {
                #[cfg(target_os = "macos")]
                if dest.is_none() && crate::disk_access::denied(&message) {
                    self.disk_access.denied_folder = Some(path.clone());
                }
                self.restore_new_folder(message.to_string());
                return;
            }
            Ok(false) => {
                self.restore_new_folder("Couldn’t create the project folder.".into());
                return;
            }
            Ok(true) => {}
        }
        let harness = *harness;
        let location = if let Some(dest) = dest {
            let Some(host) = self
                .computers
                .hosts
                .get(dest)
                .filter(|c| c.online() && c.providers.contains(&harness))
            else {
                self.restore_new_folder("Computer unavailable".into());
                return;
            };
            host.host.location(path)
        } else {
            path.clone()
        };
        let project = self.scratch.project_token.take() == Some(token);
        self.draft_in(location.clone(), harness);
        if project {
            self.mark_scratch(location, None);
        }
    }

    pub(crate) fn draft_in(&mut self, location: String, harness: Harness) {
        let choice = self
            .models
            .default_choice(self.project_folder(&location))
            .filter(|c| c.id.harness == harness)
            .unwrap_or_else(|| Choice::default_for(harness));
        self.create_local(location, choice, None, None, None, String::new());
    }

    pub fn demo_path(&self, path: &Path) -> bool {
        self.demo.as_ref().is_none_or(|d| {
            path.starts_with(d.path())
                && !path
                    .components()
                    .any(|c| c == std::path::Component::ParentDir)
        })
    }

    pub fn branch(&mut self, kind: Kind, until: Option<usize>, prompt: String) {
        self.branch_as(kind, until, prompt, None);
    }
    pub(crate) fn branch_as(
        &mut self,
        kind: Kind,
        until: Option<usize>,
        prompt: String,
        choice: Option<Choice>,
    ) {
        let Some(open) = &self.open else {
            return;
        };
        let Some(t) = &open.transcript else {
            return;
        };
        let Some(c) = self.composers.get(&open.key) else {
            return;
        };
        let Some(cwd) = open.meta.path.clone() else {
            return;
        };
        if self.work.local(&open.key) {
            self.toast("Send the first message before branching", None, true);
            return;
        }
        let relation = Relation {
            kind,
            parent: open.key.clone(),
            name: self
                .selected_entry()
                .map(|e| e.title.clone())
                .unwrap_or_default(),
            ceiling: c.record.mode,
        };
        let seed = crate::handoff::excerpt(&open.key, t, until);
        let choice = choice.unwrap_or_else(|| self.choice(&open.key));
        let fork = (kind == Kind::Fork
            && choice.id.harness != Harness::Antigravity
            && until.is_none()
            && self.pairs.pair(&open.key).is_none())
        .then(|| open.key.clone());
        self.create_local(cwd, choice, Some(relation), Some(seed), fork, prompt);
    }

    pub(crate) fn create_local(
        &mut self,
        cwd: String,
        choice: Choice,
        relation: Option<Relation>,
        seed: Option<String>,
        fork: Option<SessionKey>,
        prompt: String,
    ) -> SessionKey {
        let key = SessionKey {
            harness: choice.id.harness,
            id: self.computers.draft_id(&cwd),
        };
        let start = Start {
            key: key.clone(),
            cwd,
            created: self.now_ms(),
            seed,
            fork,
            bound: None,
        };
        let mode = relation.as_ref().map_or(self.default_mode, |r| {
            r.kind.initial_mode(self.default_mode, r.ceiling)
        });
        let record = Record {
            start: Some(start),
            relation,
            mode,
            choice: Some(choice),
            draft: Draft {
                text: prompt,
                ..Default::default()
            },
            ..Default::default()
        };
        self.panel = None;
        self.set_scope(SessionScope::Live);
        self.snoozes.showing = false;
        self.filter = None;
        self.label_filter.names.clear();
        let entry = record.entry().unwrap();
        if self
            .project_filter
            .as_deref()
            .is_some_and(|project| entry.project_key() != project)
        {
            self.project_filter = None;
            self.save_view_settings();
        }
        self.catalog.insert_local(entry);
        self.work.set(&key, Some(record));
        self.rebuild_items();
        self.select(key.clone());
        if let Some(c) = self.composers.get_mut(&key) {
            c.draft.focused = true;
        }
        key
    }

    pub fn discard_local(&mut self, key: &SessionKey) {
        if self.running(key) || !self.work.local(key) {
            return;
        }
        self.composers.remove(key);
        self.work.set(key, None);
        self.catalog.remove_local(key);
        self.rebuild_items();
        if self.selected.as_ref() == Some(key) {
            self.select_in_place_of_gone(None);
        }
    }

    pub fn promote(&mut self, entries: &[Entry]) {
        let mut ready = Vec::new();
        for r in self.work.records.values() {
            let Some(start) = &r.start else {
                continue;
            };
            let Some(native) = &start.bound else {
                continue;
            };
            if r.job.is_none()
                && !self.running(&start.key)
                && entries.iter().any(|e| e.key() == *native)
            {
                ready.push((start.key.clone(), native.clone(), r.clone()));
            }
        }
        for (key, native, mut r) in ready {
            if let Some(tab) = self.tabs.iter_mut().find(|k| **k == key) {
                *tab = native.clone();
            }
            self.browser.rebind(&key, &native);
            self.boards_rebind_session(&key, &native);
            r.start = None;
            if let Some(x) = &mut r.scratch {
                x.key = native.clone();
            }
            if let Some(recording) = self.voice.recording.as_mut().filter(|r| r.key == key) {
                recording.key = native.clone();
            }
            if let Some(choice) = &r.choice {
                if let Err(e) = self
                    .models
                    .remember(&self.settings, &native, choice.clone())
                {
                    self.toast("Couldn't save model", Some(e.to_string()), true);
                }
            }
            if let Some(mut c) = self.composers.remove(&key) {
                c.record.start = None;
                c.record.scratch = r.scratch.clone();
                c.record.pending_rename = r.pending_rename.clone();
                c.record.pending_rename_silent = r.pending_rename_silent;
                self.composers.insert(native.clone(), c);
            }
            if let Some(
                crate::state::Dialog::Rename { key: target, .. }
                | crate::state::Dialog::Group { key: target, .. }
                | crate::state::Dialog::Repath { key: target, .. },
            ) = &mut self.dialog
            {
                if *target == key {
                    *target = native.clone();
                }
            }
            #[cfg(target_os = "macos")]
            for tab in self.terminals.tabs.iter_mut().filter(|t| t.session == key) {
                tab.session = native.clone();
            }
            self.work.set(&native, Some(r));
            self.work.set(&key, None);
            if let Some(other) = self.split.other.as_mut().filter(|o| o.key == key) {
                self.workers.close(true);
                other.key = native.clone();
                other.generation = 0;
                other.transcript = None;
            }
            if self.selected.as_ref() == Some(&key) {
                self.workers.close(false);
                self.selected = None;
                self.open = None;
                self.pending_select = Some(Selection::Session(native));
            }
        }
    }

    pub fn add_back(&mut self) {
        let Some(open) = &self.open else {
            return;
        };
        let Some(relation) = self
            .composers
            .get(&open.key)
            .and_then(|c| c.record.relation.clone())
        else {
            return;
        };
        let reply = open
            .transcript
            .as_ref()
            .and_then(|t| {
                t.turns
                    .iter()
                    .rev()
                    .filter(|t| t.role == Role::Assistant)
                    .find_map(|turn| {
                        turn.parts.iter().rev().find_map(|p| {
                            if let agent_history_lib::Part::Text { text, .. } = p {
                                Some(text.clone())
                            } else {
                                None
                            }
                        })
                    })
            })
            .or_else(|| {
                self.composers
                    .get(&open.key)?
                    .preview
                    .as_ref()
                    .map(|p| p.reply.clone())
            });
        let Some(reply) = reply.filter(|r| !r.is_empty()) else {
            self.toast("No reply to bring back yet", None, true);
            return;
        };
        if self.catalog.get(&relation.parent).is_none() {
            self.toast("Parent session unavailable", None, true);
            return;
        }
        self.select(relation.parent.clone());
        self.insert_text(
            &relation.parent,
            &format!(
                "\n\nQuoted {} response:\n> {}\n",
                relation.kind.label(),
                reply.replace('\n', "\n> ")
            ),
        );
    }

    pub fn stop_group(&mut self, key: &SessionKey) {
        let children: Vec<_> = self
            .composers
            .iter()
            .filter(|(_, c)| {
                c.running()
                    && c.record
                        .relation
                        .as_ref()
                        .is_some_and(|r| r.kind == Kind::Delegate && r.parent == *key)
            })
            .map(|(k, _)| k.clone())
            .collect();
        if let Some(c) = self.composers.get_mut(key) {
            c.stop();
        }
        for child in children {
            self.stop_group(&child);
        }
    }
}

impl Composer {
    pub fn restore(mut record: Record, choice: Option<Choice>) -> Self {
        if record.job.is_some() {
            return Self {
                choice: record
                    .choice
                    .clone()
                    .or_else(|| record.running_choice.clone())
                    .or(choice),
                draft: TextEdit::new(&record.draft.text),
                goal_turn: record.job_goal,
                record,
                ..Default::default()
            };
        }
        record.turn_mode = None;
        record.running_choice = None;
        record.interrupt_review();
        if let Some(t) = &mut record.task {
            t.finish(false, "");
        }
        if let Some(goal) = &mut record.goal {
            goal.finish("", true);
        }
        record.interrupt();
        let unconfirmed = record.finish_steering(false);
        let unsent = record.active.take().filter(|_| !record.parent_replied);
        let mut composer = Self {
            choice: record.choice.clone().or(choice),
            draft: TextEdit::new(&record.draft.text),
            error: (unconfirmed || unsent.is_some()).then(|| {
                "Interrupted send recovered. Review the transcript before sending again.".into()
            }),
            record,
            ..Default::default()
        };
        if let Some(prompt) = unsent {
            composer.hand_back(prompt);
            composer.draft.focused = false;
        }
        composer.paused = !composer.record.queue.is_empty();
        composer
    }
}

pub fn private_dir() -> std::fs::DirBuilder {
    let mut dir = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.recursive(true);
    dir
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo_app, runner::Update, scenes};
    fn app() -> App {
        let mut s = demo_app(false);
        scenes::open(&mut s, "Fix flaky webhook");
        s
    }
    #[test]
    fn missing_folder_is_previewed_and_created_only_on_submit() {
        let mut s = app();
        let before = s.selected.clone();
        let folder = s.demo.as_ref().unwrap().path().join("fresh/nested");
        s.panel = Some(Panel::New {
            path: TextEdit::new(folder.to_str().unwrap()),
            harness: Harness::Codex,
            lab: None,
            preview: FolderPreview::Waiting(
                std::time::Instant::now() - std::time::Duration::from_secs(1),
            ),
        });
        s.poll_new_folder();
        s.checked_folder(999, Ok(true));
        assert!(
            matches!(&s.panel,Some(Panel::New{preview:FolderPreview::Notice(msg),..}) if msg.contains("will be created"))
        );
        assert_eq!(s.selected, before);
        assert!(!folder.exists());
        s.start_new();
        assert!(folder.is_dir());
        assert_ne!(s.selected, before);
        assert!(s.work.local(s.selected.as_ref().unwrap()));
    }

    #[test]
    fn creating_under_a_file_keeps_the_path_editable() {
        let mut s = app();
        let original = s.selected.clone();
        let file = s.demo.as_ref().unwrap().path().join("file");
        std::fs::write(&file, "keep").unwrap();
        s.panel = Some(Panel::New {
            path: TextEdit::new(file.join("nested").to_str().unwrap()),
            harness: Harness::Codex,
            lab: None,
            preview: FolderPreview::Ready,
        });
        s.start_new();
        assert_eq!(s.selected, original);
        assert!(
            matches!(&s.panel,Some(Panel::New{path,preview:FolderPreview::Notice(_),..}) if path.focused && path.text.ends_with("/nested"))
        );
    }

    #[test]
    fn forks_use_the_profile_default_even_from_read_only_parents() {
        for (until, default, parent) in [
            (None, Mode::Auto, Mode::ReadOnly),
            (Some(0), Mode::Edits, Mode::ReadOnly),
            (None, Mode::ReadOnly, Mode::Full),
        ] {
            let mut s = app();
            let original = s.selected.clone().unwrap();
            s.composers.get_mut(&original).unwrap().record.mode = parent;
            s.set_default_permissions(default);
            s.branch(Kind::Fork, until, String::new());
            let fork = s.selected.as_ref().unwrap();
            assert_ne!(fork, &original);
            assert_eq!(s.composers[fork].record.mode, default);
            assert_eq!(s.work.records[&fork.row_key()].mode, default);
            assert_eq!(s.composers[&original].record.mode, parent);
        }
        assert_eq!(
            Kind::Side.initial_mode(Mode::Auto, Mode::Full),
            Mode::ReadOnly
        );
        assert_eq!(
            Kind::Delegate.initial_mode(Mode::Auto, Mode::ReadOnly),
            Mode::ReadOnly
        );
    }

    #[test]
    fn permission_defaults_apply_only_to_new_sessions_and_persist_per_profile() {
        let mut s = app();
        let original = s.selected.clone().unwrap();
        assert_eq!(s.default_mode, Mode::Supervised);
        s.set_default_permissions(Mode::Full);
        assert_eq!(
            s.settings.section(crate::state::SETTINGS_SECTION)["default_permissions"],
            "Full"
        );
        assert_eq!(s.composers[&original].record.mode, Mode::Supervised);
        s.open_new();
        s.start_new();
        let first = s.selected.clone().unwrap();
        assert_eq!(s.composers[&first].record.mode, Mode::Full);
        s.set_default_permissions(Mode::ReadOnly);
        s.open_new();
        s.start_new();
        assert_eq!(
            s.composers[s.selected.as_ref().unwrap()].record.mode,
            Mode::ReadOnly
        );
        assert_eq!(s.composers[&first].record.mode, Mode::Full);
    }
    #[test]
    fn a_new_session_from_the_keyboard_is_an_editable_local_draft() {
        use rune::{Key, KeyEvent, Mods};
        let mut rt = rune::App::new(crate::spec(app))
            .headless_runtime((1200., 820.), rune::Env::new(true, 1.));
        rt.frame(0.);
        for (key, cmd) in [
            (Key::Command('n'), true),
            (Key::Enter, false),
            (Key::Text("do work".into()), false),
        ] {
            rt.key(KeyEvent {
                key,
                mods: Mods {
                    cmd,
                    ..Default::default()
                },
            });
            rt.frame(1. / 60.);
        }
        let s = &rt.state;
        let key = s.selected.as_ref().unwrap();
        assert!(s.work.local(key));
        assert_eq!(s.composers[key].draft.text, "do work");
        assert_eq!(s.work.records[&key.row_key()].draft.text, "do work");
    }

    #[test]
    fn a_failed_first_switch_retains_the_native_peer_and_the_original_source() {
        let mut s = app();
        let root = s.selected.clone().unwrap();
        let peer = s
            .catalog
            .entries()
            .find(|e| e.meta.harness == Harness::Claude && e.title.contains("Retry billing client"))
            .unwrap()
            .key();
        s.composers.get_mut(&root).unwrap().choice = Some(Choice::default_for(peer.harness));
        s.insert_text(&root, "continue");
        s.send_prompt(&root);
        s.turn_update(root.clone(), 1, Update::Bound(peer.id.clone()));
        s.turn_update(root.clone(), 1, Update::Finished(Err("offline".into())));
        assert_eq!(s.pairs.pair(&root).unwrap().peer, peer);
        assert_eq!(s.pairs.active_key(&root), &root);
        assert_eq!(s.composers[&root].draft.text, "continue");
    }

    #[test]
    fn new_session_stays_local_until_native_catalog_entry_exists() {
        let mut s = app();
        let original = s.selected.clone().unwrap();
        s.open_new();
        s.start_new();
        let local = s.selected.clone().unwrap();
        assert_ne!(original, local);
        assert!(s.work.local(&local));
        assert!(s
            .open
            .as_ref()
            .unwrap()
            .transcript
            .as_ref()
            .unwrap()
            .turns
            .is_empty());
        s.insert_text(&local, "first");
        s.send_prompt(&local);
        s.turn_update(local.clone(), 1, Update::Bound("native".into()));
        let mut row = s.catalog.get(&original).unwrap().clone();
        row.meta.id = "native".into();
        let mut entries = vec![row.clone()];
        s.promote(&entries);
        s.work.include(&mut entries);
        assert_eq!(entries[0].key(), local);
        s.insert_text(&local, "next draft");
        s.turn_update(local.clone(), 1, Update::Finished(Ok(())));
        s.promote(std::slice::from_ref(&row));
        assert_eq!(s.pending_select, Some(Selection::Session(row.key())));
        assert_eq!(s.composers[&row.key()].draft.text, "next draft");
        assert!(s.pairs.pair(&local).is_none());
        assert!(!s.work.local(&local));
        assert!(s.settings.section("paired_sessions").is_empty());
    }

    #[test]
    fn bound_new_session_tails_live_history_before_promotion() {
        let mut s = app();
        let original = s.selected.clone().unwrap();
        let cwd = s.catalog.get(&original).unwrap().meta.path.clone().unwrap();
        let local = s.create_local(
            cwd.clone(),
            Choice::default_for(Harness::Claude),
            None,
            None,
            None,
            String::new(),
        );
        let native_id = "new-live-claude-session";
        let project_dir = s
            .history()
            .claude_projects_dir()
            .join(agent_history_lib::encode_path_to_dir_name(&cwd));
        std::fs::create_dir_all(&project_dir).unwrap();
        let file = project_dir.join(format!("{native_id}.jsonl"));
        std::fs::write(
            &file,
            concat!(
                "{\"type\":\"user\",\"uuid\":\"u1\",\"message\":{\"role\":\"user\",\"content\":\"first question\"}}\n",
                "{\"type\":\"assistant\",\"uuid\":\"a1\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"first answer\"}]}}\n",
                "{\"type\":\"assistant\",\"uuid\":\"a2\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"Read\",\"input\":{\"file_path\":\"src/lib.rs\"}}]}}\n",
            ),
        )
        .unwrap();

        s.insert_text(&local, "first question");
        s.send_prompt(&local);
        // Ignore the demo worker's immediate completion so the turn stays live.
        let gen = {
            let c = s.composers.get_mut(&local).unwrap();
            c.generation += 1;
            c.generation
        };
        s.turn_update(local.clone(), gen, Update::Bound(native_id.into()));
        s.turn_update(local.clone(), gen, Update::Text("first answer".into()));
        s.turn_update(local.clone(), gen, Update::Delta("second message".into()));

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while s.open.as_ref().unwrap().blocks.is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "bound new session never received transcript history"
            );
            s.drain();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        assert!(s.work.local(&local));
        assert!(s.running(&local));
        let open = s.open.as_ref().unwrap();
        let transcript = open.transcript.as_ref().unwrap();
        assert_eq!(transcript.turns.len(), 2);
        assert!(open.blocks.len() >= 3);
        // The first answer is preserved in transcript history while the second message streams.
        let pending = s.composers[&local]
            .preview
            .as_ref()
            .unwrap()
            .pending(transcript);
        assert_eq!(pending, ("", "second message"));

        // Switching away and back while still bound resumes tailing the same native history.
        s.select(original);
        s.select(local.clone());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while s.open.as_ref().unwrap().blocks.is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "reselected bound new session did not reload history"
            );
            s.drain();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            s.open
                .as_ref()
                .unwrap()
                .transcript
                .as_ref()
                .unwrap()
                .turns
                .len(),
            2
        );
    }
    #[test]
    fn queue_stays_with_its_session_preserves_edits_and_pauses_on_error() {
        let mut s = app();
        let key = s.selected.clone().unwrap();
        for prompt in ["1", "2", "3"] {
            s.insert_text(&key, prompt);
            s.send_prompt(&key);
        }
        s.insert_text(&key, "unfinished");
        scenes::open(&mut s, "Retry billing client");
        s.turn_update(key.clone(), 1, Update::Finished(Ok(())));
        assert_eq!(s.composers[&key].record.active.as_ref().unwrap().text, "2");
        s.turn_update(key.clone(), 2, Update::Finished(Err("offline".into())));
        let c = &s.composers[&key];
        assert!(!c.running() && c.paused);
        assert_eq!(c.draft.text, "unfinished");
        assert_eq!(c.record.queue[0].text, "2");
        assert_eq!(c.record.queue[1].text, "3");
        s.work.flush().unwrap();
        let restored = Workspace::load(&s.roots.data_dir, s.workers.outbox());
        let c = Composer::restore(restored.records[&key.row_key()].clone(), None);
        assert!(c.paused);
        assert_eq!(c.record.queue.len(), 2);
        assert_eq!(c.draft.text, "unfinished");
    }
    #[test]
    fn stashes_and_attachments_follow_the_message_and_recovery_requires_review() {
        let mut s = app();
        let key = s.selected.clone().unwrap();
        let path = s.roots.data_dir.join("test.png");
        s.insert_text(&key, "check the image");
        s.attach_files(&key, vec![path.clone(), path.clone()]);
        s.stash(&key);
        assert!(s.composers[&key].record.draft.empty());
        s.insert_text(&key, "new");
        s.restore_message(&key, 0, true, false);
        s.send_prompt(&key);
        let c = Composer::restore(s.composers[&key].record.clone(), None);
        assert_eq!(c.record.stashes[0].text, "new");
        assert_eq!(c.record.draft.files, vec![path]);
        assert!(!c.running() && c.error.is_some());
    }
    #[test]
    fn side_and_delegate_are_separate_conversations_with_explicit_return() {
        let mut s = app();
        let parent = s.selected.clone().unwrap();
        s.insert_text(&parent, "existing");
        s.branch(Kind::Side, Some(0), "review".into());
        let child = s.selected.clone().unwrap();
        let c = &s.composers[&child];
        assert_eq!(c.record.mode, Mode::ReadOnly);
        assert!(c
            .record
            .start
            .as_ref()
            .unwrap()
            .seed
            .as_ref()
            .unwrap()
            .contains("User:"));
        s.send_prompt(&child);
        s.turn_update(child.clone(), 1, Update::Text("proposed fix".into()));
        s.turn_update(child.clone(), 1, Update::Finished(Ok(())));
        assert_eq!(s.composers[&parent].draft.text, "existing");
        s.add_back();
        assert_eq!(s.selected.as_ref(), Some(&parent));
        assert!(s.composers[&parent].draft.text.contains("> proposed fix"));
        s.read_selected_now();
        s.branch(Kind::Delegate, None, "check".into());
        let id = s.selected.clone().unwrap();
        assert!(!s.composers[&id].record.allows(Mode::Full));
        s.send_prompt(&id);
        s.stop_group(&parent);
        assert!(*s.composers[&id].cancel.as_ref().unwrap().borrow());
    }

    #[test]
    fn rejected_or_interrupted_steering_restores_the_original_queue_slot_once() {
        let mut s = app();
        let key = s.selected.clone().unwrap();
        let (sender, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let c = s.composers.get_mut(&key).unwrap();
        c.turn_commands = Some(sender);
        c.cancel = Some(tokio::sync::watch::channel(false).0);
        c.generation = 4;
        for text in ["first", "focus", "last"] {
            c.record.queue.push_back(Draft {
                text: text.into(),
                ..Default::default()
            });
        }
        let check_restored = |c: &Composer| {
            assert!(c.paused && c.record.steering.is_none() && c.record.steering_index.is_none());
            assert_eq!(
                c.record
                    .queue
                    .iter()
                    .map(|d| d.text.as_str())
                    .collect::<Vec<_>>(),
                ["first", "focus", "last"]
            );
        };
        s.steer_queued(&key, 3, 1, "focus");
        s.steer_queued(&key, 4, 1, "last");
        assert!(rx.try_recv().is_err());
        s.steer_queued(&key, 4, 1, "focus");
        assert_eq!(
            rx.try_recv().unwrap(),
            crate::runner::TurnCommand::Steer("focus".into())
        );
        let saved = serde_json::to_value(&s.work.records[&key.row_key()]).unwrap();
        check_restored(&Composer::restore(
            serde_json::from_value(saved).unwrap(),
            None,
        ));
        s.turn_update(key.clone(), 4, Update::Steered(Err("rejected".into())));
        check_restored(&s.composers[&key]);
        s.steer_queued(&key, 4, 1, "focus");
        assert_eq!(
            rx.try_recv().unwrap(),
            crate::runner::TurnCommand::Steer("focus".into())
        );
        s.turn_update(key.clone(), 4, Update::Finished(Ok(())));
        assert!(!s.turn_update(key.clone(), 4, Update::Steered(Ok(()))));
        check_restored(&s.composers[&key]);
    }

    #[test]
    fn steering_keeps_attachments_skills_and_stopped_turns_in_the_queue() {
        let mut c = Composer::default();
        let (sender, mut rx) = tokio::sync::mpsc::unbounded_channel();
        c.turn_commands = Some(sender);
        c.cancel = Some(tokio::sync::watch::channel(false).0);
        for draft in [
            Draft {
                text: "inspect".into(),
                files: vec!["project.txt".into()],
                ..Default::default()
            },
            Draft {
                text: "review".into(),
                skills: vec![("test".into(), "SKILL.md".into())],
                ..Default::default()
            },
            Draft {
                text: "later".into(),
                ..Default::default()
            },
        ] {
            c.record.queue.push_back(draft);
        }
        assert!(c.promote_queued(0).is_err());
        assert!(c.promote_queued(1).is_err());
        c.stop();
        assert!(c.promote_queued(2).is_err());
        assert!(rx.try_recv().is_err());
        assert!(c.record.steering.is_none());
        assert_eq!(c.record.queue.len(), 3);
    }

    #[test]
    fn steering_is_recovered_if_a_turn_ends_before_acknowledgement() {
        let mut s = app();
        let key = s.selected.clone().unwrap();
        s.insert_text(&key, "work");
        s.send_prompt(&key);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        s.composers.get_mut(&key).unwrap().turn_commands = Some(tx);
        s.insert_text(&key, "instead");
        s.steer(&key);
        assert_eq!(
            rx.try_recv().unwrap(),
            crate::runner::TurnCommand::Steer("instead".into())
        );
        s.turn_update(key.clone(), 1, Update::Finished(Ok(())));
        assert!(s.composers[&key].paused);
        assert_eq!(s.composers[&key].record.queue[0].text, "instead");
    }
}
