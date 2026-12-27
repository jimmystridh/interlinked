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
