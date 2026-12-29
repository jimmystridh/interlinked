use agent_history_lib::{SessionScope, Settings};
use rune::Tx;
use serde_json::json;

use crate::state::App;

const SECTION: &str = "service";

#[derive(Default)]
pub struct Service {
    pub menu: crate::status_menu::Menu,
    pub background: bool,
    pub configuring: bool,
    pub alerts: bool,
    pub requesting: bool,
    pub profile: u64,
}

impl Service {
    pub fn load(settings: &Settings) -> Self {
        let values = settings.section(SECTION);
        Self {
            profile: crate::native::id(),
            menu: Default::default(),
            requesting: false,
            configuring: false,
            alerts: values
                .get("alerts")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            background: values
                .get("background")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        }
    }
}

impl App {
    pub fn toggle_background(&mut self) {
        if self.service.configuring {
            return;
        }
        let enabled = !self.service.background;
        if self.demo.is_none() {
            self.service.configuring = true;
            let out = self.workers.outbox();
            let settings = self.settings.clone();
            std::thread::spawn(move || {
                let result = crate::background::configure(enabled).and_then(|_| {
                    settings
                        .update_section(SECTION, |v| {
                            v.insert("background".into(), json!(enabled));
                        })
                        .map_err(Into::into)
                });
                out.send(crate::workers::Message::Background(
                    enabled,
                    result.map_err(|e| format!("{e:#}")),
                ));
            });
            return;
        }
        if let Err(e) = self.settings.update_section(SECTION, |v| {
            v.insert("background".into(), json!(enabled));
        }) {
            self.toast(
                "Couldn't save background settings",
                Some(e.to_string()),
                true,
            );
            return;
        }
        self.service.background = enabled;
    }
}

pub fn close(s: &mut App, tx: &mut Tx) -> rune::CloseResponse {
    s.stop_voice(true);
    s.silence();
    if !s.service.background || s.demo.is_some() {
        tx.quit();
    } else if s.scope == SessionScope::Archive {
        s.set_scope(SessionScope::Live);
    }
    rune::CloseResponse::Close
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn background_is_opt_in_and_saved_to_the_profile() {
        let mut s = crate::demo_app(false);
        assert!(!s.service.background);
        s.toggle_background();
        assert!(Service::load(&s.settings).background);
        s.toggle_background();
        assert!(!Service::load(&s.settings).background);
    }

    #[test]
    fn poll_delivers_turn_completions_without_rendering() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .keep_running()
            .headless_runtime((1200., 820.), rune::Env::new(true, 1.));
        rt.update(|s, _| {
            crate::scenes::open(s, "Fix flaky webhook");
            let key = s.selected.clone().unwrap();
            s.insert_text(&key, "Demo turn");
            s.send_prompt(&key);
            assert!(s.running(&key));
        });
        let start = std::time::Instant::now();
        loop {
            rt.update(|s, tx| {
                crate::poll(s, 0., tx);
            });
            let s = &rt.state;
            let c = &s.composers[s.selected.as_ref().unwrap()];
            if !c.running() {
                assert!(c.preview.as_ref().unwrap().reply.contains("Demo only"));
                break;
            }
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
