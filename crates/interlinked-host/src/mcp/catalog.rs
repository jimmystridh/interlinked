//! Read only names and origins from CLI configurations. Never execute discovered commands.
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use agent_history_lib::{Harness, HistoryRoots, Settings};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use toml_edit::{Array, DocumentMut, InlineTable};

use crate::providers::home;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Found {
    pub name: String,
    pub harness: Harness,
    pub source: PathBuf,
    pub origin: Option<String>,
    pub oauth: bool,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Catalog {
    pub servers: Vec<Found>,
    #[serde(default)]
    pub managed: Vec<super::Server>,
    pub skills: BTreeMap<String, Vec<PathBuf>>,
    pub hidden: BTreeSet<String>,
    pub errors: Vec<PathBuf>,
}

pub fn skill_roots(roots: &HistoryRoots, user: Option<&Path>, cwd: &Path) -> Vec<PathBuf> {
    let mut paths = vec![
        cwd.join(".agents/skills"),
        cwd.join(".claude/skills"),
        cwd.join(".codex/skills"),
    ];
    if let Some(dir) = user {
        paths.push(dir.join(".agents/skills"));
    }
    for h in [Harness::Codex, Harness::Claude] {
        paths.push(home(roots, h).join("skills"));
    }
    paths
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

fn origin(s: &str) -> Option<String> {
    let url = url::Url::parse(s).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.has_host())
        .then(|| url.origin().ascii_serialization())
}

impl Catalog {
    pub fn load(
        roots: &HistoryRoots,
        settings: &Settings,
        cwd: Option<&str>,
        toggle: Option<(String, bool)>,
    ) -> Result<Self> {
        let dir = cwd.map(Path::new);
        ensure!(
            dir.is_none_or(|d| d.is_absolute() && d.is_dir()),
            "Select an existing project folder"
        );
        let mut catalog = Self::discover(roots, dirs::home_dir().as_deref(), dir);
        if let Some(cwd) = cwd {
            catalog.managed = super::read(settings)?
                .into_iter()
                .filter(|s| s.folder.as_deref() == Some(cwd))
                .collect();
            catalog.hidden = hidden(settings, cwd);
            if let Some((name, hide)) = toggle {
                ensure!(
                    catalog.skills.contains_key(&name) || catalog.hidden.contains(&name),
                    "Refresh the skill list"
                );
                catalog.hidden = set_hidden(settings, cwd, &name, hide)?;
            }
        }
        Ok(catalog)
    }

    pub fn discover(roots: &HistoryRoots, user: Option<&Path>, cwd: Option<&Path>) -> Self {
        let mut catalog = Self::default();
        let claude = home(roots, Harness::Claude);
        let config = user
            .filter(|u| {
                u.join(".claude") == claude && std::env::var_os("CLAUDE_CONFIG_DIR").is_none()
            })
            .unwrap_or(&claude)
            .join(".claude.json");
        let mut sources = vec![
            (Harness::Codex, roots.codex_home.join("config.toml")),
            (Harness::Claude, config),
            (
                Harness::Antigravity,
                roots.gemini_home.join("antigravity/mcp_config.json"),
            ),
        ];
        if let Some(dir) = cwd {
            sources.push((Harness::Claude, dir.join(".mcp.json")));
            sources.push((Harness::Codex, dir.join(".codex/config.toml")));
            for path in skill_roots(roots, user, dir) {
                if let Ok(entries) = std::fs::read_dir(path) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if valid_name(&name)
                            && !name.starts_with('.')
                            && entry.path().join("SKILL.md").is_file()
                        {
                            catalog.skills.entry(name).or_default().push(entry.path());
                        }
                    }
                }
            }
        }
        for (h, file) in sources {
            if file.is_file() && catalog.scan(h, &file, cwd).is_err() {
                catalog.errors.push(file);
            }
        }
        catalog.servers.sort_by(|a, b| a.name.cmp(&b.name));
        catalog
    }

    fn scan(&mut self, harness: Harness, path: &Path, cwd: Option<&Path>) -> Result<()> {
        const LIMIT: u64 = 4 * 1024 * 1024;
        let mut text = String::new();
        std::fs::File::open(path)?
            .take(LIMIT + 1)
            .read_to_string(&mut text)?;
        ensure!(text.len() <= LIMIT as usize, "Configuration too large");
        let mut add = |name: &str, url: Option<&str>, auth: bool| {
            if !valid_name(name) {
                return;
            }
            let origin = url.and_then(origin);
            let oauth = origin.is_some()
                && !auth
                && harness != Harness::Antigravity
                && url.is_some_and(|s| {
                    url::Url::parse(s).is_ok_and(|url| {
                        url.scheme() == "https"
                            || matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
                    })
                });
            self.servers.push(Found {
                name: name.into(),
                harness,
                source: path.into(),
                origin,
                oauth,
            });
        };
        if harness == Harness::Codex {
            let doc = text.parse::<DocumentMut>()?;
            if let Some(servers) = doc.get("mcp_servers").and_then(|v| v.as_table_like()) {
                for (name, server) in servers.iter() {
                    let Some(server) = server.as_table_like() else {
                        continue;
                    };
                    let auth = ["bearer_token_env_var", "env_http_headers", "http_headers"]
                        .iter()
                        .any(|k| server.contains_key(k));
                    add(name, server.get("url").and_then(|v| v.as_str()), auth);
                }
            }
        } else {
            let doc: Value = serde_json::from_str(&text)?;
            let project = cwd
                .and_then(Path::to_str)
                .and_then(|p| doc.get("projects")?.get(p));
            let mut merged = BTreeMap::new();
            for entry in [Some(&doc), project].into_iter().flatten() {
                if let Some(servers) = entry["mcpServers"].as_object() {
                    merged.extend(servers);
                }
            }
            for (name, server) in merged {
                let url = server
                    .get("url")
                    .or_else(|| server.get("serverUrl"))
                    .and_then(Value::as_str);
                add(name, url, server.get("headers").is_some());
            }
        }
        Ok(())
    }
}

const PROJECTS: &str = "project_skills";

pub fn hidden(settings: &Settings, cwd: &str) -> BTreeSet<String> {
    settings
        .section(PROJECTS)
        .get(cwd)
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| valid_name(s))
        .map(str::to_owned)
        .collect()
}

pub fn set_hidden(
    settings: &Settings,
    cwd: &str,
    name: &str,
    hide: bool,
) -> Result<BTreeSet<String>> {
    ensure!(
        Path::new(cwd).is_absolute() && valid_name(name),
        "Choose a local project and installed skill"
    );
    let mut updated = None;
    settings.update_section(PROJECTS, |map| {
        let mut names: BTreeSet<String> = match map.get(cwd) {
            Some(v) => match serde_json::from_value(v.clone()) {
                Ok(names) => names,
                Err(_) => return,
            },
            None => BTreeSet::new(),
        };
        if hide {
            names.insert(name.into());
        } else {
            names.remove(name);
        }
        if names.is_empty() {
            map.remove(cwd);
        } else {
            map.insert(cwd.into(), json!(names));
        }
        updated = Some(names);
    })?;
    updated.context("Invalid project skill settings")
}

pub fn codex_skills(names: &BTreeSet<String>) -> Option<String> {
    if names.is_empty() {
        return None;
    }
    let mut skills = Array::new();
    for name in names {
        let mut table = InlineTable::new();
        table.insert("name", name.as_str().into());
        table.insert("enabled", false.into());
        skills.push(table);
    }
    Some(format!("skills.config={skills}"))
}

pub fn claude_skills(names: &BTreeSet<String>) -> Option<String> {
    if names.is_empty() {
        return None;
    }
    let overrides: BTreeMap<_, _> = names.iter().map(|name| (name, "off")).collect();
    Some(json!({"skillOverrides":overrides}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn discovery_is_scoped_and_never_exposes_secrets_or_runs_commands() {
        let dir = tempfile::tempdir().unwrap();
        let roots = HistoryRoots::under_home(dir.path());
        let project = dir.path().join("test");
        fs::create_dir_all(project.join(".agents/skills/report")).unwrap();
        fs::write(project.join(".agents/skills/report/SKILL.md"), "# Report").unwrap();
        fs::create_dir_all(&roots.codex_home).unwrap();
        fs::write(
            roots.codex_home.join("config.toml"),
            r#"[mcp_servers.docs]
url = "https://example.test/secret?token=redacted"
[mcp_servers.cli]
command = "secret"
args = ["secret"]
[mcp_servers.auth]
url = "https://bearer.test"
bearer_token_env_var = "SECRET""#,
        )
        .unwrap();
        let other = roots.gemini_home.join("antigravity");
        fs::create_dir_all(&other).unwrap();
        fs::write(
            other.join("mcp_config.json"),
            r#"{"mcpServers":{"agy":{"serverUrl":"https://agy.test"}}}"#,
        )
        .unwrap();
        let claude = home(&roots, Harness::Claude);
        fs::create_dir_all(&claude).unwrap();
        fs::write(claude.join(".claude.json"),json!({"projects":{project.to_str().unwrap():{"mcpServers":{"local":{"url":"https://project.test"}}},"/else":{"mcpServers":{"wrong":{"command":"secret"}}}}}).to_string()).unwrap();
        fs::write(project.join(".mcp.json"), "{broken").unwrap();
        let found = Catalog::discover(&roots, None, Some(&project));
        assert_eq!(found.errors.len(), 1);
        assert_eq!(found.skills.len(), 1);
        let names = found
            .servers
            .iter()
            .map(|s| (&*s.name, s.oauth))
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                ("agy", false),
                ("auth", false),
                ("cli", false),
                ("docs", true),
                ("local", true)
            ]
        );
        let preview = format!("{:?}", found.servers);
        assert!(!preview.to_lowercase().contains("secret") && !preview.contains("redacted"));
        assert_eq!(
            found.servers[3].origin.as_deref(),
            Some("https://example.test")
        );
    }
    #[test]
    fn switches_do_not_leak_across_folders_and_restore_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::at(dir.path().join("test.json"));
        let cwd = dir.path().to_str().unwrap();
        let names = set_hidden(&settings, cwd, "review", true).unwrap();
        assert_eq!(names, hidden(&settings, cwd));
        assert!(hidden(&settings, "/other").is_empty());
        assert!(set_hidden(&settings, cwd, "*,Bash", true).is_err());
        let toml = codex_skills(&names)
            .unwrap()
            .parse::<DocumentMut>()
            .unwrap();
        assert_eq!(
            toml["skills"]["config"][0]["enabled"].as_bool(),
            Some(false)
        );
        let flags: Value = serde_json::from_str(&claude_skills(&names).unwrap()).unwrap();
        assert_eq!(flags["skillOverrides"]["review"], "off");
        set_hidden(&settings, cwd, "review", false).unwrap();
        assert!(hidden(&settings, cwd).is_empty());
    }
}
