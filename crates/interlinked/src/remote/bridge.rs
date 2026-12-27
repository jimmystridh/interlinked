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

#[derive(serde::Serialize)]
pub(super) struct ComputerGroup {
    id: Uuid,
    pub name: String,
}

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
    Some(ComputerGroup { id, name })
}

pub(super) struct Row {
    pub id: String,
    pub group: Option<ComputerGroup>,
    pub entry: Entry,
    pub choice: Choice,
    pub mode: Mode,
    pub snooze: Option<i64>,
    pub visited: Option<i64>,
    pub running: bool,
    pub external: Option<agent_history_lib::Activity>,
    pub run: Option<String>,
    pub started: Option<i64>,
    pub error: Option<String>,
    pub pending: Option<Pending>,
}

pub(super) struct Pending {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub prompt: Prompt,
}

fn thread_id(app: &App, key: &SessionKey) -> String {
    app.work
        .records
        .get(&key.row_key())
        .and_then(|r| r.remote_id.clone())
        .unwrap_or_else(|| format!("{}-{}", key.harness.badge(), key.id))
}

fn exposed(app: &App, entry: &Entry) -> bool {
    let key = entry.key();
    app.scope == SessionScope::Live
        && PROVIDERS.contains(&key.harness)
        && entry
            .meta
            .path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
        && app.computers.visible(entry, true)
        && !app.pairs.is_peer(&key)
        && app.supports(&key, SessionOperation::Continue)
}

fn lookup(app: &App, id: &str) -> Result<SessionKey> {
    ensure!(
        app.scope == SessionScope::Live,
        "Return to live sessions on the Mac."
    );
    app.catalog
        .entries()
        .find(|e| thread_id(app, &e.key()) == id && exposed(app, e))
        .map(Entry::key)
        .context("Session unavailable")
}

fn run_id(app: &App, key: &SessionKey) -> String {
    let c = &app.composers[key];
    format!(
        "{}-{}-{}",
        app.remote.run.unwrap_or_default(),
        thread_id(app, key),
        c.generation
    )
}

fn request_id(app: &App, id: u64) -> String {
    format!("{}-{id}", app.remote.run.unwrap_or_default())
}

fn row(app: &App, entry: &Entry) -> Row {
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
            id: request_id(app, p.id),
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
        group: computer_group(app, entry),
        visited: app.remote.visits.get(&id).copied(),
        id,
        entry: entry.clone(),
        choice,
        mode: record.map(|r| r.mode).unwrap_or_default(),
        running: app.running(&key),
        external: app.owner(&key).map(|(_, owner)| owner.activity),
        run: app.running(&key).then(|| run_id(app, &key)),
        started,
        snooze: app.snoozes.until(&key),
        error: composer.and_then(|c| c.error.clone()),
        pending,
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

fn shared_rows(app: &App) -> Vec<Row> {
    app.catalog
        .entries()
        .filter(|e| exposed(app, e))
        .map(|e| row(app, e))
        .collect()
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
            Ok(wire::config(env, providers))
        })
        .await
    }

    pub async fn shell(&self) -> Result<Value> {
        let rows = self
            .request(|app| {
                ensure!(
                    app.scope == SessionScope::Live && app.catalog.is_loaded(),
                    "Live sessions loading"
                );
                Ok(shared_rows(app))
            })
            .await?;
        let run = self.run;
        Ok(tokio::task::spawn_blocking(move || wire::shell(run, rows)).await?)
    }

    pub async fn thread(&self, id: String, cursor: Option<usize>) -> Result<Value> {
        let load = self
            .request(move |app| {
                let key = lookup(app, &id)?;
                let info = row(app, app.catalog.get(&key).context("Missing session")?);
                let peer = app.paired_locator(&key);
                let history = app.workers.history.clone();
                let local = app.work.local(&key);
                let route = app.session_route(&key)?;
                let preview = app.composers.get(&key).and_then(|c| c.preview.clone());
                let open = app
                    .open
                    .as_ref()
                    .filter(|o| o.key == key)
                    .and_then(|o| o.transcript.clone());
                Ok(move || -> Result<_> {
                    let transcript = if let Some(t) = open {
                        t
                    } else if local {
                        Arc::new(Transcript::default())
                    } else if let Some(route) = route {
                        route.read()?
                    } else {
                        Arc::new(handoff::read(&history, &info.entry.meta, peer.as_ref())?)
                    };
                    Ok((info, transcript, preview))
                })
            })
            .await?;
        let run = self.run;
        tokio::task::spawn_blocking(move || {
            let (info, transcript, preview) = load()?;
            wire::thread(run, info, &transcript, preview.as_ref(), cursor)
        })
        .await?
    }

    pub async fn command(&self, command: Value, launch: bool) -> Result<String> {
        let hash = digest(&command.to_string());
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
    if let Some(old) = current.filter(|old| old.id == next.id) {
        return Ok(old.clone());
    }
    ensure!(
        available_models(app, harness, true)
            .iter()
            .any(|m| m.id == next.id),
        "Select an available model"
    );
    Ok(next)
}

fn text(message: &Value) -> Result<String> {
    ensure!(
        message["attachments"].as_array().is_none_or(Vec::is_empty)
            && message["context"].is_null()
            && message["freshContext"] != true
            && message["outputSchema"].is_null(),
        "Only plain text is supported on this host"
    );
    Ok(message["text"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 128 * 1024)
        .context("Send a text message of at most 128 KiB")?
        .to_owned())
}

fn create(app: &mut App, id: &str, cmd: &Value) -> Result<SessionKey> {
    ensure!(
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)),
        "Invalid thread ID"
    );
    ensure!(
        app.scope == SessionScope::Live
            && !app
                .catalog
                .entries()
                .any(|e| thread_id(app, &e.key()) == id),
        "Thread already exists or workspace unavailable"
    );
    ensure!(
        cmd["worktreePath"].is_null()
            && cmd["workspaceStrategy"]["type"]
                .as_str()
                .is_none_or(|s| s == "root")
            && cmd["reuseExistingThread"] != true,
        "Select an existing project folder"
    );
    ensure!(
        cmd["interactionMode"] == "default" && cmd["runtimeMode"] == "approval-required",
        "Choose approval-required mode and default interaction"
    );
    let project = field(cmd, "projectId")?;
    let cwd = app
        .catalog
        .entries()
        .filter(|e| exposed(app, e))
        .filter_map(|e| e.meta.path.as_ref())
        .find(|path| wire::project_id(path) == project)
        .context("Unknown project")?
        .clone();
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
        remote_id: Some(id.to_owned()),
        ..Default::default()
    };
    app.catalog.insert_local(record.entry().unwrap());
    app.work.set(&key, Some(record));
    app.rebuild_items();
    Ok(key)
}

fn send(app: &mut App, key: &SessionKey, message: &Value) -> Result<()> {
    let prompt = text(message)?;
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
    if let Some(blocker) = app.resume_blocker(key, model.id.harness) {
        bail!("{}", blocker.reason("continue here"));
    }
    let c = app
        .composers
        .get_mut(key)
        .context("Session cannot continue")?;
    ensure!(
        !c.running()
            && c.record.queue.is_empty()
            && c.record.start.as_ref().is_none_or(|s| s.bound.is_none()),
        "Wait for the current turn and queue to finish or stop them on the Mac."
    );
    ensure!(
        message["dispatchMode"]["type"]
            .as_str()
            .is_none_or(|v| matches!(v, "start_immediately" | "queue_after_active")),
        "Unsupported dispatch mode"
    );
    let paused = c.paused;
    c.paused = false;
    c.choice = Some(model);
    c.record.queue.push_back(Draft {
        text: prompt,
        ..Default::default()
    });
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

fn answer(app: &mut App, key: &SessionKey, cmd: &Value) -> Result<()> {
    let c = &app.composers[key];
    let a = c
        .approvals
        .front()
        .filter(|a| !a.answer.is_closed() && request_id(app, a.id) == cmd["requestId"])
        .context("This request is no longer pending")?;
    let reply = match cmd["decision"].as_str() {
        Some("decline" | "cancel") => Reply::Decline,
        Some("accept")
            if matches!(
                a.prompt,
                Prompt::Once
                    | Prompt::FileChange(_)
                    | Prompt::Command
                    | Prompt::Permissions
                    | Prompt::Url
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
        None if matches!(a.prompt, Prompt::Question { secret: false } | Prompt::Form) => {
            let value = &cmd["answers"]["answer"];
            let answer = value
                .as_str()
                .or_else(|| value[0].as_str())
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
        }
        create(app, &id, cmd)?
    } else {
        lookup(app, &id)?
    };
    app.ensure_composer(&key);
    ensure!(app.composers.contains_key(&key), "Session unavailable");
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
        "thread.runtime-mode.set"
            if cmd["runtimeMode"] == wire::mode(app.composers[&key].record.mode) => {}
        "thread.interaction-mode.set" if cmd["interactionMode"] == "default" => {}
        "thread.visit" => {
            app.remote.visits.insert(id.clone(), app.now_ms());
        }
        "thread.mark-unread" => {
            app.remote.visits.remove(&id);
        }
        _ => bail!("This action is unavailable over T3 Remote. Use the Mac."),
    }
    let commands = &mut app.remote.commands.0;
    if commands.len() >= 1024 {
        commands.pop_front();
    }
    commands.push_back((command.to_owned(), hash, id.clone()));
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
