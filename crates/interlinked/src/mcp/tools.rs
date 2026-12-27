use agent_history_lib::Harness;
use anyhow::{bail, Context, Result};
#[cfg(any(test, target_os = "macos"))]
use interlinked_host::mcp::auth_args;
use interlinked_host::mcp::catalog::Catalog;
use interlinked_host::protocol::{Event as Response, Request};
use uuid::Uuid;

use super::Server;
#[cfg(test)]
use super::Transport;
#[cfg(target_os = "macos")]
use crate::providers::{env_home, home};
use crate::state::App;
use crate::workers::Message;

#[derive(Default, Clone, Copy, PartialEq)]
pub enum Page {
    #[default]
    Managed,
    Computer,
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
        m.catalog = None;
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

    pub fn update_computer_mcp(&mut self, before: Option<Server>, after: Option<Server>) {
        let Some(open) = &self.open else { return };
        let route = self.session_route(&open.key);
        self.mcp_work(move || {
            let route = route?.context("Select a remote session")?;
            let request = Request::ManageMcp {
                cwd: route.cwd.clone(),
                before: before.map(Box::new),
                after: after.map(|mut server| {
                    server.folder = Some(route.cwd);
                    Box::new(server)
                }),
            };
            let Response::ProjectTools(catalog) =
                crate::computers::ssh::fetch(&route.host.destination, request)?
            else {
                bail!("Update interlinked-host")
            };
            Ok(Some(catalog))
        });
    }

    pub fn mcp_auth(&mut self, h: Harness, name: String, managed: Option<Server>, remote: bool) {
        if self.demo.is_some() {
            return;
        }
        #[cfg(target_os = "macos")]
        if let Err(e) = self.start_mcp_auth(h, name, managed, remote) {
            self.toast("Could not sign in", Some(e.to_string()), true);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (h, name, managed, remote);
    }
    #[cfg(target_os = "macos")]
    fn start_mcp_auth(
        &mut self,
        h: Harness,
        name: String,
        managed: Option<Server>,
        remote: bool,
    ) -> Result<()> {
        use crate::computers::ssh;
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        use portable_pty::CommandBuilder;
        let open = self.open.as_ref().context("Select a session to sign in")?;
        if remote {
            let route = self
                .session_route(&open.key)?
                .context("Select a remote session")?;
            ssh::validate(&route.host.destination)?;
            let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&(
                &route.cwd,
                h,
                name,
                managed.is_some(),
            ))?);
            return self.auth_terminal(route.cwd, move || {
                let mut cmd = CommandBuilder::new("/usr/bin/ssh");
                cmd.arg("-tt");
                for opt in ssh::OPTIONS {
                    cmd.arg(*opt);
                }
                cmd.arg("--");
                cmd.arg(route.host.destination);
                cmd.arg(format!("interlinked-host --mcp-login {payload}"));
                Ok(cmd)
            });
        }
        let args = auth_args(h, &name, managed.as_ref(), false)?;
        let dir = home(&self.roots, h);
        let cwd = managed
            .as_ref()
            .and_then(|v| v.folder.clone())
            .or_else(|| {
                if managed.is_none() {
                    open.meta.path.clone()
                } else {
                    None
                }
            })
            .or_else(|| dirs::home_dir().map(|p| p.to_string_lossy().into_owned()))
            .context("Missing project")?;
        anyhow::ensure!(
            std::path::Path::new(&cwd).is_absolute() && std::path::Path::new(&cwd).is_dir(),
            "Missing project folder"
        );
        self.auth_terminal(cwd.clone(), move || {
            let (binary, path) = crate::runner::executable(h)?;
            let mut cmd = CommandBuilder::new(binary);
            if let Some((var, path)) = env_home(h, &dir) {
                cmd.env(var, path);
            } else if h == Harness::Claude {
                cmd.env_remove("CLAUDE_CONFIG_DIR");
            }
            cmd.env("PATH", path);
            cmd.cwd(cwd);
            cmd.args(args);
            Ok(cmd)
        })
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
