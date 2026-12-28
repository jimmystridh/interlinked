//! SSH initiates both directions. The original host alone runs its queue and
//! resolves approvals. A peer can only address the exact state it saw.
use super::{
    bridge::{self, Pending},
    reader::Progress,
};
use crate::{
    catalog::{Entry, SessionKey},
    computers::{self, Host},
    state::App,
    workspace::Draft,
};
use anyhow::{ensure, Context, Result};
use rune::TextEdit;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    time::Instant,
};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
struct View {
    #[serde(default)]
    background: usize,
    #[serde(default)]
    reviews: Vec<crate::runner::Review>,
    key: SessionKey,
    cwd: String,
    reading: Option<Progress>,
    draft: String,
    draft_at: i64,
    queue: VecDeque<Draft>,
    held: bool,
    has_attachments: bool,
    pending: Option<Pending>,
    revision: String,
    running: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Action {
    token: Uuid,
    key: SessionKey,
    cwd: String,
    revision: String,
    command: Value,
    until: i64,
}

#[derive(Default, Serialize, Deserialize)]
struct Packet {
    views: Vec<View>,
    commands: Vec<Action>,
    receipts: VecDeque<(Uuid, bool)>,
}

struct Mirror {
    view: View,
    seen: Instant,
    host: Option<Uuid>,
}

#[derive(Default)]
pub(super) struct SyncState {
    mirrors: HashMap<SessionKey, Mirror>,
    outbox: HashMap<SessionKey, Action>,
    receipts: HashMap<Option<Uuid>, VecDeque<(Uuid, bool)>>,
}

fn identity(app: &App, e: &Entry, host: Option<&Host>) -> Option<(SessionKey, String)> {
    let mut key = e.key();
    let path = e.meta.path.as_deref()?;
    let cwd = if let Some(h) = host {
        let (dest, cwd) = computers::split(path)?;
        if !h.shared || dest != h.destination {
            return None;
        }
        key.id = key.id.strip_prefix(&h.scope(""))?.into();
        cwd
    } else {
        if computers::split(path).is_some() {
            return None;
        }
        path
    };
    if e.meta.archived || app.work.local(&e.key()) || !bridge::exposed(app, e) {
        return None;
    }
    Some((key, cwd.into()))
}

fn view(app: &App, key: &SessionKey, host: Option<&Host>) -> Option<View> {
    let c = app.composers.get(key);
    let r = c
        .map(|c| &c.record)
        .or_else(|| app.work.records.get(&key.row_key()))?;
    if r.reviews.is_empty()
        && r.reading.is_none()
        && r.draft_at == 0
        && r.draft.text.is_empty()
        && r.queue.is_empty()
        && c.is_none_or(|c| c.approvals.is_empty() && !c.running())
    {
        return None;
    }
    let (native, cwd) = identity(app, app.catalog.live().get(key)?, host)?;
    let running = c.is_some_and(|c| c.running());
    let pending = c.and_then(|c| {
        let p = c
            .approvals
            .front()
            .filter(|p| !p.answer.is_closed() && !p.prompt.private())?;
        Some(Pending {
            id: format!(
                "sync-{}-{}",
                c.generation,
                bridge::request_id(app, key, p.id)
            ),
            title: p.title.clone(),
            detail: c.detail(p),
            prompt: p.prompt.clone(),
        })
    });
    let revision = super::wire::project_id(
        &serde_json::to_string(&(
            app.remote.run,
            r.job,
            c.map(|c| (c.generation, c.paused)),
            &pending,
            &r.queue,
        ))
        .ok()?,
    );
    let queue = r
        .queue
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let mut text = d.text.clone();
            if !d.files.is_empty() || !d.skills.is_empty() {
                text.push_str("\n[Attachments on the original host]")
            }
            let id = bridge::queued_id(d, i);
            Draft {
                text,
                phone: Some(interlinked_host::workspace::PhoneMessage {
                    id: id.strip_prefix("queued-").unwrap_or(&id).into(),
                    queued_at: d.phone.as_ref().map_or(0, |p| p.queued_at),
                    choice: d
                        .phone
                        .as_ref()
                        .map(|p| p.choice.clone())
                        .unwrap_or_else(|| app.choice(key)),
                    fresh_context: d.phone.as_ref().is_some_and(|p| p.fresh_context),
                    attachments: vec![],
                }),
                ..Default::default()
            }
        })
        .collect();
    let share_text = r.draft.files.is_empty() && r.draft.skills.is_empty();
    Some(View {
        background: c
            .and_then(|c| c.agents.as_ref())
            .map_or(0, |a| a.running.len()),
        reviews: r.reviews.clone(),
        key: native,
        cwd,
        reading: r.reading.clone(),
        draft: if share_text {
            r.draft.text.clone()
        } else {
            String::new()
        },
        draft_at: if share_text { r.draft_at } else { 0 },
        queue,
        has_attachments: r
            .queue
            .iter()
            .any(|d| !d.files.is_empty() || !d.skills.is_empty()),
        held: c.is_none_or(|c| c.paused),
        pending,
        revision,
        running,
    })
}

pub(crate) fn snapshot(app: &App, host: Option<&Host>) -> Option<Value> {
    if !app.remote.paired || host.is_some_and(|h| !h.shared) {
        return None;
    }
    let state = &app.remote.sync;
    let id = host.map(|h| h.id);
    let mut packet = Packet {
        receipts: state.receipts.get(&id).cloned().unwrap_or_default(),
        ..Default::default()
    };
    let mut budget = 1500 * 1024usize;
    for (key, a) in &state.outbox {
        if state.mirrors.get(key).is_some_and(|m| m.host == id) && a.until > app.now_ms() {
            if let Some(left) = budget.checked_sub(serde_json::to_vec(a).ok()?.len()) {
                budget = left;
                packet.commands.push(a.clone())
            }
        }
    }
    let mut rows = app
        .catalog
        .live()
        .entries()
        .filter_map(|e| {
            if host.is_some() != e.meta.id.starts_with("ssh-") {
                return None;
            }
            view(app, &e.key(), host)
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|r| {
        std::cmp::Reverse((
            r.pending.is_some(),
            !r.queue.is_empty(),
            r.running,
            r.draft_at.max(r.reading.as_ref().map_or(0, |p| p.changed)),
        ))
    });
    for v in rows.into_iter().take(1024) {
        if let Some(left) = budget.checked_sub(serde_json::to_vec(&v).ok()?.len()) {
            budget = left;
            packet.views.push(v)
        }
    }
    serde_json::to_value(packet).ok()
}

fn merge(app: &mut App, key: &SessionKey, v: &View) -> bool {
    let mut r = app
        .composers
        .get(key)
        .map(|c| c.record.clone())
        .or_else(|| app.work.records.get(&key.row_key()).cloned())
        .unwrap_or_default();
    let mut changed = false;
    if let Some(p) = &v.reading {
        if r.reading.as_ref().is_none_or(|old| p.changed > old.changed) {
            let mut next = p.clone();
            if let Some(old) = &r.reading {
                next.phone = old.phone.max(p.phone);
                next.desktop = old.desktop.max(p.desktop)
            }
            r.reading = Some(next);
            changed = true;
        }
    }
    if (v.draft_at > r.draft_at
        || (v.draft_at == 0 && r.draft_at == 0 && r.draft.text.is_empty() && !v.draft.is_empty()))
        && v.draft.len() <= 128 * 1024
        && r.draft.files.is_empty()
        && r.draft.skills.is_empty()
    {
        r.draft.text.clone_from(&v.draft);
        r.draft_at = v.draft_at;
        if let Some(c) = app.composers.get_mut(key) {
            c.draft = TextEdit::new(&v.draft);
        }
        changed = true;
    }
    if changed {
        if let Some(c) = app.composers.get_mut(key) {
            c.record = r.clone()
        }
        app.work.set(key, Some(r));
    }
    changed
}

fn allowed(cmd: &Value) -> bool {
    match cmd["type"].as_str() {
        Some(
            "runtime-request.respond"
            | "queued-run.cancel"
            | "queued-run.reorder"
            | "queue.resume"
            | "queued-run.start",
        ) => true,
        Some("message.dispatch") => {
            cmd["dispatchMode"]["type"] == "queue_after_active"
                && cmd["attachments"].as_array().is_none_or(Vec::is_empty)
                && cmd["context"].is_null()
        }
        Some("queued-run.edit") => {
            cmd["attachments"].as_array().is_none_or(Vec::is_empty) && cmd["context"].is_null()
        }
        _ => false,
    }
}

fn apply_command(app: &mut App, key: &SessionKey, host: Option<&Host>, a: &Action) -> Result<()> {
    let v = view(app, key, host).context("Session unavailable")?;
    let mut cmd = a.command.clone();
    ensure!(
        a.until >= app.now_ms()
            && a.until <= app.now_ms() + 60_000
            && a.cwd == v.cwd
            && a.revision == v.revision
            && allowed(&cmd),
        "Session changed"
    );
    app.ensure_composer(key);
    let c = app.composers.get(key).context("No composer")?;
    if cmd["type"] == "message.dispatch" {
        ensure!(
            c.running() || !c.record.queue.is_empty(),
            "Queue already finished"
        );
        bridge::send(app, key, &cmd)
    } else if cmd["type"] == "runtime-request.respond" {
        ensure!(
            v.pending.is_some_and(|p| p.id == cmd["requestId"]),
            "Request changed"
        );
        cmd["requestId"] = json!(bridge::request_id(
            app,
            key,
            c.approvals.front().context("Expired")?.id
        ));
        bridge::answer(app, key, &cmd)
    } else {
        if cmd["type"] == "queued-run.edit" {
            ensure!(
                !v.has_attachments,
                "Edit attachments on their original host"
            );
            cmd["attachments"] = Value::Null;
        }
        bridge::queue_command(app, key, cmd["type"].as_str().unwrap(), &cmd)
    }
}

fn local_key(mut key: SessionKey, host: Option<&Host>) -> SessionKey {
    if let Some(h) = host {
        key.id = h.scope(&key.id)
    }
    key
}

pub(crate) fn receive(app: &mut App, host: Option<&Host>, data: Option<Value>) -> bool {
    let id = host.map(|h| h.id);
    let state = &mut app.remote.sync;
    let mut changed = false;
    let packet: Packet = data
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let mut old = HashMap::new();
    state.mirrors.retain(|key, m| {
        if m.host == id {
            old.insert(key.clone(), m.view.revision.clone());
            false
        } else {
            true
        }
    });
    if app.remote.paired && host.is_none_or(|h| h.shared) {
        for v in packet.views {
            let key = local_key(v.key.clone(), host);
            let Some(entry) = app.catalog.live().get(&key) else {
                continue;
            };
            if !identity(app, entry, host).is_some_and(|(k, path)| k == v.key && path == v.cwd) {
                continue;
            }
            changed |= merge(app, &key, &v);
            if v.pending.is_some() || !v.queue.is_empty() || v.running {
                changed |= old.remove(&key).as_ref() != Some(&v.revision);
                app.remote.sync.mirrors.insert(
                    key,
                    Mirror {
                        host: id,
                        seen: Instant::now(),
                        view: v,
                    },
                );
            }
        }
        for a in packet.commands.into_iter().take(32) {
            if app
                .remote
                .sync
                .receipts
                .get(&id)
                .is_some_and(|r| r.iter().any(|(token, _)| *token == a.token))
            {
                continue;
            }
            let key = local_key(a.key.clone(), host);
            let ok = apply_command(app, &key, host, &a).is_ok();
            let receipts = app.remote.sync.receipts.entry(id).or_default();
            if receipts.len() >= 64 {
                receipts.pop_front();
            }
            receipts.push_back((a.token, ok));
            changed = true;
        }
    }
    let now = app.now_ms();
    let mut errors = vec![];
    app.remote.sync.outbox.retain(|key, a| {
        let status = packet.receipts.iter().find(|(t, _)| t == &a.token);
        if a.until < now || status.is_some() {
            if !status.is_some_and(|(_, ok)| *ok) {
                errors.push(key.clone())
            }
            false
        } else {
            true
        }
    });
    for key in errors {
        if let Some(c) = app.composers.get_mut(&key) {
            c.error = Some(
                "The other host could not confirm the action. Refresh before retrying.".into(),
            );
        }
        changed = true;
    }
    changed |= !old.is_empty();
    if changed {
        app.remote.notify(false)
    }
    changed
}

fn mirror<'a>(app: &'a App, key: &SessionKey) -> Option<&'a View> {
    let m = app.remote.sync.mirrors.get(key)?;
    if !app.remote.paired || m.seen.elapsed().as_secs() > 40 {
        return None;
    }
    let host = m.host.and_then(|id| {
        app.computers
            .hosts
            .values()
            .find(|c| c.online() && c.host.id == id)
            .map(|c| &c.host)
    });
    let (native, cwd) = identity(app, app.catalog.live().get(key)?, host)?;
    (native == m.view.key && cwd == m.view.cwd).then_some(&m.view)
}

pub(crate) fn pending_prompt<'a>(
    app: &'a App,
    key: &SessionKey,
) -> Option<&'a crate::runner::Prompt> {
    Some(&mirror(app, key)?.pending.as_ref()?.prompt)
}

pub(super) fn pending(app: &App, key: &SessionKey) -> Option<Pending> {
    mirror(app, key)?.pending.clone()
}

pub(crate) fn hint(app: &App, key: &SessionKey) -> Option<String> {
    let v = mirror(app, key)?;
    Some(if let Some(p) = &v.pending {
        format!("Pending on other host · {}", p.title)
    } else {
        format!("Other host · {} queued", v.queue.len())
    })
}

pub(super) fn project(app: &App, key: &SessionKey, row: &mut bridge::Row) {
    if let Some(v) = mirror(app, key) {
        row.background = row.background.max(v.background);
        for review in &v.reviews {
            if !row
                .reviews
                .iter()
                .any(|r| r.thread == review.thread && r.turn == review.turn)
            {
                row.reviews.push(review.clone());
            }
        }
        if row.queue.is_empty() {
            row.held = v.held;
            row.queue.clone_from(&v.queue);
        }
    }
}

pub(super) fn forward(app: &mut App, key: &SessionKey, cmd: &Value) -> Result<bool> {
    let Some(v) = mirror(app, key) else {
        return Ok(false);
    };
    let kind = cmd["type"].as_str().unwrap_or_default();
    let yes = if kind == "message.dispatch"
        && !app.running(key)
        && app.composers[key].record.queue.is_empty()
        && (v.running || !v.queue.is_empty())
    {
        ensure!(
            cmd["dispatchMode"]["type"] == "queue_after_active",
            "Queue this message on the active host or wait for it to finish"
        );
        true
    } else if kind == "runtime-request.respond" {
        v.pending.as_ref().is_some_and(|a| cmd["requestId"] == a.id)
    } else {
        !v.queue.is_empty()
            && app.composers[key].record.queue.is_empty()
            && (kind.starts_with("queued-") || kind == "queue.resume")
    };
    if !yes {
        return Ok(false);
    }
    ensure!(
        allowed(cmd) && cmd.to_string().len() <= 160 * 1024,
        "Use the original host for this action"
    );
    ensure!(
        kind != "queued-run.edit" || !v.has_attachments,
        "Edit attachments on their original host"
    );
    ensure!(
        !app.remote.sync.outbox.contains_key(key),
        "Waiting for the other host to confirm"
    );
    let a = Action {
        token: Uuid::new_v4(),
        key: v.key.clone(),
        cwd: v.cwd.clone(),
        revision: v.revision.clone(),
        command: cmd.clone(),
        until: app.now_ms() + 35000,
    };
    app.remote.sync.outbox.insert(key.clone(), a);
    app.live.sync_soon();
    Ok(true)
}
