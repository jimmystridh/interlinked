use agent_history_lib::{SessionScope, Settings};
use chrono::{DateTime, Days, Local, TimeZone};
use rune::{PopupAnchor, PopupItem, PopupMenu, Tx};
use serde_json::{json, Map, Value};

use crate::catalog::SessionKey;
use crate::state::App;

const SECTION: &str = "snoozed_until";

pub struct Snoozes {
    deadlines: Map<String, Value>,
    pub showing: bool,
}

impl Snoozes {
    pub fn load(settings: &Settings, now: i64) -> Self {
        let mut deadlines = settings.section(SECTION);
        deadlines.retain(|_, ms| ms.as_i64().is_some_and(|ms| ms > now));
        Self {
            deadlines,
            showing: false,
        }
    }

    pub fn next_wake(&self) -> Option<i64> {
        self.deadlines.values().filter_map(Value::as_i64).min()
    }

    pub fn until(&self, key: &SessionKey) -> Option<i64> {
        self.deadlines.get(&key.row_key())?.as_i64()
    }

    pub fn visible(&self, key: &SessionKey) -> bool {
        self.showing == self.until(key).is_some()
    }
}

pub fn wake_label(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .map(|time| {
            time.with_timezone(&Local)
                .format("%a %b %-d, %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

pub fn menu(now: i64) -> PopupMenu {
    let mut menu = PopupMenu::new();
    for (name, minutes) in [("15 minutes", 15), ("1 hour", 60), ("3 hours", 180)] {
        menu = menu.item(PopupItem::new(
            format!("snooze:{}", now + minutes * 60_000),
            name,
        ));
    }
    let today = Local.timestamp_millis_opt(now).unwrap().date_naive();
    for (label, days) in [("Tomorrow at 09:00", 1), ("In a week at 09:00", 7)] {
        let date = today + Days::new(days);
        if let Some(time) = Local
            .from_local_datetime(&date.and_hms_opt(9, 0, 0).unwrap())
            .earliest()
        {
            menu = menu.item(PopupItem::new(
                format!("snooze:{}", time.timestamp_millis()),
                label,
            ));
        }
    }
    menu
}

pub fn choose(s: &mut App, key: SessionKey, anchor: PopupAnchor, tx: &mut Tx) {
    if s.scope != SessionScope::Live {
        return;
    }
    if s.snoozes.until(&key).is_some() {
        s.set_snooze(&key, None);
    } else {
        tx.popup_menu(menu(s.now_ms()), anchor, move |s: &mut App, picked, tx| {
            if let Some(picked) = picked {
                crate::actions::perform(s, &key, picked, tx);
            }
        });
    }
}

impl App {
    pub fn toggle_snoozed(&mut self) {
        self.snoozes.showing = !self.snoozes.showing;
        self.rebuild_items();
        self.select_in_place_of_gone(None);
    }

    pub fn set_snooze(&mut self, key: &SessionKey, until: Option<i64>) {
        if until == self.snoozes.until(key) {
            return;
        }
        let now = self.now_ms();
        if let Some(until) = until {
            if self.catalog.live().get(key).is_none()
                || until <= now
                || self
                    .composers
                    .get(key)
                    .is_some_and(|c| !c.approvals.is_empty())
            {
                self.toast(
                    "Can't snooze this session",
                    Some("Check the wake time and any pending approvals.".into()),
                    true,
                );
                return;
            }
        }
        let result = self.settings.update_section(SECTION, |values| {
            values.retain(|_, ms| ms.as_i64().is_some_and(|ms| ms > now));
            if let Some(ms) = until {
                values.insert(key.row_key(), json!(ms));
            } else {
                values.remove(&key.row_key());
            }
        });
        if let Err(error) = result {
            self.toast("Couldn't save snooze", Some(error.to_string()), true);
            return;
        }
        let at = self.selected_position();
        self.snoozes = Snoozes {
            showing: self.snoozes.showing,
            ..Snoozes::load(&self.settings, now)
        };
        self.rebuild_items();
        if self.selected.as_ref() == Some(key)
            && !self.snoozes.visible(key)
            && self.scope == SessionScope::Live
        {
            self.select_in_place_of_gone(at);
        }
        if let Some(ms) = until {
            self.toast("Snoozed", Some(wake_label(ms)), false);
        } else {
            self.drain_queues();
        }
    }

    pub fn wake_due(&mut self) -> bool {
        let now = self.now_ms();
        if self.snoozes.next_wake().is_none_or(|ms| ms > now) {
            return false;
        }
        let waking: Vec<_> = self
            .catalog
            .live()
            .entries()
            .map(|e| e.key())
            .filter(|key| self.snoozes.until(key).is_some_and(|ms| ms <= now))
            .collect();
        for key in &waking {
            self.notify_session(key, "Snooze ended");
        }
        self.snoozes
            .deadlines
            .retain(|_, ms| ms.as_i64().is_some_and(|ms| ms > now));
        self.rebuild_items();
        if self.snoozes.showing
            && self
                .selected
                .as_ref()
                .is_some_and(|key| !self.snoozes.visible(key))
        {
            self.select_in_place_of_gone(None);
        }
        self.drain_queues();
        if waking.is_empty() {
            self.toast("Snooze ended", Some("Back in Sessions".into()), false);
        }
        for key in &waking {
            let title = self.catalog.any(key).map(|e| e.title.clone());
            self.session_toast(key, "Snooze ended", title, false);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snoozed_sessions_leave_the_list_survive_restart_and_wake_at_the_deadline() {
        let mut s = crate::demo_app(false);
        let key = s.selected.clone().unwrap();
        let wake = s.now_ms() + 1000;
        s.set_snooze(&key, Some(wake));
        assert!(!s.items().iter().any(|item| item.is_session(&key)));
        assert_ne!(s.selected.as_ref(), Some(&key));
        s.snoozes = Snoozes::load(&s.settings, wake - 1);
        assert_eq!(s.snoozes.until(&key), Some(wake));
        s.toggle_snoozed();
        assert_eq!(s.selected.as_ref(), Some(&key));
        s.fixed_now_ms = Some(wake);
        s.tick(1.0);
        assert!(s.items().is_empty());
        assert_eq!(s.snoozes.until(&key), None);
        s.toggle_snoozed();
        assert!(s.items().iter().any(|item| item.is_session(&key)));
        assert!(Snoozes::load(&s.settings, wake).until(&key).is_none());
    }

    #[test]
    fn manual_wake_and_search_keep_the_open_session_in_the_right_list() {
        let mut s = crate::demo_app(false);
        let key = s.selected.clone().unwrap();
        s.set_snooze(&key, Some(s.now_ms() + 3600000));
        s.open_palette();
        let palette = s.palette.as_mut().unwrap();
        palette.edit = rune::TextEdit::new(key.id.clone());
        s.update_palette();
        assert_eq!(s.pick_palette(0), Some(key.clone()));
        assert!(s.snoozes.showing);
        s.set_snooze(&key, None);
        assert!(Snoozes::load(&s.settings, s.now_ms()).until(&key).is_none());
        assert!(s.items().is_empty());
    }
}
