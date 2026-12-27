use crate::catalog::{SessionKey, SidebarItem};
use crate::state::App;
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Group {
    pub id: String,
    pub name: String,
}
impl Group {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.id.is_empty()
                && self.id.len() <= 64
                && self
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
            "Invalid group identifier"
        );
        ensure!(
            !self.name.trim().is_empty()
                && self.name.encode_utf16().count() <= 80
                && !self.name.chars().any(char::is_control),
            "Use a group name of 1–80 characters"
        );
        Ok(())
    }
    pub fn key(&self) -> String {
        format!("custom/{}", self.id)
    }
}
impl App {
    pub fn groups(&self) -> BTreeMap<String, String> {
        self.work
            .records
            .values()
            .filter_map(|r| r.group.as_ref())
            .map(|g| (g.name.clone(), g.id.clone()))
            .collect()
    }
    pub fn set_group(&mut self, key: &SessionKey, group: Option<Group>) -> Result<()> {
        if let Some(g) = &group {
            g.validate()?;
            self.collapsed.remove(&g.key());
        }
        self.ensure_composer(key);
        let Some(c) = self.composers.get_mut(key) else {
            anyhow::bail!("Open a live session first.")
        };
        c.record.group = group;
        self.save_draft(key);
        self.rebuild_items();
        Ok(())
    }
    pub fn name_group(&mut self, key: &SessionKey, name: &str) {
        let name = name.trim().to_owned();
        let id = self
            .groups()
            .remove(&name)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        if let Err(e) = self.set_group(key, Some(Group { id, name })) {
            self.toast("Could not group session", Some(e.to_string()), true);
        }
    }
    pub fn group_action(&mut self, group: &str, action: &str) {
        let members: Vec<_> = self
            .catalog
            .live()
            .entries()
            .map(|e| e.key())
            .filter(|k| {
                self.work
                    .records
                    .get(&k.row_key())
                    .and_then(|r| r.group.as_ref())
                    .is_some_and(|g| g.key() == group)
            })
            .collect();
        let wake = self.now_ms() + 3_600_000;
        for key in members {
            match action {
                "star" | "unstar" if self.is_starred(&key) != (action == "star") => {
                    self.toggle_star(&key)
                }
                "snooze" => self.set_snooze(&key, Some(wake)),
                "wake" => self.set_snooze(&key, None),
                "clear" => {
                    if let Err(e) = self.set_group(&key, None) {
                        self.toast("Could not ungroup session", Some(e.to_string()), true)
                    }
                }
                _ => {}
            }
        }
        self.remote.notify(false);
    }
    pub fn drop_session(&mut self, key: &SessionKey, delta: isize) {
        let Some(from) = self.items().iter().position(|i| i.is_session(key)) else {
            return;
        };
        let to = from
            .saturating_add_signed(delta)
            .min(self.items().len() - 1);
        if to == from {
            return;
        }
        let target = match &self.items()[to] {
            SidebarItem::Group { key: k, .. } => {
                let group = self
                    .work
                    .records
                    .values()
                    .filter_map(|r| r.group.as_ref())
                    .find(|g| g.key() == *k)
                    .cloned();
                if let Err(e) = self.set_group(key, group) {
                    self.toast("Could not group session", Some(e.to_string()), true);
                }
                return;
            }
            SidebarItem::Session(target) => target.clone(),
        };
        let group = self
            .work
            .records
            .get(&target.row_key())
            .and_then(|r| r.group.clone());
        let mut keys: Vec<_> = self
            .items()
            .iter()
            .filter_map(|i| {
                if let SidebarItem::Session(k) = i {
                    Some(k.clone())
                } else {
                    None
                }
            })
            .collect();
        let Some(i) = keys.iter().position(|k| k == key) else {
            return;
        };
        let Some(j) = keys.iter().position(|k| k == &target) else {
            return;
        };
        keys.remove(i);
        keys.insert(j, key.clone());
        let ranks = keys
            .into_iter()
            .take(j.max(i) + 1)
            .enumerate()
            .map(|(i, k)| (k, format!("e{i:05}")));
        if let Err(e) = self.set_group(key, group) {
            self.toast("Could not move session", Some(e.to_string()), true);
            return;
        }
        for (k, order) in ranks {
            if self
                .work
                .records
                .get(&k.row_key())
                .and_then(|r| r.order.as_ref())
                == Some(&order)
            {
                continue;
            }

            if let Some(c) = self.composers.get_mut(&k) {
                c.record.order = Some(order);
                self.save_draft(&k);
            } else {
                let mut record = self
                    .work
                    .records
                    .get(&k.row_key())
                    .cloned()
                    .unwrap_or_default();
                record.order = Some(order);
                self.work.set(&k, Some(record));
            }
        }
        self.rebuild_items();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn named_groups_collapse_and_reorder_across_sidebar_modes() {
        let mut s = crate::demo_app(false);
        let a = s.first_visible().unwrap();
        let b = s
            .catalog
            .entries()
            .map(|e| e.key())
            .find(|k| k != &a && s.can_send(k))
            .unwrap();
        s.name_group(&a, "Launch");
        s.name_group(&b, "Launch");
        let g = s.work.records[&a.row_key()].group.clone().unwrap();
        assert_eq!(s.groups().len(), 1);
        s.toggle_group(&g.key());
        assert!(!s.items().iter().any(|i| i.is_session(&a)));
        s.toggle_group(&g.key());
        let first = s.items().iter().position(|i| i.is_session(&a)).unwrap();
        let second = s.items().iter().position(|i| i.is_session(&b)).unwrap();
        s.drop_session(&a, second as isize - first as isize);
        assert!(s.items()[second].is_session(&a));
        s.group_action(&g.key(), "snooze");
        assert!(s.snoozes.until(&a).is_some() && s.snoozes.until(&b).is_some());
        s.group_action(&g.key(), "wake");
        assert!(s.snoozes.until(&a).is_none());
        s.group_action(&g.key(), "clear");
        assert!(s.groups().is_empty());
        assert!(s.work.records[&a.row_key()].group.is_none());
    }
}
