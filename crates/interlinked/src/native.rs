use agent_history_lib::{Part, Role};
use serde_json::json;

use crate::catalog::SessionKey;
use crate::state::App;
use crate::workspace::Panel;

#[derive(Default)]
pub struct Voice {
    pub recording: Option<Recording>,
    pub error: Option<String>,
}

pub struct Recording {
    pub token: u64,
    pub key: SessionKey,
    pub status: String,
    pub partial: String,
}

pub struct Event {
    pub token: u64,
    pub kind: String,
    pub value: String,
}

pub fn id() -> u64 {
    uuid::Uuid::new_v4().as_u128() as u64
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{c_char, CStr, CString};
    use std::sync::{Mutex, OnceLock};

    use super::Event;
    use crate::workers::{Message, Outbox};

    static WINDOW: OnceLock<rune::WindowHandle> = OnceLock::new();
    static EVENTS: Mutex<Option<Outbox>> = Mutex::new(None);

    extern "C" {
        fn interlinked_setup(deliver: extern "C" fn(u64, *const c_char, *const c_char));
        fn interlinked_authorize(profile: u64);
        fn interlinked_notify(
            profile: u64,
            session: *const c_char,
            title: *const c_char,
            body: *const c_char,
        );
        fn interlinked_dictate(token: u64);
        fn interlinked_stop_voice(token: u64, cancel: bool);
        fn interlinked_speak(text: *const c_char);
    }

    extern "C" fn deliver(token: u64, kind: *const c_char, value: *const c_char) {
        // The native callback lends both UTF-8 strings only until this function returns.
        let copy = |ptr| {
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        };
        if let Ok(out) = EVENTS.lock() {
            if let Some(out) = out.as_ref() {
                out.send(Message::Native(Event {
                    token,
                    kind: copy(kind),
                    value: copy(value),
                }));
            }
        }
    }

    pub fn setup(out: Outbox) {
        if let Ok(mut route) = EVENTS.lock() {
            *route = Some(out);
        }
        unsafe {
            interlinked_setup(deliver);
        }
    }

    pub fn ready(handle: &rune::WindowHandle) {
        let _ = WINDOW.set(handle.clone());
    }
    pub fn show() {
        if let Some(window) = WINDOW.get() {
            window.open();
        }
    }
    pub fn authorize(id: u64) {
        unsafe { interlinked_authorize(id) }
    }
    pub fn dictate(token: u64) {
        unsafe { interlinked_dictate(token) }
    }
    pub fn stop(token: u64, cancel: bool) {
        unsafe { interlinked_stop_voice(token, cancel) }
    }
    pub fn speak(text: &str) {
        if let Ok(text) = CString::new(text) {
            unsafe { interlinked_speak(text.as_ptr()) }
        }
    }
    pub fn notify(id: u64, key: &str, title: &str, body: &str) {
        if let (Ok(key), Ok(title), Ok(body)) =
            (CString::new(key), CString::new(title), CString::new(body))
        {
            unsafe {
                interlinked_notify(id, key.as_ptr(), title.as_ptr(), body.as_ptr());
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod mac {
    pub fn setup(_: crate::workers::Outbox) {}
    pub fn ready(_: &rune::WindowHandle) {}
    pub fn show() {}
    pub fn authorize(_: u64) {}
    pub fn dictate(_: u64) {}
    pub fn stop(_: u64, _: bool) {}
    pub fn speak(_: &str) {}
    pub fn notify(_: u64, _: &str, _: &str, _: &str) {}
}

pub use mac::ready;

impl App {
    pub fn setup_native(&self) {
        if self.demo.is_none() {
            mac::setup(self.workers.outbox());
        }
    }

    fn set_alerts(&mut self, enabled: bool) {
        if let Err(e) = self.settings.update_section("service", |v| {
            v.insert("alerts".into(), json!(enabled));
        }) {
            self.toast(
                "Couldn't save notification settings",
                Some(e.to_string()),
                true,
            );
            return;
        }
        self.service.alerts = enabled;
    }

    pub fn toggle_alerts(&mut self) {
        if self.demo.is_some() || !cfg!(target_os = "macos") {
            self.toast("Notifications require the Mac app", None, true);
        } else if self.service.alerts {
            self.set_alerts(false);
        } else if !self.service.requesting {
            self.service.requesting = true;
            mac::authorize(self.service.profile);
        }
    }

    pub fn notify_session(&self, key: &SessionKey, title: &str) {
        if self.service.alerts && self.demo.is_none() {
            let body = self
                .catalog
                .get(key)
                .map(|e| e.title.as_str())
                .unwrap_or("Open Interlinked");
            mac::notify(self.service.profile, &key.row_key(), title, body);
        }
    }

    pub fn show_voice(&mut self) {
        self.voice.error = None;
        self.panel = Some(Panel::Voice);
    }

    pub fn dictate(&mut self) {
        let Some(key) = self
            .selected
            .clone()
            .filter(|k| self.can_send(k) && self.composers.contains_key(k))
        else {
            self.voice.error = Some("Open a live session to dictate a draft.".into());
            return;
        };
        if self.demo.is_some() || !cfg!(target_os = "macos") {
            self.voice.error = Some("Dictation requires the Mac app.".into());
            return;
        }
        if self.voice.recording.is_some() {
            return;
        }
        let token = id();
        self.voice.error = None;
        self.voice.recording = Some(Recording {
            token,
            key,
            status: "Preparing microphone…".into(),
            partial: String::new(),
        });
        mac::dictate(token);
    }

    pub fn stop_voice(&mut self, cancel: bool) {
        let Some(r) = &mut self.voice.recording else {
            return;
        };
        if self.demo.is_none() {
            mac::stop(r.token, cancel);
        }
        if cancel {
            self.voice.recording = None;
        } else {
            r.status = "Transcribing…".into();
        }
    }

    pub fn read_aloud(&mut self) {
        if self.demo.is_some() || !cfg!(target_os = "macos") {
            self.voice.error = Some("Read aloud requires the Mac app.".into());
            return;
        }
        let Some(open) = &self.open else { return };
        let preview = self
            .composers
            .get(&open.key)
            .and_then(|c| c.preview.as_ref())
            .map(|p| p.reply.as_str())
            .filter(|t| !t.is_empty());
        let reply = preview.map(str::to_owned).or_else(|| {
            open.transcript
                .as_ref()?
                .turns
                .iter()
                .rev()
                .filter(|t| t.role == Role::Assistant)
                .find_map(|turn| {
                    let text = turn
                        .parts
                        .iter()
                        .filter_map(|p| match p {
                            Part::Text { text, .. } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    (!text.is_empty()).then_some(text)
                })
        });
        if let Some(text) = reply {
            self.voice.error = None;
            mac::speak(&text.chars().take(20000).collect::<String>());
        } else {
            self.voice.error = Some("No reply to read yet.".into());
        }
    }

    pub fn silence(&self) {
        if self.demo.is_none() {
            mac::speak("");
        }
    }

    pub fn native_event(&mut self, Event { kind, value, token }: Event) {
        if kind.starts_with("browser-") {
            self.browser_native(token, &kind, &value);
            return;
        }
        if token == self.service.profile {
            match kind.as_str() {
                "open" => {
                    mac::show();
                    if self.source_pinned() {
                        self.toast(
                            "Finish in Source control before switching sessions",
                            None,
                            false,
                        );
                        return;
                    }
                    let key = self
                        .catalog
                        .entries()
                        .map(|e| e.key())
                        .find(|k| k.row_key() == value);
                    if let Some(key) = key {
                        self.panel = None;
                        self.select(key);
                    } else {
                        self.panel = Some(Panel::Activity);
                    }
                }
                "jiraSaved" => self.jira_token_saved(None),
                "jiraError" => self.jira_token_saved(Some(value)),
                "authorized" | "denied" => {
                    self.service.requesting = false;
                    self.set_alerts(kind == "authorized");
                    if kind == "denied" {
                        self.toast("Notifications unavailable", Some(value), true);
                    } else if self.service.alerts {
                        self.toast("Notifications enabled", None, false);
                    }
                }
                _ => {}
            }
            return;
        }
        let Some(r) = self.voice.recording.as_mut().filter(|r| r.token == token) else {
            return;
        };
        match kind.as_str() {
            "listening" => r.status = "Listening…".into(),
            "partial" => r.partial = value,
            "dictated" => {
                let key = r.key.clone();
                self.voice.recording = None;
                if value.trim().is_empty() {
                    self.voice.error = Some("No speech detected.".into());
                    return;
                }
                if self.composers.contains_key(&key) {
                    self.insert_text(&key, &value);
                    if matches!(self.panel, Some(Panel::Voice)) {
                        self.panel = None;
                    }
                    if self.selected.as_ref() != Some(&key) {
                        self.toast("Added dictation to the original draft", None, false);
                    }
                } else {
                    self.voice.error =
                        Some(format!("Session unavailable. Your dictation was {value}"));
                }
            }
            "voiceError" => {
                self.voice.recording = None;
                self.voice.error = Some(value);
            }
            "cancelled" => self.voice.recording = None,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app() -> App {
        let mut s = crate::demo_app(false);
        crate::scenes::open(&mut s, "Fix flaky webhook");
        s.voice.recording = Some(Recording {
            token: 2,
            key: s.selected.clone().unwrap(),
            status: "Listening".into(),
            partial: String::new(),
        });
        s
    }
    fn event(token: u64, kind: &str) -> Event {
        Event {
            token,
            kind: kind.into(),
            value: "Run the tests".into(),
        }
    }

    #[test]
    fn speech_is_inserted_once_into_the_original_draft_without_sending() {
        let mut s = app();
        let key = s.selected.clone().unwrap();
        s.native_event(event(2, "partial"));
        assert!(s.composers[&key].draft.text.is_empty());
        crate::scenes::open(&mut s, "Retry billing client");
        s.native_event(event(1, "dictated"));
        s.native_event(event(2, "dictated"));
        s.native_event(event(2, "dictated"));
        assert_eq!(s.composers[&key].draft.text, "Run the tests");
        assert!(!s.running(&key));
        assert!(s.composers[s.selected.as_ref().unwrap()]
            .draft
            .text
            .is_empty());
    }

    #[test]
    fn cancelled_speech_and_prior_profile_permissions_are_ignored() {
        let mut s = app();
        s.stop_voice(true);
        s.native_event(event(2, "dictated"));
        assert!(s.composers[s.selected.as_ref().unwrap()]
            .draft
            .text
            .is_empty());
        s.native_event(event(1, "authorized"));
        assert!(!s.service.alerts);
        s.native_event(event(s.service.profile, "authorized"));
        assert!(s.service.alerts);
        s.native_event(event(s.service.profile, "denied"));
        assert!(!s.service.alerts);
    }
}
