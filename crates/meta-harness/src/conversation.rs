use std::collections::{HashMap, VecDeque};
use std::thread;

use agent_history_lib::{Part, Role, SessionOperation, SessionScope, Transcript};
use rune::TextEdit;
use tokio::sync::watch;

use crate::catalog::SessionKey;
use crate::runner::{self, Approval, Channel, Reply, Update};
use crate::state::App;
use crate::workers::Message;

#[derive(Default)]
pub struct Composer {
    pub draft: TextEdit,
    pub status: String,
    pub approvals: VecDeque<Approval>,
    changes: HashMap<String, String>,
    pub answer_input: TextEdit,
    pub error: Option<String>,
    pub preview: Option<Preview>,
    pub cancel: Option<watch::Sender<bool>>,
    generation: u64,
}

pub struct Preview {
    baseline: usize,
    pub prompt: String,
    pub reply: String,
    final_text: bool,
}

impl Preview {
    pub fn new(transcript: &Transcript, prompt: String) -> Self {
        Self {
            baseline: transcript.turns.len(),
            prompt,
            reply: String::new(),
            final_text: false,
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

    pub fn running(&self) -> bool {
        self.cancel.is_some()
    }

    pub fn stop(&mut self) {
        if let Some(cancel) = &self.cancel {
            let _ = cancel.send(true);
            self.approvals.clear();
            self.answer_input = TextEdit::default();
            self.status = "Stopping…".into();
        }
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
        if let Some(approval) = self.approvals.pop_front() {
            let _ = approval.answer.send(reply);
        }
    }
}

impl App {
    pub fn running(&self, key: &SessionKey) -> bool {
        self.composers.get(key).is_some_and(Composer::running)
    }

    pub fn send_prompt(&mut self, key: &SessionKey) {
        if self.scope != SessionScope::Live
            || !self.supports(key, SessionOperation::Continue)
            || self.running(key)
            || self.snoozes.until(key).is_some()
        {
            return;
        }
        let Some(open) = self.open.as_ref().filter(|open| &open.key == key) else {
            return;
        };
        let Some(transcript) = &open.transcript else {
            return;
        };
        let meta = open.meta.clone();
        let composer = self.composers.entry(key.clone()).or_default();
        let prompt = composer.draft.text.clone();
        if prompt.trim().is_empty() {
            return;
        }
        composer.draft = TextEdit::default();
        composer.error = None;
        composer.generation += 1;
        composer.preview = Some(Preview::new(transcript, prompt.clone()));
        let generation = composer.generation;
        let key = key.clone();
        let outbox = self.workers.outbox();
        let emit = move |update| {
            outbox.send(Message::Turn {
                key: key.clone(),
                generation,
                update,
            });
        };
        let (channel, stop) = Channel::new(emit.clone());
        composer.cancel = Some(stop);
        composer.status = "Resuming…".into();
        let history = self.workers.history.clone();
        let demo = self.demo.is_some();
        thread::spawn(move || {
            let result = if demo {
                emit(Update::Text(
                    "Demo only. No agent was contacted and no project files were changed.".into(),
                ));
                Ok(())
            } else {
                runner::run(&history, meta, prompt, channel).map_err(|error| format!("{error:#}"))
            };
            emit(Update::Finished(result));
        });
    }

    pub fn turn_update(&mut self, key: SessionKey, generation: u64, update: Update) -> bool {
        let Some(composer) = self
            .composers
            .get_mut(&key)
            .filter(|c| c.generation == generation && c.running())
        else {
            return false;
        };
        let stopped = composer
            .cancel
            .as_ref()
            .is_some_and(|cancel| *cancel.borrow());
        if stopped && !matches!(update, Update::Finished(_)) {
            return false;
        }
        match update {
            Update::Working(status) => composer.status = status,
            Update::Delta(delta) => {
                if let Some(preview) = &mut composer.preview {
                    if preview.final_text {
                        preview.reply.clear();
                        preview.final_text = false;
                    }
                    preview.reply.push_str(&delta);
                }
                composer.status = "Responding".into();
            }
            Update::Text(text) => {
                if let Some(preview) = &mut composer.preview {
                    preview.reply = text;
                    preview.final_text = true;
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
                }
                composer.approvals.retain(|p| p.id != id);
            }
            Update::Approval(approval) => {
                if approval.answer.is_closed() {
                    return false;
                }
                composer.approvals.push_back(approval);
                self.set_snooze(&key, None);
                if self.selected.as_ref() != Some(&key) {
                    self.toast(
                        "Approval needed",
                        self.catalog.get(&key).map(|entry| entry.title.clone()),
                        false,
                    );
                }
            }
            Update::Finished(result) => {
                composer.cancel = None;
                composer.approvals.clear();
                composer.changes.clear();
                composer.answer_input = TextEdit::default();
                composer.status = if stopped { "Stopped" } else { "" }.into();
                if let Some(error) = result.err().filter(|_| !stopped) {
                    if let Some(preview) = composer.preview.take() {
                        composer.draft = TextEdit::new(preview.prompt);
                    }
                    composer.error = Some(error.clone());
                    self.set_snooze(&key, None);
                    self.toast("Couldn't continue session", Some(error), true);
                }
                self.check_blocker(&key);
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
