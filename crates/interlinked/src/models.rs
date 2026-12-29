pub use interlinked_host::models::{Choice, Model, ModelId, PROVIDERS};
use std::collections::{HashMap, HashSet};
use std::thread;

use agent_history_lib::{Harness, SessionOperation, SessionScope, Settings};
use rune::TextEdit;
use serde::{Deserialize, Serialize};

use crate::catalog::SessionKey;
use crate::state::App;
use crate::workers::Message;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Preferences {
    favorites: HashSet<ModelId>,
    custom: Vec<ModelId>,
    recent: Vec<Choice>,
    names: Vec<(ModelId, String)>,
    order: Vec<ModelId>,
    hidden: HashSet<ModelId>,
    projects: HashMap<String, Choice>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    All,
    Favorites,
    Provider(Harness),
}

impl Tab {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Favorites,
        Self::Provider(Harness::Codex),
        Self::Provider(Harness::Claude),
        Self::Provider(Harness::Antigravity),
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::All => "All models",
            Self::Favorites => "Favorites",
            Self::Provider(h) => h.label(),
        }
    }
}

#[derive(Default)]
pub struct RemoteModels {
    pub data: Option<Vec<Model>>,
    pub loading: bool,
    pub error: Option<String>,
}

pub struct Picker {
    pub host: Option<uuid::Uuid>,
    pub providers: Vec<Harness>,
    pub key: SessionKey,
    pub edit: TextEdit,
    pub tab: Tab,
    pub legacy: bool,
    pub selected: ModelId,
    pub effort: Option<String>,
    pub tier: Option<String>,
}

impl Picker {
    pub fn tabs(&self) -> Vec<Tab> {
        if self.host.is_some() {
            self.providers
                .iter()
                .copied()
                .map(Tab::Provider)
                .chain([Tab::Favorites])
                .collect()
        } else {
            Tab::ALL.to_vec()
        }
    }
}

pub struct Models {
    pub codex_default: Option<Choice>,
    pub remote: HashMap<(uuid::Uuid, Harness), RemoteModels>,
    data: HashMap<Harness, Vec<Model>>,
    preferences: Preferences,
    selections: HashMap<String, Choice>,
    pub loading: HashSet<Harness>,
    pub errors: HashMap<Harness, String>,
    pub picker: Option<Picker>,
}

impl Models {
    pub fn load(settings: &Settings, demo: bool) -> Self {
        let mut models = Self {
            codex_default: None,
            remote: HashMap::new(),
            data: HashMap::new(),
            selections: settings
                .section("model_selections")
                .into_iter()
                .filter_map(|(k, v)| Some((k, serde_json::from_value(v).ok()?)))
                .collect(),
            preferences: serde_json::from_value(settings.section("models").into())
                .unwrap_or_default(),
            loading: HashSet::new(),
            errors: HashMap::new(),
            picker: None,
        };
        if demo {
            for (provider, id, label, detail, levels) in [
                (
                    Harness::Codex,
                    "gpt-5.5",
                    "GPT-5.5",
                    "General reasoning and coding",
                    "low medium high xhigh",
                ),
                (
                    Harness::Codex,
                    "gpt-5.5-codex",
                    "GPT-5.5 Codex",
                    "Agentic coding and long-running tasks",
                    "low medium high xhigh",
                ),
                (
                    Harness::Codex,
                    "gpt-5.4-mini",
                    "GPT-5.4 mini",
                    "Fast edits and focused tasks",
                    "low medium high",
                ),
                (
                    Harness::Claude,
                    "opus",
                    "Opus",
                    "Complex work and everyday tasks",
                    "low medium high xhigh max",
                ),
                (
                    Harness::Claude,
                    "sonnet",
                    "Sonnet",
                    "Balanced speed and reasoning",
                    "low medium high",
                ),
                (
                    Harness::Claude,
                    "haiku",
                    "Haiku",
                    "Quick questions and small changes",
                    "",
                ),
            ] {
                models.data.entry(provider).or_default().push(Model {
                    id: ModelId {
                        harness: provider,
                        slug: id.into(),
                    },
                    title: label.into(),
                    detail: detail.into(),
                    efforts: levels.split_whitespace().map(str::to_owned).collect(),
                    tiers: if provider == Harness::Codex {
                        vec!["priority".into()]
                    } else {
                        Vec::new()
                    },
                    legacy: false,
                });
            }
        }
        models
    }

    pub fn saved(&self, key: &SessionKey, active: Harness) -> Option<Choice> {
        self.selections
            .get(&key.row_key())
            .filter(|c| c.id.harness == active)
            .cloned()
    }

    pub fn remember(
        &mut self,
        settings: &Settings,
        key: &SessionKey,
        choice: Choice,
    ) -> anyhow::Result<()> {
        self.selections.insert(key.row_key(), choice.clone());
        settings.update_section("model_selections", |prefs| {
            prefs.insert(key.row_key(), serde_json::json!(choice));
        })?;
        Ok(())
    }

    pub fn favorite(&self, id: &ModelId) -> bool {
        self.preferences.favorites.contains(id)
    }

    pub fn custom(&self, id: &ModelId) -> bool {
        self.preferences.custom.contains(id)
    }

    pub fn default_choice(&self, cwd: &str) -> Option<Choice> {
        self.preferences
            .projects
            .get(cwd)
            .or_else(|| {
                self.preferences
                    .projects
                    .iter()
                    .filter(|(root, _)| std::path::Path::new(cwd).starts_with(root))
                    .max_by_key(|(root, _)| root.len())
                    .map(|(_, choice)| choice)
            })
            .or_else(|| {
                if crate::computers::split(cwd).is_some() {
                    None
                } else {
                    self.preferences.recent.iter().find(|c| !self.hidden(&c.id))
                }
            })
            .cloned()
    }
    pub fn has_default(&self, cwd: &str) -> bool {
        self.preferences.projects.contains_key(cwd)
    }
    pub fn hidden(&self, id: &ModelId) -> bool {
        self.preferences.hidden.contains(id)
    }
    fn alias(&self, id: &ModelId) -> Option<String> {
        self.preferences
            .names
            .iter()
            .find(|(k, _)| k == id)
            .map(|(_, name)| name.clone())
    }
    pub fn title(&self, id: &ModelId) -> String {
        if let Some(name) = self.alias(id) {
            return name;
        }
        self.data
            .get(&id.harness)
            .and_then(|list| list.iter().find(|m| &m.id == id))
            .map_or_else(
                || {
                    if id.slug.is_empty() {
                        "Default".into()
                    } else {
                        id.slug.clone()
                    }
                },
                |m| m.title.clone(),
            )
    }

    pub fn rows(&self) -> Vec<Model> {
        self.picker
            .as_ref()
            .map(|p| self.for_picker(p, &p.edit.text, p.legacy, false))
            .unwrap_or_default()
    }

    pub fn list(&self, tab: Tab, search: &str, legacy: bool, all: bool) -> Vec<Model> {
        self.filtered(tab, search, legacy, all, None)
    }

    fn for_picker(&self, p: &Picker, search: &str, legacy: bool, all: bool) -> Vec<Model> {
        if let Some(id) = p.host {
            return p
                .providers
                .iter()
                .flat_map(|h| self.filtered(p.tab, search, legacy, all, Some((id, *h))))
                .collect();
        }
        self.filtered(p.tab, search, legacy, all, None)
    }

    fn filtered(
        &self,
        tab: Tab,
        search: &str,
        legacy: bool,
        all: bool,
        remote: Option<(uuid::Uuid, Harness)>,
    ) -> Vec<Model> {
        let query = search.trim().to_lowercase();
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        for harness in PROVIDERS {
            if matches!(tab, Tab::Provider(h) if h != harness) {
                continue;
            }
            let source = match remote {
                Some(key) if key.1 == harness => {
                    self.remote.get(&key).and_then(|m| m.data.as_ref())
                }
                Some(_) => continue,
                None => self.data.get(&harness),
            };
            let provided = source.into_iter().flatten().cloned();
            let default = Choice::default_for(harness).id;
            let stored = std::iter::once(&default)
                .chain(&self.preferences.custom)
                .chain(&self.preferences.favorites)
                .chain(
                    self.preferences
                        .recent
                        .iter()
                        .filter(|_| remote.is_none())
                        .map(|c| &c.id),
                )
                .filter(|id| id.harness == harness)
                .cloned()
                .map(Model::fallback);
            for mut model in provided.chain(stored).filter(|m| m.id.harness == harness) {
                if !all && self.hidden(&model.id) {
                    continue;
                }
                if let Some(alias) = self.alias(&model.id) {
                    model.detail = format!("{} · {}", model.title, model.detail);
                    model.title = alias;
                }
                if !seen.insert(model.id.clone()) {
                    continue;
                }
                let favorite = self.favorite(&model.id);
                if (tab == Tab::Favorites && !favorite)
                    || (model.legacy
                        && !legacy
                        && query.is_empty()
                        && !favorite
                        && self.picker.as_ref().is_none_or(|p| p.selected != model.id))
                {
                    continue;
                }
                let haystack = format!(
                    "{} {} {} {}",
                    harness.label(),
                    model.title,
                    model.id.slug,
                    model.detail
                )
                .to_lowercase();
                if query.split_whitespace().all(|word| haystack.contains(word)) {
                    rows.push(model);
                }
            }
        }
        rows.sort_by_key(|model| {
            (
                !all && !self.favorite(&model.id),
                self.preferences
                    .order
                    .iter()
                    .position(|v| v == &model.id)
                    .unwrap_or(usize::MAX),
                self.preferences
                    .recent
                    .iter()
                    .position(|choice| choice.id == model.id)
                    .unwrap_or(usize::MAX),
            )
        });
        rows
    }

    pub fn custom_candidate(&self) -> Option<ModelId> {
        let p = self.picker.as_ref()?;
        let Tab::Provider(harness) = p.tab else {
            return None;
        };
        let slug = p.edit.text.trim();
        if slug.is_empty()
            || slug.starts_with('-')
            || slug.len() > 200
            || !slug
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.:/[]@".contains(c))
        {
            return None;
        }
        let id = ModelId {
            harness,
            slug: slug.into(),
        };
        (!self
            .for_picker(p, "", true, true)
            .iter()
            .any(|m| m.id == id))
        .then_some(id)
    }

    pub fn highlight(&mut self, id: ModelId) {
        let Some(p) = &mut self.picker else {
            return;
        };
        if p.selected != id {
            let recent = self.preferences.recent.iter().find(|c| c.id == id);
            p.effort = recent.and_then(|c| c.effort.clone());
            p.tier = recent.and_then(|c| c.tier.clone());
            p.selected = id;
        }
    }

    pub fn ensure_selection(&mut self) {
        if let Some(p) = &self.picker {
            if !self.rows().iter().any(|m| m.id == p.selected) {
                self.first();
            }
        }
    }

    pub fn first(&mut self) {
        if let Some(model) = self.rows().first() {
            self.highlight(model.id.clone());
        }
    }

    pub fn tab(&mut self, tab: Tab) {
        if let Some(p) = &mut self.picker {
            if !p.tabs().contains(&tab) {
                return;
            }
            p.tab = tab;
            p.edit = TextEdit::default();
            p.edit.focused = true;
        }
        self.first();
    }
}

impl App {
    /// Resolve labels only. Leaving the request unset still lets the CLI choose.
    pub fn display_choice(&self, open: &crate::state::OpenSession) -> Choice {
        let mut choice = self.choice(&open.key);
        let active = self.pairs.active(&open.key);
        let configured = if choice.id.harness != Harness::Codex {
            None
        } else if let Some((host, _)) = open.meta.path.as_deref().and_then(crate::computers::split)
        {
            self.computers
                .hosts
                .get(host)
                .and_then(|c| c.codex_default.as_ref())
        } else {
            self.models.codex_default.as_ref()
        };
        let native = open
            .transcript
            .as_deref()
            .filter(|_| active == choice.id.harness);
        let latest = native
            .and_then(|t| {
                t.runtime
                    .model
                    .as_ref()
                    .or_else(|| t.turns.iter().rev().find_map(|turn| turn.model.as_ref()))
            })
            .or_else(|| {
                open.meta
                    .model
                    .as_ref()
                    .filter(|_| choice.id.harness == open.meta.harness)
            });
        if choice.id.slug.is_empty() {
            choice.id.slug = latest
                .cloned()
                .or_else(|| configured?.model())
                .unwrap_or_default();
        }
        if choice.effort.is_none() {
            choice.effort = native
                .filter(|_| latest == Some(&choice.id.slug))
                .and_then(|t| t.runtime.effort.clone())
                .or_else(|| {
                    configured
                        .filter(|c| c.id.slug.is_empty() || c.id == choice.id)?
                        .effort
                        .clone()
                });
        }
        choice
    }

    pub fn choice(&self, key: &SessionKey) -> Choice {
        self.composers
            .get(key)
            .and_then(|c| c.choice.clone())
            .unwrap_or_else(|| Choice::default_for(self.pairs.active(key)))
    }

    pub fn open_models(&mut self) -> bool {
        let Some(key) = self.selected.clone() else {
            return false;
        };
        if self.scope != SessionScope::Live
            || (self.running(&key) && !matches!(self.panel, Some(crate::workspace::Panel::Team(_))))
            || self.snoozes.until(&key).is_some()
            || !self.supports(&key, SessionOperation::Continue)
            || self.palette.is_some()
            || self.dialog.is_some()
            || self.label_picker.is_some()
        {
            return false;
        }
        if let Some(c) = self.composers.get_mut(&key) {
            c.draft.focused = false;
        }
        let choice = match &self.panel {
            Some(crate::workspace::Panel::Team(board)) => board.choice.clone(),
            _ => self.choice(&key),
        };
        let mut edit = TextEdit::default();
        edit.focused = true;
        let host = self
            .selected_entry()
            .and_then(|e| e.meta.path.as_deref())
            .and_then(crate::computers::split)
            .and_then(|(dest, _)| self.computers.hosts.get(dest))
            .map(|computer| computer.host.id);
        let providers = PROVIDERS
            .into_iter()
            .filter(|h| self.can_link(&key, *h))
            .collect();
        self.models.picker = Some(Picker {
            host,
            providers,
            key,
            edit,
            tab: if host.is_some() {
                Tab::Provider(choice.id.harness)
            } else if !self.models.preferences.favorites.is_empty() {
                Tab::Favorites
            } else {
                Tab::All
            },
            selected: choice.id,
            effort: choice.effort,
            tier: choice.tier,
            legacy: false,
        });
        self.models.ensure_selection();
        self.refresh_picker(false);
        true
    }

    pub fn refresh_picker(&mut self, force: bool) {
        if let Some((id, providers)) = self
            .models
            .picker
            .as_ref()
            .and_then(|p| p.host.map(|id| (id, p.providers.clone())))
        {
            for h in providers {
                self.fetch_computer_models(id, h, force);
            }
        } else {
            self.refresh_models(force);
        }
    }

    pub fn refresh_models(&mut self, force: bool) {
        if self.demo.is_some() {
            return;
        }
        for harness in PROVIDERS {
            if (!force && self.models.data.contains_key(&harness))
                || !self.models.loading.insert(harness)
            {
                continue;
            }
            self.models.errors.remove(&harness);
            let outbox = self.workers.outbox();
            let home = crate::providers::home(&self.roots, harness);
            thread::spawn(move || {
                let result =
                    crate::runner::list_models(harness, home).map_err(|e| format!("{e:#}"));
                outbox.send(Message::Models { harness, result });
            });
        }
    }

    pub fn received_models(&mut self, harness: Harness, result: Result<Vec<Model>, String>) {
        self.models.loading.remove(&harness);
        match result {
            Ok(data) => {
                self.models.data.insert(harness, data);
            }
            Err(error) => {
                self.models.errors.insert(harness, error);
            }
        }
        self.models.ensure_selection();
        self.refresh_quick_options();
    }

    fn save_models(&mut self) {
        let values = serde_json::to_value(&self.models.preferences).unwrap();
        if let Err(e) = self.settings.update(|map| {
            map.insert("models".into(), values);
        }) {
            self.toast("Couldn't save models", Some(e.to_string()), true);
        }
    }

    pub fn toggle_model_favorite(&mut self, id: ModelId) {
        if !self.models.preferences.favorites.remove(&id) {
            self.models.preferences.favorites.insert(id);
        }
        self.save_models();
        if self
            .models
            .picker
            .as_ref()
            .is_some_and(|p| p.tab == Tab::Favorites)
        {
            self.models.first();
        }
    }

    pub fn project_folder<'a>(&'a self, cwd: &'a str) -> &'a str {
        self.catalog
            .entries()
            .filter(|e| e.meta.path.as_deref() == Some(cwd) && !self.work.local(&e.key()))
            .find_map(|e| e.project.path()?.to_str())
            .unwrap_or(cwd)
    }

    pub fn project_default(&mut self, clear: bool) {
        let Some(key) = self.selected.clone() else {
            return;
        };
        let Some(path) = self.open.as_ref().and_then(|o| o.meta.path.as_deref()) else {
            return;
        };
        let path = self.project_folder(path).to_owned();
        if clear {
            self.models.preferences.projects.remove(&path);
        } else {
            let choice = self.choice(&key);
            self.models.preferences.projects.insert(path, choice);
        }
        self.save_models();
    }
    pub fn rename_model(&mut self, id: ModelId, name: &str) {
        self.models.preferences.names.retain(|(m, _)| *m != id);
        if !name.trim().is_empty() {
            self.models
                .preferences
                .names
                .push((id, name.trim().to_owned()));
        }
        self.save_models();
    }
    pub fn hide_model(&mut self, id: ModelId) {
        if !self.models.preferences.hidden.remove(&id) {
            self.models.preferences.hidden.insert(id);
        }
        self.save_models();
    }
    pub fn managed_models(&self, harness: Harness) -> Vec<Model> {
        let remote = self
            .selected_entry()
            .and_then(|e| e.meta.path.as_deref())
            .and_then(crate::computers::split)
            .and_then(|(dest, _)| self.computers.hosts.get(dest))
            .map(|computer| (computer.host.id, harness));
        self.models
            .filtered(Tab::Provider(harness), "", true, true, remote)
    }

    pub fn move_model(&mut self, id: &ModelId, delta: isize) {
        let mut order: Vec<_> = self
            .managed_models(id.harness)
            .into_iter()
            .map(|m| m.id)
            .collect();
        if let Some(i) = order.iter().position(|m| m == id) {
            let j = i.saturating_add_signed(delta).min(order.len() - 1);
            order.swap(i, j);
            self.models
                .preferences
                .order
                .retain(|m| m.harness != id.harness);
            self.models.preferences.order.extend(order);
            self.save_models();
        }
    }

    pub fn remove_custom(&mut self, id: &ModelId) {
        self.models.preferences.hidden.remove(id);
        self.models.preferences.names.retain(|(m, _)| m != id);
        self.models.preferences.order.retain(|m| m != id);
        self.models.preferences.projects.retain(|_, c| &c.id != id);
        self.models.preferences.custom.retain(|i| i != id);
        self.models.preferences.favorites.remove(id);
        self.models.preferences.recent.retain(|c| &c.id != id);
        self.models.first();
        self.save_models();
    }

    pub fn choose_model(&mut self, custom: bool) {
        let Some(p) = self.models.picker.as_ref() else {
            return;
        };
        let row = self.models.rows().into_iter().find(|m| m.id == p.selected);
        let choice = if custom {
            let Some(id) = self.models.custom_candidate() else {
                return;
            };
            self.models.preferences.custom.push(id.clone());
            Choice {
                id,
                effort: None,
                tier: None,
            }
        } else {
            let Some(row) = row else {
                return;
            };
            Choice {
                id: row.id,
                tier: p.tier.clone().filter(|tier| row.tiers.contains(tier)),
                effort: p
                    .effort
                    .clone()
                    .filter(|effort| row.efforts.contains(effort)),
            }
        };
        let key = p.key.clone();
        self.models.picker = None;
        if self.selected.as_ref() != Some(&key)
            || (self.running(&key) && !matches!(self.panel, Some(crate::workspace::Panel::Team(_))))
        {
            return;
        }
        if !self.can_link(&key, choice.id.harness) {
            self.toast("Harness unavailable on this computer", None, true);
            return;
        }
        if let Some(board) = self.team_mut() {
            board.choice = choice;
            return;
        }
        if let Some(c) = self.composers.get_mut(&key) {
            c.choice = Some(choice.clone());
            c.draft.focused = true;
        }
        if !self.is_ssh(&key) {
            let recent = &mut self.models.preferences.recent;
            recent.retain(|c| c.id != choice.id);
            recent.insert(0, choice);
            recent.truncate(12);
        }
        self.save_draft(&key);
        self.save_models();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo_app, scenes, spec};
    use rune::{Key, KeyEvent, Mods};

    fn session() -> App {
        let mut s = demo_app(false);
        scenes::open(&mut s, "Fix flaky webhook");
        s
    }

    #[test]
    fn keyboard_picker_keeps_the_draft_and_saves_provider_scoped_favorites() {
        let mut rt =
            rune::App::new(spec(session)).headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        rt.state.composers.get_mut(&key).unwrap().draft = TextEdit::new("keep me");
        rt.frame(0.);
        let mut press = |key, cmd, shift| {
            rt.key(KeyEvent {
                key,
                mods: Mods {
                    cmd,
                    shift,
                    ..Default::default()
                },
            });
            rt.frame(1. / 60.);
        };
        press(Key::Command('m'), true, true);
        press(Key::Text("claude son".into()), false, false);
        press(Key::Command('d'), true, false);
        press(Key::Enter, false, false);
        let s = &mut rt.state;
        let choice = s.choice(&key);
        assert!(s.models.picker.is_none());
        assert_eq!(choice.id.harness, Harness::Claude);
        assert_eq!(choice.model().as_deref(), Some("sonnet"));
        assert_eq!(s.composers[&key].draft.text, "keep me");
        assert!(s.pairs.pair(&key).is_none());
        assert!(s.settings.section("paired_sessions").is_empty());
        s.models = Models::load(&s.settings, true);
        assert!(s.open_models());
        assert!(matches!(
            s.models.picker.as_ref().unwrap().tab,
            Tab::Favorites
        ));
        assert_eq!(s.models.rows().len(), 1);
        assert!(s.models.favorite(&choice.id));
        assert!(!s.models.favorite(&ModelId {
            harness: Harness::Codex,
            slug: "sonnet".into()
        }));
    }

    #[test]
    fn filters_cycle_and_number_shortcuts_choose_from_the_filtered_rows() {
        let mut rt =
            rune::App::new(spec(session)).headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        rt.state.open_models();
        rt.frame(0.);
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Default::default()
            },
        });
        rt.frame(1. / 60.);
        assert!(matches!(
            rt.state.models.picker.as_ref().unwrap().tab,
            Tab::Provider(Harness::Antigravity)
        ));
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Default::default()
            },
        });
        rt.frame(1. / 60.);
        assert!(matches!(
            rt.state.models.picker.as_ref().unwrap().tab,
            Tab::Provider(Harness::Claude)
        ));
        rt.key(KeyEvent {
            key: Key::Command('2'),
            mods: Mods {
                cmd: true,
                ..Default::default()
            },
        });
        rt.frame(1. / 60.);
        assert_eq!(rt.state.choice(&key).model().as_deref(), Some("sonnet"));
        assert!(rt.state.models.picker.is_none());
        assert!(rt.state.pairs.pair(&key).is_none());
    }

    #[test]
    fn adding_and_forgetting_custom_ids_never_starts_a_session() {
        let mut s = session();
        let key = s.selected.clone().unwrap();
        assert!(s.open_models());
        s.models.tab(Tab::Provider(Harness::Claude));
        for invalid in ["--resume", "foo bar", ""] {
            s.models.picker.as_mut().unwrap().edit = TextEdit::new(invalid);
            assert!(s.models.custom_candidate().is_none());
        }
        s.models.picker.as_mut().unwrap().edit = TextEdit::new("org/custom:1");
        s.choose_model(true);
        let choice = s.choice(&key);
        assert_eq!(choice.model().as_deref(), Some("org/custom:1"));
        assert_eq!(choice.id.harness, Harness::Claude);
        s.models = Models::load(&s.settings, true);
        assert!(s.open_models());
        assert!(s.models.custom(&choice.id));
        s.remove_custom(&choice.id);
        assert!(!s.models.rows().iter().any(|m| m.id == choice.id));
        assert!(s.pairs.pair(&key).is_none());
    }

    #[test]
    fn model_preferences_apply_to_new_sessions_and_survive_reloading() {
        let mut s = session();
        let rows = s.models.list(Tab::Provider(Harness::Codex), "", true, true);
        let id = rows[1].id.clone();
        s.move_model(&id, -1);
        s.rename_model(id.clone(), "Review");
        s.open_models();
        s.models.highlight(id.clone());
        s.choose_model(false);
        s.project_default(false);
        s.hide_model(id.clone());
        s.models = Models::load(&s.settings, true);
        assert_eq!(
            s.models.list(Tab::Provider(Harness::Codex), "", true, true)[0].id,
            id
        );
        assert_eq!(s.models.title(&id), "Review");
        assert!(!s
            .models
            .list(Tab::All, "", true, false)
            .iter()
            .any(|m| m.id == id));
        s.hide_model(id.clone());
        s.open_new();
        s.start_new();
        assert_eq!(s.choice(s.selected.as_ref().unwrap()).id, id);
    }

    #[test]
    fn same_harness_model_and_effort_only_affect_the_next_turn() {
        use crate::runner::Update;
        let mut s = session();
        let key = s.selected.clone().unwrap();
        assert!(s.open_models());
        let id = ModelId {
            harness: Harness::Codex,
            slug: "gpt-5.5".into(),
        };
        s.models.highlight(id.clone());
        let picker = s.models.picker.as_mut().unwrap();
        picker.effort = Some("high".into());
        picker.tier = Some("priority".into());
        s.choose_model(false);
        let choice = s.choice(&key);
        assert_eq!(choice.id, id);
        assert_eq!(choice.effort.as_deref(), Some("high"));
        assert_eq!(choice.tier.as_deref(), Some("priority"));
        s.composers.get_mut(&key).unwrap().draft = TextEdit::new("next");
        s.send_prompt(&key);
        assert!(!s.open_models());
        s.turn_update(key.clone(), 1, Update::Bound(key.id.clone()));
        s.turn_update(key.clone(), 1, Update::Finished(Ok(())));
        let saved = Models::load(&s.settings, true);
        assert_eq!(saved.saved(&key, Harness::Codex), Some(choice));
        assert!(s.settings.section("paired_sessions").is_empty());
    }
}
