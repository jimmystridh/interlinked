use super::{digest, wire, Desktop};
use crate::catalog::{Entry, SessionKey};
use crate::handoff;
use crate::models::{Choice, Tab, PROVIDERS};
use crate::runner::{Prompt, Reply};
use crate::state::App;
use crate::workspace::{Draft, Mode, Record, Start};
use agent_history_lib::{SessionOperation, SessionScope, Transcript};
use anyhow::{bail, ensure, Context, Result};
use chrono::DateTime;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Commands(VecDeque<(String, [u8; 32], String)>);

impl Commands {
    fn remember(&mut self, token: String, hash: [u8; 32], id: String) {
        if self.0.len() >= 1024 {
            self.0.pop_front();
        }
        self.0.push_back((token, hash, id));
    }
}

use crate::groups::Group as ComputerGroup;

fn computer_group(app: &App, entry: &Entry) -> Option<ComputerGroup> {
    let (destination, _) = crate::computers::split(entry.meta.path.as_deref()?)?;
    let hosts = &app.computers.hosts;
    let computer = hosts.get(destination)?;
    let id = computer.host.id;
    let system = computer.system_name();
    let duplicate = hosts.values().any(|other| {
        other.host.id != id && other.host.shared && other.online() && other.system_name() == system
    });
    let name = if duplicate {
        let mut label = format!("{system} · {destination}");
        if label.len() > 80 {
            // T3 caps group names at 80 characters. SSH destinations are ASCII.
            label.truncate(68);
            label.push_str(&format!("… {}", &id.simple().to_string()[..8]));
        }
        label
    } else {
        system.to_owned()
    };
    Some(ComputerGroup {
        id: id.to_string(),
        name,
    })
}

pub(super) struct Row {
    pub reviews: Vec<crate::runner::Review>,
    pub background: usize,
    pub root: Option<String>,
    pub branch: Option<String>,
    pub id: String,
    pub parent: Option<String>,
    pub fork_run: Option<String>,
    pub fresh: bool,
    pub queue: VecDeque<Draft>,
    pub held: bool,
    pub uploads: Vec<super::Upload>,
    pub group: Option<ComputerGroup>,
    pub pinned: bool,
    pub order: Option<String>,
    pub computer: Option<ComputerGroup>,
    pub entry: Entry,
    pub choice: Choice,
    pub mode: Mode,
    pub snooze: Option<i64>,
    pub visited: Option<i64>,
    pub opened: Option<i64>,
    pub notice: Option<super::controls::Notice>,
    pub running: bool,
    pub external: Option<agent_history_lib::Activity>,
    pub run: Option<String>,
    pub started: Option<i64>,
    pub error: Option<String>,
    pub pending: Option<Pending>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Pending {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub prompt: Prompt,
}

pub(super) fn thread_id(app: &App, key: &SessionKey) -> String {
    app.work
        .records
        .get(&key.row_key())
        .and_then(|r| r.remote_id.clone())
        .unwrap_or_else(|| format!("{}-{}", key.harness.badge(), key.id))
}

pub(super) fn exposed(app: &App, entry: &Entry) -> bool {
    let key = entry.key();
    PROVIDERS.contains(&key.harness)
        && entry
            .meta
            .path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
        && app.computers.visible(entry, true)
        && !app.pairs.is_peer(&key)
        && if entry.meta.archived {
            if key.id.starts_with("ssh-") {
                app.computers
                    .route(entry, false)
                    .is_ok_and(|r| r.is_some_and(|r| r.jobs))
            } else {
                app.workers
                    .history
                    .supports(&entry.meta, SessionOperation::Unarchive)
            }
        } else {
            app.supports(&key, SessionOperation::Continue)
        }
}

pub(super) fn lookup(app: &App, id: &str) -> Result<SessionKey> {
    app.catalog
        .live()
        .entries()
        .find(|e| thread_id(app, &e.key()) == id && exposed(app, e))
        .map(Entry::key)
        .context("Session unavailable")
}

fn run_id(app: &App, key: &SessionKey) -> String {
    let c = &app.composers[key];
    if let Some(job) = c.record.job {
        return job.to_string();
    }
    format!(
        "{}-{}-{}",
        app.remote.run.unwrap_or_default(),
        thread_id(app, key),
        c.generation
    )
}

pub(super) fn request_id(app: &App, key: &SessionKey, id: u64) -> String {
    wire::project_id(&format!(
        "{}-{}-{}-{id}",
        app.remote.run.unwrap_or_default(),
        thread_id(app, key),
        run_id(app, key)
    ))
}

pub(super) fn row(app: &App, entry: &Entry) -> Row {
    let key = entry.key();
    let composer = app.composers.get(&key);
    let record = composer
        .map(|c| &c.record)
        .or_else(|| app.work.records.get(&key.row_key()));
    let active = app.pairs.active(&key);
    let choice = composer
        .and_then(|c| c.choice.clone())
        .or_else(|| record?.choice.clone())
        .or_else(|| app.models.saved(&key, active))
        .unwrap_or_else(|| Choice::default_for(active));
    let pending = composer.and_then(|c| {
        let p = c.approvals.front().filter(|a| !a.answer.is_closed())?;
        Some(Pending {
            id: request_id(app, &key, p.id),
            title: p.title.clone(),
            detail: c.detail(p),
            prompt: p.prompt.clone(),
        })
    });
    let started = composer
        .and_then(|c| c.preview.as_ref())
        .map(|p| p.started_ms);
    let id = thread_id(app, &key);
    Row {
        reviews: record.map(|r| r.reviews.clone()).unwrap_or_default(),
        background: composer
            .and_then(|c| c.agents.as_ref())
            .map_or(0, |a| a.running.len()),
        root: record.and_then(|r| r.phone_root.clone()),
        branch: record.and_then(|r| r.phone_branch.clone()),
        fresh: record
            .and_then(|r| r.active.as_ref()?.phone.as_ref())
            .is_some_and(|p| p.fresh_context),
        fork_run: record.and_then(|r| r.fork_run.clone()),
        parent: record
            .and_then(|r| r.relation.as_ref())
            .filter(|r| {
                matches!(
                    r.kind,
                    crate::workspace::Kind::Delegate
                        | crate::workspace::Kind::Fork
                        | crate::workspace::Kind::Side
                )
            })
            .and_then(|r| app.catalog.live().get(&r.parent))
            .filter(|e| exposed(app, e))
            .map(|e| thread_id(app, &e.key())),
        queue: VecDeque::new(),
        held: composer.is_none_or(|c| c.paused),
        uploads: Vec::new(),
        group: record
            .and_then(|r| r.group.clone())
            .or_else(|| computer_group(app, entry)),
        computer: computer_group(app, entry),
        pinned: app.is_starred(&key),
        order: record.and_then(|r| r.order.clone()),
        notice: app.remote.controls.notice(&id),
        visited: record.and_then(|r| r.reading.as_ref()?.visited),
        opened: record.and_then(|r| r.reading.as_ref()?.opened()),
        id,
        entry: entry.clone(),
        choice,
        mode: record
            .map(|r| r.turn_mode.unwrap_or(r.mode))
            .unwrap_or_default(),
        running: app.running(&key),
        external: app.owner(&key).map(|(_, owner)| owner.activity),
        run: app.running(&key).then(|| run_id(app, &key)),
        started,
        snooze: app.snoozes.until(&key),
        error: composer.and_then(|c| c.error.clone()),
        pending: pending
            .or_else(|| super::continuity::pending(app, &key))
            .or_else(|| app.remote.controls.question(&thread_id(app, &key))),
    }
}

fn available_models(
    app: &App,
    h: agent_history_lib::Harness,
    legacy: bool,
) -> Vec<crate::models::Model> {
    let mut list = app.models.list(Tab::Provider(h), "", legacy, false);
    for c in app
        .computers
        .hosts
        .values()
        .filter(|c| c.online() && c.host.shared)
    {
        if let Some(models) = app
            .models
            .remote
            .get(&(c.host.id, h))
            .and_then(|m| m.data.as_ref())
        {
            for model in models {
                if (legacy || !model.legacy)
                    && !app.models.hidden(&model.id)
                    && !list.iter().any(|m| m.id == model.id)
                {
                    list.push(model.clone());
                }
            }
        }
    }
    list
}

fn archive_entries(app: &App) -> Vec<Entry> {
    let mut entries = app
        .remote
        .archive
        .as_ref()
        .map(|(_, e)| e.clone())
        .unwrap_or_default();
    app.computers.include(&mut entries, true);
    entries
}

fn shared_rows(app: &App) -> Vec<Row> {
    app.catalog
        .live()
        .entries()
        .filter(|e| exposed(app, e))
        .map(|e| row(app, e))
        .collect()
}

pub(super) enum Read {
    Page(Option<usize>),
    Item(String),
    Diff { from: usize, to: usize },
    Family,
    Seed,
    Citation,
    Fork(Value),
    Reader(Option<String>),
}

impl Desktop {
    pub async fn config(&self, env: Uuid) -> Result<Value> {
        self.request(move |app| {
            let providers = PROVIDERS.map(|h| {
                wire::provider(
                    h,
                    available_models(app, h, false),
                    app.remote.started_ms,
                    app.models.errors.contains_key(&h),
                )
            });
            let mut config = wire::config(env, providers);
            config["settings"]["enablePreviewTunnel"] = Value::Bool(app.remote.terminal);
            super::preferences::configure(app, &mut config)?;
            Ok(config)
        })
        .await
    }

    async fn load_archive(&self) -> Result<()> {
        let history = self
            .request(|app| {
                Ok(app
                    .remote
                    .archive
                    .as_ref()
                    .is_none_or(|(when, _)| when.elapsed().as_secs() > 30)
                    .then(|| (app.workers.history.clone(), app.workers.projects.clone())))
            })
            .await?;
        if let Some((history, projects)) = history {
            let entries = tokio::task::spawn_blocking(move || {
                let mut entries = crate::catalog::load(
                    &history,
                    &projects,
                    &mut Default::default(),
                    SessionScope::Archive,
                );
                for e in &mut entries {
                    e.meta.archived = true;
                }
                entries
            })
            .await?;
            self.request(move |app| {
                app.remote.archive = Some((std::time::Instant::now(), entries));
                Ok(())
            })
            .await?;
        }
        Ok(())
    }

    async fn move_session(&self, command: Value, hash: [u8; 32], archive: bool) -> Result<String> {
        if !archive {
            self.load_archive().await?;
        }
        let (send, recv) = tokio::sync::oneshot::channel();
        let desktop = self.clone();
        let previous = self
            .request(move |app| {
                let token = field(&command, "commandId")?.to_owned();
                let id = field(&command, "threadId")?.to_owned();
                if let Some((_, previous, old)) =
                    app.remote.commands.0.iter().find(|(k, _, _)| k == &token)
                {
                    ensure!(hash == *previous, "Command ID already used");
                    return Ok(Some(old.clone()));
                }
                ensure!(app.computers.transferring.is_none(), "A session is moving");
                let entry = if archive {
                    let key = lookup(app, &id)?;
                    ensure!(
                        app.supports(&key, SessionOperation::Archive),
                        "This session cannot be archived"
                    );
                    app.catalog.live().get(&key).cloned()
                } else {
                    archive_entries(app)
                        .into_iter()
                        .find(|e| thread_id(app, &e.key()) == id && exposed(app, e))
                }
                .context("Session unavailable")?;
                let key = entry.key();
                ensure!(
                    !app.running(&key)
                        && app.owner(&key).is_none()
                        && app
                            .work
                            .records
                            .get(&key.row_key())
                            .is_none_or(|r| r.queue.is_empty() && r.active.is_none()),
                    "Stop the turn and clear the queue first"
                );
                let history = app.workers.history.clone();
                let pair = app.pairs.pair(&key).cloned();
                let route = app.computers.route(&entry, false)?;
                ensure!(
                    route.is_none() || app.demo.is_none(),
                    "Cannot move a simulated remote session"
                );
                app.computers.transferring = Some(key.clone());
                std::thread::spawn(move || {
                    let destination = route.as_ref().map(|r| r.host.destination.clone());
                    let result = (|| -> Result<()> {
                        if let Some(route) = route {
                            let request = route.archive_request(pair.as_ref(), archive)?;
                            ensure!(
                                matches!(
                                    crate::computers::ssh::fetch(&route.host.destination, request)?,
                                    interlinked_host::protocol::Event::Archived
                                ),
                                "Unexpected archive response"
                            );
                        } else {
                            crate::actions::move_group(
                                &history,
                                &entry.meta,
                                pair.as_ref(),
                                archive,
                            )?;
                        }
                        Ok(())
                    })();
                    desktop.post(move |app| {
                        app.computers.transferring = None;
                        if result.is_ok() {
                            app.remote.commands.remember(token, hash, id.clone());
                            app.remote.archive = None;
                            if archive {
                                app.set_snooze(&key, None);
                            }
                            if let Some(name) = destination {
                                app.refresh_computer(&name);
                            }
                            app.workers.refresh_catalog(app.scope);
                            app.remote.notify(false);
                        }
                        let _ = send.send(result.map(|_| id));
                        true
                    });
                });
                Ok(None)
            })
            .await?;
        if let Some(id) = previous {
            return Ok(id);
        }
        recv.await?
    }

    pub async fn archived(&self) -> Result<Value> {
        self.load_archive().await?;
        let rows = self
            .request(|app| {
                Ok(archive_entries(app)
                    .iter()
                    .filter(|e| exposed(app, e))
                    .map(|e| row(app, e))
                    .collect())
            })
            .await?;
        let run = self.run;
        Ok(tokio::task::spawn_blocking(move || {
            let mut snapshot = wire::shell(run, rows);
            snapshot["threads"] = snapshot["archivedThreads"].take();
            snapshot
        })
        .await?)
    }

    pub async fn shell(&self) -> Result<Value> {
        let rows = self
            .request(|app| {
                ensure!(app.catalog.live().is_loaded(), "Live sessions loading");
                Ok(shared_rows(app))
            })
            .await?;
        let run = self.run;
        Ok(tokio::task::spawn_blocking(move || wire::shell(run, rows)).await?)
    }

    pub async fn thread(&self, id: String, cursor: Option<usize>) -> Result<Value> {
        self.project(id, Read::Page(cursor)).await
    }

    pub(super) async fn project(&self, id: String, read: Read) -> Result<Value> {
        let family = matches!(read, Read::Family);
        let load = self
            .request(move |app| {
                let child = id
                    .strip_prefix("child.")
                    .and_then(|s| s.split_once('.'))
                    .map(|(_, root)| root.to_owned());
                let root = child.as_deref().unwrap_or(&id);
                let mut archives = Vec::new();

                let mut root = root.to_owned();
                let mut related = vec![];
                if family {
                    let rows = shared_rows(app);
                    if let Some(parent) = rows
                        .iter()
                        .find(|row| row.id == root)
                        .and_then(|row| row.parent.as_ref())
                    {
                        root = parent.clone();
                    }
                    related = rows
                        .into_iter()
                        .filter(|row| row.parent.as_ref() == Some(&root))
                        .collect();
                }
                let root = root.as_str();
                let entry = if let Ok(key) = lookup(app, root) {
                    app.catalog.live().get(&key).context("Missing session")?
                } else {
                    archives = archive_entries(app);
                    archives
                        .iter()
                        .find(|e| thread_id(app, &e.key()) == root && exposed(app, e))
                        .context("Session unavailable")?
                };
                let key = entry.key();
                let mut info = row(app, entry);
                if let Some(record) = app
                    .composers
                    .get(&key)
                    .map(|c| &c.record)
                    .or_else(|| app.work.records.get(&key.row_key()))
                {
                    info.uploads.clone_from(&record.uploads);
                    info.queue.clone_from(&record.queue);
                }
                super::continuity::project(app, &key, &mut info);
                let peer = app.paired_locator(&key).or_else(|| {
                    let pair = app.pairs.pair(&key)?;
                    let locators = pair
                        .peers()
                        .map(|k| {
                            archives
                                .iter()
                                .find(|e| e.key() == *k)
                                .map(|e| e.meta.locator())
                        })
                        .collect::<Option<_>>()?;
                    Some((pair.clone(), locators))
                });
                let history = app.workers.history.clone();
                let local = app.work.local(&key);
                let route = if entry.meta.archived {
                    let mut route = app.computers.route(entry, false)?;
                    if let (Some(r), Some((pair, _))) = (&mut route, &peer) {
                        let mut routes = Vec::new();
                        for k in pair.peers() {
                            let other = archives
                                .iter()
                                .find(|e| e.key() == *k)
                                .context("Paired session missing")?;
                            let peer_route = app
                                .computers
                                .route(other, false)?
                                .context("Missing computer")?;
                            ensure!(
                                peer_route.host.id == r.host.id && peer_route.cwd == r.cwd,
                                "Paired session moved"
                            );
                            routes.push(peer_route);
                        }
                        r.pair = Some((pair.clone(), routes));
                    }
                    route
                } else {
                    app.session_route(&key)?
                };
                let preview = app.composers.get(&key).and_then(|c| c.preview.clone());
                let open = app
                    .open
                    .as_ref()
                    .filter(|o| o.key == key)
                    .and_then(|o| o.transcript.clone());
                Ok(move || -> Result<_> {
                    if !family && !local && route.is_none() {
                        history.view_worker(&info.entry.meta);
                    }
                    let transcript = if let Some(t) = open {
                        t
                    } else if local {
                        Arc::new(Transcript::default())
                    } else if let Some(route) = &route {
                        route.read()?
                    } else {
                        Arc::new(handoff::read(&history, &info.entry.meta, peer.as_ref())?)
                    };
                    let mut parent_call = None;
                    let mut preview = preview;
                    let transcript = if let Some(root) = child.filter(|_| !family) {
                        let call = transcript
                            .tool_calls()
                            .find(|call| {
                                call.child.is_some() && wire::child_id(&root, &call.key) == id
                            })
                            .context("Unknown child session")?;
                        let reference = call.child.as_ref().context("Missing child")?;
                        let child = if let Some(route) = &route {
                            route.child(&call.key)?
                        } else {
                            let parent = peer.as_ref().and_then(|(p, _)| {
                                p.peers().find(|k| {
                                    call.key.starts_with(&format!("{}/", k.harness.badge()))
                                })
                            });
                            let mut meta = info.entry.meta.clone();
                            if let Some(native) = parent {
                                meta.harness = native.harness
                            }
                            let locator = history
                                .child_locator(&meta, reference)
                                .context("Child session unavailable")?;
                            Arc::new(history.get_transcript_for(&locator)?)
                        };
                        parent_call = Some(call.key.clone());
                        info.id = id;
                        info.parent = Some(root);
                        info.fork_run = None;
                        info.entry.title = if call.target.trim().is_empty() {
                            "Subagent".into()
                        } else {
                            call.target.clone()
                        };
                        info.running = call.status == agent_history_lib::ToolStatus::Running;
                        info.run = None;
                        info.queue.clear();
                        info.uploads.clear();
                        info.pending = None;
                        info.fork_run = None;
                        info.notice = None;
                        info.error = None;
                        info.external = None;
                        preview = None;
                        child
                    } else {
                        transcript
                    };
                    Ok((info, transcript, preview, route, parent_call, related))
                })
            })
            .await?;
        let run = self.run;
        tokio::task::spawn_blocking(move || {
            let (info, transcript, preview, route, parent_call, related) = load()?;
            let detail = |call: &str| {
                route
                    .as_ref()
                    .context("Missing computer")?
                    .detail(parent_call.as_deref(), call)
            };
            match read {
                Read::Reader(anchor) => Ok(super::reader::document(&info, &transcript, anchor)),
                Read::Page(cursor) => {
                    wire::thread(run, info, &transcript, preview.as_ref(), cursor)
                }
                Read::Item(id) => wire::detail(&info, &transcript, &id, detail),
                Read::Diff { from, to } => {
                    super::review::diff(&info, &transcript, from, to, detail)
                }
                Read::Citation => {
                    ensure!(!info.entry.meta.archived, "Select a live session");
                    Ok(super::context::citation(&info, &transcript))
                }
                Read::Fork(point) => super::context::seed(&info, &transcript, &point),
                Read::Seed => Ok(Value::String(handoff::excerpt(
                    &info.entry.key(),
                    &transcript,
                    None,
                ))),
                Read::Family => Ok(wire::family(&info, &transcript, &related)),
            }
        })
        .await?
    }

    pub async fn command(&self, command: Value, launch: bool, env: Uuid) -> Result<String> {
        let hash = digest(&command.to_string());
        let mut command = command;
        if command["context"]["version"] == 1
            && command["context"]["guest"].is_null()
            && command["context"]["records"]
                .as_array()
                .is_some_and(Vec::is_empty)
        {
            command["context"] = Value::Null;
        }
        if !launch && command["type"] == "message.dispatch" {
            let text = command["text"].as_str().unwrap_or_default().trim();
            let mut words = text.split_whitespace();
            match words.next() {
                Some("!fork") => {
                    ensure!(
                        command["context"].is_null()
                            && command["attachments"].as_array().is_none_or(Vec::is_empty),
                        "Send !fork by itself"
                    );
                    let point = match words.next() {
                        None => serde_json::json!({"type":"latest_stable"}),
                        Some(n) => {
                            serde_json::json!({"type":"prompt","back":n.parse::<u64>().context("Use !fork or !fork 2")?})
                        }
                    };
                    ensure!(words.next().is_none(), "Use !fork or !fork 2");
                    let target =
                        format!("fork-{}", wire::project_id(field(&command, "commandId")?));
                    command = serde_json::json!({"type":"thread.fork","commandId":command["commandId"],"sourceThreadId":command["threadId"],"targetThreadId":target,"sourcePoint":point,"_notice":command["messageId"],"_text":text});
                }
                Some("!fresh") => {
                    let prompt = text["!fresh".len()..].trim().to_owned();
                    ensure!(
                        !prompt.is_empty(),
                        "Use !fresh followed by your next prompt"
                    );
                    command["text"] = Value::String(prompt);
                    command["freshContext"] = Value::Bool(true);
                }
                _ if super::controls::is_control(text) => {
                    ensure!(command["context"].is_null(), "Send the action by itself")
                }
                _ => {}
            }
        }
        if !launch && command["type"] == "thread.fork" {
            let id = field(&command, "sourceThreadId")?.to_owned();
            command["_fork"] = self
                .project(id, Read::Fork(command["sourcePoint"].clone()))
                .await?;
        } else if launch || command["type"] == "thread.create" {
            if !command["initialMessage"].is_null() {
                super::context::expand(self, env, &mut command["initialMessage"]).await?;
            }
        } else if matches!(
            command["type"].as_str(),
            Some("message.dispatch" | "queued-run.edit")
        ) {
            super::context::expand(self, env, &mut command).await?;
        }
        if launch && command["workspaceStrategy"]["type"] == "worktree" {
            let token = field(&command, "commandId")?.to_owned();
            let previous = self
                .request(move |app| {
                    ensure!(app.remote.source, "Enable phone files and Git first");
                    Ok(app
                        .remote
                        .commands
                        .0
                        .iter()
                        .find(|(k, _, _)| k == &token)
                        .cloned())
                })
                .await?;
            if let Some((_, old, id)) = previous {
                ensure!(hash == old, "Command ID already used");
                return Ok(id);
            }
            super::source::launch(self, &mut command).await?;
        }
        if command["type"] == "thread.metadata.update" && command["worktreePath"].is_string() {
            let id = field(&command, "threadId")?.to_owned();
            let seed = self.project(id, Read::Seed).await?;
            command["_context"] = seed;
        }
        if !launch
            && matches!(
                command["type"].as_str(),
                Some("thread.archive" | "thread.unarchive")
            )
        {
            let archive = command["type"] == "thread.archive";
            return self.move_session(command, hash, archive).await;
        }
        let (send, recv) = tokio::sync::oneshot::channel();
        self.post(move |app| {
            if send.is_closed() {
                return false;
            }
            let result = execute(app, &command, launch, hash);
            let _ = send.send(result);
            true
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), recv).await??
    }
}

fn field<'a>(cmd: &'a Value, name: &str) -> Result<&'a str> {
    cmd[name]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 256)
        .with_context(|| format!("Invalid {name}"))
}

fn choice(app: &App, v: &Value, current: Option<&Choice>) -> Result<Choice> {
    let instance = field(v, "instanceId").or_else(|_| field(v, "provider"))?;
    let harness = PROVIDERS
        .into_iter()
        .find(|h| wire::instance(*h) == instance)
        .context("Unsupported provider")?;
    let slug = field(v, "model")?;
    let mut next = Choice::default_for(harness);
    if !matches!(slug, wire::DEFAULT | "meta-harness-default") {
        next.id.slug = slug.to_owned();
    }
    let old = current.filter(|old| old.id == next.id);
    if let Some(old) = old {
        next = old.clone();
    }
    let available = available_models(app, harness, true);
    let known = available.iter().find(|m| m.id == next.id);
    ensure!(
        old.is_some() || known.is_some(),
        "Select an available model"
    );
    if let Some(m) = known {
        super::preferences::options(&mut next, m, &v["options"])?;
    }
    Ok(next)
}

fn text(message: &Value) -> Result<String> {
    ensure!(
        message["context"].is_null() && message["outputSchema"].is_null(),
        "Unsupported message context"
    );
    let prompt = message["text"].as_str().unwrap_or_default();
    ensure!(
        prompt.len() <= 128 * 1024
            && (!prompt.trim().is_empty()
                || message["attachments"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty())),
        "Send text or an attachment"
    );
    Ok(prompt.into())
}

pub(super) fn queued_id(draft: &Draft, index: usize) -> String {
    if let Some(p) = &draft.phone {
        format!("queued-{}", p.id)
    } else {
        format!("queued-{index}-{}", wire::project_id(&draft.display()))
    }
}

fn phone_draft(app: &App, message: &Value, model: Choice, old: Option<&Draft>) -> Result<Draft> {
    let previous = old.and_then(|d| d.phone.as_ref());
    let attachments = message["attachments"]
        .as_array()
        .cloned()
        .or_else(|| previous.map(|p| p.attachments.clone()))
        .unwrap_or_default();
    let files = super::attachments::paths(&app.roots.data_dir, &attachments)?;
    let id = previous
        .map(|p| p.id.clone())
        .or_else(|| field(message, "messageId").ok().map(String::from))
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let mut draft = Draft {
        text: text(message)?,
        files,
        phone: Some(interlinked_host::workspace::PhoneMessage {
            id,
            choice: model,
            fresh_context: message["freshContext"]
                .as_bool()
                .unwrap_or_else(|| previous.is_some_and(|p| p.fresh_context)),
            queued_at: previous.map_or_else(|| app.now_ms(), |p| p.queued_at),
            attachments,
        }),
        ..Default::default()
    };
    if let Some(old) = old {
        draft.skills.clone_from(&old.skills);
        if message["attachments"].is_null() {
            draft.files.clone_from(&old.files)
        }
    }
    Ok(draft)
}

pub(super) fn queue_command(
    app: &mut App,
    key: &SessionKey,
    kind: &str,
    cmd: &Value,
) -> Result<()> {
    ensure!(app.can_send(key), "Wake the session first");
    let c = &app.composers[key];
    let find = |id: &Value| {
        c.record
            .queue
            .iter()
            .enumerate()
            .position(|(i, d)| queued_id(d, i) == *id)
            .context("Queued message changed")
    };
    match kind {
        "queue.resume" => app.composers.get_mut(key).unwrap().paused = false,
        "queued-run.cancel" => {
            let index = find(&cmd["runId"])?;
            app.composers
                .get_mut(key)
                .unwrap()
                .record
                .queue
                .remove(index);
        }
        "queued-run.edit" => {
            let index = find(&cmd["runId"])?;
            let previous = &c.record.queue[index];
            let mut model = previous
                .phone
                .as_ref()
                .map(|p| p.choice.clone())
                .unwrap_or_else(|| app.choice(key));
            if !cmd["modelSelection"].is_null() {
                model = choice(app, &cmd["modelSelection"], Some(&model))?;
            }
            ensure!(app.can_link(key, model.id.harness), "Unsupported provider");
            let draft = phone_draft(app, cmd, model, Some(previous))?;
            app.composers.get_mut(key).unwrap().record.queue[index] = draft;
        }
        "queued-run.reorder" | "queued-run.start" => {
            let index = find(&cmd["runId"])?;
            let target = if kind == "queued-run.start" {
                ensure!(!c.running(), "Wait for this turn");
                0
            } else if cmd["beforeRunId"].is_null() {
                c.record.queue.len()
            } else {
                find(&cmd["beforeRunId"])?
            };
            let c = app.composers.get_mut(key).unwrap();
            let draft = c.record.queue.remove(index).unwrap();
            c.record
                .queue
                .insert(target - usize::from(target > index), draft);
            if kind == "queued-run.start" {
                c.paused = false;
            }
        }
        "queued-message.promote-to-steer" => {
            ensure!(
                c.running() && cmd["targetRunId"] == run_id(app, key),
                "This turn has finished"
            );
            let index = find(&cmd["queuedRunId"])?;
            app.composers
                .get_mut(key)
                .unwrap()
                .promote_queued(index)
                .map_err(anyhow::Error::msg)?;
        }
        _ => bail!("Unknown queue command"),
    }
    app.save_draft(key);
    app.drain_queues();
    Ok(())
}

pub(super) fn validate_id(app: &App, id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)),
        "Invalid thread ID"
    );
    ensure!(
        !app.catalog
            .live()
            .entries()
            .any(|e| thread_id(app, &e.key()) == id),
        "Thread already exists or workspace unavailable"
    );
    Ok(())
}

fn create(app: &mut App, id: &str, cmd: &Value) -> Result<SessionKey> {
    validate_id(app, id)?;
    ensure!(
        cmd["workspaceStrategy"]["type"]
            .as_str()
            .is_none_or(|s| matches!(s, "root" | "existing_worktree"))
            && cmd["reuseExistingThread"] != true,
        "Select an existing project folder"
    );
    ensure!(
        cmd["interactionMode"] == "default",
        "Choose default interaction"
    );
    let mode = super::preferences::permission(app, &cmd["runtimeMode"])?;
    let project = field(cmd, "projectId")?;
    let cwd = app
        .catalog
        .live()
        .entries()
        .filter(|e| exposed(app, e))
        .filter_map(|e| e.meta.path.as_ref())
        .find(|path| wire::project_id(path) == project)
        .context("Unknown project")?
        .clone();
    let target = cmd["worktreePath"]
        .as_str()
        .or_else(|| cmd["workspaceStrategy"]["worktreePath"].as_str());
    let root = target.map(|_| cwd.clone());
    let cwd = if let Some(target) = target {
        ensure!(
            app.remote.source && app.remote.checkouts.get(target) == Some(&cwd),
            "Choose a worktree created in this connection"
        );
        target.to_owned()
    } else {
        cwd
    };
    let model = choice(app, &cmd["modelSelection"], None)?;
    if let Some((name, _)) = crate::computers::split(&cwd) {
        ensure!(
            app.computers
                .hosts
                .get(name)
                .is_some_and(|c| c.providers.contains(&model.id.harness)),
            "That agent is unavailable on this computer"
        );
    }
    let key = SessionKey {
        harness: model.id.harness,
        id: app.computers.draft_id(&cwd),
    };
    let record = Record {
        start: Some(Start {
            key: key.clone(),
            cwd,
            created: app.now_ms(),
            seed: None,
            fork: None,
            bound: None,
        }),
        choice: Some(model),
        mode,
        remote_id: Some(id.to_owned()),
        phone_root: root,
        phone_branch: cmd["branch"]
            .as_str()
            .or_else(|| cmd["workspaceStrategy"]["branch"].as_str())
            .map(str::to_owned),
        ..Default::default()
    };
    app.catalog.live_mut().insert_local(record.entry().unwrap());
    app.work.set(&key, Some(record));
    app.rebuild_items();
    Ok(key)
}

pub(super) fn send(app: &mut App, key: &SessionKey, message: &Value) -> Result<()> {
    let current = app.choice(key);
    let model = if message["modelSelection"].is_null() {
        current.clone()
    } else {
        choice(app, &message["modelSelection"], Some(&current))?
    };
    ensure!(
        app.can_link(key, model.id.harness),
        "Use a side chat for a third harness"
    );
    ensure!(app.can_send(key), "Wake this session before sending");
    let draft = phone_draft(app, message, model.clone(), None)?;
    if !app.running(key) {
        if let Some(blocker) = app.resume_blocker(key, model.id.harness) {
            bail!("{}", blocker.reason("continue here"));
        }
    }
    let mode = message["dispatchMode"]["type"]
        .as_str()
        .unwrap_or("start_immediately");
    if message["freshContext"] == true {
        ensure!(mode != "steer_active", "A fresh context needs its own turn");
        ensure!(
            app.pairs.active(key) == model.id.harness,
            "Start a fresh context with the current provider"
        );
        ensure!(
            !app.work.local(key) || app.work.records[&key.row_key()].relation.is_none(),
            "Start the branch before clearing its context"
        );
    }
    if mode == "steer_active" {
        ensure!(
            app.running(key) && message["dispatchMode"]["targetRunId"] == run_id(app, key),
            "This turn has finished"
        );
        let c = app
            .composers
            .get_mut(key)
            .context("Session cannot continue")?;
        c.send_steer(&draft).map_err(anyhow::Error::msg)?;
        c.record.steering = Some(draft);
        app.save_draft(key);
        return Ok(());
    }
    let c = app
        .composers
        .get_mut(key)
        .context("Session cannot continue")?;
    ensure!(
        matches!(mode, "start_immediately" | "queue_after_active"),
        "Unsupported dispatch mode"
    );
    if mode == "start_immediately" && c.can_follow_up(&draft) && c.choice.as_ref() == Some(&model) {
        c.send_steer(&draft).map_err(anyhow::Error::msg)?;
        c.record.steering = Some(draft);
        app.save_draft(key);
        return Ok(());
    }
    if c.running() || !c.record.queue.is_empty() {
        ensure!(
            mode != "start_immediately",
            "Queue this message after the active turn"
        );
        ensure!(c.record.queue.len() < 100, "Queue is full");
        ensure!(
            !c.record
                .queue
                .iter()
                .filter_map(|d| d.phone.as_ref())
                .any(|p| Some(&p.id) == draft.phone.as_ref().map(|p| &p.id)),
            "Duplicate message ID"
        );
        c.record.queue.push_back(draft);
        app.save_draft(key);
        app.drain_queues();
        return Ok(());
    }
    ensure!(
        c.record.start.as_ref().is_none_or(|s| s.bound.is_none()),
        "Waiting for the session to appear"
    );
    let paused = c.paused;
    c.paused = false;
    c.choice = Some(model);
    c.record.queue.push_back(draft);
    app.dispatch(key, true, false);
    let c = app.composers.get_mut(key).unwrap();
    if !c.running() {
        c.record.queue.pop_back();
        c.choice = Some(current);
        c.paused = paused;
        bail!("Could not resume this session. Check the Mac.");
    }
    if let (Some(p), Ok(id)) = (&mut c.preview, field(message, "messageId")) {
        p.message_id = id.to_owned();
    }
    Ok(())
}

pub(super) fn answer(app: &mut App, key: &SessionKey, cmd: &Value) -> Result<()> {
    let c = &app.composers[key];
    let a = c
        .approvals
        .front()
        .filter(|a| !a.answer.is_closed() && request_id(app, key, a.id) == cmd["requestId"])
        .context("This request is no longer pending")?;
    ensure!(!a.prompt.private(), "Answer this request on the Mac");
    let reply = match cmd["decision"].as_str() {
        Some("decline" | "cancel") => Reply::Decline,
        Some("accept")
            if matches!(
                a.prompt,
                Prompt::Once
                    | Prompt::FileChange(_)
                    | Prompt::Command
                    | Prompt::Permissions
                    | Prompt::McpConfirmation
            ) =>
        {
            Reply::Allow
        }
        Some("acceptForSession")
            if matches!(
                a.prompt,
                Prompt::Command | Prompt::FileChange(_) | Prompt::Permissions
            ) =>
        {
            Reply::Session
        }
        None if a.prompt.needs_answer() => {
            let value = &cmd["answers"][a.prompt.question_id()];
            let answer = match value.as_array().map(Vec::as_slice) {
                Some([one]) => one.as_str(),
                _ => value.as_str(),
            }
            .filter(|s| !s.trim().is_empty())
            .context("Type an answer")?;
            if a.prompt == Prompt::Form {
                ensure!(
                    serde_json::from_str::<Value>(answer)?.is_object(),
                    "Expected a JSON object"
                );
            }
            Reply::Answer(answer.to_owned())
        }
        _ => bail!("Answer this request on the Mac"),
    };
    let id = a.id;
    app.composers.get_mut(key).unwrap().answer(id, reply);
    Ok(())
}

pub(super) fn execute(app: &mut App, cmd: &Value, launch: bool, hash: [u8; 32]) -> Result<String> {
    let command = field(cmd, "commandId")?;
    if let Some((_, previous, id)) = app.remote.commands.0.iter().find(|(k, _, _)| k == command) {
        ensure!(hash == *previous, "Command ID already used");
        return Ok(id.clone());
    }
    let kind = if launch {
        "thread.create"
    } else {
        field(cmd, "type")?
    };
    if kind == "thread.fork" {
        let id = super::context::fork(app, cmd)?;
        if let Some(message) = cmd["_notice"].as_str() {
            super::controls::forked(
                app,
                field(cmd, "sourceThreadId")?,
                message,
                field(cmd, "_text")?,
            )?;
        }
        app.remote
            .commands
            .remember(command.to_owned(), hash, id.clone());
        return Ok(id);
    }
    let sending =
        kind == "message.dispatch" || (kind == "thread.create" && !cmd["initialMessage"].is_null());
    let command_key = digest(command);
    if sending {
        if let Some((_, previous, id)) = app
            .work
            .records
            .values()
            .flat_map(|r| &r.phone_sends)
            .find(|(k, _, _)| k == &command_key)
        {
            ensure!(hash == *previous, "Command ID already used");
            lookup(app, id)?;
            return Ok(id.clone());
        }
    }
    let id = if launch && cmd["threadId"].is_null() {
        Uuid::new_v4().to_string()
    } else {
        field(cmd, "threadId")?.to_owned()
    };
    let first = cmd.get("initialMessage").filter(|v| !v.is_null());
    let key = if kind == "thread.create" {
        if let Some(message) = first {
            text(message)?;
            ensure!(
                !super::controls::is_control(message["text"].as_str().unwrap_or_default()),
                "Send phone actions in an existing session."
            );
        }
        create(app, &id, cmd)?
    } else {
        lookup(app, &id)?
    };
    if !launch && super::controls::dispatch(app, &key, &id, kind, cmd)? {
        app.remote
            .commands
            .remember(command.to_owned(), hash, id.clone());
        return Ok(id);
    }
    app.ensure_composer(&key);
    ensure!(app.composers.contains_key(&key), "Session unavailable");
    if !launch && super::continuity::forward(app, &key, cmd)? {
        app.remote
            .commands
            .remember(command.to_owned(), hash, id.clone());
        return Ok(id);
    }
    match kind {
        "thread.create" | "message.dispatch" if sending => {
            // Save the receipt in the same checkpoint that precedes the first submission.
            let receipts = &mut app.composers.get_mut(&key).unwrap().record.phone_sends;
            receipts.push_back((command_key, hash, id.clone()));
            if receipts.len() > 32 {
                receipts.pop_front();
            }
            if let Err(e) = send(
                app,
                &key,
                if kind == "thread.create" {
                    first.unwrap()
                } else {
                    cmd
                },
            ) {
                app.composers
                    .get_mut(&key)
                    .unwrap()
                    .record
                    .phone_sends
                    .pop_back();
                return Err(e);
            }
        }
        "thread.create" => {}
        "thread.group.set" => {
            let current = app.composers[&key].record.group.clone().or_else(|| {
                app.catalog
                    .live()
                    .get(&key)
                    .and_then(|e| computer_group(app, e))
            });
            if let Some(expected) = cmd.get("expectedGroup") {
                ensure!(
                    serde_json::from_value::<Option<ComputerGroup>>(expected.clone())? == current,
                    "Group changed. Refresh first."
                );
            }
            let group: Option<ComputerGroup> =
                serde_json::from_value(cmd.get("group").context("Missing group")?.clone())?;
            app.set_group(&key, group)?;
        }
        "thread.pin" | "thread.unpin" | "thread.active.reorder" | "thread.pin.reorder" => {
            if kind == "thread.pin.reorder" {
                ensure!(app.is_starred(&key), "Pin the session first");
            }
            if kind.ends_with("reorder") || cmd.get("orderKey").is_some() {
                let rank = field(cmd, "orderKey")?;
                ensure!(
                    rank.len() <= 128
                        && !rank.is_empty()
                        && rank.bytes().all(|b| b.is_ascii_alphanumeric()),
                    "Invalid order key"
                );
                app.composers.get_mut(&key).unwrap().record.order = Some(rank.to_string());
                app.save_draft(&key);
                app.rebuild_items();
            }
            if matches!(kind, "thread.pin" | "thread.unpin")
                && app.is_starred(&key) != (kind == "thread.pin")
            {
                app.toggle_star(&key);
                ensure!(
                    app.is_starred(&key) == (kind == "thread.pin"),
                    "Cannot update star"
                );
            }
        }
        "thread.metadata.update" => super::source::metadata(app, &key, cmd, &id)?,

        "run.interrupt" | "thread.stop" => {
            ensure!(
                app.running(&key) && (kind == "thread.stop" || cmd["runId"] == run_id(app, &key)),
                "Turn no longer active"
            );
            app.composers.get_mut(&key).unwrap().stop();
        }
        "thread.model-selection.set" => {
            ensure!(!app.running(&key), "Wait for this turn to finish");
            let next = choice(app, &cmd["modelSelection"], Some(&app.choice(&key)))?;
            ensure!(
                app.can_link(&key, next.id.harness),
                "Choose an installed provider for this session."
            );
            app.composers.get_mut(&key).unwrap().choice = Some(next);
            app.save_draft(&key);
        }
        "queue.resume"
        | "queued-run.cancel"
        | "queued-run.reorder"
        | "queued-run.start"
        | "queued-run.edit"
        | "queued-message.promote-to-steer" => queue_command(app, &key, kind, cmd)?,
        "runtime-request.respond" => answer(app, &key, cmd)?,
        "thread.snooze" | "thread.unsnooze" => {
            let until = if kind == "thread.snooze" {
                Some(DateTime::parse_from_rfc3339(field(cmd, "snoozedUntil")?)?.timestamp_millis())
            } else {
                None
            };
            app.set_snooze(&key, until);
            ensure!(
                app.snoozes.until(&key) == until,
                "Could not change the wake time"
            );
        }
        "thread.runtime-mode.set" => {
            let old = app.composers[&key].record.mode;
            if cmd["runtimeMode"] != wire::mode(old) {
                ensure!(app.remote.manage, "Enable phone agent settings first.");
                ensure!(
                    !app.running(&key) && app.composers[&key].record.queue.is_empty(),
                    "Wait for this session and its queue to finish."
                );
                let mode = super::preferences::permission(app, &cmd["runtimeMode"])?;
                let record = &mut app.composers.get_mut(&key).unwrap().record;
                ensure!(record.allows(mode), "Exceeds delegated permissions");
                record.mode = mode;
                app.save_draft(&key);
            }
        }
        "thread.interaction-mode.set" if cmd["interactionMode"] == "default" => {}
        "thread.visit" => {
            let at = cmd["visitedAt"]
                .as_str()
                .map(DateTime::parse_from_rfc3339)
                .transpose()?
                .map_or_else(|| app.now_ms(), |date| date.timestamp_millis());
            super::reader::visit(app, &key, at, cmd["opened"] == true);
        }
        "thread.mark-unread" => {
            super::reader::unread(app, &key);
        }
        _ => bail!("This action is unavailable over T3 Remote. Use the Mac."),
    }
    app.remote
        .commands
        .remember(command.to_owned(), hash, id.clone());
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_follow_sharing_without_changing_project_or_thread_ids() {
        let mut app = crate::demo_app(false);
        crate::computers::demo(&mut app);
        let shell = |app: &App| wire::shell(Uuid::nil(), shared_rows(app));
        let thread = |snapshot: &Value, title: &str| {
            snapshot["threads"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["title"] == title)
                .cloned()
        };
        let initial = shell(&app);
        let windows = thread(&initial, "Windows invoicing tests").unwrap();
        assert_eq!(windows["group"]["name"], "Windows");
        assert!(thread(&initial, "Linux billing server").is_none());
        app.share_computer("dev-linux");
        let both = shell(&app);
        let linux = thread(&both, "Linux billing server").unwrap();
        assert_eq!(linux["group"]["name"], "Linux");
        assert_ne!(linux["group"]["id"], windows["group"]["id"]);
        assert_ne!(linux["projectId"], windows["projectId"]);
        for project in both["projects"].as_array().unwrap() {
            let path = project["workspaceRoot"].as_str().unwrap();
            assert_eq!(project["id"], wire::project_id(path));
            if let Some((dest, _)) = crate::computers::split(path) {
                assert_eq!(
                    project["title"],
                    format!("{} · billing", app.computers.hosts[dest].system_name())
                );
            }
        }
        app.computers.hosts.get_mut("dev-linux").unwrap().os = "windows".into();
        let renamed = thread(&shell(&app), "Windows invoicing tests").unwrap();
        assert_eq!(renamed["group"]["name"], "Windows · office-pc");
        assert_eq!(windows["group"]["id"], renamed["group"]["id"]);
        assert_eq!(windows["id"], renamed["id"]);
        assert_eq!(windows["projectId"], renamed["projectId"]);
        app.share_computer("dev-linux");
        assert_eq!(
            thread(&shell(&app), "Windows invoicing tests").unwrap()["group"],
            windows["group"]
        );
        let host = app.computers.hosts["office-pc"].host.clone();
        app.computer_loaded(host.destination, host.id, Err("offline".into()));
        let offline = shell(&app);
        assert!(thread(&offline, "Windows invoicing tests").is_none());
        assert!(!offline["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == windows["projectId"]));
    }
}
