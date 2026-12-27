//! Profile-owned additions to the harnesses' own MCP configurations.
pub mod catalog;
use std::collections::{BTreeMap, HashMap};

use agent_history_lib::{Harness, Settings};
use anyhow::{ensure, Context, Result};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tempfile::NamedTempFile;
use toml_edit::{Array, InlineTable};

pub const SECTION: &str = "mcp";

pub fn auth_args(
    h: Harness,
    name: &str,
    managed: Option<&Server>,
    logout: bool,
) -> Result<Vec<String>> {
    ensure!(
        matches!(h, Harness::Codex | Harness::Claude)
            && !name.starts_with('-')
            && !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')),
        "Invalid MCP name"
    );
    let mut args = Vec::new();
    if let Some(server) = managed {
        server.validate()?;
        ensure!(
            server.name == name && server.harness.is_none_or(|v| v == h),
            "Select the configured server"
        );
        let Transport::Http { url, bearer: None } = &server.transport else {
            anyhow::bail!("OAuth requires an HTTP server without a bearer token")
        };
        let address = url::Url::parse(url)?;
        ensure!(
            address.scheme() == "https"
                || matches!(
                    address.host_str(),
                    Some("localhost" | "127.0.0.1" | "[::1]")
                ),
            "Use HTTPS to sign in"
        );
        ensure!(
            address.query().is_none() && !url.chars().any(|c| c.is_control()),
            "Remove URL parameters before signing in"
        );
        if h == Harness::Claude {
            // Claude's non-interactive mcp login ignores --mcp-config. Open its
            // interactive authentication picker with only the requested server.
            let config = serde_json::json!({"mcpServers":{(name):{"type":"http","url":url}}});
            return Ok(vec![
                format!("--mcp-config={config}"),
                "--strict-mcp-config".into(),
                "/mcp".into(),
            ]);
        }
        args.extend(["-c".into(), server.codex()]);
    }
    args.extend([
        "mcp".into(),
        if logout { "logout" } else { "login" }.into(),
        name.to_owned(),
    ]);
    Ok(args)
}

pub fn project_change(
    settings: &Settings,
    cwd: &str,
    before: Option<Server>,
    after: Option<Server>,
) -> Result<()> {
    let selected = after
        .as_ref()
        .or(before.as_ref())
        .context("Select a server")?;
    ensure!(
        std::path::Path::new(cwd).is_absolute() && std::path::Path::new(cwd).is_dir(),
        "Missing project"
    );
    for server in before.iter().chain(after.iter()) {
        server.validate()?;
        ensure!(
            server.name == selected.name
                && server.folder.as_deref() == Some(cwd)
                && server.harness == selected.harness,
            "Server scope changed"
        );
    }
    let old = read(settings)?;
    let mut list = old.clone();
    let index = list.iter().position(|s| {
        s.harness == selected.harness && s.folder == selected.folder && s.name == selected.name
    });
    ensure!(
        index.map(|i| &list[i]) == before.as_ref(),
        "Server changed. Refresh first."
    );
    if let Some(i) = index {
        list.remove(i);
    }
    if let Some(server) = after {
        list.push(server);
    }
    let mut changed = false;
    settings.update_section(SECTION, |section| {
        if section.get("servers").cloned().unwrap_or(json!([])) == json!(old) {
            section.insert("servers".into(), json!(list));
            changed = true;
        }
    })?;
    ensure!(changed, "Concurrent change. Refresh first.");
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    pub name: String,
    pub harness: Option<Harness>,
    pub folder: Option<String>,
    pub enabled: bool,
    pub transport: Transport,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<String>,
    },
    Http {
        url: String,
        bearer: Option<String>,
    },
}

impl Server {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.is_empty()
                && self.name.len() <= 64
                && self
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
            "Use 1–64 letters, digits, underscores or dashes for the name"
        );
        ensure!(
            matches!(
                self.harness,
                None | Some(Harness::Claude | Harness::Codex | Harness::Antigravity)
            ),
            "Unsupported harness"
        );
        if let Some(path) = &self.folder {
            ensure!(
                std::path::Path::new(path).is_absolute(),
                "Choose an absolute folder path"
            );
        }
        let valid_env = |name: &str| {
            !name.is_empty()
                && name.bytes().enumerate().all(|(i, b)| {
                    b.is_ascii_alphabetic() || b == b'_' || (i > 0 && b.is_ascii_digit())
                })
        };
        match &self.transport {
            Transport::Stdio { command, args, env } => {
                ensure!(
                    !command.trim().is_empty()
                        && std::iter::once(command)
                            .chain(args)
                            .all(|s| !s.contains(['\0', '\r', '\n'])),
                    "Enter an executable and optional arguments on one line"
                );
                ensure!(
                    env.iter().all(|s| valid_env(s)),
                    "Enter environment variable names separated by spaces"
                );
            }
            Transport::Http { url, bearer } => {
                let parsed = url::Url::parse(url).context("Enter a complete HTTP or HTTPS URL")?;
                ensure!(
                    matches!(parsed.scheme(), "http" | "https")
                        && parsed.has_host()
                        && parsed.username().is_empty()
                        && parsed.password().is_none()
                        && parsed.fragment().is_none(),
                    "Enter an HTTP or HTTPS URL without embedded credentials or fragments"
                );
                if let Some(var) = bearer {
                    ensure!(
                        valid_env(var),
                        "Enter the name of a bearer token environment variable"
                    );
                    ensure!(
                        parsed.scheme() == "https"
                            || matches!(
                                parsed.host_str(),
                                Some("localhost" | "127.0.0.1" | "[::1]")
                            ),
                        "Use HTTPS for bearer tokens outside localhost"
                    );
                }
            }
        }
        Ok(())
    }

    pub fn codex(&self) -> String {
        let mut table = InlineTable::new();
        match &self.transport {
            Transport::Stdio { command, args, env } => {
                table.insert("command", command.as_str().into());
                table.insert(
                    "args",
                    args.iter().map(String::as_str).collect::<Array>().into(),
                );
                table.insert(
                    "env_vars",
                    env.iter().map(String::as_str).collect::<Array>().into(),
                );
            }
            Transport::Http { url, bearer } => {
                table.insert("url", url.as_str().into());
                if let Some(name) = bearer {
                    table.insert("bearer_token_env_var", name.as_str().into());
                }
            }
        }
        format!("mcp_servers.{}={table}", self.name)
    }

    fn claude(&self) -> Result<Value> {
        let read = |name: &str| {
            std::env::var(name).with_context(|| {
                format!(
                    "MCP server {} requires {name} in the app environment",
                    self.name
                )
            })
        };
        Ok(match &self.transport {
            Transport::Stdio { command, args, env } => {
                let env = env
                    .iter()
                    .map(|name| Ok((name, read(name)?)))
                    .collect::<Result<HashMap<_, _>>>()?;
                json!({"type":"stdio","command":command,"args":args,"env":env})
            }
            Transport::Http { url, bearer } => {
                let mut config = json!({"type":"http","url":url});
                if let Some(name) = bearer {
                    config["headers"] = json!({"Authorization":format!("Bearer {}", read(name)?)});
                }
                config
            }
        })
    }
}

pub fn claude_file(servers: &[Server]) -> Result<Option<NamedTempFile>> {
    if servers.is_empty() {
        return Ok(None);
    }
    let entries = servers
        .iter()
        .map(|s| Ok((&s.name, s.claude()?)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let file = tempfile::Builder::new().suffix(".json").tempfile()?;
    serde_json::to_writer(&file, &json!({"mcpServers":entries}))?;
    Ok(Some(file))
}

pub fn read(settings: &Settings) -> Result<Vec<Server>> {
    let Some(value) = settings.section(SECTION).remove("servers") else {
        return Ok(Vec::new());
    };
    let entries: Vec<Server> =
        serde_json::from_value(value).context("Invalid MCP configuration")?;
    for server in &entries {
        server.validate()?;
    }
    Ok(entries)
}

pub fn enabled(settings: &Settings, harness: Harness, cwd: &str) -> Result<Vec<Server>> {
    let mut matched = BTreeMap::new();
    for server in read(settings)? {
        if server.harness.is_some_and(|h| h != harness)
            || server.folder.as_deref().is_some_and(|f| f != cwd)
        {
            continue;
        }
        let rank = (server.folder.is_some(), server.harness.is_some());
        let entry = matched.entry(server.name.clone()).or_insert((rank, None));
        if rank >= entry.0 {
            *entry = (rank, server.enabled.then_some(server));
        }
    }
    Ok(matched.into_values().filter_map(|(_, s)| s).collect())
}

#[test]
fn remote_changes_are_scoped_and_reject_stale_settings() {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings::at(dir.path().join("settings.json"));
    let cwd = dir.path().to_str().unwrap();
    let mut server = Server {
        name: "demo".into(),
        folder: None,
        harness: None,
        enabled: false,
        transport: Transport::Http {
            url: "https://example.test/".into(),
            bearer: None,
        },
    };
    assert!(project_change(&settings, cwd, None, Some(server.clone())).is_err());
    server.folder = Some(cwd.into());
    project_change(&settings, cwd, None, Some(server.clone())).unwrap();
    assert!(project_change(&settings, cwd, None, Some(server.clone())).is_err());
    let old = server.clone();
    server.enabled = true;
    project_change(&settings, cwd, Some(old.clone()), Some(server.clone())).unwrap();
    assert!(project_change(&settings, cwd, Some(old), None).is_err());
    assert_eq!(enabled(&settings, Harness::Codex, cwd).unwrap().len(), 1);
    project_change(&settings, cwd, Some(server), None).unwrap();
    assert!(read(&settings).unwrap().is_empty());
}
