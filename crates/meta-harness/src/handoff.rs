use crate::catalog::{Entry, SessionKey};
use agent_history_lib::{Harness, Settings};
use anyhow::{ensure, Result};
pub use meta_harness_host::handoff::*;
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

    fn insert(&mut self, pair: Pair) {
        if pair.root.harness == pair.peer.harness
            || !crate::models::PROVIDERS.contains(&pair.root.harness)
            || !crate::models::PROVIDERS.contains(&pair.peer.harness)
            || self.aliases.contains_key(&pair.root)
            || self.roots.contains_key(&pair.peer)
            || (pair.active != pair.root.harness && pair.active != pair.peer.harness)
            || self
                .roots
                .get(&pair.root)
                .is_some_and(|existing| existing.peer != pair.peer)
            || self
                .aliases
                .get(&pair.peer)
                .is_some_and(|root| root != &pair.root)
        {
            return;
        }
        self.aliases.insert(pair.peer.clone(), pair.root.clone());
        self.roots.insert(pair.root.clone(), pair);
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
            .filter(|pair| pair.peer.harness == pair.active)
            .map_or(root, |pair| &pair.peer)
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
        let peer = self.pair(root).map_or(&target, |pair| &pair.peer);
        ensure!(
            root == &target || peer == &target,
            "Unexpected native session"
        );
        let pair = Pair {
            root: root.clone(),
            peer: peer.clone(),
            active,
        };
        let value = serde_json::to_value(&pair)?;
        self.insert(pair.clone());
        ensure!(
            self.pair(root) == Some(&pair),
            "Invalid or conflicting native session"
        );
        settings.update_section(LINKS, |links| {
            links.insert(root.row_key(), value);
        })?;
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
            .collect();
        for entry in entries {
            if let Some(time) = peers.get(&entry.key()) {
                entry.activity_ms = entry.activity_ms.max(*time);
            }
        }
    }
}
