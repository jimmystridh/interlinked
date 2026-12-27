use std::path::PathBuf;

use agent_history_lib::{Harness, ResumeCommand};
use anyhow::{bail, ensure, Context, Result};
use interlinked_host::mcp::catalog::Catalog;
use interlinked_host::protocol::{Event as Response, Request};
use uuid::Uuid;

use super::{Server, Transport};
use crate::providers::{env_home, home};
use crate::state::App;
use crate::workers::Message;

#[derive(Default, Clone, Copy, PartialEq)]
pub enum Page {
    #[default]
    Managed,
    Discovered,
    Skills,
}

pub struct Event {
    request: Uuid,
    result: Result<Option<Box<Catalog>>, String>,
}

impl Event {
    pub fn apply(self, s: &mut App) -> bool {
        let Some(m) = s.mcp_mut().filter(|m| m.loading == Some(self.request)) else {
            return false;
        };
        m.loading = None;
        match self.result {
            Ok(Some(catalog)) => m.catalog = Some(catalog),
            Ok(None) => m.feedback = Some(
                "Finish authentication in the terminal. The selected CLI stores the credentials."
                    .into(),
            ),
            Err(e) => m.error = Some(e),
        }
        true
    }
}

fn auth_args(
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
            bail!("OAuth requires an HTTP server without a bearer token")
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

impl App {
    fn mcp_work(&mut self, work: impl FnOnce() -> Result<Option<Box<Catalog>>> + Send + 'static) {
        if self.demo.is_some() {
            return;
        }
        let request = Uuid::new_v4();
        let Some(m) = self.mcp_mut() else {
            return;
        };
        if m.loading.is_some() {
            return;
        }
        m.loading = Some(request);
        m.error = None;
        m.feedback = None;
        let out = self.workers.outbox();
        std::thread::spawn(move || {
            let result = work().map_err(|e| e.to_string());
            out.send(Message::Mcp(Event { request, result }));
        });
    }

    pub fn show_tools(&mut self, page: Page, toggle: Option<(String, bool)>) {
        let Some(m) = self.mcp_mut() else { return };
        m.page = page;
        m.confirm = None;
        if page == Page::Managed {
            return;
        }
        if self.demo.is_some() {
            self.mcp_mut().unwrap().catalog = Some(Box::default());
            return;
        }
        let roots = self.roots.clone();
        let settings = self.settings.clone();
        let cwd = self.open.as_ref().and_then(|o| o.meta.path.clone());
        let target = self
            .open
            .as_ref()
            .map(|o| self.session_route(&o.key))
            .transpose()
            .map(Option::flatten);
        self.mcp_work(move || {
            if let Some(route) = target? {
                let request = Request::ProjectTools {
                    cwd: route.cwd,
                    toggle,
                };
                let Response::ProjectTools(catalog) =
                    crate::computers::ssh::fetch(&route.host.destination, request)?
                else {
                    bail!("Update interlinked-host on this computer")
                };
                return Ok(Some(catalog));
            }
            Ok(Some(Box::new(Catalog::load(
                &roots,
                &settings,
                cwd.as_deref(),
                toggle,
            )?)))
        });
    }

    pub fn mcp_auth(&mut self, h: Harness, name: String, managed: Option<Server>, logout: bool) {
        if self.demo.is_some() {
            return;
        }
        let terminal = self.terminal();
        let dir = home(&self.roots, h);
        let cwd = if let Some(server) = &managed {
            server.folder.as_ref().map(PathBuf::from)
        } else {
            self.open
                .as_ref()
                .and_then(|o| o.meta.path.as_deref())
                .map(PathBuf::from)
        };
        self.mcp_work(move || {
            let args = auth_args(h, &name, managed.as_ref(), logout)?;
            let (binary, path) = crate::runner::executable(h)?;
            let mut argv = vec!["/usr/bin/env".to_owned()];
            if let Some((var, path)) = env_home(h, &dir) {
                argv.push(format!("{var}={}", path.display()));
            } else if h == Harness::Claude {
                argv.extend(["-u".into(), "CLAUDE_CONFIG_DIR".into()]);
            }
            argv.push(format!("PATH={}", path.to_string_lossy()));
            argv.push(binary.display().to_string());
            argv.extend(args);
            let working_directory = cwd.or_else(dirs::home_dir).context("No home directory")?;
            ensure!(
                working_directory.is_absolute() && working_directory.is_dir(),
                "Missing project folder"
            );
            terminal.launch(&ResumeCommand {
                argv,
                working_directory: Some(working_directory),
            })?;
            Ok(None)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn auth_uses_profile_native_tools_and_rejects_credentials_and_flags() {
        let mut server = Server {
            name: "docs".into(),
            enabled: true,
            folder: None,
            harness: None,
            transport: Transport::Http {
                url: "https://example.test/mcp".into(),
                bearer: None,
            },
        };
        let args = auth_args(Harness::Codex, "docs", Some(&server), false).unwrap();
        assert_eq!(&args[2..], ["mcp", "login", "docs"]);
        assert!(args[1].starts_with("mcp_servers.docs="));
        assert_eq!(
            auth_args(Harness::Claude, "docs", None, true).unwrap(),
            ["mcp", "logout", "docs"]
        );
        assert_eq!(
            auth_args(Harness::Claude, "docs", Some(&server), false)
                .unwrap()
                .last()
                .unwrap(),
            "/mcp"
        );
        assert!(auth_args(Harness::Codex, "--help", None, false).is_err());
        for url in [
            "http://insecure.test",
            "https://example.test/?api_key=token",
        ] {
            server.transport = Transport::Http {
                url: url.into(),
                bearer: None,
            };
            assert!(auth_args(Harness::Claude, "docs", Some(&server), false).is_err());
        }
    }
}
