//! Profile-owned additions to the harnesses' own MCP configurations.
use std::collections::{BTreeMap, HashMap};

use agent_history_lib::{Harness, Settings};
use anyhow::{ensure, Context, Result};
use rune::TextEdit;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tempfile::NamedTempFile;
use toml_edit::{Array, InlineTable};

use crate::{state::App, workspace::Panel};

const SECTION: &str = "mcp";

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
    fn validate(&self) -> Result<()> {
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

fn read(settings: &Settings) -> Result<Vec<Server>> {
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

pub struct Editor {
    pub index: Option<usize>,
    pub harness: Option<Harness>,
    pub folder: Option<String>,
    pub http: bool,
    pub name: TextEdit,
    pub target: TextEdit,
    pub variables: TextEdit,
}

impl Editor {
    pub fn new(server: Option<(usize, &Server)>) -> Self {
        let mut editor = Self {
            index: None,
            harness: None,
            folder: None,
            http: false,
            name: TextEdit::new(""),
            target: TextEdit::new(""),
            variables: TextEdit::new(""),
        };
        editor.name.focused = true;
        if let Some((index, server)) = server {
            editor.index = Some(index);
            editor.name = TextEdit::new(&server.name);
            editor.harness = server.harness;
            editor.folder = server.folder.clone();
            match &server.transport {
                Transport::Http { url, bearer } => {
                    editor.http = true;
                    editor.target = TextEdit::new(url);
                    editor.variables = TextEdit::new(bearer.as_deref().unwrap_or_default());
                }
                Transport::Stdio { command, args, env } => {
                    let cmd =
                        shlex::try_join(std::iter::once(command).chain(args).map(String::as_str))
                            .unwrap_or_default();
                    editor.target = TextEdit::new(&cmd);
                    editor.variables = TextEdit::new(env.join(" "));
                }
            }
        }
        editor
    }

    fn parse(&self, enabled: bool) -> Result<Server> {
        let target = self.target.text.trim();
        let vars = self.variables.text.trim();
        let transport = if self.http {
            Transport::Http {
                url: target.into(),
                bearer: (!vars.is_empty()).then(|| vars.to_owned()),
            }
        } else {
            let mut words = shlex::split(target)
                .context("Check the quotes around the command arguments")?
                .into_iter();
            Transport::Stdio {
                command: words.next().context("Enter the server command")?,
                args: words.collect(),
                env: vars.split_whitespace().map(str::to_owned).collect(),
            }
        };
        let server = Server {
            name: self.name.text.trim().into(),
            harness: self.harness,
            folder: self.folder.clone(),
            enabled,
            transport,
        };
        server.validate()?;
        Ok(server)
    }
}

#[derive(Default)]
pub struct Manager {
    pub servers: Vec<Server>,
    pub edit: Option<Editor>,
    pub confirm: Option<usize>,
    pub error: Option<String>,
}

impl Manager {
    pub fn begin(&mut self, index: Option<usize>) {
        self.edit = Some(Editor::new(index.map(|i| (i, &self.servers[i]))));
        self.error = None;
        self.confirm = None;
    }

    pub fn save(&mut self, settings: &Settings) -> Result<()> {
        let editor = self.edit.as_ref().context("Choose a server")?;
        let mut servers = self.servers.clone();
        let index = editor.index.unwrap_or(servers.len());
        let server = editor.parse(servers.get(index).is_none_or(|s| s.enabled))?;
        ensure!(
            !servers.iter().enumerate().any(|(i, s)| i != index
                && (&s.name, s.harness, &s.folder)
                    == (&server.name, server.harness, &server.folder)),
            "That name already exists in this scope"
        );
        if index == servers.len() {
            servers.push(server)
        } else {
            servers[index] = server;
        }
        self.store(settings, servers)
    }

    pub fn store(&mut self, settings: &Settings, servers: Vec<Server>) -> Result<()> {
        let mut written = false;
        settings.update_section(SECTION, |section| {
            let current = section.get("servers").cloned().unwrap_or_else(|| json!([]));
            if current == json!(self.servers) {
                section.insert("servers".into(), json!(servers));
                written = true;
            }
        })?;
        ensure!(
            written,
            "MCP configuration changed on disk. Reopen MCP servers and try again."
        );
        *self = Self {
            servers,
            ..Self::default()
        };
        Ok(())
    }
}

impl App {
    pub fn show_mcp(&mut self) {
        let mut manager = Manager::default();
        match read(&self.settings) {
            Ok(servers) => manager.servers = servers,
            Err(e) => manager.error = Some(e.to_string()),
        }
        self.panel = Some(Panel::Mcp(Box::new(manager)));
    }

    pub fn mcp_mut(&mut self) -> Option<&mut Manager> {
        match &mut self.panel {
            Some(Panel::Mcp(m)) => Some(m),
            _ => None,
        }
    }

    pub fn update_mcp(&mut self, change: impl FnOnce(&mut Manager, &Settings) -> Result<()>) {
        if let Some(Panel::Mcp(m)) = &mut self.panel {
            m.error = change(m, &self.settings).err().map(|e| e.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_overrides_round_trip_and_stale_edits_do_not_overwrite() {
        let mut s = crate::demo_app(false);
        s.show_mcp();
        let settings = s.settings.clone();
        let m = s.mcp_mut().unwrap();
        m.begin(None);
        let e = m.edit.as_mut().unwrap();
        e.name = TextEdit::new("tools");
        e.target = TextEdit::new("tools --dir 'a b'");
        e.variables = TextEdit::new("REGION");
        m.save(&settings).unwrap();
        m.begin(Some(0));
        assert_eq!(m.edit.as_ref().unwrap().parse(true).unwrap(), m.servers[0]);
        let mut servers = m.servers.clone();
        let mut local = servers[0].clone();
        local.enabled = false;
        local.harness = Some(Harness::Codex);
        local.folder = Some("/project".into());
        servers.push(local);
        m.store(&settings, servers).unwrap();
        assert!(enabled(&settings, Harness::Codex, "/project")
            .unwrap()
            .is_empty());
        assert_eq!(
            enabled(&settings, Harness::Claude, "/project")
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            enabled(&settings, Harness::Codex, "/other").unwrap().len(),
            1
        );
        assert!(Manager::default().store(&settings, vec![]).is_err());
        assert_eq!(read(&settings).unwrap().len(), 2);
        m.store(&settings, Vec::new()).unwrap();
        assert!(read(&settings).unwrap().is_empty());
    }
    #[test]
    fn reject_invalid_commands_and_credential_urls() {
        let mut e = Editor::new(None);
        e.target = TextEdit::new("run --ok");
        e.name = TextEdit::new("tools.foo");
        assert!(e.parse(true).is_err());
        e.name = TextEdit::new("tools");
        e.target = TextEdit::new("run 'unfinished");
        assert!(e.parse(true).is_err());
        e.http = true;
        e.target = TextEdit::new("https://user:pass@server.invalid");
        assert!(e.parse(true).is_err());
        e.target = TextEdit::new("https://server.invalid/mcp");
        e.variables = TextEdit::new("TEST_TOKEN");
        let server = e.parse(true).unwrap();
        assert!(server.codex().contains("bearer_token_env_var"));
    }
}
