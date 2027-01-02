use std::collections::{HashMap, VecDeque};
use std::thread;

use agent_history_lib::{
    is_codex_browser_completion, Harness, Part, Role, SessionOperation, Transcript,
};
use rune::TextEdit;
use tokio::sync::watch;

use crate::catalog::SessionKey;
use crate::runner::{self, Approval, Channel, Reply, Update};
use crate::state::App;
use crate::workers::Message;
use crate::workspace::Mode;
use interlinked_host::jobs::worker_lost;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct WorkTime {
    pub started_ms: i64,
    pub finish: Option<(i64, Outcome)>,
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    Stopped,
    Failed,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum PermissionControl {
    #[default]
    NextTurn,
    OnConnect,
    Live,
    Pending(uuid::Uuid),
}

#[derive(Default)]
pub struct Composer {
    pub restoring: bool,
    pub rejoining: bool,
    pub disconnected: bool,

    pub choice: Option<crate::models::Choice>,
    pub draft: TextEdit,
    pub(crate) prompt_history: Option<Box<crate::compose::PromptHistory>>,
    pub status: String,
    pub steps: VecDeque<(i64, String)>,
    pub agents: Option<runner::AgentActivity>,
    pub show_steps: bool,
    pub resume_focus: bool,
    pub folded_approval: bool,
    pub visible_diff: Option<u64>,
    pub approvals: VecDeque<Approval>,
    pub(crate) changes: HashMap<String, String>,
    pub answer_input: TextEdit,
    pub answer_picks: Vec<String>,
    pub error: Option<String>,
    pub preview: Option<Preview>,
    pub follow_up: crate::followup::FollowUp,
    pub cancel: Option<watch::Sender<bool>>,
    pub record: crate::workspace::Record,
    pub paused: bool,
    pub goal_turn: bool,
    pub suggestions: Vec<crate::compose::Suggestion>,
    pub request: u64,
    pub highlight: usize,
    pub permissions: PermissionControl,
    pub turn_commands: Option<tokio::sync::mpsc::UnboundedSender<runner::TurnCommand>>,
    pub(crate) generation: u64,
    pub(crate) pending: Option<(SessionKey, crate::models::Choice)>,
}

#[derive(Clone)]
pub struct Preview {
    pub started_ms: i64,
    pub message_id: String,
    baseline: usize,
    pub prompt: String,
    pub reply: String,
    possible_marker: String,
    final_text: bool,
}

impl Preview {
    pub fn new(transcript: &Transcript, prompt: String) -> Self {
        Self {
            started_ms: chrono::Utc::now().timestamp_millis(),
            message_id: uuid::Uuid::new_v4().to_string(),
            baseline: transcript.turns.len(),
            prompt,
            reply: String::new(),
            possible_marker: String::new(),
            final_text: false,
        }
    }

    fn append_delta(&mut self, harness: Harness, delta: &str) {
        if self.final_text {
            self.reply.clear();
            self.final_text = false;
        }
        if harness == Harness::Codex && self.reply.is_empty() {
            self.possible_marker.push_str(delta);
            if !is_codex_browser_completion(&self.possible_marker, true) {
                self.reply = std::mem::take(&mut self.possible_marker);
            }
        } else {
            self.reply.push_str(delta);
        }
    }

    fn finish_message(&mut self, harness: Harness, text: String) {
        self.possible_marker.clear();
        self.final_text = true;
        if harness == Harness::Codex && is_codex_browser_completion(&text, false) {
            self.reply.clear();
        } else {
            self.reply = text;
        }
    }

    pub fn pending<'a>(&'a self, transcript: &Transcript) -> (&'a str, &'a str) {
        let mut prompt = self.prompt.as_str();
        let mut reply = self.reply.as_str();
        for turn in transcript.turns.iter().skip(self.baseline) {
            for part in &turn.parts {
                if let Part::Text { text, .. } = part {
                    match turn.role {
                        Role::User if text.trim() == self.prompt.trim() => prompt = "",
                        Role::Assistant if text.trim() == self.reply.trim() => reply = "",
                        _ => {}
                    }
                }
            }
        }
        (prompt, reply)
    }
}

impl Composer {
    pub fn detail(&self, approval: &Approval) -> String {
        let runner::Prompt::FileChange(id) = &approval.prompt else {
            return approval.detail.clone();
        };
        if self.visible_diff != Some(approval.id) {
            return approval.detail.clone();
        }
        let changes = self
            .changes
            .get(id)
            .map(String::as_str)
            .unwrap_or("No diff provided by Codex yet.");
        if approval.detail.is_empty() {
            changes.into()
        } else {
            format!("{}\n\n{changes}", approval.detail)
        }
    }

    pub fn current_mode(&self) -> Mode {
        self.record.turn_mode.unwrap_or(self.record.mode)
    }

    pub fn changing_permissions(&self) -> bool {
        matches!(self.permissions, PermissionControl::Pending(_))
    }

    pub fn live_permissions(&self) -> bool {
        self.permissions == PermissionControl::Live || self.changing_permissions()
    }

    fn send_permissions(&mut self) {
        let Some(commands) = &self.turn_commands else {
            return;
        };
        let mode = self.record.mode;
        let id = uuid::Uuid::new_v4();
        if commands
            .send(runner::TurnCommand::SetPermissions { id, mode })
            .is_ok()
        {
            self.permissions = PermissionControl::Pending(id);
        }
    }

    pub fn running(&self) -> bool {
        self.cancel.is_some()
    }

    pub fn stopping(&self) -> bool {
        self.cancel.as_ref().is_some_and(|stop| *stop.borrow())
    }

    pub fn waiting_for_agents(&self) -> bool {
        !self.stopping()
            && self
                .agents
                .as_ref()
                .is_some_and(|a| a.waiting && !a.running.is_empty())
    }

    pub fn can_follow_up(&self, draft: &crate::workspace::Draft) -> bool {
        self.waiting_for_agents()
            && !self.disconnected
            && !self.restoring
            && !self.changing_permissions()
            && self.current_mode() == self.record.mode
            && self
                .record
                .running_choice
                .as_ref()
                .is_none_or(|choice| Some(choice) == self.choice.as_ref())
            && self.record.queue.is_empty()
            && self.steering_issue(draft).is_none()
    }

    pub fn restore_buffer(&mut self, manual: bool) -> bool {
        if self.record.buffers.is_empty()
            || (!manual
                && (!self.record.draft.empty()
                    || !self.draft.text.is_empty()
                    || !self.record.buffers.last().unwrap().waiting))
        {
            return false;
        }
        let buffer = self.record.buffers.pop().unwrap();
        if !self.record.draft.empty() {
            self.record
                .stashes
                .push(std::mem::take(&mut self.record.draft));
        }
        self.record.draft = buffer.draft;
        let focus = manual || self.draft.focused;
        self.reset_edit();
        self.draft.set_selection(buffer.anchor, buffer.focus);
        self.draft.focused = focus;
        self.resume_focus = !focus;
        true
    }

    pub fn reset_edit(&mut self) {
        self.prompt_history = None;
        self.follow_up.edited();
        self.draft = TextEdit::new(&self.record.draft.text);
        self.draft.focused = true;
        self.request += 1;
        self.suggestions.clear();
    }

    pub fn stop(&mut self) {
        if let Some(cancel) = &self.cancel {
            self.follow_up = Default::default();
            cancel.send_replace(true);
            self.approvals.clear();
            self.answer_input = TextEdit::default();
            self.answer_picks.clear();
            self.status = "Stopping…".into();
        }
    }

    pub fn pick(&mut self, id: u64, label: &str) {
        if let Some(a) = self.approvals.front().filter(|a| a.id == id) {
            if !a.prompt.multi() {
                self.answer(id, Reply::Answer(label.into()));
            } else if let Some(i) = self.answer_picks.iter().position(|p| p == label) {
                self.answer_picks.remove(i);
            } else {
                self.answer_picks.push(label.into());
            }
        }
    }

    pub fn answer_text(&self) -> String {
        if self.answer_picks.is_empty() {
            self.answer_input.text.clone()
        } else {
            self.answer_picks
                .iter()
                .map(String::as_str)
                .chain(Some(self.answer_input.text.trim()).filter(|s| !s.is_empty()))
                .collect::<Vec<_>>()
                .join(", ")
        }
    }

    pub fn form_answer_invalid(&self, prompt: &runner::Prompt) -> bool {
        *prompt == runner::Prompt::Form
            && !self.answer_input.text.is_empty()
            && !matches!(
                serde_json::from_str::<serde_json::Value>(&self.answer_input.text),
                Ok(serde_json::Value::Object(_))
            )
    }

    pub fn can_submit_answer(&self, prompt: &runner::Prompt) -> bool {
        !self.form_answer_invalid(prompt)
            && (!self.answer_input.text.trim().is_empty() || !self.answer_picks.is_empty())
    }

    pub fn supports_session_approval(prompt: &runner::Prompt) -> bool {
        matches!(
            prompt,
            runner::Prompt::Command | runner::Prompt::FileChange(_) | runner::Prompt::Permissions
        )
    }

    pub fn submit_answer(&mut self, id: u64) -> bool {
        let Some(request) = self.approvals.front().filter(|a| a.id == id) else {
            return false;
        };
        if !request.prompt.needs_answer() || !self.can_submit_answer(&request.prompt) {
            return false;
        }
        let text = self.answer_text();
        self.answer(id, Reply::Answer(text));
        true
    }

    pub fn approve_front(&mut self, session: bool) -> bool {
        if self.folded_approval {
            return false;
        }
        let Some(request) = self.approvals.front() else {
            return false;
        };
        let id = request.id;
        if session {
            if !Self::supports_session_approval(&request.prompt) {
                return false;
            }
            self.answer(id, Reply::Session);
            return true;
        }
        if request.prompt.needs_answer() {
            return self.submit_answer(id);
        }
        self.answer(id, Reply::Allow);
        true
    }

    pub fn decline_front(&mut self) -> bool {
        if self.folded_approval {
            return false;
        }
        let Some(id) = self.approvals.front().map(|a| a.id) else {
            return false;
        };
        self.answer(id, Reply::Decline);
        true
    }

    pub fn answer(&mut self, id: u64, reply: Reply) {
        if self
            .approvals
            .front()
            .is_none_or(|current| current.id != id)
        {
            return;
        }
        self.answer_input = TextEdit::default();
        self.answer_picks.clear();
        if let Some(approval) = self.approvals.pop_front() {
            let _ = approval.answer.send(reply);
        }
    }
}

impl App {
    pub fn set_session_permissions(&mut self, key: &SessionKey, mode: Mode) {
        let Some(c) = self.composers.get_mut(key) else {
            return;
        };
        if !c.record.allows(mode) || c.changing_permissions() {
            return;
        }
        c.record.mode = mode;
        if c.running()
            && !c.record.scoped_read_only()
            && c.current_mode() != mode
            && c.turn_commands.is_some()
        {
            if c.live_permissions() {
                c.send_permissions();
            } else if c
                .choice
                .as_ref()
                .is_some_and(|choice| choice.id.harness == Harness::Claude)
            {
                c.permissions = PermissionControl::OnConnect;
            }
        } else if c.permissions == PermissionControl::OnConnect {
            c.permissions = PermissionControl::NextTurn;
        }
        self.save_draft(key);
        self.panel = None;
    }

    pub fn can_link(&self, key: &SessionKey, h: Harness) -> bool {
        if self.is_ssh(key) {
            let Some(name) = self
                .catalog
                .live()
                .get(key)
                .and_then(|e| e.meta.path.as_deref())
                .and_then(crate::computers::split)
                .map(|p| p.0)
            else {
                return false;
            };
            if !self.computers.hosts.get(name).is_some_and(|c| {
                c.online()
                    && c.host.enabled
                    && c.providers.contains(&h)
                    && (c.jobs || key.harness == h)
            }) {
                return false;
            }
        }
        crate::models::PROVIDERS.contains(&h)
    }
    pub fn running(&self, key: &SessionKey) -> bool {
        self.composers.get(key).is_some_and(Composer::running)
    }

    pub fn select_and_reveal_request(&mut self, key: &SessionKey) {
        self.select(key.clone());
        if let Some(c) = self.composers.get_mut(key) {
            c.folded_approval = false;
        }
    }

    pub fn pending_input(&self, key: &SessionKey) -> Option<&runner::Prompt> {
        let c = self.composers.get(key)?;
        let request = c.approvals.front()?;
        (c.running() && self.computers.reachable(key) && self.catalog.live().get(key).is_some())
            .then_some(&request.prompt)
    }

    pub fn visible_approval(&self) -> Option<(&SessionKey, &Composer, &Approval)> {
        if self.scope != agent_history_lib::SessionScope::Live || self.boards.active_board.is_some()
        {
            return None;
        }
        let key = &self.open.as_ref()?.key;
        if self.snoozes.until(key).is_some() {
            return None;
        }
        let c = self.composers.get(key)?;
        if c.folded_approval {
            return None;
        }
        let request = c.approvals.front()?;
        Some((key, c, request))
    }

    pub fn send_prompt(&mut self, key: &SessionKey) {
        if self
            .open
            .as_ref()
            .is_none_or(|o| o.key != *key || o.transcript.is_none())
            || !self.can_send(key)
        {
            return;
        }
        self.save_draft(key);
        if self.command(key)
            || self
                .resume_blocker(key, self.choice(key).id.harness)
                .is_some()
        {
            return;
        }
        let Some(c) = self.composers.get_mut(key) else {
            return;
        };
        if c.record.draft.empty() {
            return;
        }
        if c.can_follow_up(&c.record.draft) {
            self.steer(key);
            return;
        }
        if c.running() || !c.record.queue.is_empty() {
            c.record
                .queue
                .push_back(std::mem::take(&mut c.record.draft));
            c.reset_edit();
            self.save_draft(key);
            self.drain_queues();
        } else {
            self.dispatch(key, false, false);
        }
    }

    pub(crate) fn can_send(&self, key: &SessionKey) -> bool {
        !self.scratch_session(key).is_some_and(|x| x.cleaned)
            && self.computers.transferring.as_ref() != Some(key)
            && self.catalog.live().get(key).is_some()
            && self.supports(key, SessionOperation::Continue)
            && self.snoozes.until(key).is_none()
    }

    pub fn drain_queues(&mut self) {
        let ready: Vec<_> = self
            .composers
            .iter()
            .filter(|(_, c)| {
                !c.paused
                    && !c.running()
                    && (!c.record.queue.is_empty()
                        || c.record
                            .goal
                            .as_ref()
                            .is_some_and(crate::goal::Goal::active))
                    && c.record.start.as_ref().is_none_or(|s| s.bound.is_none())
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in ready {
            self.dispatch(&key, true, false);
        }
    }

    pub(crate) fn dispatch(&mut self, key: &SessionKey, queued: bool, compact: bool) {
        self.dispatch_turn(key, queued, compact.then_some(""));
    }

    pub(crate) fn dispatch_turn(&mut self, key: &SessionKey, queued: bool, focus: Option<&str>) {
        let compact = focus.is_some();
        let Some(team) = self.team_context(key) else {
            if let Some(c) = self.composers.get_mut(key).filter(|_| queued) {
                c.paused = true;
            }
            self.toast("Waiting for prerequisite tasks", None, true);
            return;
        };
        let started_ms = self.now_ms();
        if !self.can_send(key) || self.running(key) {
            return;
        }
        let Some(entry) = self.catalog.live().get(key) else {
            return;
        };
        let choice = self
            .composers
            .get(key)
            .filter(|_| queued)
            .and_then(|c| c.record.queue.front())
            .and_then(|d| d.phone.as_ref())
            .map(|p| p.choice.clone())
            .unwrap_or_else(|| self.choice(key));
        if let Some(blocker) = self.resume_blocker(key, choice.id.harness) {
            if queued {
                if let Some(c) = self.composers.get_mut(key) {
                    c.paused = true;
                }
                self.pause_goal(key);
            }
            self.toast(
                "Session in use",
                Some(blocker.reason("continue here")),
                false,
            );
            return;
        }
        if !self.can_link(key, choice.id.harness) {
            self.toast("Harness unavailable on this computer", None, true);
            return;
        }
        if entry
            .meta
            .path
            .as_deref()
            .and_then(crate::computers::split)
            .is_some_and(|(name, _)| !self.computers.hosts.get(name).is_some_and(|c| c.online()))
        {
            self.toast(
                "Computer offline",
                Some("Your draft is saved. Try again when the computer reconnects.".into()),
                true,
            );
            return;
        }
        let local = self.work.local(key);
        let mut route = match self.computers.route(entry, local) {
            Ok(route) => route,
            Err(e) => {
                self.toast(
                    "Cannot connect to remote session",
                    Some(e.to_string()),
                    true,
                );
                return;
            }
        };
        if self.composers.get(key).is_some_and(|c| {
            c.record
                .linking
                .as_ref()
                .is_some_and(|target| target.harness == choice.id.harness)
        }) {
            self.workers.refresh_catalog(self.scope);
            self.toast(
                "Check the previous handoff",
                Some("Waiting for the Codex session. Use /recover if it never appeared.".into()),
                true,
            );
            return;
        }
        let mut source = entry.meta.clone();
        let mut target = (!local && choice.id.harness == key.harness).then(|| source.clone());
        if self.pairs.is_peer(key) && choice.id.harness != key.harness {
            self.toast(
                "Linked session unavailable",
                Some("Restore the original session before switching agents.".into()),
                true,
            );
            return;
        }
        if let Some(pair) = self.pairs.pair(key).cloned() {
            for native in pair.peers() {
                let Some(peer) = self.catalog.live().get(native) else {
                    if !queued {
                        self.toast("Linked session unavailable",Some("Refresh the session list or restore the missing session before sending.".into()),true);
                        self.workers.refresh_catalog(self.scope);
                    }
                    return;
                };
                if pair.active == native.harness {
                    source = peer.meta.clone();
                }
                if choice.id.harness == native.harness {
                    target = Some(peer.meta.clone());
                }
            }
        }
        if compact && target.is_none() {
            self.toast("This provider has no context yet", None, true);
            return;
        }
        let Some(c) = self.composers.get_mut(key) else {
            return;
        };
        let mut start = c.record.start.clone();
        let fresh = !local
            && !compact
            && (if queued {
                c.record.queue.front()
            } else {
                Some(&c.record.draft)
            })
            .and_then(|d| d.phone.as_ref())
            .is_some_and(|p| p.fresh_context);
        if fresh {
            if source.harness != choice.id.harness {
                c.paused = true;
                c.error = Some("Start a fresh context with the current provider.".into());
                return;
            }
            let Some(cwd) = source.path.clone() else {
                return;
            };
            source.file.clear();
            source.id = self.computers.draft_id(&cwd);
            target = None;
            if let Some(r) = &mut route {
                r.native = None;
            }
            start = Some(crate::workspace::Start {
                key: SessionKey::of(&source),
                cwd,
                created: chrono::Utc::now().timestamp_millis(),
                seed: None,
                fork: None,
                bound: None,
            });
        }
        if let Some(parent) = start
            .as_ref()
            .and_then(|s| s.fork.as_ref())
            .filter(|p| p.harness == choice.id.harness)
        {
            if self
                .catalog
                .live()
                .get(parent)
                .is_none_or(|e| e.meta.path != source.path)
            {
                self.toast(
                    "Cannot fork this session",
                    Some("Its parent is unavailable or has moved.".into()),
                    true,
                );
                return;
            }
        }
        if start.as_ref().is_some_and(|s| s.bound.is_some()) {
            self.workers.refresh_catalog(self.scope);
            self.toast(
                "Waiting for the new native session",
                Some("Refresh the session list before sending again.".into()),
                true,
            );
            return;
        }
        if !c.record.allows(c.record.mode) {
            c.record.mode = crate::workspace::Mode::ReadOnly;
        }
        c.goal_turn = queued && c.record.queue.is_empty() && !compact;
        let draft = if c.goal_turn {
            let Some(prompt) = c
                .record
                .goal
                .as_mut()
                .and_then(crate::goal::Goal::next_turn)
            else {
                c.goal_turn = false;
                return;
            };
            prompt
        } else if let Some(focus) = focus {
            crate::workspace::Draft {
                text: focus.into(),
                ..Default::default()
            }
        } else if queued {
            let Some(next) = c.record.queue.pop_front() else {
                return;
            };
            next
        } else {
            c.paused = false;
            let draft = std::mem::take(&mut c.record.draft);
            c.reset_edit();
            draft
        };
        let ticket = (self.demo.is_none()
            && route.as_ref().map_or(self.service.background, |r| r.jobs))
        .then(uuid::Uuid::new_v4);
        c.record.running_choice = Some(choice.clone());
        c.record.job = ticket;
        c.record.last_worker_job = ticket;
        c.record.activity = None;
        c.record.parent_replied = false;
        c.record.accepted = None;
        c.record.interrupted = None;
        let is_review = c.record.is_review(&draft);
        let turn_mode = if draft.plan || is_review || crate::questions::requested(&draft) {
            Mode::ReadOnly
        } else {
            c.record.mode
        };
        c.record.turn_mode = Some(turn_mode);
        let (sender, commands) = tokio::sync::mpsc::unbounded_channel();
        c.turn_commands = ((route.is_none() || ticket.is_some()) && !compact).then_some(sender);
        if !c.goal_turn {
            if let Some(goal) = &mut c.record.goal {
                goal.finish("", true);
            }
        }
        if !compact && !c.goal_turn && draft.phone.is_none() {
            if let Some(buffer) = c.record.buffers.last_mut() {
                buffer.waiting = true;
            }
        }
        c.record.job_goal = c.goal_turn;
        c.record.work_time = Some(WorkTime {
            started_ms,
            finish: None,
        });
        c.steps.clear();
        c.agents = None;
        c.show_steps = false;
        c.record.active = (!compact && !c.goal_turn).then(|| draft.clone());
        c.record.plan.awaiting_answer = draft.plan;
        c.error = None;
        c.pending = None;
        c.choice = Some(choice.clone());
        c.generation += 1;
        c.follow_up = Default::default();
        if !compact {
            let transcript = self
                .open
                .as_ref()
                .filter(|o| o.key == *key)
                .and_then(|o| o.transcript.as_deref());
            if let Some(t) = transcript.filter(|_| {
                !is_review && !c.goal_turn && self.followups.model != crate::followup::Model::Off
            }) {
                c.follow_up = crate::followup::FollowUp::begin(t, &draft);
            }
            c.preview = Some(Preview::new(
                transcript.unwrap_or(&Transcript::default()),
                draft.display(),
            ));
            if let Some(p) = &mut c.preview {
                p.started_ms = started_ms;
            }
            if let (Some(p), Some(phone)) = (&mut c.preview, &draft.phone) {
                p.message_id.clone_from(&phone.id);
                if !phone.attachments.is_empty() {
                    c.record
                        .uploads
                        .push(crate::remote::Upload::sent(phone, ticket));
                }
            }
        }
        let generation = c.generation;
        let id = key.clone();
        let outbox = self.workers.outbox();
        let emit = move |update| {
            outbox.send(Message::Turn {
                key: id.clone(),
                generation,
                update,
            });
        };
        let (channel, stop) = Channel::new(emit.clone());
        c.cancel = Some(stop);
        c.status = if compact {
            "Compacting…"
        } else if local || fresh {
            "Starting…"
        } else if source.harness != choice.id.harness {
            "Preparing handoff…"
        } else {
            "Resuming…"
        }
        .into();
        let usage = if fresh {
            None
        } else {
            c.record.usage.get(&choice.id.harness).cloned()
        };
        let linked = self
            .pairs
            .pair(key)
            .into_iter()
            .flat_map(|p| p.keys())
            .filter(|k| k.harness != source.harness && k.harness != choice.id.harness)
            .filter(|k| self.pairs.pair(key).and_then(|p| p.member(k.harness)) == Some(*k))
            .cloned()
            .collect();
        let mut draft = draft;
        if !compact {
            if let Some(task) = c.record.task.as_mut() {
                task.progress = crate::team::Progress::Running;
                task.reply.clear();
                draft.guidance.without_managed_tools = !task.role.managed_tools;
            }
            let notes = self
                .memory
                .instructions(source.path.as_deref().unwrap_or_default());
            draft.guidance.instructions = format!("{notes}{team}");
            if c.record.summary.is_some() {
                draft.guidance.without_managed_tools = true;
            }
        }
        crate::questions::prepare(&mut draft);
        let spec = runner::RunSpec {
            browser: self.browser.access(key),
            linked,
            settings: self.settings.clone(),
            source,
            target,
            choice,
            draft,
            mode: turn_mode,
            start,
            usage,
            commands,
            compact,
        };
        self.save_draft(key);
        let history = self.workers.history.clone();
        let demo = self.demo.is_some();
        let checkpoint = ticket.map(|_| self.work.checkpoint());
        thread::spawn(move || {
            if let Some(checkpoint) = checkpoint {
                if !matches!(checkpoint.recv(), Ok(Ok(()))) {
                    emit(Update::Finished(Err(
                        "Couldn't save turn. Nothing was sent.".into(),
                    )));
                    return;
                }
            }
            let result = if demo {
                if compact {
                    emit(Update::Compacted);
                } else {
                    emit(Update::Text(
                        "Demo only. No agent was contacted and no project files were changed."
                            .into(),
                    ));
                }
                Ok(())
            } else {
                if let Some(route) = route {
                    route.run(spec, channel, ticket)
                } else if let Some(id) = ticket {
                    crate::background::launch(&history, id, spec, channel)
                } else {
                    runner::run_job(&history, spec, channel, Some(uuid::Uuid::new_v4()))
                }
                .map_err(|error| format!("{error:#}"))
            };
            emit(Update::Finished(result));
        });
        self.mark_active(key);
    }

    pub fn rejoin_native_activity(
        &mut self,
        source: Option<uuid::Uuid>,
        links: Vec<(uuid::Uuid, uuid::Uuid)>,
    ) -> bool {
        if links.is_empty() || self.demo.is_some() {
            return false;
        }
        let links: HashMap<_, _> = links.into_iter().collect();
        let pending: Vec<_> = self
            .catalog
            .live()
            .entries()
            .filter_map(|entry| {
                let key = entry.key();
                let record = self.work.records.get(&key.row_key())?;
                if self.running(&key) || record.job.is_some() {
                    return None;
                }
                let job = *links.get(&record.last_worker_job?)?;
                let route = self.session_route(&key).ok()?;
                (route.map(|r| r.host.id) == source).then_some((key, job))
            })
            .collect();
        if pending.is_empty() {
            return false;
        }
        for (key, job) in pending {
            self.ensure_composer(&key);
            if let Some(c) = self.composers.get_mut(&key) {
                c.record.job = Some(job);
                c.record.last_worker_job = Some(job);
                c.record.activity = None;
                c.record.parent_replied = true;
                c.record.job_goal = false;
                c.record.work_time = None;
                c.paused = true;
                self.save_draft(&key);
            }
        }
        self.rejoin_turns();
        true
    }

    pub fn rejoin_turns(&mut self) {
        if self.demo.is_some() {
            return;
        }
        let pending: Vec<_> = self
            .catalog
            .live()
            .entries()
            .filter_map(|entry| {
                let key = entry.key();
                let id = self.work.records.get(&key.row_key())?.job?;
                (!self.running(&key)).then_some((key, id))
            })
            .collect();
        for (key, id) in pending {
            let Ok(mut route) = self.session_route(&key) else {
                continue;
            };
            if let Some(r) = &mut route {
                r.native = None;
            }
            self.ensure_composer(&key);
            let Some(c) = self.composers.get_mut(&key) else {
                continue;
            };
            if c.choice.is_none() {
                continue;
            }
            let (sender, commands) = tokio::sync::mpsc::unbounded_channel();
            c.turn_commands = Some(sender);
            c.generation += 1;
            c.follow_up = Default::default();
            c.record.turn_mode.get_or_insert(c.record.mode);
            c.disconnected = true;
            c.rejoining = true;
            c.status = "Reconnecting…".into();
            c.preview = Some(Preview::new(
                &Transcript::default(),
                c.record
                    .active
                    .as_ref()
                    .map_or_else(String::new, |d| d.display()),
            ));
            if let (Some(clock), Some(p)) = (&c.record.work_time, &mut c.preview) {
                p.started_ms = clock.started_ms;
            }
            let generation = c.generation;
            let out = self.workers.outbox();
            let emit = move |update| {
                out.send(Message::Turn {
                    key: key.clone(),
                    generation,
                    update,
                })
            };
            let (channel, cancel) = Channel::new({
                let emit = emit.clone();
                move |e| {
                    emit(e);
                }
            });
            c.cancel = Some(cancel);
            thread::spawn(move || {
                let result =
                    crate::computers::ssh::monitor(route.as_ref(), id, None, &channel, commands);
                emit(Update::Finished(result.map_err(|e| format!("{e:#}"))));
            });
        }
    }

    pub fn link_recorded_sessions(&mut self) {
        if !self.work.records.values().any(|r| r.linking.is_some()) {
            return;
        }
        let ready: Vec<_> = self
            .catalog
            .live()
            .entries()
            .filter_map(|entry| {
                let key = entry.key();
                let target = self.work.records.get(&key.row_key())?.linking.as_ref()?;
                (self
                    .pairs
                    .pair(&key)
                    .is_none_or(|p| p.member(target.harness).is_none())
                    && target.harness != key.harness
                    && self.catalog.live().get(target).is_some())
                .then(|| (key, target.clone()))
            })
            .collect();
        if ready.is_empty() {
            return;
        }
        for (root, target) in ready {
            if let Err(error) =
                self.pairs
                    .link(&self.settings, &root, target, self.pairs.active(&root))
            {
                self.toast("Couldn't save handoff", Some(error.to_string()), true);
                continue;
            }
            if let Some(c) = self.composers.get_mut(&root) {
                c.record.linking = None;
                self.save_draft(&root);
            } else if let Some(mut record) = self.work.records.get(&root.row_key()).cloned() {
                record.linking = None;
                self.work.set(&root, Some(record));
            }
        }
        self.rebuild_items();
        self.follow_pair();
    }

    fn accept_session(&mut self, key: &SessionKey) {
        let Some((native, choice)) = self.composers.get_mut(key).and_then(|c| c.pending.take())
        else {
            return;
        };
        if let Some(c) = self.composers.get_mut(key) {
            c.record.linking = None;
        }
        if self.pairs.active(key) != native.harness {
            if let Err(error) = self.pairs.activate(&self.settings, key, native) {
                self.toast("Couldn't save handoff", Some(error.to_string()), true);
            }
            if self.selected.as_ref() == Some(key)
                && self.filter.is_some_and(|h| h != self.pairs.active(key))
            {
                self.filter = None;
                self.save_view_settings();
            }
            self.rebuild_items();
            self.follow_pair();
        }
        if let Err(error) = self.models.remember(&self.settings, key, choice) {
            self.toast(
                "Couldn't save model selection",
                Some(error.to_string()),
                true,
            );
        }
    }

    pub fn turn_update(&mut self, key: SessionKey, generation: u64, update: Update) -> bool {
        let now = self.now_ms();
        let Some(composer) = self
            .composers
            .get_mut(&key)
            .filter(|c| c.generation == generation && c.running())
        else {
            return false;
        };
        let stopped = composer.stopping();
        if stopped && !matches!(update, Update::Finished(_) | Update::Bound(_)) {
            return false;
        }
        let current_choice = composer
            .record
            .running_choice
            .as_ref()
            .or(composer.choice.as_ref());
        let harness = current_choice.map_or(key.harness, |choice| choice.id.harness);
        match update {
            Update::Foreground(_) | Update::Awaiting(_) => return false,
            Update::Settled => {
                composer.finish_plan(true);
                composer.finish_question();
                composer.finish_review(true);
                composer.record.parent_replied = true;
                composer.record.accepted = None;
                self.request_suggestion(&key, harness);
                self.save_draft(&key);
            }
            Update::Plan(plan) => {
                composer.record.plan.update(plan);
                self.save_draft(&key);
            }
            Update::Review(review) => {
                if composer
                    .record
                    .reviews
                    .iter()
                    .any(|r| r.thread == review.thread && r.turn == review.turn)
                {
                    return false;
                }
                composer.record.reviews.push(review);
                self.save_draft(&key);
            }
            Update::Activity(a) => {
                if composer.record.job.is_some_and(|id| a.job != id)
                    || composer
                        .record
                        .activity
                        .as_ref()
                        .is_some_and(|last| last.job == a.job && last.sequence >= a.sequence)
                {
                    return false;
                }
                if a.accepted > composer.record.activity.as_ref().map_or(0, |p| p.accepted)
                    && composer.record.steering.is_some()
                {
                    composer.record.accepted = composer.record.steering.clone();
                    composer.record.finish_steering(true);
                }
                composer.record.last_worker_job = Some(a.job);
                composer.record.activity = Some(a);
                self.save_draft(&key);
            }
            Update::Agents(agents) => {
                self.live
                    .retire_agent_controls(composer.agents.as_ref(), Some(&agents));
                composer.agents = Some(agents);
            }
            Update::Restoring => {
                composer.restoring = true;
                composer.disconnected = true;
            }
            Update::CaughtUp => {
                composer.rejoining = false;
                composer.restoring = false;
                composer.disconnected = false;
            }
            Update::Replaying => {
                composer.disconnected = false;
                composer.agents = None;
                if let Some(p) = &mut composer.preview {
                    p.reply.clear();
                    p.possible_marker.clear();
                    p.final_text = false;
                }
                composer.approvals.clear();
                composer.changes.clear();
                composer.status = "Following turn…".into();
                composer.steps.clear();
            }
            Update::Bound(id) => {
                let Some(choice) = current_choice.cloned() else {
                    return true;
                };
                if let Some(start) = &mut composer.record.start {
                    start.bound = Some(SessionKey {
                        harness: choice.id.harness,
                        id,
                    });
                    self.save_draft(&key);
                    self.follow_bound(&key);
                    return true;
                }
                let native = SessionKey {
                    harness: choice.id.harness,
                    id,
                };
                if composer
                    .record
                    .active
                    .as_ref()
                    .and_then(|d| d.phone.as_ref())
                    .is_some_and(|p| p.fresh_context)
                {
                    if self.pairs.active_key(&key) != &native {
                        if let Err(e) = self.pairs.fresh(&self.settings, &key, native.clone()) {
                            composer.paused = true;
                            composer.error = Some(e.to_string());
                            composer.stop();
                            return true;
                        }
                        composer.record.usage.remove(&native.harness);
                        self.workers.refresh_catalog(self.scope);
                        self.follow_pair();
                        self.rebuild_items();
                    }
                } else if native.harness != key.harness
                    && self
                        .pairs
                        .pair(&key)
                        .is_none_or(|p| p.member(native.harness).is_none())
                {
                    composer.record.linking = Some(native.clone());
                }
                self.composers.get_mut(&key).unwrap().pending = Some((native, choice));
                self.save_draft(&key);
                self.link_recorded_sessions();
            }
            Update::Usage(usage) => {
                if let Some(choice) = current_choice {
                    composer.record.usage.insert(choice.id.harness, usage);
                }
                self.save_draft(&key);
            }
            Update::Compacted => {
                if let Some(choice) = current_choice {
                    composer.record.usage.remove(&choice.id.harness);
                }
                if !composer.restoring {
                    self.toast("Context compacted", None, false);
                }
            }
            Update::Permissions(report) => {
                let previous = composer.permissions;
                let acknowledged = matches!(previous, PermissionControl::Pending(id) if report.request == Some(id));
                if !composer.changing_permissions() || acknowledged {
                    composer.permissions = PermissionControl::Live;
                }
                composer.record.turn_mode = Some(report.active);
                if composer.restoring {
                    self.save_draft(&key);
                    return true;
                }
                if previous == PermissionControl::OnConnect
                    && !composer.record.scoped_read_only()
                    && composer.record.mode != report.active
                {
                    composer.send_permissions();
                } else if let Some(error) = report
                    .error
                    .filter(|_| acknowledged || report.request.is_none())
                {
                    self.session_toast(
                        &key,
                        "Claude Code couldn’t switch permissions",
                        Some(format!("{} is active. {error}", report.active.label())),
                        true,
                    );
                }
                self.save_draft(&key);
            }
            Update::Steered(result) => {
                if composer.restoring {
                    return false;
                }
                if result.is_ok() && composer.record.steering.is_some() {
                    composer.record.accepted = composer.record.steering.clone();
                }
                if composer.record.finish_steering(result.is_ok()) {
                    if let Err(e) = result {
                        composer.paused = true;
                        composer.error = Some(format!(
                            "Review the queued instruction. Steering failed. {e}"
                        ));
                    } else {
                        if let Some(buffer) = composer.record.buffers.last_mut() {
                            buffer.waiting = true;
                        }
                        composer.error = None;
                        composer.status = "Instruction sent".into();
                    }
                }
                self.save_draft(&key);
            }
            Update::Working(status) => {
                if status.starts_with("Reconnecting") {
                    composer.rejoining = true;
                    composer.disconnected = true;
                    composer.approvals.clear();
                    composer.agents = None;
                }
                if composer.status != status && status != "Working" {
                    if status.starts_with("Thinking · ")
                        && composer.status.starts_with("Thinking")
                        && composer
                            .steps
                            .back()
                            .is_some_and(|(_, s)| s.starts_with("Thinking"))
                    {
                        composer.steps.back_mut().unwrap().1.clone_from(&status);
                    } else {
                        if composer.steps.len() >= 32 {
                            composer.steps.pop_front();
                        }
                        composer.steps.push_back((now, status.clone()));
                    }
                }
                composer.status = status;
            }
            Update::Delta(delta) => {
                if let Some(preview) = &mut composer.preview {
                    preview.append_delta(harness, &delta);
                    if !preview.reply.is_empty() {
                        composer.status = "Responding".into();
                    }
                }
            }
            Update::Text(text) => {
                if let Some(preview) = &mut composer.preview {
                    preview.finish_message(harness, text);
                }
            }
            Update::FileChange {
                item_id,
                description,
            } => {
                composer.changes.insert(item_id, description);
            }
            Update::Withdraw(id) => {
                if composer.approvals.front().is_some_and(|p| p.id == id) {
                    composer.answer_input = TextEdit::default();
                    composer.answer_picks.clear();
                }
                composer.approvals.retain(|p| p.id != id);
            }
            Update::Approval(approval) => {
                if approval.answer.is_closed() {
                    return false;
                }
                let notice = approval.prompt.notice();
                if composer.approvals.is_empty() {
                    composer.visible_diff = None;
                    composer.folded_approval =
                        composer.draft.focused && !composer.draft.text.is_empty();
                }
                composer.approvals.push_back(approval);
                if composer.restoring {
                    return true;
                }
                self.notify_session(&key, notice);
                if self.selected.as_ref() != Some(&key) {
                    let title = self.catalog.any(&key).map(|e| e.title.clone());
                    self.session_toast(&key, notice, title, false);
                }
                self.set_snooze(&key, None);
            }
            Update::Finished(result) => {
                if let Some(text) = &mut composer.record.summary {
                    if !stopped && result.is_ok() && text.is_empty() {
                        if let Some(p) = &composer.preview {
                            *text = p.reply.chars().take(16_000).collect();
                        }
                    }
                }
                if let Some(task) = &mut composer.record.task {
                    task.finish(
                        !stopped && result.is_ok(),
                        composer.preview.as_ref().map_or("", |p| p.reply.as_str()),
                    );
                }
                composer.finish_plan(!stopped && result.is_ok());
                if !stopped && result.is_ok() {
                    composer.finish_question();
                }
                let historical = composer.rejoining && composer.restoring;
                composer.paused |= historical;
                composer.rejoining = false;
                composer.disconnected = false;
                composer.restoring = false;
                composer.record.running_choice = None;
                self.live
                    .retire_agent_controls(composer.agents.as_ref(), None);
                composer.agents = None;
                if let Some(time) = &mut composer.record.work_time {
                    let outcome = if stopped {
                        Outcome::Stopped
                    } else if result.is_err() {
                        Outcome::Failed
                    } else {
                        Outcome::Completed
                    };
                    time.finish = Some((now.saturating_sub(time.started_ms).max(0), outcome));
                }
                if let Some(x) = &mut composer.record.scratch {
                    x.last = now;
                }
                composer.record.job = None;
                composer.record.job_goal = false;
                composer.cancel = None;
                composer.approvals.clear();
                composer.changes.clear();
                composer.answer_input = TextEdit::default();
                composer.answer_picks.clear();
                composer.status = if stopped { "Stopped" } else { "" }.into();
                composer.turn_commands = None;
                composer.permissions = PermissionControl::NextTurn;
                composer.record.turn_mode = None;
                if composer.record.finish_steering(false) {
                    composer.paused = true;
                    composer.error = Some(
                        "Steering unconfirmed. Check the transcript before sending again.".into(),
                    );
                }
                let goal_turn = std::mem::take(&mut composer.goal_turn);
                if goal_turn {
                    if let Some(goal) = composer.record.goal.as_mut() {
                        let reply = composer
                            .preview
                            .as_ref()
                            .map(|p| p.reply.as_str())
                            .unwrap_or_default();
                        goal.finish(
                            reply,
                            historical
                                || stopped
                                || result.is_err()
                                || !composer.record.queue.is_empty(),
                        );
                    }
                }
                let review = composer.finish_review(!stopped && result.is_ok());
                let lost = !stopped && result.as_ref().is_err_and(|e| worker_lost(e));
                if lost && !review {
                    composer.record.interrupt();
                }
                let interrupted = lost && composer.record.interrupted.is_some();
                let active = composer
                    .record
                    .active
                    .take()
                    .filter(|_| !review && !composer.record.parent_replied);
                composer.record.activity = None;
                if stopped || result.is_err() {
                    composer.paused = true;
                    if let Some(sent) = composer.record.accepted.take() {
                        composer.record.queue.push_front(sent);
                        composer.error=Some("The last follow-up was accepted. Check its result before sending again.".into());
                    }
                    if let Some(draft) = active {
                        composer.hand_back(draft);
                        composer.preview = None;
                    }
                }
                if composer
                    .record
                    .linking
                    .as_ref()
                    .is_some_and(|id| id.harness == Harness::Claude)
                    && self
                        .pairs
                        .pair(&key)
                        .is_none_or(|p| p.member(Harness::Claude).is_none())
                    && result.is_err()
                {
                    composer.record.linking = None;
                }
                let alert = if stopped {
                    None
                } else if interrupted {
                    Some("Session interrupted")
                } else if result.is_err() {
                    Some("Turn failed")
                } else if goal_turn {
                    use crate::goal::Status;
                    match composer.record.goal.as_ref().map(|g| g.status) {
                        Some(Status::Active) => None,
                        Some(Status::Blocked) => Some("Goal needs input"),
                        Some(Status::Limit) => Some("Goal budget reached"),
                        Some(Status::Complete) => Some("Goal complete"),
                        _ => Some("Goal paused"),
                    }
                } else {
                    composer.record.queue.is_empty().then_some("Turn complete")
                };
                if result.is_ok() && !stopped {
                    composer.restore_buffer(false);
                    if !historical {
                        self.request_suggestion(&key, harness);
                    }
                    self.accept_session(&key);
                    if let Some(title) = alert.filter(|_| self.service.alerts) {
                        let detail = self.catalog.any(&key).map(|e| e.title.clone());
                        self.session_toast(&key, title, detail, false);
                    }
                } else if let Some(error) = result.err().filter(|_| !stopped) {
                    composer.follow_up = Default::default();
                    if interrupted {
                        composer.preview = None;
                    } else {
                        composer.error = Some(error.clone());
                    }
                    self.set_snooze(&key, None);
                    if interrupted {
                        let title = self.catalog.any(&key).map(|e| e.title.clone());
                        self.session_toast(&key, "Session interrupted", title, false);
                    } else {
                        self.session_toast(&key, "Couldn't continue session", Some(error), true);
                    }
                }
                if let Some(title) = alert {
                    self.notify_session(&key, title);
                }
                self.mark_active(&key);
                self.live.finished(self.pairs.active_key(&key));
                if let Some(native) = self
                    .composers
                    .get(&key)
                    .and_then(|c| c.record.start.as_ref()?.bound.clone())
                {
                    self.live.finished(&native);
                }
                self.save_draft(&key);
                self.check_blocker(&key);
                if let Some(name) = self
                    .catalog
                    .live()
                    .get(&key)
                    .and_then(|e| e.meta.path.as_deref())
                    .and_then(crate::computers::split)
                    .map(|(n, _)| n.to_owned())
                {
                    self.refresh_computer(&name);
                }
                self.drain_queues();
                self.drain_pending_renames();
                self.workers.refresh_catalog(self.scope);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo_app, scenes, spec};
    use rune::{Key, KeyEvent, Mods, TextEdit};

    fn session() -> App {
        let mut s = demo_app(false);
        scenes::open(&mut s, "Retry billing client");
        s
    }

    #[test]
    fn opening_and_releasing_a_writer_preserves_the_draft_until_an_explicit_send() {
        let mut rt = rune::App::new(spec(|| {
            let mut s = demo_app(false);
            scenes::open(&mut s, "Fix flaky webhook");
            s
        }))
        .headless_runtime((1024., 740.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        let lock = rt
            .state
            .history()
            .codex_reader()
            .home()
            .writer_lock(&key.id);
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let writer = std::fs::File::create(lock).unwrap();
        writer.lock().unwrap();
        rt.update(|s, _| {
            let key = s.selected.clone().unwrap();
            s.check_blocker(&key);
            let c = s.composers.get_mut(&key).unwrap();
            c.draft = TextEdit::new("Keep me");
            c.draft.focused = true;
        });
        rt.frame(0.);
        assert!(rt.presented("session-busy").is_some());
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.1);
        assert_eq!(rt.state.composers[&key].draft.text, "Keep me");
        assert!(!rt.state.running(&key));
        drop(writer);
        rt.update(|s, _| s.check_blocker(&s.selected.clone().unwrap()));
        rt.frame(0.2);
        assert!(rt.presented("session-busy").is_none());
        assert!(!rt.state.running(&key));
        rt.update(|s, _| s.send_prompt(&s.selected.clone().unwrap()));
        assert!(rt.state.running(&key));
        assert_eq!(
            rt.state.composers[&key].preview.as_ref().unwrap().prompt,
            "Keep me"
        );
    }

    #[test]
    fn a_busy_destination_pauses_queued_work_but_a_busy_source_allows_handoff() {
        use agent_history_lib::Blocker;
        let mut s = session();
        let key = s.selected.clone().unwrap();
        let peer = s
            .catalog
            .entries()
            .find(|e| e.meta.harness == Harness::Codex)
            .unwrap()
            .key();
        s.pairs.activate(&s.settings, &key, peer.clone()).unwrap();
        let busy = Blocker::OpenIn("Codex");
        s.blockers.insert(peer.clone(), Some(busy));
        assert_eq!(s.resume_blocker(&key, Harness::Codex), Some(busy));
        assert_eq!(s.resume_blocker(&key, Harness::Claude), None);
        let c = s.composers.get_mut(&key).unwrap();
        c.choice = Some(crate::models::Choice::default_for(Harness::Codex));
        c.record.queue.push_back(crate::workspace::Draft {
            text: "pending".into(),
            ..Default::default()
        });
        s.drain_queues();
        let c = &s.composers[&key];
        assert!(!c.running() && c.paused);
        assert_eq!(c.record.queue.front().unwrap().text, "pending");
        s.blockers.insert(peer, None);
        s.blockers
            .insert(key.clone(), Some(Blocker::OpenIn("Claude Code")));
        assert_eq!(s.resume_blocker(&key, Harness::Codex), None);
        assert!(s.blocker(&key).is_some());
    }

    #[test]
    fn clicking_an_approval_toast_opens_the_request_and_preserves_the_other_draft() {
        let mut rt =
            rune::App::new(spec(session)).headless_runtime((1120., 800.), rune::Env::new(true, 1.));
        let target = rt.state.selected.clone().unwrap();
        let (answer, _rx) = tokio::sync::oneshot::channel();
        rt.update(|s, _| {
            let c = s.composers.get_mut(&target).unwrap();
            c.generation = 1;
            c.cancel = Some(tokio::sync::watch::channel(false).0);
            c.folded_approval = true;
            scenes::open(s, "Fix flaky webhook");
            s.insert_text(&s.selected.clone().unwrap(), "do this later");
            s.turn_update(
                target.clone(),
                1,
                Update::Approval(Approval {
                    id: 41,
                    prompt: runner::Prompt::Once,
                    title: "Run?".into(),
                    detail: "test".into(),
                    answer,
                }),
            );
        });
        let other = rt.state.selected.clone().unwrap();
        assert_ne!(other, target);
        for _ in 0..10 {
            rt.frame(1. / 60.);
        }
        let notices: Vec<_> = rt
            .state
            .toasts
            .iter()
            .filter(|t| t.session.as_ref() == Some(&target))
            .collect();
        assert_eq!(notices.len(), 1);
        let tag = format!("toast/{}", notices[0].id);
        let [x, y, w, h] = rt
            .elements()
            .iter()
            .find(|e| e.key.as_ref() == Some(&tag))
            .unwrap()
            .target;
        rt.pointer_move(x + w / 2., y + h / 2.);
        rt.pointer_down(x + w / 2., y + h / 2.);
        rt.pointer_up(x + w / 2., y + h / 2.);
        for _ in 0..5 {
            rt.frame(1. / 60.);
        }
        assert_eq!(rt.state.selected.as_ref(), Some(&target));
        assert!(rt.presented("request/41").is_some());
        assert_eq!(rt.state.composers[&other].draft.text, "do this later");
    }

    fn press(rt: &mut rune::Runtime<App>, key: Key) {
        rt.key(KeyEvent::from(key));
        rt.frame(1. / 60.);
    }

    #[test]
    fn prompt_history_steps_through_user_turns_and_resubmits_only_on_return() {
        const RECENT: &str = "Run it again\nwith 🦀";
        let mut rt = rune::App::new(spec(|| {
            let mut s = session();
            scenes::example_answer(&mut s);
            let open = s.open.as_ref().unwrap();
            let transcript = open.transcript.as_ref().unwrap();
            s.composers.get_mut(&open.key).unwrap().preview =
                Some(Preview::new(transcript, RECENT.to_owned()));
            s
        }))
        .headless_runtime((1024., 740.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        let open = rt.state.open.as_ref().unwrap();
        let transcript = open.transcript.as_ref().unwrap();
        let first = transcript.first_user_text().unwrap().to_owned();
        rt.frame(0.);
        press(&mut rt, Key::Enter);
        press(&mut rt, Key::Up);
        assert_eq!(rt.state.composers[&key].draft.text, RECENT);
        assert!(!rt.state.running(&key));
        rt.update(|s, _| {
            let open = s.open.as_mut().unwrap();
            let mut t = open.transcript.as_ref().unwrap().clone();
            std::sync::Arc::make_mut(&mut t)
                .turns
                .push(agent_history_lib::Turn {
                    key: "recent".into(),
                    role: Role::User,
                    model: None,
                    timestamp_ms: None,
                    parts: vec![Part::Text {
                        key: "text".into(),
                        text: RECENT.into(),
                    }],
                });
            open.set_transcript(t);
        });
        press(&mut rt, Key::Up);
        assert_eq!(rt.state.composers[&key].draft.text, first);
        press(&mut rt, Key::Up);
        assert_eq!(rt.state.composers[&key].draft.text, first);
        press(&mut rt, Key::Down);
        assert_eq!(rt.state.composers[&key].record.draft.text, RECENT);
        press(&mut rt, Key::Down);
        assert!(rt.state.composers[&key].draft.text.is_empty());
        press(&mut rt, Key::Up);
        press(&mut rt, Key::Text("!".into()));
        press(&mut rt, Key::Down);
        assert_eq!(rt.state.composers[&key].draft.text, format!("{RECENT}!"));
        assert!(!rt.state.running(&key));
        press(&mut rt, Key::Enter);
        let c = &rt.state.composers[&key];
        assert_eq!(c.preview.as_ref().unwrap().prompt, format!("{RECENT}!"));
        assert!(c.draft.text.is_empty() && c.prompt_history.is_none());
    }

    #[test]
    fn prompt_history_respects_completion_selection_and_multiline_editing() {
        let mut rt =
            rune::App::new(spec(session)).headless_runtime((1024., 740.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        rt.frame(0.);
        press(&mut rt, Key::Enter);
        press(&mut rt, Key::Text("/".into()));
        press(&mut rt, Key::Up);
        let c = &rt.state.composers[&key];
        assert_eq!(c.draft.text, "/");
        assert_eq!(c.highlight, c.suggestions.len() - 1);
        press(&mut rt, Key::Escape);
        let text = "/notes\nnext";
        press(&mut rt, Key::Text("notes\nnext".into()));
        press(&mut rt, Key::Up);
        let moved = &rt.state.composers[&key].draft;
        assert_eq!(moved.text, text);
        assert!(moved.focus <= "/notes".len());
        rt.update(|s, _| s.composers.get_mut(&key).unwrap().draft.set_selection(2, 0));
        press(&mut rt, Key::Up);
        assert_eq!(rt.state.composers[&key].draft.text, text);
        press(&mut rt, Key::Home);
        press(&mut rt, Key::Up);
        assert_ne!(rt.state.composers[&key].draft.text, text);
        press(&mut rt, Key::Down);
        let restored = &rt.state.composers[&key].draft;
        assert_eq!(restored.text, text);
        assert_eq!(restored.focus, 0);
    }

    #[test]
    fn rename_chord_works_while_typing_but_plain_n_is_text() {
        let mut rt =
            rune::App::new(spec(session)).headless_runtime((1024., 740.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        rt.frame(0.);
        for key in [Key::Enter, Key::Text("n".into())] {
            rt.key(KeyEvent {
                key,
                mods: Mods::default(),
            });
            rt.frame(1. / 60.);
        }
        assert_eq!(rt.state.composers[&key].draft.text, "n");
        rt.key(KeyEvent {
            key: Key::Command('r'),
            mods: Mods {
                cmd: true,
                alt: true,
                ..Default::default()
            },
        });
        rt.frame(1. / 60.);
        assert!(matches!(
            rt.state.dialog,
            Some(crate::state::Dialog::Rename { .. })
        ));
    }

    #[test]
    fn control_s_parks_the_draft_until_an_intervening_turn_completes() {
        let mut rt =
            rune::App::new(spec(session)).headless_runtime((1024., 740.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        rt.frame(0.);
        let press = |rt: &mut rune::Runtime<App>, key, ctrl| {
            rt.key(KeyEvent {
                key,
                mods: Mods {
                    ctrl,
                    ..Default::default()
                },
            });
            rt.frame(1. / 60.);
        };
        press(&mut rt, Key::Enter, false);
        press(&mut rt, Key::Text("save this".into()), false);
        rt.update(|s, _| s.composers.get_mut(&key).unwrap().draft.set_selection(2, 4));
        press(&mut rt, Key::Text("s".into()), true);
        assert!(rt.state.composers[&key].draft.text.is_empty());
        assert!(rt.presented("saved-buffer").is_some());
        press(&mut rt, Key::Text("first".into()), false);
        press(&mut rt, Key::Enter, false);
        assert_eq!(
            rt.state.composers[&key].preview.as_ref().unwrap().prompt,
            "first"
        );
        rt.update(|s, _| {
            s.turn_update(key.clone(), 1, Update::Finished(Ok(())));
        });
        let c = &rt.state.composers[&key];
        assert_eq!(c.draft.text, "save this");
        assert_eq!((c.draft.anchor, c.draft.focus), (2, 4));
        assert!(c.record.buffers.is_empty());
    }

    #[test]
    fn approval_keeps_typing_and_returned_buffer_never_overwrites_a_new_draft() {
        let mut s = session();
        let key = s.selected.clone().unwrap();
        s.composers.get_mut(&key).unwrap().draft = TextEdit::new("held");
        s.buffer_draft(&key);
        s.composers.get_mut(&key).unwrap().draft = TextEdit::new("run");
        s.send_prompt(&key);
        let c = s.composers.get_mut(&key).unwrap();
        c.draft = TextEdit::new("still typing");
        c.draft.focused = true;
        let (answer, _rx) = tokio::sync::oneshot::channel();
        s.turn_update(
            key.clone(),
            1,
            Update::Approval(Approval {
                id: 41,
                prompt: runner::Prompt::Once,
                title: "Run?".into(),
                detail: "test".into(),
                answer,
            }),
        );
        let c = &s.composers[&key];
        assert!(c.folded_approval && c.draft.focused);
        s.turn_update(key.clone(), 1, Update::Finished(Ok(())));
        let c = &s.composers[&key];
        assert_eq!(c.draft.text, "still typing");
        assert_eq!(c.record.buffers[0].draft.text, "held");
    }

    fn steering_session() -> (
        rune::Runtime<App>,
        SessionKey,
        tokio::sync::mpsc::UnboundedReceiver<runner::TurnCommand>,
    ) {
        let mut rt =
            rune::App::new(spec(session)).headless_runtime((1024., 740.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        let (sender, rx) = tokio::sync::mpsc::unbounded_channel();
        rt.update(|s, _| {
            let c = s.composers.get_mut(&key).unwrap();
            c.generation = 17;
            c.cancel = Some(watch::channel(false).0);
            c.turn_commands = Some(sender);
        });
        rt.frame(0.);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1. / 60.);
        (rt, key, rx)
    }

    #[test]
    fn reopening_a_claude_child_reloads_its_transcript_after_a_revival() {
        use crate::blocks::BlockKind;
        use crate::state::ChildState;

        let mut s = session();
        let open = s.open.as_mut().unwrap();
        let (block, index) = open
            .blocks
            .iter()
            .find_map(|block| {
                let BlockKind::SubAgent(i) = block.kind else {
                    return None;
                };
                Some((block.clone(), i))
            })
            .unwrap();
        let call = open.part(&block, index).unwrap().key().to_owned();
        open.children
            .insert(call.clone(), ChildState::Loaded(Default::default()));
        s.toggle_child(&block.key, block.turn, index);
        assert!(matches!(
            s.open.as_ref().unwrap().children[&call],
            ChildState::Loading
        ));
        for _ in 0..100 {
            s.drain();
            if let ChildState::Loaded(child) = &s.open.as_ref().unwrap().children[&call] {
                assert!(!child.turns.is_empty());
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("child transcript did not refresh");
    }

    #[test]
    fn replay_of_an_already_finished_job_does_not_dispatch_queued_work() {
        let (mut rt, key, _rx) = steering_session();
        rt.update(|s, _| {
            let c = s.composers.get_mut(&key).unwrap();
            c.record.job = Some(uuid::Uuid::new_v4());
            c.record.queue.push_back(crate::workspace::Draft {
                text: "check first".into(),
                ..Default::default()
            });
            c.rejoining = true;
            for update in [
                Update::Replaying,
                Update::Restoring,
                Update::Settled,
                Update::Finished(Ok(())),
            ] {
                assert!(s.turn_update(key.clone(), 17, update));
            }
            let c = &s.composers[&key];
            assert!(c.paused && !c.running());
            assert_eq!(c.record.queue.front().unwrap().text, "check first");
            assert!(!s.turn_update(key.clone(), 17, Update::Finished(Ok(()))));
        });
    }

    #[test]
    fn late_review_survives_selection_and_replay_without_restoring_the_answered_prompt() {
        let (mut rt, key, _rx) = steering_session();
        let (answer, mut rx) = tokio::sync::oneshot::channel();
        rt.update(|s, _| {
            let c = s.composers.get_mut(&key).unwrap();
            c.record.active = Some(crate::workspace::Draft {
                text: "start review".into(),
                ..Default::default()
            });
            c.record.job = Some(uuid::Uuid::new_v4());
            c.draft = TextEdit::new("unfinished text");
            s.turn_update(key.clone(), 17, Update::Settled);
            s.turn_update(
                key.clone(),
                17,
                Update::Agents(runner::AgentActivity {
                    waiting: true,
                    running: vec![runner::BackgroundAgent {
                        id: "a".into(),
                        ..Default::default()
                    }],
                }),
            );
            s.turn_update(
                key.clone(),
                17,
                Update::Approval(Approval {
                    id: 1,
                    title: "Review".into(),
                    prompt: runner::Prompt::Command,
                    detail: "cargo test".into(),
                    answer,
                }),
            );
            let review = runner::Review {
                thread: "child".into(),
                turn: "1".into(),
                text: "review complete".into(),
            };
            for _ in 0..2 {
                s.turn_update(key.clone(), 17, Update::Review(review.clone()));
            }
            assert!(s.pending_input(&key).is_some());
            assert!(s.running(&key));
            assert!(rx.try_recv().is_err());
        });
        rt.frame(0.1);
        rt.update(|s, _| {
            crate::scenes::open(s, "Fix flaky webhook");
            assert_ne!(s.selected.as_ref(), Some(&key));
            s.turn_update(
                key.clone(),
                17,
                Update::Finished(Err("worker interrupted".into())),
            );
            assert!(!s.turn_update(key.clone(), 17, Update::Finished(Ok(()))));
            let c = &s.composers[&key];
            assert_eq!(c.record.reviews.len(), 1);
            assert!(c.record.queue.is_empty() && c.paused);
            assert_eq!(c.draft.text, "unfinished text");
        });
    }

    #[test]
    fn a_followup_while_claude_waits_for_agents_uses_the_same_worker() {
        let (mut rt, key, mut rx) = steering_session();
        rt.update(|s, _| {
            let running = vec![runner::BackgroundAgent {
                id: "agent-1".into(),
                description: "Review library".into(),
                detail: "Read · 7 tool calls".into(),
                ..Default::default()
            }];
            assert!(s.turn_update(
                key.clone(),
                17,
                Update::Agents(runner::AgentActivity {
                    waiting: true,
                    running,
                })
            ));
            let c = s.composers.get_mut(&key).unwrap();
            c.show_steps = true;
            c.draft = TextEdit::new("follow-up");
            c.draft.focused = true;
        });
        for _ in 0..5 {
            rt.frame(1. / 60.);
        }
        assert!(rt.presented("running-agents").is_some());
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1. / 60.);
        assert_eq!(
            rx.try_recv().unwrap(),
            runner::TurnCommand::Steer("follow-up".into())
        );
        assert!(rx.try_recv().is_err());
        assert!(rt.state.composers[&key].record.queue.is_empty());
        rt.update(|s, _| {
            s.turn_update(key.clone(), 17, Update::Steered(Ok(())));
            s.turn_update(key.clone(), 17, Update::Replaying);
            assert!(s.composers[&key].agents.is_none());
        });
    }

    #[test]
    fn claude_permissions_picker_waits_for_the_running_turn_to_confirm_auto() {
        let (mut rt, key, mut rx) = steering_session();
        let report = |request, active| {
            Update::Permissions(runner::PermissionReport {
                active,
                request,
                error: None,
            })
        };
        rt.update(|s, _| {
            let c = s.composers.get_mut(&key).unwrap();
            c.record.mode = Mode::ReadOnly;
            c.draft = TextEdit::new("still typing");
            s.turn_update(key.clone(), 17, report(None, Mode::ReadOnly));
        });
        for tag in ["mode", "select-Auto"] {
            for _ in 0..10 {
                rt.frame(1. / 60.);
            }
            let [x, y, w, h] = rt
                .elements()
                .iter()
                .find(|e| e.key.as_deref() == Some(tag))
                .unwrap_or_else(|| panic!("missing {tag}"))
                .target;
            assert!(y + h / 2. < 740., "{tag} outside dialog: {y}, {h}");
            rt.pointer_move(x + w / 2., y + h / 2.);
            rt.pointer_down(x + w / 2., y + h / 2.);
            rt.pointer_up(x + w / 2., y + h / 2.);
            rt.frame(1. / 60.);
        }
        assert!(rt.state.panel.is_none());
        assert_eq!(rt.state.composers[&key].record.mode, Mode::Auto);
        let runner::TurnCommand::SetPermissions {
            id,
            mode: Mode::Auto,
        } = rx.try_recv().unwrap()
        else {
            panic!("expected an Auto request");
        };
        assert!(rx.try_recv().is_err());
        let c = &rt.state.composers[&key];
        assert!(c.changing_permissions());
        assert_eq!(c.current_mode(), Mode::ReadOnly);
        assert_eq!(c.record.mode, Mode::Auto);
        rt.update(|s, _| {
            assert!(!s.turn_update(key.clone(), 16, report(Some(id), Mode::Auto)));
            assert!(s.turn_update(key.clone(), 17, report(Some(id), Mode::Auto)));
        });
        let c = &rt.state.composers[&key];
        assert_eq!(c.current_mode(), Mode::Auto);
        assert!(!c.changing_permissions());
        assert!(c.running());
        assert_eq!(c.draft.text, "still typing");
        assert_eq!(rt.state.work.records[&key.row_key()].mode, Mode::Auto);
    }

    #[test]
    fn claude_permissions_changed_during_startup_are_sent_once_and_rejection_is_visible() {
        let (mut rt, key, mut rx) = steering_session();
        rt.update(|s, _| {
            let c = s.composers.get_mut(&key).unwrap();
            c.choice = Some(crate::models::Choice::default_for(Harness::Claude));
            c.record.mode = Mode::ReadOnly;
            c.record.turn_mode = Some(Mode::ReadOnly);
            s.set_session_permissions(&key, Mode::Auto);
            assert!(rx.try_recv().is_err());
            let plan = |request, error| {
                Update::Permissions(runner::PermissionReport {
                    active: Mode::ReadOnly,
                    request,
                    error,
                })
            };
            s.turn_update(key.clone(), 17, plan(None, None));
            let runner::TurnCommand::SetPermissions {
                id,
                mode: Mode::Auto,
            } = rx.try_recv().unwrap()
            else {
                panic!()
            };
            s.turn_update(
                key.clone(),
                17,
                plan(Some(id), Some("Auto unavailable".into())),
            );
            let c = &s.composers[&key];
            assert!(!c.changing_permissions());
            assert_eq!(c.current_mode(), Mode::ReadOnly);
            assert!(s.toasts.iter().any(|t| t.session.as_ref() == Some(&key)));
            assert!(rx.try_recv().is_err());
            s.turn_update(key.clone(), 17, Update::Finished(Ok(())));
            assert_eq!(s.composers[&key].current_mode(), Mode::Auto);
        });
    }

    #[test]
    fn modified_return_steers_once_while_return_queues_and_shift_return_inserts_a_line() {
        let (mut rt, key, mut rx) = steering_session();
        for (ctrl, cmd) in [(true, false), (false, true)] {
            for event in [
                KeyEvent {
                    key: Key::Text("focus".into()),
                    mods: Mods::default(),
                },
                KeyEvent {
                    key: Key::Enter,
                    mods: Mods {
                        shift: true,
                        ..Default::default()
                    },
                },
                KeyEvent {
                    key: Key::Text("now".into()),
                    mods: Mods::default(),
                },
                KeyEvent {
                    key: Key::Enter,
                    mods: Mods {
                        ctrl,
                        cmd,
                        ..Default::default()
                    },
                },
            ] {
                rt.key(event);
                rt.frame(1. / 60.);
            }
            assert_eq!(
                rx.try_recv().unwrap(),
                crate::runner::TurnCommand::Steer("focus\nnow".into())
            );
            assert!(rx.try_recv().is_err());
            let c = &rt.state.composers[&key];
            assert!(c.record.queue.is_empty() && c.draft.text.is_empty());
            assert_eq!(c.record.steering.as_ref().unwrap().text, "focus\nnow");
            rt.update(|s, _| {
                s.turn_update(key.clone(), 17, Update::Steered(Ok(())));
            });
        }
        rt.key(KeyEvent {
            key: Key::Text("later".into()),
            mods: Mods::default(),
        });
        rt.frame(1. / 60.);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(1. / 60.);
        assert_eq!(rt.state.composers[&key].record.queue[0].text, "later");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn steering_rebind_works_in_the_editor_and_the_old_key_cannot_submit() {
        let (mut rt, key, mut rx) = steering_session();
        let ctrl = Mods {
            ctrl: true,
            ..Default::default()
        };
        let shortcut = || KeyEvent {
            key: Key::Command('y'),
            mods: ctrl,
        };
        rt.update(|s, _| s.record_key(crate::shortcuts::Command::Steer, &shortcut()));
        rt.key(KeyEvent {
            key: Key::Text("focus".into()),
            mods: Mods::default(),
        });
        rt.frame(1. / 60.);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: ctrl,
        });
        rt.frame(1. / 60.);
        let c = &rt.state.composers[&key];
        assert!(c.record.queue.is_empty() && c.record.steering.is_none());
        assert_eq!(c.draft.text, "focus");
        assert_eq!(
            rt.state.shortcuts.command_for(&shortcut()),
            Some(crate::shortcuts::Command::Steer)
        );
        rt.key(shortcut());
        rt.frame(1. / 60.);
        assert_eq!(
            rx.try_recv().unwrap(),
            crate::runner::TurnCommand::Steer("focus".into())
        );
    }

    #[test]
    fn unavailable_steering_cannot_submit_or_queue_the_draft() {
        let (mut rt, key, rx) = steering_session();
        drop(rx);
        rt.key(KeyEvent {
            key: Key::Text("keep editing".into()),
            mods: Mods::default(),
        });
        rt.frame(1. / 60.);
        for running in [true, false] {
            if !running {
                rt.update(|s, _| {
                    s.turn_update(key.clone(), 17, Update::Finished(Ok(())));
                });
            }
            rt.key(KeyEvent {
                key: Key::Enter,
                mods: Mods {
                    ctrl: true,
                    ..Default::default()
                },
            });
            rt.frame(1. / 60.);
            let c = &rt.state.composers[&key];
            assert_eq!(c.draft.text, "keep editing");
            assert_eq!(c.running(), running);
            assert!(c.record.queue.is_empty() && c.record.steering.is_none());
        }
    }

    #[test]
    fn steering_from_the_queue_preserves_the_composer_and_other_followups() {
        let (mut rt, key, mut rx) = steering_session();
        rt.update(|s, _| {
            for text in ["first", "focus", "last"] {
                s.insert_text(&key, text);
                s.send_prompt(&key);
            }
            s.insert_text(&key, "current draft");
            let c = s.composers.get_mut(&key).unwrap();
            c.paused = true;
            c.record.stashes.push(crate::workspace::Draft {
                text: "saved".into(),
                ..Default::default()
            });
            c.record.draft.files.push("notes.md".into());
            c.draft.set_selection(2, 7);
            s.save_draft(&key);
        });
        let click = |rt: &mut rune::Runtime<App>, name: &str| {
            for _ in 0..5 {
                rt.frame(1. / 60.);
            }
            rt.settle_all();
            rt.frame(1. / 60.);
            let (x, y) = rt.find(name).unwrap_or_else(|| panic!("missing {name}"));
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            for _ in 0..5 {
                rt.frame(1. / 60.);
            }
        };
        click(&mut rt, "queue");
        click(&mut rt, "steer-queued/1");
        assert_eq!(
            rx.try_recv().unwrap(),
            crate::runner::TurnCommand::Steer("focus".into())
        );
        assert!(rt.find("steering-pending").is_some());
        click(&mut rt, "steer-queued/0");
        assert!(rx.try_recv().is_err());
        rt.update(|s, _| {
            s.turn_update(key.clone(), 17, Update::Steered(Ok(())));
        });
        let c = &rt.state.composers[&key];
        assert!(c.paused && c.record.steering.is_none());
        assert_eq!(c.record.stashes[0].text, "saved");
        assert_eq!(c.draft.text, "current draft");
        assert_eq!((c.draft.anchor, c.draft.focus), (2, 7));
        assert_eq!(c.record.draft.files[0], std::path::Path::new("notes.md"));
        assert_eq!(
            c.record
                .queue
                .iter()
                .map(|d| d.text.as_str())
                .collect::<Vec<_>>(),
            ["first", "last"]
        );
        assert_eq!(rt.state.work.records[&key.row_key()].queue.len(), 2);
    }

    #[test]
    fn return_composes_shift_return_adds_a_line_and_return_sends() {
        let mut rt =
            rune::App::new(spec(session)).headless_runtime((1024., 740.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        rt.frame(0.);
        let mut press = |key, shift| {
            rt.key(KeyEvent {
                key,
                mods: Mods {
                    shift,
                    ..Default::default()
                },
            });
            rt.frame(1. / 60.);
        };
        press(Key::Enter, false);
        press(Key::Text("first".into()), false);
        press(Key::Enter, true);
        press(Key::Text("second".into()), false);
        press(Key::Enter, false);
        let composer = &rt.state.composers[&key];
        assert_eq!(composer.preview.as_ref().unwrap().prompt, "first\nsecond");
        assert!(composer.draft.text.is_empty());
    }

    #[test]
    fn completion_alert_links_to_its_session_without_duplicating_failures() {
        for (alerts, failure, expected) in [
            (true, false, Some("Turn complete")),
            (false, false, None),
            (true, true, Some("Couldn't continue session")),
        ] {
            let mut s = session();
            s.service.alerts = alerts;
            let key = s.selected.clone().unwrap();
            s.insert_text(&key, "Check the tests");
            s.send_prompt(&key);
            scenes::open(&mut s, "Fix flaky webhook");
            let outcome = if failure {
                Err("offline".into())
            } else {
                Ok(())
            };
            assert!(s.turn_update(key.clone(), 1, Update::Finished(outcome)));
            let titles = s
                .toasts
                .iter()
                .filter(|toast| toast.session.as_ref() == Some(&key))
                .map(|toast| toast.title.as_str())
                .collect::<Vec<_>>();
            assert_eq!(titles, expected.as_slice());
        }
    }

    #[test]
    fn drafts_and_inflight_replies_stay_with_their_own_session() {
        let mut s = session();
        let a = s.selected.clone().unwrap();
        s.composers.get_mut(&a).unwrap().draft = TextEdit::new("one");
        s.send_prompt(&a);
        s.send_prompt(&a);
        scenes::open(&mut s, "Fix flaky webhook");
        let b = s.selected.clone().unwrap();
        assert_ne!(a, b);
        s.composers.get_mut(&b).unwrap().draft = TextEdit::new("two");
        assert!(s.turn_update(a.clone(), 1, Update::Delta("hello".into())));
        assert_eq!(s.composers[&a].preview.as_ref().unwrap().reply, "hello");
        assert!(!s.turn_update(a.clone(), 0, Update::Text("late".into())));
        s.turn_update(a.clone(), 1, Update::Finished(Err("offline".into())));
        assert_eq!(s.composers[&a].draft.text, "one");
        assert_eq!(s.composers[&b].draft.text, "two");
        assert!(s.composers[&b].preview.is_none());
        s.drain();
        assert_eq!(s.composers[&a].error.as_deref(), Some("offline"));
        assert_eq!(s.selected.as_ref(), Some(&b));
    }

    #[test]
    fn browser_completion_never_flashes_in_a_streaming_codex_reply() {
        let mut s = demo_app(false);
        scenes::open(&mut s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        assert_eq!(key.harness, Harness::Codex);
        s.composers.get_mut(&key).unwrap().draft = TextEdit::new("Check browser");
        s.send_prompt(&key);
        let marker = r#"::browser-complete{title="Checked \"{a}\" and {b}" }"#;
        let mut check = |update, expected: &str| {
            assert!(s.turn_update(key.clone(), 1, update));
            let preview = s.composers[&key].preview.as_ref().unwrap();
            assert_eq!(
                preview.pending(&Transcript::default()),
                ("Check browser", expected)
            );
        };
        for c in format!(" {marker}\n").chars() {
            check(Update::Delta(c.to_string()), "");
        }
        check(Update::Text(marker.into()), "");
        check(Update::Delta("Done".into()), "Done");
        check(Update::Text("Done".into()), "Done");
        check(Update::Delta("::browser-".into()), "");
        check(Update::Delta("example".into()), "::browser-example");
        check(Update::Text("::browser-".into()), "::browser-");
        check(Update::Delta(marker.into()), "");
        let explanation = format!("{marker} signals completion.");
        check(Update::Delta(" signals completion.".into()), &explanation);
        check(Update::Text(explanation.clone()), &explanation);
    }

    #[test]
    fn followup_appears_once_when_the_harness_writes_it() {
        let mut s = session();
        let key = s.selected.clone().unwrap();
        let mut transcript = s
            .open
            .as_ref()
            .unwrap()
            .transcript
            .as_ref()
            .unwrap()
            .as_ref()
            .clone();
        s.composers.get_mut(&key).unwrap().draft = TextEdit::new("follow-up");
        s.send_prompt(&key);
        s.turn_update(key.clone(), 1, Update::Text("answer".into()));
        let preview = s.composers[&key].preview.as_ref().unwrap();
        assert_eq!(preview.pending(&transcript), ("follow-up", "answer"));
        for (role, text) in [(Role::User, "follow-up"), (Role::Assistant, "answer")] {
            transcript.turns.push(agent_history_lib::Turn {
                key: text.into(),
                role,
                model: None,
                timestamp_ms: None,
                parts: vec![Part::Text {
                    key: text.into(),
                    text: text.into(),
                }],
            });
        }
        assert_eq!(preview.pending(&transcript), ("", ""));
    }

    #[test]
    fn a_late_click_on_a_withdrawn_request_cannot_approve_the_next_one() {
        let mut s = session();
        let key = s.selected.clone().unwrap();
        s.composers.get_mut(&key).unwrap().draft = TextEdit::new("run");
        s.send_prompt(&key);
        let mut queue = |id| {
            let (answer, response) = tokio::sync::oneshot::channel();
            s.turn_update(
                key.clone(),
                1,
                Update::Approval(Approval {
                    id,
                    prompt: runner::Prompt::Command,
                    title: "Run?".into(),
                    detail: format!("item {id}"),
                    answer,
                }),
            );
            response
        };
        let mut first = queue(1);
        let mut second = queue(2);
        s.turn_update(key.clone(), 1, Update::Withdraw(1));
        let composer = s.composers.get_mut(&key).unwrap();
        composer.answer(1, Reply::Allow);
        assert_eq!(
            first.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        );
        assert_eq!(composer.approvals.front().unwrap().id, 2);
        composer.answer(2, Reply::Decline);
        assert_eq!(second.try_recv(), Ok(Reply::Decline));
    }

    #[test]
    fn stopping_after_a_parent_reply_keeps_the_draft_and_pauses_the_queue() {
        let (mut rt, key, mut rx) = steering_session();
        rt.update(|s, _| {
            s.turn_update(key.clone(), 17, Update::Settled);
            s.turn_update(
                key.clone(),
                17,
                Update::Agents(runner::AgentActivity {
                    waiting: true,
                    running: vec![runner::BackgroundAgent {
                        id: "review".into(),
                        ..Default::default()
                    }],
                }),
            );
            let c = s.composers.get_mut(&key).unwrap();
            assert!(c.waiting_for_agents());
            c.stop();
            assert!(c.stopping() && !c.waiting_for_agents());
            s.insert_text(&key, "check later");
            s.send_prompt(&key);
            s.insert_text(&key, "still typing");
            assert!(!s.turn_update(key.clone(), 17, Update::Working("late update".into())));
            assert!(s.turn_update(key.clone(), 17, Update::Finished(Err("Stopped".into()))));
        });
        rt.frame(1. / 60.);
        let c = &rt.state.composers[&key];
        assert!(!c.running() && c.agents.is_none() && c.paused);
        assert_eq!(c.draft.text, "still typing");
        assert_eq!(c.record.queue.front().unwrap().text, "check later");
        assert!(rx.try_recv().is_err());
        assert!(rt.find("stop-turn").is_none());
    }

    #[test]
    fn stop_is_remembered_after_worker_exit_until_completion_is_processed() {
        let (worker, cancel) = crate::runner::Channel::new(|_| {});
        let mut composer = super::Composer {
            cancel: Some(cancel),
            ..Default::default()
        };
        drop(worker);
        composer.stop();
        assert!(*composer.cancel.as_ref().unwrap().borrow());
    }

    #[test]
    fn pending_approval_wakes_the_session_and_stop_drops_the_request() {
        let mut s = session();
        let key = s.selected.clone().unwrap();
        s.composers.get_mut(&key).unwrap().draft = TextEdit::new("run");
        s.send_prompt(&key);
        assert!(s.blocker(&key).is_some());
        s.set_snooze(&key, Some(s.now_ms() + 1000));
        let (answer, mut response) = tokio::sync::oneshot::channel();
        s.turn_update(
            key.clone(),
            1,
            Update::Approval(Approval {
                id: 1,
                prompt: runner::Prompt::Once,
                title: "Run?".into(),
                detail: "test".into(),
                answer,
            }),
        );
        assert!(s.snoozes.until(&key).is_none());
        s.composers.get_mut(&key).unwrap().stop();
        assert!(matches!(
            response.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        ));
        s.turn_update(key.clone(), 1, Update::Finished(Ok(())));
        assert!(!s.running(&key));
    }
}
