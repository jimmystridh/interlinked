//! Opportunistic sidebar status plus explicit, one-shot checks for availability.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use agent_history_lib::{Activity, Blocker, Harness, LiveSession};
use interlinked_host::protocol::{Event, Request};
use uuid::Uuid;

use crate::catalog::SessionKey;
use crate::computers::{self, Host};
use crate::runner::{AgentMessage, AgentStop, BackgroundAgent, TurnCommand};
use crate::state::App;
use crate::workers::Message;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Owner {
    pub activity: Activity,
    pub attach: bool,
}

pub(crate) struct Subagent<'a> {
    pub harness: Harness,
    pub id: &'a str,
    pub name: &'a str,
    pub detail: &'a str,
    pub stop: Option<AgentStop>,
    pub task: bool,
    pub snapshot: Option<&'a BackgroundAgent>,
}

impl Owner {
    pub fn label(self, harness: Harness) -> String {
        let name = harness.label();
        match self.activity {
            Activity::Open => format!("Open in {name}"),
            Activity::Working => format!("{name} · Working"),
            Activity::Waiting => format!("{name} · Needs input"),
            Activity::Idle => format!("{name} · Idle"),
            Activity::Interlinked => "Interlinked · Working".into(),
        }
    }

    fn blocker(self, harness: Harness) -> Blocker {
        match self.activity {
            Activity::Interlinked => Blocker::RunningIn("Interlinked"),
            Activity::Working | Activity::Waiting => Blocker::RunningIn(harness.label()),
            Activity::Idle | Activity::Open => Blocker::OpenIn(harness.label()),
        }
    }
}

type Source = Option<Uuid>;
type Checks = Vec<(SessionKey, Option<Blocker>)>;

pub struct Sample {
    continuations: Vec<(Uuid, Uuid)>,
    sync: Option<serde_json::Value>,
    source: Source,
    data: Option<(Vec<LiveSession>, Checks)>,
    loaded: Option<HashSet<String>>,
}

#[derive(Default)]
pub struct Live {
    pub owners: HashMap<SessionKey, Owner>,
    /// Computer-scoped parent → native child ID → Codex task name.
    pub children: HashMap<SessionKey, BTreeMap<String, String>>,
    pub inspecting: Option<String>,
    pub agent_drafts: HashMap<Uuid, rune::TextEdit>,
    pub sending_to: HashSet<Uuid>,
    pub watching: HashSet<SessionKey>,
    confirming: HashSet<SessionKey>,
    pending: HashMap<Source, HashSet<SessionKey>>,
    loaded: HashSet<String>,
    next_check: f64,
    next_remote: f64,
    next_server: f64,
}

impl Live {
    pub(crate) fn retire_agent_controls(
        &mut self,
        old: Option<&crate::runner::AgentActivity>,
        current: Option<&crate::runner::AgentActivity>,
    ) {
        if self.agent_drafts.is_empty() && self.sending_to.is_empty() {
            return;
        }
        let token = |message: AgentMessage| match message {
            AgentMessage::Ready(id) | AgentMessage::Sending(id) | AgentMessage::Unconfirmed(id) => {
                id
            }
            AgentMessage::Accepted(_, id) => id,
        };
        let active = current
            .into_iter()
            .flat_map(|a| &a.running)
            .filter_map(|a| a.message.map(token))
            .collect::<HashSet<_>>();
        for id in old
            .into_iter()
            .flat_map(|a| &a.running)
            .filter_map(|a| a.message.map(token))
        {
            if !active.contains(&id) {
                self.agent_drafts.remove(&id);
                self.sending_to.remove(&id);
            }
        }
    }

    pub(crate) fn sync_soon(&mut self) {
        self.next_remote = 0.;
    }
    fn begin_sample(&mut self, source: Source) -> bool {
        if let std::collections::hash_map::Entry::Vacant(slot) = self.pending.entry(source) {
            slot.insert(HashSet::new());
            true
        } else {
            false
        }
    }

    /// A snapshot started before SDK shutdown can arrive after the queue advances.
    pub fn finished(&mut self, native: &SessionKey) {
        self.owners.remove(native);
        for pending in self.pending.values_mut() {
            pending.insert(native.clone());
        }
    }

    pub fn disconnect(&mut self, id: Uuid) {
        let prefix = format!("ssh-{}-", id.simple());
        self.children.retain(|k, _| !k.id.starts_with(&prefix));
        self.owners.retain(|k, _| !k.id.starts_with(&prefix));
        self.watching.retain(|k| !k.id.starts_with(&prefix));
        self.confirming.retain(|k| !k.id.starts_with(&prefix));
    }
}

fn remote_sample(
    host: Host,
    viewed: Vec<SessionKey>,
    watching: Vec<(SessionKey, String)>,
    outgoing: Option<serde_json::Value>,
) -> Sample {
    let mut sync = None;
    let mut continuations = vec![];
    let source = Some(host.id);
    let data = match computers::ssh::fetch(
        &host.destination,
        Request::Presence {
            viewed,
            watching,
            sync: outgoing,
        },
    ) {
        Ok(Event::Presence {
            continuations: links,
            mut owners,
            checked,
            sync: incoming,
        }) => {
            continuations = links;
            sync = incoming;
            for owner in &mut owners {
                owner.id = host.scope(&owner.id);
                if let Some(child) = &mut owner.child {
                    child.root_id = host.scope(&child.root_id);
                }
            }
            let checks = checked
                .into_iter()
                .map(|(mut key, b)| {
                    key.id = host.scope(&key.id);
                    let blocker = b.map(|b| b.blocker(key.harness));
                    (key, blocker)
                })
                .collect();
            Some((owners, checks))
        }
        _ => None,
    };
    Sample {
        continuations,
        sync,
        source,
        data,
        loaded: None,
    }
}

impl App {
    pub(crate) fn subagent_parents(&self) -> impl Iterator<Item = &SessionKey> {
        self.composers
            .iter()
            .filter(|(_, c)| c.agents.as_ref().is_some_and(|a| !a.running.is_empty()))
            .map(|(key, _)| key)
            .chain(self.live.children.keys().map(|key| self.pairs.root(key)))
            .filter(|key| self.computers.reachable(key) && self.catalog.live().get(key).is_some())
    }

    pub(crate) fn subagents(&self, parent: &SessionKey) -> Vec<Subagent<'_>> {
        self.live_work(parent)
            .into_iter()
            .filter(|a| !a.task)
            .collect()
    }

    pub(crate) fn show_live_tasks(&mut self) {
        if self
            .subagent_parents()
            .any(|key| !self.live_work(key).is_empty())
        {
            self.agent_pane.set_open(true);
        } else {
            self.toast("No active subagents or tasks", None, false);
        }
    }

    pub(crate) fn live_work(&self, parent: &SessionKey) -> Vec<Subagent<'_>> {
        let mut running = BTreeMap::new();
        if let Some((composer, agents)) = self
            .composers
            .get(parent)
            .filter(|c| c.running() && !c.disconnected && !c.restoring && !c.rejoining)
            .and_then(|c| Some((c, c.agents.as_ref()?)))
        {
            let active = composer
                .record
                .running_choice
                .as_ref()
                .map_or_else(|| self.pairs.active(parent), |choice| choice.id.harness);
            let controllable = !composer.stopping()
                && composer
                    .turn_commands
                    .as_ref()
                    .is_some_and(|tx| !tx.is_closed());
            for agent in &agents.running {
                // Older Codex helpers have no task flag and use this fixed title.
                let task = agent.is_task
                    || (active == Harness::Codex && agent.description == "Background task");
                running.insert(
                    (task, active.badge(), agent.id.as_str()),
                    Subagent {
                        harness: active,
                        id: &agent.id,
                        name: &agent.description,
                        detail: &agent.detail,
                        stop: agent.stop.filter(|_| controllable),
                        task,
                        snapshot: Some(agent),
                    },
                );
            }
        }
        let peers = self.pairs.pair(parent).into_iter().flat_map(|p| p.peers());
        for native in std::iter::once(parent).chain(peers) {
            let Some(children) = self.live.children.get(native) else {
                continue;
            };
            for (id, name) in children {
                let agent = running
                    .entry((false, native.harness.badge(), id.as_str()))
                    .or_insert(Subagent {
                        harness: native.harness,
                        id,
                        name,
                        detail: "",
                        stop: None,
                        task: false,
                        snapshot: None,
                    });
                if !name.is_empty() {
                    agent.name = name;
                }
            }
        }
        running.into_values().collect()
    }

    pub(crate) fn stop_subagent(&mut self, parent: &SessionKey, token: Uuid) {
        if !self.computers.reachable(parent)
            || !self
                .live_work(parent)
                .iter()
                .any(|a| a.stop.and_then(AgentStop::token) == Some(token))
        {
            return;
        }
        let Some(c) = self.composers.get_mut(parent) else {
            return;
        };
        let Some(agent) = c.agents.as_mut().and_then(|a| {
            a.running
                .iter_mut()
                .find(|a| a.stop.and_then(AgentStop::token) == Some(token))
        }) else {
            return;
        };
        if c.turn_commands
            .as_ref()
            .is_some_and(|tx| tx.send(TurnCommand::StopAgent(token)).is_ok())
        {
            agent.stop = Some(AgentStop::Stopping(token));
        } else {
            self.toast("Couldn't send Stop", None, true);
        }
    }

    pub(crate) fn message_subagent(&mut self, parent: &SessionKey, token: Uuid) {
        let Some(draft) = self
            .live
            .agent_drafts
            .get(&token)
            .filter(|draft| !draft.text.trim().is_empty())
        else {
            return;
        };
        if self.live.sending_to.contains(&token) {
            return;
        }
        let valid = self.computers.reachable(parent)
            && self.subagents(parent).iter().any(|a| {
                matches!(a.stop, Some(AgentStop::Ready(_)))
                    && a.snapshot
                        .and_then(|a| a.message)
                        .and_then(AgentMessage::token)
                        == Some(token)
            });
        if valid
            && self
                .composers
                .get(parent)
                .and_then(|c| c.turn_commands.as_ref())
                .is_some_and(|tx| {
                    tx.send(TurnCommand::MessageAgent(token, draft.text.clone()))
                        .is_ok()
                })
        {
            self.live.sending_to.insert(token);
        } else {
            self.toast("This subagent is no longer available", None, true);
        }
    }

    pub fn owner(&self, key: &SessionKey) -> Option<(&SessionKey, Owner)> {
        let get = |key| self.live.owners.get_key_value(key).map(|(k, o)| (k, *o));
        get(self.pairs.active_key(key))
            .or_else(|| get(key))
            .or_else(|| self.pairs.pair(key)?.peers().find_map(get))
    }

    pub fn native_blocker(&self, key: &SessionKey) -> Option<Blocker> {
        self.live
            .owners
            .get(key)
            .map(|o| o.blocker(key.harness))
            .or_else(|| self.blockers.get(key).copied().flatten())
    }

    pub fn toggle_watch(&mut self, key: &SessionKey) {
        self.live.confirming.remove(key);
        if !self.live.watching.remove(key) && self.native_blocker(key).is_some() {
            self.live.watching.insert(key.clone());
            self.toast("Watching for availability",Some(if self.service.alerts {
                "You’ll get an alert here, or a Mac notification while using another app."
            } else {
                "An alert will appear here. Enable Mac notifications in Activity for desktop alerts."
            }.into()),false);
        }
    }

    pub(crate) fn poll_blocker(&mut self, clock: f64) -> Option<Duration> {
        if self.demo.is_some() {
            return None;
        }
        if clock >= self.live.next_check {
            self.live.next_check = clock + 2.;
            self.poll_computers();
            if self.live.begin_sample(None) {
                let mut keys = self.live.watching.clone();
                for open in self.open.iter().chain(self.split.other.iter()) {
                    keys.insert(open.key.clone());
                    if let Some(p) = self.pairs.pair(&open.key) {
                        keys.extend(p.peers().cloned());
                    }
                }
                let viewed: Vec<_> = keys.difference(&self.live.watching).cloned().collect();
                for entry in self.catalog.live().entries() {
                    let key = entry.key();
                    if self.pending_rename(&key).is_some()
                        && !self.is_ssh(&key)
                        && !self.work.local(&key)
                    {
                        keys.insert(key.clone());
                        if let Some(p) = self.pairs.pair(&key) {
                            keys.extend(p.peers().cloned());
                        }
                    }
                }
                let targets: Vec<_> = keys
                    .into_iter()
                    .filter(|key| {
                        !self.is_ssh(key)
                            && !self.work.local(key)
                            && !self.running(self.pairs.root(key))
                    })
                    .filter_map(|key| {
                        Some((key.clone(), self.catalog.live().get(&key)?.meta.clone()))
                    })
                    .collect();
                let history = self.workers.history.clone();
                let out = self.workers.outbox();
                let probe = clock >= self.live.next_server
                    && targets.iter().any(|(key, _)| key.harness == Harness::Codex);
                if probe {
                    self.live.next_server = clock + 12.;
                }
                std::thread::spawn(move || {
                    let owners = history.visible_workers();
                    let checked = targets
                        .into_iter()
                        .map(|(key, meta)| {
                            if viewed.contains(&key) {
                                history.view_worker(&meta);
                            }
                            (key, history.admission_blocker(&meta))
                        })
                        .collect();
                    #[cfg(target_os = "macos")]
                    let loaded = (probe && owners.iter().any(|o| o.harness == Harness::Codex))
                        .then(|| {
                            crate::terminal::loaded_threads(history.codex_reader().home().root())
                                .unwrap_or_default()
                        });
                    #[cfg(not(target_os = "macos"))]
                    let loaded = None;
                    out.send(Message::Presence(Sample {
                        continuations: interlinked_host::jobs::continuations(history.data_dir()),
                        sync: None,
                        source: None,
                        data: Some((owners, checked)),
                        loaded,
                    }));
                });
            }
        }
        if clock >= self.live.next_remote {
            self.live.next_remote = clock + 10.;
            if self.remote.paired && !self.remote.started() {
                self.start_remote();
            }
            if self
                .computers
                .hosts
                .values()
                .any(|c| c.online() && c.host.shared)
            {
                self.remote.notify(true);
            }
            for c in self
                .computers
                .hosts
                .values()
                .filter(|c| c.online() && c.presence && !c.loading)
            {
                if !self.live.begin_sample(Some(c.host.id)) {
                    continue;
                }
                let host = c.host.clone();
                let mut keys = self.live.watching.clone();
                let mut viewed = vec![];
                for open in self.open.iter().chain(self.split.other.iter()) {
                    let key = self.pairs.active_key(&open.key);
                    if let Some(id) = key.id.strip_prefix(&host.scope("")) {
                        viewed.push(SessionKey {
                            harness: key.harness,
                            id: id.into(),
                        });
                        keys.insert(key.clone());
                    }
                }
                let watching = keys
                    .iter()
                    .filter(|k| k.id.starts_with(&host.scope("")))
                    .filter_map(|key| {
                        let route = self.computers.route(self.catalog.get(key)?, false).ok()??;
                        Some((route.native?, route.cwd))
                    })
                    .collect();
                let out = self.workers.outbox();
                let packet = crate::remote::continuity::snapshot(self, Some(&host));
                std::thread::spawn(move || {
                    out.send(Message::Presence(remote_sample(
                        host, viewed, watching, packet,
                    )));
                });
            }
        }
        Some(Duration::from_secs_f64(self.live.next_check - clock))
    }

    pub fn apply_presence(&mut self, sample: Sample) -> bool {
        let finished = self.live.pending.remove(&sample.source).unwrap_or_default();
        let Some((owners, checks)) = sample.data else {
            // A dropped SSH connection never means that a writer has released a Session.
            if let Some(id) = sample.source {
                if let Some(c) = self
                    .computers
                    .hosts
                    .values_mut()
                    .find(|c| c.host.id == id && c.online())
                {
                    c.failures = 1;
                    c.retry_at = Some(std::time::Instant::now());
                    self.hide_offline_sessions();
                    return true;
                }
            }
            return false;
        };
        if let Some(id) = sample.source {
            if !self
                .computers
                .hosts
                .values()
                .any(|c| c.online() && c.host.id == id)
            {
                return false;
            }
        }
        let joined = self.rejoin_native_activity(sample.source, sample.continuations);
        let synced = sample
            .source
            .and_then(|id| {
                self.computers
                    .hosts
                    .values()
                    .find(|c| c.host.id == id)
                    .map(|c| c.host.clone())
            })
            .is_some_and(|host| crate::remote::continuity::receive(self, Some(&host), sample.sync));
        if let Some(loaded) = sample.loaded {
            self.live.loaded = loaded
        }
        let prefix = sample.source.map(|id| format!("ssh-{}-", id.simple()));
        let from_sample = |key: &SessionKey| {
            prefix
                .as_ref()
                .map_or_else(|| !key.id.starts_with("ssh-"), |p| key.id.starts_with(p))
        };
        let mut children = HashMap::<SessionKey, BTreeMap<String, String>>::new();
        let mut next = HashMap::new();
        for owner in owners {
            let key = SessionKey {
                harness: owner.harness,
                id: owner.id,
            };
            if let Some(child) = owner.child.filter(|_| owner.activity == Activity::Working) {
                let parent = SessionKey {
                    harness: key.harness,
                    id: child.root_id,
                };
                let native = key
                    .id
                    .strip_prefix(prefix.as_deref().unwrap_or(""))
                    .unwrap_or(&key.id);
                children
                    .entry(parent)
                    .or_default()
                    .insert(native.into(), child.name);
            }
            let root = self.pairs.root(&key);
            if finished.contains(&key)
                || (self.running(root) && self.pairs.active_key(root) == &key)
            {
                continue;
            }
            let attach = cfg!(target_os = "macos")
                && sample.source.is_none()
                && match key.harness {
                    Harness::Claude => owner.background,
                    Harness::Codex => self.live.loaded.contains(&key.id),
                    _ => false,
                }
                && owner.activity != Activity::Interlinked;
            next.insert(
                key,
                Owner {
                    activity: owner.activity,
                    attach,
                },
            );
        }
        let mut changed = false;
        self.live.children.retain(|key, old| {
            let remove = from_sample(key) && children.get(key) != Some(old);
            changed |= remove;
            !remove
        });
        for (parent, agents) in children {
            changed |= self.live.children.insert(parent, agents).is_none();
        }
        self.live.owners.retain(|key, old| {
            if from_sample(key) && next.get(key) != Some(old) {
                changed = true;
                return false;
            }
            true
        });
        for (key, owner) in next {
            if self.live.owners.get(&key) != Some(&owner)
                && matches!(
                    owner.activity,
                    Activity::Working | Activity::Waiting | Activity::Interlinked
                )
            {
                self.mark_active(&key);
            }
            changed |= self.live.owners.insert(key, owner) != Some(owner);
        }
        if changed {
            self.remote.notify(false);
        }
        for (key, blocker) in checks {
            let root = self.pairs.root(&key).clone();
            if finished.contains(&key) || self.running(&root) {
                self.live.confirming.remove(&key);
                continue;
            }
            let previous = self.blockers.insert(key.clone(), blocker);
            changed |= previous != Some(blocker);
            if self.native_blocker(&key).is_some() {
                self.live.confirming.remove(&key);
                continue;
            }
            if previous.flatten().is_some() {
                self.rename_retry_after.remove(&root);
            }
            if let Some(id) = sample.source.filter(|_| previous.flatten().is_some()) {
                self.reload_released(id, &key);
            }
            if self.live.watching.contains(&key) && !self.live.confirming.insert(key.clone()) {
                self.live.confirming.remove(&key);
                self.live.watching.remove(&key);
                self.notify_session(&root, "Session available");
                self.session_toast(
                    &root,
                    "Session available",
                    self.catalog.get(&root).map(|e| e.title.clone()),
                    false,
                );
                changed = true;
            }
        }
        self.drain_pending_renames();
        changed || synced || joined
    }

    fn reload_released(&mut self, id: Uuid, key: &SessionKey) {
        if let Some(c) = self.computers.hosts.values_mut().find(|c| c.host.id == id) {
            c.invalidate(key);
        }
        for (second, slot) in [(false, &mut self.open), (true, &mut self.split.other)] {
            if let Some(open) = slot.as_mut().filter(|o| &o.key == key) {
                if let Some(route) = self
                    .catalog
                    .get(key)
                    .and_then(|e| self.computers.route(e, false).ok().flatten())
                {
                    open.generation = self.workers.open_ssh(second, route);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo_app, scenes};

    fn sample(source: Source, key: &SessionKey, activity: Option<Activity>) -> Sample {
        let owners = activity
            .into_iter()
            .map(|activity| LiveSession {
                harness: key.harness,
                id: key.id.clone(),
                activity,
                background: false,
                child: None,
            })
            .collect();
        Sample {
            continuations: vec![],
            sync: None,
            source,
            data: Some((
                owners,
                vec![(
                    key.clone(),
                    activity.map(|_| Blocker::OpenIn(key.harness.label())),
                )],
            )),
            loaded: Some(HashSet::from([key.id.clone()])),
        }
    }

    #[test]
    fn live_children_merge_with_worker_updates_and_outlast_the_parent_reply() {
        use crate::runner::{AgentActivity, BackgroundAgent};
        let mut s = demo_app(false);
        scenes::open(&mut s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        let child = SessionKey {
            harness: Harness::Codex,
            id: "child".into(),
        };
        let mut snapshot = sample(None, &child, Some(Activity::Working));
        snapshot.data.as_mut().unwrap().0[0].child = Some(agent_history_lib::LiveChild {
            root_id: key.id.clone(),
            name: "test_runner".into(),
        });
        let c = s.composers.get_mut(&key).unwrap();
        c.cancel = Some(tokio::sync::watch::channel(false).0);
        c.agents = Some(AgentActivity {
            waiting: false,
            running: vec![
                BackgroundAgent {
                    id: "child".into(),
                    detail: "Read".into(),
                    ..Default::default()
                },
                BackgroundAgent {
                    id: "command".into(),
                    is_task: true,
                    ..Default::default()
                },
            ],
        });
        assert_eq!(s.subagents(&key).len(), 1);
        s.apply_presence(snapshot);
        let agents = s.subagents(&key);
        assert_eq!(agents.len(), 1);
        assert_eq!((agents[0].name, agents[0].detail), ("test_runner", "Read"));
        s.composers.get_mut(&key).unwrap().cancel = None;
        assert_eq!(s.subagents(&key).len(), 1);
        s.apply_presence(sample(None, &child, Some(Activity::Idle)));
        assert!(s.subagents(&key).is_empty());
    }

    #[test]
    fn a_late_sample_of_our_own_turn_cannot_pause_the_queue() {
        let mut s = demo_app(false);
        scenes::open(&mut s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        let (stop, _) = tokio::sync::watch::channel(false);
        let composer = s.composers.get_mut(&key).unwrap();
        composer.cancel = Some(stop);
        let generation = composer.generation;
        s.apply_presence(sample(None, &key, Some(Activity::Interlinked)));
        assert!(!s.live.owners.contains_key(&key));
        assert!(s.live.begin_sample(None));
        s.turn_update(
            key.clone(),
            generation,
            crate::runner::Update::Finished(Ok(())),
        );
        s.apply_presence(sample(None, &key, Some(Activity::Interlinked)));
        assert_eq!(s.resume_blocker(&key, key.harness), None);
        s.apply_presence(sample(None, &key, Some(Activity::Interlinked)));
        assert_eq!(
            s.resume_blocker(&key, key.harness),
            Some(Blocker::RunningIn("Interlinked"))
        );
    }

    #[test]
    fn idle_ownership_survives_navigation_and_only_release_notifies_once() {
        let mut s = demo_app(false);
        scenes::open(&mut s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        s.apply_presence(sample(None, &key, Some(Activity::Working)));
        assert_eq!(
            s.resume_blocker(&key, key.harness),
            Some(Blocker::RunningIn("Codex"))
        );
        assert_eq!(s.live.owners[&key].attach, cfg!(target_os = "macos"));
        s.toggle_watch(&key);
        let before = s.toasts.len();
        scenes::open(&mut s, "Retry billing client");
        s.apply_presence(sample(None, &key, Some(Activity::Idle)));
        assert_eq!(s.native_blocker(&key), Some(Blocker::OpenIn("Codex")));
        s.apply_presence(sample(None, &key, None));
        s.apply_presence(sample(None, &key, Some(Activity::Idle)));
        s.apply_presence(sample(None, &key, None));
        assert_eq!(s.toasts.len(), before);
        s.apply_presence(sample(None, &key, None));
        assert_eq!(s.native_blocker(&key), None);
        assert!(!s.live.watching.contains(&key));
        assert_eq!(s.toasts.len(), before + 1);
        s.apply_presence(sample(None, &key, None));
        assert_eq!(s.toasts.len(), before + 1);
    }

    #[test]
    fn a_failed_or_forgotten_host_cannot_clear_a_watch_or_offer_attachment() {
        let mut s = demo_app(false);
        crate::computers::demo(&mut s);
        let entry = s.catalog.entries().find(|e| s.is_ssh(&e.key())).unwrap();
        let key = entry.key();
        let host = s
            .computers
            .hosts
            .values()
            .find(|c| key.id.starts_with(&c.host.scope("")))
            .unwrap()
            .host
            .clone();
        let source = Some(host.id);
        s.apply_presence(sample(source, &key, Some(Activity::Idle)));
        assert!(!s.live.owners[&key].attach);
        s.toggle_watch(&key);
        let before = s.toasts.len();
        assert!(s.apply_presence(Sample {
            continuations: vec![],
            sync: None,
            source,
            data: None,
            loaded: None,
        }));
        assert!(s.catalog.get(&key).is_none());
        assert!(!s.computers.reachable(&key));
        assert!(!s.apply_presence(sample(source, &key, None)));
        assert!(s.live.owners.contains_key(&key));
        s.apply_presence(sample(None, &key, None));
        assert!(s.live.watching.contains(&key));
        assert_eq!(s.toasts.len(), before);
        s.disconnect_computer(&host.destination, true);
        assert!(!s.live.watching.contains(&key));
        assert!(!s.apply_presence(sample(source, &key, Some(Activity::Working))));
        assert!(!s.live.owners.contains_key(&key));
    }
}
