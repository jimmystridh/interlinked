use crate::{state::App, workspace::Panel};
use agent_history_lib::{Harness, Settings};
use anyhow::{ensure, Context, Result};
#[cfg(test)]
use interlinked_host::mcp::enabled;
use interlinked_host::mcp::{read, SECTION};
pub use interlinked_host::mcp::{Server, Transport};
use rune::TextEdit;
use serde_json::json;
mod tools;
use interlinked_host::mcp::catalog::Catalog;
pub use tools::{Event, Page};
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
    pub page: Page,
    pub catalog: Option<Box<Catalog>>,
    pub loading: Option<uuid::Uuid>,
    pub feedback: Option<String>,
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
