//! Each saved profile opens its own CLI homes, settings and local workspace.
//! All sign-in flows run in the CLI. Never copy a token into app settings.
use crate::state::App;
use crate::workers::Message;
use agent_history_lib::{Harness, HistoryRoots, ResumeCommand, Settings};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub codex: Option<PathBuf>,
    pub claude: Option<PathBuf>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Profiles {
    chosen: String,
    saved: Vec<Profile>,
}

#[derive(Debug, Clone)]
pub struct Limit {
    pub label: String,
    pub used: f64,
    pub reset: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct Health {
    pub account: String,
    pub version: String,
    pub ready: bool,
    pub limits: Vec<Limit>,
    pub note: String,
}

pub struct Providers {
    registry: Settings,
    profiles: Profiles,
    pub active: Profile,
    pub checks: HashMap<Harness, Result<Health, String>>,
    pub loading: HashSet<Harness>,
    pub edit: Profile,
    pub name: rune::TextEdit,
    pub error: Option<String>,
}

impl Providers {
    pub fn load(registry: Settings, roots: &mut HistoryRoots) -> (Self, Settings) {
        let profiles: Profiles =
            serde_json::from_value(registry.section("accounts").into()).unwrap_or_default();
        let active = profiles
            .saved
            .iter()
            .find(|p| p.id == profiles.chosen && uuid::Uuid::parse_str(&p.id).is_ok())
            .cloned()
            .unwrap_or_default();
        let settings = if active.id.is_empty() {
            registry.clone()
        } else {
            if let Some(home) = active.codex.as_ref().filter(|h| h.is_absolute()) {
                roots.codex_home = home.clone();
            }
            if let Some(home) = active.claude.as_ref().filter(|h| h.is_absolute()) {
                roots.claude_projects = home.join("projects");
                roots.claude_desktop = home.join("desktop");
            }
            roots.data_dir = roots.data_dir.join("profiles").join(&active.id);
            Settings::at(
                registry
                    .file()
                    .parent()
                    .unwrap()
                    .join("profiles")
                    .join(&active.id)
                    .join("config.json"),
            )
        };
        (
            Self {
                active,
                registry,
                profiles,
                checks: Default::default(),
                loading: Default::default(),
                edit: Default::default(),
                name: Default::default(),
                error: None,
            },
            settings,
        )
    }
    pub fn saved(&self) -> &[Profile] {
        &self.profiles.saved
    }
    fn save(&mut self, data: Profiles) -> Result<()> {
        self.registry.update(|root| {
            root.insert("accounts".into(), json!(&data));
        })?;
        self.profiles = data;
        Ok(())
    }
    pub fn save_edit(&mut self) -> Result<()> {
        let mut p = self.edit.clone();
        p.name = self.name.text.trim().into();
        if p.name.is_empty() || (p.codex.is_none() && p.claude.is_none()) {
            bail!("Give this profile a name and choose at least one CLI folder.");
        }
        if self
            .saved()
            .iter()
            .any(|a| a.name.eq_ignore_ascii_case(&p.name))
        {
            bail!("Choose a unique profile name.");
        }
        p.id = uuid::Uuid::new_v4().to_string();
        let mut saved = self.saved().to_vec();
        saved.push(p);
        self.save(Profiles {
            chosen: self.active.id.clone(),
            saved,
        })?;
        self.name = Default::default();
        self.edit = Default::default();
        Ok(())
    }
    pub fn forget(&mut self, id: &str) -> Result<()> {
        if id == self.active.id {
            bail!("Switch profiles first.");
        }
        let mut saved = self.saved().to_vec();
        saved.retain(|p| p.id != id);
        self.save(Profiles {
            chosen: self.active.id.clone(),
            saved,
        })
    }
}

pub fn home(roots: &HistoryRoots, h: Harness) -> PathBuf {
    if h == Harness::Antigravity {
        return roots.gemini_home.clone();
    }
    if h == Harness::Codex {
        roots.codex_home.clone()
    } else {
        roots.claude_projects.parent().unwrap().to_owned()
    }
}

pub fn env_home(h: Harness, dir: &Path) -> Option<(&'static str, PathBuf)> {
    if h == Harness::Antigravity {
        return None;
    }
    if h == Harness::Claude
        && dirs::home_dir().is_some_and(|p| p.join(".claude") == dir)
        && std::env::var_os("CLAUDE_CONFIG_DIR").is_none()
    {
        return None;
    }
    Some((
        if h == Harness::Codex {
            "CODEX_HOME"
        } else {
            "CLAUDE_CONFIG_DIR"
        },
        dir.to_owned(),
    ))
}

impl App {
    pub fn switch_profile(&mut self, id: String) -> Result<()> {
        if self.demo.is_some() {
            bail!("Profiles are offline in the demo.");
        }
        if self.composers.values().any(|c| c.running()) {
            bail!("Wait for running turns or stop them before switching.");
        }
        #[cfg(target_os = "macos")]
        if self.terminals.tabs.iter().any(|t| t.status.is_none()) {
            bail!("Close running terminal tabs before switching profiles.");
        }
        if !id.is_empty() && !self.providers.saved().iter().any(|p| p.id == id) {
            bail!("Unknown profile.");
        }
        let saved = self.providers.saved().to_vec();
        self.work.flush()?;
        self.providers.save(Profiles { chosen: id, saved })?;
        let waker = self.workers.waker();
        self.stop_voice(true);
        self.silence();
        *self = App::new(HistoryRoots::discover(), None, None, true);
        self.setup_native();
        if let Some(w) = waker {
            self.workers.set_waker(w);
            self.start_remote(false);
        }
        self.show_providers();
        Ok(())
    }

    pub fn show_providers(&mut self) {
        self.dialog = None;
        self.models.picker = None;
        self.panel = Some(crate::workspace::Panel::Providers);
        self.refresh_providers();
    }

    pub fn refresh_providers(&mut self) {
        if self.demo.is_some() {
            return;
        }
        for harness in crate::models::PROVIDERS {
            if !self.providers.loading.insert(harness) {
                continue;
            }
            let out = self.workers.outbox();
            let dir = home(&self.roots, harness);
            std::thread::spawn(move || {
                let result = crate::runner::health(harness, dir).map_err(|e| format!("{e:#}"));
                out.send(Message::Health { harness, result });
            });
        }
    }

    pub fn account_command(&mut self, h: Harness, update: bool) {
        if self.demo.is_some() {
            return;
        }
        let terminal = self.terminal();
        let dir = home(&self.roots, h);
        let outbox = self.workers.outbox();
        std::thread::spawn(move || {
            let exec = || -> Result<()> {
                let (bin, _) = crate::runner::executable(h)?;
                let mut argv = vec!["/usr/bin/env".into()];
                if let Some((name, path)) = env_home(h, &dir) {
                    argv.push(format!("{name}={}", path.display()));
                } else if h == Harness::Claude {
                    argv.extend(["-u".into(), "CLAUDE_CONFIG_DIR".into()]);
                }
                argv.push(bin.display().to_string());
                if h == Harness::Claude && !update {
                    argv.push("auth".into());
                }
                argv.push(if update { "update" } else { "login" }.into());
                terminal.launch(&ResumeCommand {
                    argv,
                    working_directory: None,
                })?;
                Ok(())
            };
            let message = exec()
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| "Finish in the terminal, then click Refresh.".into());
            outbox.send(Message::AccountStatus(message));
        });
    }

    pub fn terminal_command(
        &self,
        meta: &agent_history_lib::ConversationMeta,
    ) -> agent_history_lib::Result<ResumeCommand> {
        let mut command = ResumeCommand::for_session(meta, &self.settings)?;
        if !self.providers.active.id.is_empty()
            && matches!(meta.harness, Harness::Codex | Harness::Claude)
        {
            if let Some((var, path)) = env_home(meta.harness, &home(&self.roots, meta.harness)) {
                command.argv.splice(
                    0..0,
                    ["/usr/bin/env".into(), format!("{var}={}", path.display())],
                );
            }
        }
        Ok(command)
    }
}

pub fn limits(value: &Value) -> Vec<Limit> {
    let mut result = Vec::new();
    let data = value
        .get("rateLimits")
        .or_else(|| value.get("rate_limits"))
        .unwrap_or(value);
    for (field, label) in [
        ("primary", "Primary"),
        ("secondary", "Secondary"),
        ("five_hour", "5 hours"),
        ("seven_day", "Weekly"),
        ("seven_day_opus", "Opus weekly"),
        ("seven_day_sonnet", "Sonnet weekly"),
    ] {
        let item = &data[field];
        let Some(used) = item["usedPercent"]
            .as_f64()
            .or_else(|| item["utilization"].as_f64())
        else {
            continue;
        };
        let reset = item["resetsAt"].as_i64().or_else(|| {
            item["resets_at"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.timestamp())
        });
        let label = match item["windowDurationMins"].as_i64() {
            Some(10080) => "Weekly".to_string(),
            Some(n) if n % 60 == 0 => format!("{} hours", n / 60),
            Some(n) => format!("{n} min"),
            None => label.into(),
        };
        result.push(Limit { label, used, reset });
    }
    result
}

pub fn claude_account(init: &Value, usage: &Value) -> Result<Health> {
    let a = init
        .get("account")
        .context("Claude did not report an account")?;
    let email = a["email"].as_str();
    let source = [&a["apiKeySource"], &a["tokenSource"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| !s.is_empty() && *s != "none");
    let ready = email.is_some() || source.is_some();
    let mut account = email.or(source).unwrap_or("Sign in required").to_owned();
    if let Some(plan) = usage["subscription_type"]
        .as_str()
        .or_else(|| a["subscriptionType"].as_str())
    {
        account.push_str(&format!(" · {plan}"));
    }
    Ok(Health {
        ready,
        account,
        limits: limits(usage),
        version: init["claude_code_version"]
            .as_str()
            .unwrap_or_default()
            .into(),
        note: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_both_quota_shapes_without_inventing_limits() {
        let windows = limits(
            &json!({"rateLimits":{"primary":{"usedPercent":35,"resetsAt":123,"windowDurationMins":300}}}),
        );
        assert_eq!(windows[0].label, "5 hours");
        assert_eq!(windows[0].reset, Some(123));
        let info=claude_account(&json!({"account":{"email":"me@example.invalid"}}),&json!({"rate_limits":{"seven_day":{"utilization":51.5,"resets_at":"2026-01-01T00:00:00Z"}}})).unwrap();
        assert_eq!(info.limits[0].used, 51.5);
        assert!(info.limits[0].reset.is_some());
        assert!(limits(&Value::Null).is_empty());
    }
    #[test]
    fn profiles_use_separate_roots_and_never_change_default_auth() {
        let temp = tempfile::tempdir().unwrap();
        let mut roots = HistoryRoots::under_home(temp.path());
        let registry = Settings::at(temp.path().join("config.json"));
        let (mut prefs, _) = Providers::load(registry.clone(), &mut roots);
        prefs.name = rune::TextEdit::new("Work");
        let work = temp.path().join("work");
        prefs.edit.claude = Some(work.clone());
        prefs.save_edit().unwrap();
        let saved = prefs.saved().to_vec();
        prefs
            .save(Profiles {
                chosen: saved[0].id.clone(),
                saved,
            })
            .unwrap();
        let (_, local) = Providers::load(registry.clone(), &mut roots);
        assert_ne!(local, registry);
        assert_eq!(roots.claude_projects, work.join("projects"));
        assert_eq!(roots.codex_home, temp.path().join(".codex"));
    }
}
