use crate::{
    catalog::SessionKey,
    computers::{split, Host},
    models::Choice,
    state::App,
    workers::Message,
    workspace::Panel,
};
use agent_history_lib::{SessionOperation, SessionScope, Settings};
use anyhow::Result;
use interlinked_host::{
    protocol::{Event, Request},
    scratch::{Operation, Report},
};
use rune::Tx;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const MINUTE: i64 = 60_000;
const DAY: i64 = 1440 * MINUTE;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub key: SessionKey,
    pub cwd: String,
    pub owned: Option<Uuid>,
    pub last: i64,
    pub archived: Option<i64>,
    pub cleaned: bool,
    pub retained: bool,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Preferences {
    pub idle: i64,
    pub days: i64,
    pub caches: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            idle: 30,
            days: 30,
            caches: true,
        }
    }
}
#[derive(Default)]
pub struct State {
    pub prefs: Preferences,
    pub confirm: Option<Uuid>,
    pub only: bool,
    pub project_next: bool,
    pub project_token: Option<u64>,
    next: i64,
    pub busy: HashSet<Uuid>,
    pub sizes: HashMap<Uuid, u64>,
}
impl State {
    pub fn load(settings: &Settings) -> Self {
        Self {
            prefs: settings
                .section("scratch")
                .get("preferences")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            ..Default::default()
        }
    }
}
pub struct Done {
    id: Uuid,
    new: Option<(Choice, Option<Host>)>,
    key: Option<SessionKey>,
    operation: Operation,
    result: Result<Report>,
}
impl App {
    pub fn scratch_session(&self, key: &SessionKey) -> Option<&Session> {
        self.work.records.get(&key.row_key())?.scratch.as_ref()
    }
    fn set_scratch(&mut self, key: &SessionKey, x: Option<Session>) {
        if let Some(c) = self.composers.get_mut(key) {
            c.record.scratch = x.clone();
        }
        if let Some(mut r) = self
            .work
            .records
            .get(&key.row_key())
            .cloned()
            .or_else(|| self.composers.get(key).map(|c| c.record.clone()))
        {
            r.scratch = x;
            self.work.set(key, Some(r));
        }
    }
    pub fn mark_scratch(&mut self, cwd: String, owned: Option<Uuid>) {
        if let Some(key) = self.selected.clone() {
            self.set_scratch(
                &key,
                Some(Session {
                    key: key.clone(),
                    cwd,
                    owned,
                    last: self.now_ms(),
                    archived: None,
                    cleaned: false,
                    retained: false,
                }),
            );
        }
    }
    pub fn scratch_moved(&mut self, key: &SessionKey, scope: SessionScope) {
        if let Some(mut x) = self.scratch_session(key).cloned() {
            x.last = self.now_ms();
            x.archived = (scope == SessionScope::Archive).then_some(x.last);
            x.retained = false;
            self.set_scratch(key, Some(x));
        }
    }
    pub fn keep_scratch(&mut self, key: &SessionKey) {
        if let Some(x) = self.scratch_session(key) {
            if x.cleaned || x.owned.is_some_and(|id| self.scratch.busy.contains(&id)) {
                self.toast(
                    "Recover the workspace or wait for the current operation",
                    None,
                    true,
                );
                return;
            }
            self.set_scratch(key, None);
            self.rebuild_items();
            self.toast(
                "Kept permanently",
                Some("Automatic archiving and cleanup are off".into()),
                false,
            );
        }
    }
    pub fn project_scratch(&mut self) {
        self.scratch.project_next = true;
        self.start_new();
        self.scratch.project_next = false;
    }
    pub fn new_scratch(&mut self) {
        let Some(Panel::New { harness, .. }) = &self.panel else {
            return;
        };
        let host = if let Some(dest) = &self.computers.new_on {
            let Some(c) = self
                .computers
                .hosts
                .get(dest)
                .filter(|c| c.online() && c.providers.contains(harness))
            else {
                self.toast("Computer or Harness unavailable", None, true);
                return;
            };
            if self.demo.is_some() {
                self.toast("Remote Scratch is unavailable in demo", None, true);
                return;
            }
            Some(c.host.clone())
        } else {
            None
        };
        let choice = self
            .models
            .default_choice("")
            .filter(|c| c.id.harness == *harness)
            .unwrap_or_else(|| Choice::default_for(*harness));
        let id = Uuid::new_v4();
        self.panel = Some(Panel::PreparingScratch(id));
        self.dispatch_scratch(id, None, Some(choice), host, Operation::Create);
    }
    pub fn scratch_op(&mut self, key: &SessionKey, mut op: Operation) {
        let Some(x) = self.scratch_session(key) else {
            return;
        };
        if matches!(op, Operation::Move { .. } | Operation::Trash(_)) {
            #[cfg(target_os = "macos")]
            if self
                .terminals
                .tabs
                .iter()
                .any(|t| t.session == *key || t.cwd == x.cwd)
            {
                self.toast("Close the workspace terminal first", None, true);
                return;
            }
            if self.demo.is_some()
                || self.running(key)
                || self.pairs.pair(key).is_some()
                || split(&x.cwd).is_some()
            {
                return;
            }
        }
        let Some(id) = x.owned else { return };
        let host = if let Some((dest, _)) = split(&x.cwd) {
            let Some(c) = self
                .computers
                .hosts
                .get(dest)
                .filter(|c| c.online() && key.id.starts_with(&c.host.scope("")))
            else {
                return;
            };
            if self.demo.is_some() {
                return;
            }
            if let Operation::Clean { key, .. } = &mut op {
                key.id = key.id[c.host.scope("").len()..].into();
            }
            Some(c.host.clone())
        } else {
            None
        };
        self.dispatch_scratch(id, Some(key.clone()), None, host, op);
    }
    fn dispatch_scratch(
        &mut self,
        id: Uuid,
        key: Option<SessionKey>,
        choice: Option<Choice>,
        host: Option<Host>,
        operation: Operation,
    ) {
        if !self.scratch.busy.insert(id) {
            return;
        }
        let out = self.workers.outbox();
        let roots = self.roots.clone();
        let perform = move || {
            let result = if let Some(h) = &host {
                crate::computers::ssh::fetch(
                    &h.destination,
                    Request::Scratch(id, operation.clone()),
                )
                .and_then(|ev| match ev {
                    Event::Scratch(report) => Ok(report),
                    _ => anyhow::bail!("Update the Interlinked helper on this computer"),
                })
            } else {
                interlinked_host::scratch::run(
                    &agent_history_lib::AgentHistory::with_roots(roots),
                    id,
                    operation.clone(),
                )
            };
            Done {
                id,
                new: choice.map(|c| (c, host)),
                key,
                operation,
                result,
            }
        };
        if self.demo.is_some() {
            self.scratch_done(perform());
        } else {
            std::thread::spawn(move || out.send(Message::Scratch(Box::new(perform()))));
        }
    }
    pub fn scratch_done(&mut self, done: Done) {
        let Done {
            id,
            new,
            key,
            operation,
            result,
        } = done;
        self.scratch.busy.remove(&id);
        let report = match result {
            Ok(r) => r,
            Err(e) => {
                if matches!(self.panel,Some(Panel::PreparingScratch(n)) if n==id) {
                    self.panel = None;
                }
                if matches!(operation, Operation::Clean { .. }) {
                    self.scratch.next = self.now_ms() + MINUTE;
                }
                self.toast("Scratch operation failed", Some(e.to_string()), true);
                return;
            }
        };
        if matches!(operation, Operation::Move { .. }) {
            if let Some(key) = key {
                self.set_scratch(&key, None);
                self.workers.refresh_catalog(self.scope);
                self.panel = None;
                self.toast(
                    "Session moved · Original files backed up",
                    Some(report.path),
                    false,
                );
            }
            return;
        }
        if matches!(operation, Operation::Export(_)) {
            self.toast("Files saved", Some(report.path), false);
            return;
        }
        self.scratch.sizes.insert(id, report.bytes);
        if let Some((choice, host)) = new {
            let cwd = if let Some(h) = host {
                if !self
                    .computers
                    .hosts
                    .get(&h.destination)
                    .is_some_and(|c| c.host.id == h.id && c.online())
                {
                    self.panel = None;
                    self.toast("Computer changed", None, true);
                    return;
                }
                h.location(&report.path)
            } else {
                report.path
            };
            if matches!(self.panel,Some(Panel::PreparingScratch(n)) if n==id) {
                self.create_local(cwd.clone(), choice, None, None, None, String::new());
                self.mark_scratch(cwd, Some(id));
            }
        } else if let Some(key) = key {
            if let Some(mut x) = self
                .scratch_session(&key)
                .filter(|x| x.owned == Some(id))
                .cloned()
            {
                if split(&x.cwd).map_or(x.cwd.as_str(), |(_, p)| p) != report.path {
                    self.toast("Scratch storage location changed", None, true);
                    return;
                }
                x.cleaned = report.missing;
                if matches!(operation, Operation::Clean { .. }) || !report.protected {
                    x.retained = report.protected && x.archived.is_some();
                }
                if matches!(operation, Operation::Recover) {
                    x.archived = x.archived.map(|_| self.now_ms());
                }
                self.set_scratch(&key, Some(x));
                if matches!(operation, Operation::Recover) {
                    self.toast("Workspace ready", Some(report.path), false);
                }
            }
        }
    }
    pub fn scratch_settings(&mut self, prefs: Preferences) {
        match self.settings.update_section("scratch", |m| {
            m.insert("preferences".into(), serde_json::json!(prefs));
        }) {
            Ok(_) => {
                self.scratch.prefs = prefs;
                self.scratch.next = 0;
            }
            Err(e) => self.toast("Could not save Scratch settings", Some(e.to_string()), true),
        }
    }
    pub fn manage_scratch(&mut self) {
        self.commit_label_names();
        self.scratch.confirm = None;
        self.dialog = None;
        self.panel = Some(Panel::Scratch);
        let keys: Vec<_> = self
            .work
            .records
            .values()
            .filter_map(|r| r.scratch.as_ref().map(|x| x.key.clone()))
            .collect();
        for key in keys {
            self.scratch_op(&key, Operation::Inspect);
        }
    }
    pub fn poll_scratch(&mut self, tx: &mut Tx) -> bool {
        tx.wake_after(std::time::Duration::from_secs(60));
        let now = self.now_ms();
        if self.scratch.next > now {
            return false;
        }
        self.scratch.next = now + MINUTE;
        let prefs = self.scratch.prefs;
        let sessions: Vec<_> = self
            .work
            .records
            .values()
            .filter_map(|r| r.scratch.clone())
            .collect();
        for mut x in sessions {
            let key = x.key.clone();
            let Some(record) = self.work.records.get(&key.row_key()) else {
                continue;
            };
            #[cfg(target_os = "macos")]
            if self
                .terminals
                .tabs
                .iter()
                .any(|t| t.session == key || t.cwd == x.cwd)
            {
                continue;
            }
            if self.running(&key)
                || record.goal.as_ref().is_some_and(|g| g.active())
                || record.question.is_some()
                || record.job.is_some()
                || record.start.is_some()
                || record.active.is_some()
                || record.interrupted.is_some()
                || !record.queue.is_empty()
                || !record.draft.empty()
                || !record.stashes.is_empty()
                || !record.buffers.is_empty()
                || self.pending_input(&key).is_some()
                || self.pairs.pair(&key).is_some()
            {
                continue;
            }
            if let Some(entry) = self.catalog.live().get(&key) {
                if x.archived.is_some() {
                    self.scratch_moved(&key, SessionScope::Live);
                    continue;
                }
                if self.scope != SessionScope::Live
                    || prefs.idle <= 0
                    || self.snoozes.until(&key).is_some()
                    || now.saturating_sub(x.last.max(entry.activity_ms).max(record.draft_at))
                        < prefs.idle.saturating_mul(MINUTE)
                    || !self.supports(&key, SessionOperation::Archive)
                    || self.blocker(&key).is_some()
                {
                    continue;
                }
                x.last = now;
                self.set_scratch(&key, Some(x));
                crate::actions::press_archive_button(self, &key, SessionOperation::Archive, tx);
                return true;
            }
            if prefs.days > 0
                && x.owned.is_some()
                && !x.cleaned
                && !x.retained
                && x.archived
                    .is_some_and(|t| now.saturating_sub(t) >= prefs.days.saturating_mul(DAY))
            {
                self.scratch_op(
                    &key,
                    Operation::Clean {
                        key: key.clone(),
                        caches: prefs.caches,
                    },
                );
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo_app, scenes};
    #[test]
    fn scratch_idle_clock_respects_jobs_and_drafts_then_archives_once() {
        let mut rt = rune::App::new(crate::spec(|| demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        rt.update(|s, tx| {
            scenes::open(s, "Fix flaky webhook");
            let key = s.selected.clone().unwrap();
            let cwd = s.selected_entry().unwrap().meta.path.clone().unwrap();
            s.mark_scratch(cwd, None);
            let start = s.now_ms().max(s.selected_entry().unwrap().activity_ms);
            s.fixed_now_ms = Some(start + 29 * MINUTE);
            assert!(!s.poll_scratch(tx));
            s.fixed_now_ms = Some(start + 30 * MINUTE);
            let row = key.row_key();
            s.work.records.get_mut(&row).unwrap().job = Some(Uuid::new_v4());
            assert!(!s.poll_scratch(tx));
            s.fixed_now_ms = Some(start + 31 * MINUTE);
            let r = s.work.records.get_mut(&row).unwrap();
            r.job = None;
            r.draft.text = "not sent".into();
            assert!(!s.poll_scratch(tx));
            s.work.records.get_mut(&row).unwrap().draft.text.clear();
            s.fixed_now_ms = Some(start + 32 * MINUTE);
            assert!(s.poll_scratch(tx));
            assert!(!s.poll_scratch(tx));
        });
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            rt.update(|s, _| {
                s.drain();
            });
            if rt
                .state
                .work
                .records
                .values()
                .any(|r| r.scratch.as_ref().is_some_and(|x| x.archived.is_some()))
            {
                break;
            }
            assert!(
                std::time::Instant::now() < until,
                "Archive did not complete"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }

    #[test]
    fn scratch_shortcut_creates_unique_focused_drafts_and_keep_preserves_files() {
        let mut s = demo_app(false);
        scenes::open(&mut s, "Fix flaky webhook");
        s.open_new();
        s.new_scratch();
        let key = s.selected.clone().unwrap();
        let x = s.scratch_session(&key).unwrap().clone();
        assert!(x.owned.is_some());
        assert!(s.composers[&key].draft.focused);
        assert!(std::path::Path::new(&x.cwd).starts_with(s.history().data_dir()));
        let path = std::path::Path::new(&x.cwd).join("result");
        std::fs::write(&path, "result").unwrap();
        s.open_new();
        s.new_scratch();
        assert_ne!(
            s.scratch_session(s.selected.as_ref().unwrap()).unwrap().cwd,
            x.cwd
        );
        s.keep_scratch(&key);
        assert!(s.scratch_session(&key).is_none());
        assert_eq!(std::fs::read(path).unwrap(), b"result");
    }

    #[test]
    fn project_scratch_never_owns_the_directory_and_follows_native_promotion() {
        let mut s = demo_app(false);
        scenes::open(&mut s, "Fix flaky webhook");
        let entry = s.selected_entry().unwrap().clone();
        let native = entry.key();
        s.open_new();
        if let Some(Panel::New { path, .. }) = &mut s.panel {
            *path = rune::TextEdit::new(s.demo.as_ref().unwrap().path().display().to_string());
        }
        s.project_scratch();
        let draft = s.selected.clone().unwrap();
        assert_ne!(draft, native);
        let mut record = s.work.records[&draft.row_key()].clone();
        record.start.as_mut().unwrap().bound = Some(native.clone());
        s.work.set(&draft, Some(record));
        s.promote(&[entry]);
        let x = s.scratch_session(&native).unwrap();
        assert_eq!(x.key, native);
        assert!(x.owned.is_none());
        s.scratch_moved(&native, SessionScope::Archive);
        assert!(s.scratch_session(&native).unwrap().archived.is_some());
        s.scratch_moved(&native, SessionScope::Live);
        assert!(s.scratch_session(&native).unwrap().archived.is_none());
    }
}
