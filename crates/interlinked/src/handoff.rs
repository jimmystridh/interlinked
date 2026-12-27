use crate::catalog::{Entry, SessionKey};
use agent_history_lib::{Harness, Settings};
use anyhow::{ensure, Result};
pub use interlinked_host::handoff::*;
use std::collections::HashMap;
const LINKS: &str = "paired_sessions";
#[derive(Default)]
pub struct Pairs {
    roots: HashMap<SessionKey, Pair>,
    aliases: HashMap<SessionKey, SessionKey>,
}

impl Pairs {
    pub fn load(settings: &Settings) -> Self {
        let mut pairs = Self::default();
        for value in settings.section(LINKS).into_values() {
            if let Ok(pair) = serde_json::from_value::<Pair>(value) {
                pairs.insert(pair);
            }
        }
        pairs
    }

    fn valid(&self, pair: &Pair) -> bool {
        let mut seen = std::collections::HashSet::new();
        !self.aliases.contains_key(&pair.root)
            && pair
                .keys()
                .all(|k| crate::models::PROVIDERS.contains(&k.harness) && seen.insert(k))
            && pair.member(pair.active).is_some()
            && self
                .roots
                .get(&pair.root)
                .is_none_or(|old| old.keys().all(|k| pair.keys().any(|next| k == next)))
            && pair.peers().all(|k| {
                !self.roots.contains_key(k) && self.aliases.get(k).is_none_or(|r| r == &pair.root)
            })
    }

    fn insert(&mut self, pair: Pair) {
        if self.valid(&pair) {
            for k in pair.peers() {
                self.aliases.insert(k.clone(), pair.root.clone());
            }
            self.roots.insert(pair.root.clone(), pair);
        }
    }

    pub fn pair(&self, root: &SessionKey) -> Option<&Pair> {
        self.roots.get(root)
    }

    pub fn root<'a>(&'a self, key: &'a SessionKey) -> &'a SessionKey {
        self.aliases.get(key).unwrap_or(key)
    }

    pub fn is_peer(&self, key: &SessionKey) -> bool {
        self.aliases.contains_key(key)
    }

    pub fn active_key<'a>(&'a self, root: &'a SessionKey) -> &'a SessionKey {
        self.pair(root)
            .and_then(|pair| pair.member(pair.active))
            .unwrap_or(root)
    }

    pub fn active(&self, root: &SessionKey) -> Harness {
        self.active_key(root).harness
    }

    pub fn activate(
        &mut self,
        settings: &Settings,
        root: &SessionKey,
        target: SessionKey,
    ) -> Result<()> {
        let active = target.harness;
        self.link(settings, root, target, active)
    }

    pub fn link(
        &mut self,
        settings: &Settings,
        root: &SessionKey,
        target: SessionKey,
        active: Harness,
    ) -> Result<()> {
        if root == &target && self.pair(root).is_none() {
            return Ok(());
        }
        let mut pair = self.pair(root).cloned().unwrap_or_else(|| Pair {
            root: root.clone(),
            peer: target.clone(),
            active,
            additional: Vec::new(),
        });
        if let Some(previous) = pair.member(target.harness) {
            ensure!(previous == &target, "Unexpected native session");
        } else {
            pair.additional.push(target);
        }
        pair.active = active;
        self.store(settings, pair)
    }

    pub fn fresh(
        &mut self,
        settings: &Settings,
        root: &SessionKey,
        target: SessionKey,
    ) -> Result<()> {
        ensure!(
            self.active(root) == target.harness,
            "Fresh context needs the current provider"
        );
        let pair = if let Some(mut pair) = self.pair(root).cloned() {
            ensure!(!pair.keys().any(|k| *k == target), "Expected a new session");
            pair.additional.push(target);
            pair
        } else {
            Pair {
                root: root.clone(),
                active: target.harness,
                peer: target,
                additional: vec![],
            }
        };
        self.store(settings, pair)
    }

    fn store(&mut self, settings: &Settings, pair: Pair) -> Result<()> {
        let root = &pair.root;
        ensure!(self.valid(&pair), "Invalid or conflicting native session");
        let value = serde_json::to_value(&pair)?;
        settings.update_section(LINKS, |links| {
            links.insert(root.row_key(), value);
        })?;
        self.insert(pair);
        Ok(())
    }

    pub fn sync_activity(&self, entries: &mut [Entry]) {
        if self.roots.is_empty() {
            return;
        }
        let peers: HashMap<_, _> = entries
            .iter()
            .filter_map(|entry| {
                self.aliases
                    .get(&entry.key())
                    .map(|key| (key, entry.activity_ms))
            })
            .fold(HashMap::new(), |mut times, (k, t)| {
                times
                    .entry(k)
                    .and_modify(|v: &mut i64| *v = (*v).max(t))
                    .or_insert(t);
                times
            });
        for entry in entries {
            if let Some(time) = peers.get(&entry.key()) {
                entry.activity_ms = entry.activity_ms.max(*time);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_pair_grows_without_losing_native_ids() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::at(dir.path().join("test.json"));
        let [a, b, c] = crate::models::PROVIDERS.map(|harness| SessionKey {
            harness,
            id: harness.label().into(),
        });
        let mut pairs = Pairs::default();
        pairs.activate(&settings, &a, b.clone()).unwrap();
        assert!(settings.section(LINKS)[&a.row_key()]
            .get("additional")
            .is_none());
        let mut pairs = Pairs::load(&settings);
        for key in [&c, &a, &b, &c] {
            pairs.activate(&settings, &a, key.clone()).unwrap();
            pairs = Pairs::load(&settings);
            assert_eq!(pairs.active_key(&a), key);
            assert_eq!(pairs.root(&b), &a);
            assert_eq!(pairs.root(&c), &a);
            assert_eq!(pairs.pair(&a).unwrap().keys().count(), 3);
        }
        let mut duplicate = b.clone();
        duplicate.id = "wrong".into();
        assert!(pairs.activate(&settings, &a, duplicate).is_err());
        assert_eq!(Pairs::load(&settings).active_key(&a), &c);
    }
}
