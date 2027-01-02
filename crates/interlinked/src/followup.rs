//! Predictions live with the composer. Only an accepted suggestion becomes a draft.
pub mod generator;

use agent_history_lib::{Harness, Part, Role, Settings, Transcript};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::catalog::SessionKey;
use crate::conversation::Composer;
use crate::state::{App, SETTINGS_SECTION};
use crate::workers::Message;
use crate::workspace::Draft;

const SETTING: &str = "follow_up_suggestions";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Model {
    #[default]
    Luna,
    Haiku,
    SameProvider,
    OnDevice,
    Off,
}

impl Model {
    pub const ALL: [Self; 5] = [
        Self::Luna,
        Self::Haiku,
        Self::SameProvider,
        Self::OnDevice,
        Self::Off,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Luna => "Luna",
            Self::Haiku => "Haiku",
            Self::SameProvider => "Match",
            Self::OnDevice => "On device",
            Self::Off => "Off",
        }
    }

    pub fn resolve(self, harness: Harness) -> Option<Self> {
        match (self, harness) {
            (Self::SameProvider, Harness::Codex) => Some(Self::Luna),
            (Self::SameProvider, Harness::Claude) => Some(Self::Haiku),
            (Self::SameProvider | Self::Off, _) => None,
            (model, _) => Some(model),
        }
    }
}

#[derive(Default)]
pub struct Preferences {
    pub model: Model,
    pub status: Option<&'static str>,
}

impl Preferences {
    pub fn load(settings: &Settings) -> Self {
        let model = settings
            .section(SETTINGS_SECTION)
            .remove(SETTING)
            .map(|v| serde_json::from_value(v).unwrap_or(Model::Off))
            .unwrap_or_default();
        Self {
            model,
            status: None,
        }
    }

    pub fn detail(&self) -> &'static str {
        match self.model {
            Model::Luna => "Codex Luna suggests a prompt after each reply and titles the ideas you capture. This uses your Mac’s Codex quota and sends recent messages, including those from remote Sessions, and the text of the idea.",
            Model::Haiku => "Claude Haiku suggests a prompt after each reply and titles the ideas you capture. This uses your Mac’s Claude quota and sends recent messages, including those from remote Sessions, and the text of the idea.",
            Model::SameProvider => "Match the Session’s provider, or the Board’s default agent when titling an idea. Recent messages and ideas go to Codex Luna or Claude Haiku using this Mac’s account. Other providers are skipped.",
            Model::OnDevice => "Use Apple Intelligence on this Mac only. Suggestions and card titles pause when the model is unavailable.",
            Model::Off => "Don’t suggest prompts or write card titles. The first line of an idea becomes its title.",
        }
    }
}

#[derive(Serialize)]
pub struct Excerpt {
    role: Role,
    text: String,
}

fn excerpt(role: Role, text: &str, limit: usize) -> Option<Excerpt> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let start = text
        .char_indices()
        .rev()
        .nth(limit)
        .map_or(0, |(i, c)| i + c.len_utf8());
    Some(Excerpt {
        role,
        text: text[start..].to_string(),
    })
}

#[derive(Default)]
pub enum FollowUp {
    #[default]
    None,
    Collecting(Vec<Excerpt>),
    Pending {
        id: Uuid,
        _cancel: oneshot::Sender<()>,
    },
    Ready(Uuid, String),
}

impl FollowUp {
    pub fn begin(transcript: &Transcript, draft: &Draft) -> Self {
        let Some(prompt) = excerpt(Role::User, &draft.text, 800).filter(|_| draft.phone.is_none())
        else {
            return Self::None;
        };
        let mut messages: Vec<_> = transcript
            .turns
            .iter()
            .rev()
            .take(8)
            .filter_map(|turn| {
                turn.parts.iter().rev().find_map(|part| match part {
                    Part::Text { text, .. } => excerpt(turn.role, text, 480),
                    _ => None,
                })
            })
            .take(2)
            .collect();
        messages.reverse();
        messages.push(prompt);
        Self::Collecting(messages)
    }

    pub fn edited(&mut self) {
        if !matches!(self, Self::Collecting(_)) {
            *self = Self::None;
        }
    }
}

impl Composer {
    fn accepts_suggestion(&self) -> bool {
        self.draft.text.is_empty()
            && self.record.draft.empty()
            && self.record.queue.is_empty()
            && self.record.buffers.is_empty()
            && self.record.steering.is_none()
            && self.suggestions.is_empty()
            && self.approvals.is_empty()
            && self.error.is_none()
            && !self.restoring
            && !self.disconnected
            && !self.stopping()
    }

    pub fn suggestion(&self) -> Option<(Uuid, &str)> {
        match &self.follow_up {
            FollowUp::Ready(id, text)
                if self.accepts_suggestion() && (!self.running() || self.waiting_for_agents()) =>
            {
                Some((*id, text))
            }
            _ => None,
        }
    }
}

impl App {
    pub fn track_steering(&mut self, key: &SessionKey) {
        if self.followups.model == Model::Off {
            return;
        }
        let Some(c) = self.composers.get_mut(key) else {
            return;
        };
        let transcript = self
            .open
            .as_ref()
            .filter(|o| o.key == *key)
            .and_then(|o| o.transcript.as_deref());
        if let (Some(t), Some(draft)) = (transcript, &c.record.steering) {
            c.follow_up = FollowUp::begin(t, draft);
        }
    }

    pub fn choose_follow_up(&mut self, model: Model) {
        if let Err(e) = self.settings.update_section(SETTINGS_SECTION, |values| {
            values.insert(SETTING.into(), serde_json::json!(model));
        }) {
            self.toast(
                "Couldn’t save follow-up settings",
                Some(e.to_string()),
                true,
            );
            return;
        }
        for c in self.composers.values_mut() {
            c.follow_up = FollowUp::None;
        }
        self.boards.titles = Default::default();
        self.followups = Preferences {
            model,
            status: None,
        };
        self.check_on_device();
    }

    pub fn check_on_device(&mut self) {
        if self.demo.is_some() || self.followups.model != Model::OnDevice {
            return;
        }
        let out = self.workers.outbox();
        let profile = self.service.profile;
        std::thread::spawn(move || {
            out.send(Message::DeviceModel(profile, generator::availability()));
        });
    }

    pub fn use_suggestion(&mut self, key: &SessionKey, id: Uuid, accept: bool) -> bool {
        if self.selected.as_ref() != Some(key) || !self.can_send(key) {
            return false;
        }
        let Some(c) = self.composers.get_mut(key) else {
            return false;
        };
        if !matches!(c.suggestion(), Some((current, _)) if current == id) {
            return false;
        }
        if let FollowUp::Ready(_, text) = std::mem::take(&mut c.follow_up) {
            if accept {
                self.insert_text(key, &text);
            }
            self.focus_prompt(key);
        }
        true
    }

    pub fn request_suggestion(&mut self, key: &SessionKey, harness: Harness) {
        let Some(model) = self.followups.model.resolve(harness) else {
            return;
        };
        let Some(c) = self.composers.get_mut(key) else {
            return;
        };
        if !matches!(c.follow_up, FollowUp::Collecting(_)) || c.restoring {
            return;
        }
        let FollowUp::Collecting(mut messages) = std::mem::take(&mut c.follow_up) else {
            return;
        };
        if !c.accepts_suggestion() {
            return;
        }
        let Some(reply) = c
            .preview
            .as_ref()
            .and_then(|p| excerpt(Role::Assistant, &p.reply, 1600))
        else {
            return;
        };
        messages.push(reply);
        let id = Uuid::new_v4();
        let (cancel, cancelled) = oneshot::channel();
        c.follow_up = FollowUp::Pending {
            id,
            _cancel: cancel,
        };
        let out = self.workers.outbox();
        if self.demo.is_some() {
            out.send(Message::FollowUp(
                id,
                Ok(Some("Show me how to verify this change.".into())),
            ));
            return;
        }
        let roots = self.roots.clone();
        std::thread::spawn(move || {
            let input = serde_json::json!(messages).to_string();
            let result =
                generator::generate(model, generator::NEXT_MESSAGE, &roots, input, cancelled);
            out.send(Message::FollowUp(id, result));
        });
    }

    pub fn receive_suggestion(
        &mut self,
        id: Uuid,
        result: Result<Option<String>, &'static str>,
    ) -> bool {
        // Promotion from a new draft to its native Session can change the key in flight.
        let Some(c) = self
            .composers
            .values_mut()
            .find(|c| matches!(c.follow_up, FollowUp::Pending {id: current, ..} if current == id))
        else {
            return false;
        };
        self.followups.status = result.as_ref().err().copied();
        c.follow_up = match result {
            Ok(Some(text)) if c.accepts_suggestion() => FollowUp::Ready(id, text),
            _ => FollowUp::None,
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{conversation::Preview, runner::Update};
    use rune::{Key, KeyEvent, Mods};
    use tokio::sync::watch;

    fn session() -> App {
        let mut s = crate::demo_app(false);
        crate::scenes::open(&mut s, "Fix flaky webhook");
        s
    }

    fn turn(s: &mut App, key: &SessionKey) {
        let c = s.composers.get_mut(key).unwrap();
        c.cancel = Some(watch::channel(false).0);
        c.generation = 17;
        let draft = Draft {
            text: "Verify the fix".into(),
            ..Default::default()
        };
        c.follow_up = FollowUp::begin(&Transcript::default(), &draft);
        c.preview = Some(Preview::new(&Transcript::default(), draft.text));
        assert!(s.turn_update(key.clone(), 17, Update::Text("The test passed.".into())));
    }

    #[test]
    fn suggestion_settings_use_luna_by_default_and_match_only_supported_providers() {
        let mut s = session();
        assert_eq!(s.followups.model, Model::Luna);
        for model in Model::ALL {
            s.choose_follow_up(model);
            s.save_view_settings();
            assert_eq!(Preferences::load(&s.settings).model, model);
        }
        assert_eq!(
            Model::SameProvider.resolve(Harness::Claude),
            Some(Model::Haiku)
        );
        assert_eq!(
            Model::SameProvider.resolve(Harness::Codex),
            Some(Model::Luna)
        );
        assert_eq!(Model::SameProvider.resolve(Harness::Antigravity), None);
        assert_eq!(Model::Luna.resolve(Harness::Claude), Some(Model::Luna));
        assert_eq!(Model::Haiku.resolve(Harness::Codex), Some(Model::Haiku));
        assert_eq!(
            Model::OnDevice.resolve(Harness::Antigravity),
            Some(Model::OnDevice)
        );
        assert_eq!(Model::Off.resolve(Harness::Codex), None);
    }

    #[test]
    fn suggestion_excerpt_is_bounded_and_excludes_thinking_notices_and_attachments() {
        let mut t = Transcript::default();
        for (role, text) in [
            (Role::Assistant, "old"),
            (Role::User, "first"),
            (Role::Assistant, "second"),
        ] {
            t.turns.push(agent_history_lib::Turn {
                key: text.into(),
                role,
                model: None,
                timestamp_ms: None,
                parts: vec![
                    Part::Text {
                        key: "t".into(),
                        text: text.into(),
                    },
                    Part::Thinking {
                        key: "h".into(),
                        text: "secret".into(),
                    },
                    Part::Notice {
                        key: "n".into(),
                        text: "notice".into(),
                    },
                ],
            });
        }
        let draft = Draft {
            text: "世".repeat(900),
            files: vec!["private.png".into()],
            ..Default::default()
        };
        let FollowUp::Collecting(context) = FollowUp::begin(&t, &draft) else {
            panic!()
        };
        assert_eq!(
            serde_json::to_value(context).unwrap(),
            serde_json::json!([
                {"role":"user","text":"first"}, {"role":"assistant","text":"second"},
                {"role":"user","text":"世".repeat(800)}
            ])
        );
    }

    #[test]
    fn suggestion_after_parent_reply_stays_with_session_and_is_created_only_once() {
        let mut s = session();
        let key = s.selected.clone().unwrap();
        turn(&mut s, &key);
        s.turn_update(key.clone(), 17, Update::Settled);
        let FollowUp::Pending { id, .. } = s.composers[&key].follow_up else {
            panic!()
        };
        s.turn_update(key.clone(), 17, Update::Settled);
        s.turn_update(key.clone(), 17, Update::Finished(Ok(())));
        crate::scenes::open(&mut s, "Retry billing client");
        s.drain();
        let (actual, _) = s.composers[&key].suggestion().unwrap();
        assert_eq!(actual, id);
        assert!(!s.use_suggestion(&key, id, true));
        let other = s.selected.as_ref().unwrap();
        assert!(s.composers[other].suggestion().is_none());
        assert!(s.composers[&key].record.draft.empty());
        s.select(key.clone());
        assert!(s.use_suggestion(&key, id, true));
        assert!(!s.use_suggestion(&key, id, true));
        assert!(!s.running(&key));
        assert_eq!(
            s.composers[&key].record.draft.text,
            "Show me how to verify this change."
        );
    }

    #[test]
    fn suggestion_skips_failed_stopped_queued_replayed_and_disabled_turns() {
        for case in [
            "failed", "stopped", "queued", "replayed", "disabled", "draft",
        ] {
            let mut s = session();
            let key = s.selected.clone().unwrap();
            turn(&mut s, &key);
            match case {
                "stopped" => s.composers.get_mut(&key).unwrap().stop(),
                "queued" => {
                    let c = s.composers.get_mut(&key).unwrap();
                    c.paused = true;
                    c.record.queue.push_back(Draft {
                        text: "queued".into(),
                        ..Default::default()
                    });
                }
                "replayed" => {
                    s.composers.get_mut(&key).unwrap().rejoining = true;
                    s.turn_update(key.clone(), 17, Update::Restoring);
                    s.turn_update(key.clone(), 17, Update::Settled);
                }
                "disabled" => s.choose_follow_up(Model::Off),
                "draft" => s.insert_text(&key, "Keep editing"),
                _ => {}
            }
            let result = if case == "failed" {
                Err("failure".to_owned())
            } else {
                Ok(())
            };
            s.turn_update(key.clone(), 17, Update::Finished(result));
            s.drain();
            assert!(s.composers[&key].suggestion().is_none(), "{case}");
        }
    }

    #[test]
    fn suggestion_new_input_or_model_change_invalidates_inflight_result() {
        for change in [true, false] {
            let mut s = session();
            let key = s.selected.clone().unwrap();
            turn(&mut s, &key);
            s.turn_update(key.clone(), 17, Update::Finished(Ok(())));
            let FollowUp::Pending { id, .. } = s.composers[&key].follow_up else {
                panic!()
            };
            if change {
                s.choose_follow_up(Model::Haiku);
            } else {
                s.insert_text(&key, "Keep editing");
            }
            assert!(!s.receive_suggestion(id, Ok(Some("Late".into()))));
            s.drain();
            let c = &s.composers[&key];
            assert!(c.suggestion().is_none());
            assert_eq!(c.draft.text, if change { "" } else { "Keep editing" });
        }
    }

    #[test]
    fn suggestion_tab_and_click_fill_the_draft_escape_dismisses_and_return_never_sends_it() {
        for action in ["tab", "escape", "click", "dismiss", "return", "typing"] {
            let mut rt = rune::App::new(crate::spec(session))
                .headless_runtime((1024., 740.), rune::Env::new(true, 1.));
            let key = rt.state.selected.clone().unwrap();
            rt.update(|s, _| {
                s.focus_prompt(&key);
                s.composers.get_mut(&key).unwrap().follow_up =
                    FollowUp::Ready(Uuid::new_v4(), "Run tests.".into());
            });
            for _ in 0..8 {
                rt.frame(1. / 60.);
            }
            rt.settle_all();
            assert!(rt.presented("accept-follow-up").is_some());
            match action {
                "click" | "dismiss" => {
                    let button = if action == "click" {
                        "accept-follow-up"
                    } else {
                        "dismiss-follow-up"
                    };
                    let [x, y, w, h] = rt.to_window(rt.presented(button).unwrap().0);
                    rt.pointer_down(x + w / 2., y + h / 2.);
                    rt.pointer_up(x + w / 2., y + h / 2.);
                }
                _ => {
                    let k = match action {
                        "tab" => Key::Tab,
                        "escape" => Key::Escape,
                        "typing" => Key::Text("mine".into()),
                        _ => Key::Enter,
                    };
                    rt.key(KeyEvent {
                        key: k,
                        mods: Mods::default(),
                    });
                }
            }
            rt.frame(1. / 60.);
            let c = &rt.state.composers[&key];
            assert!(
                !c.running() && c.record.queue.is_empty() && c.generation == 0,
                "{action}"
            );
            assert_eq!(
                c.record.draft.text,
                match action {
                    "tab" | "click" => "Run tests.",
                    "typing" => "mine",
                    _ => "",
                },
                "{action}"
            );
            if action != "return" {
                assert!(c.suggestion().is_none(), "{action}");
            }
        }
    }
}
