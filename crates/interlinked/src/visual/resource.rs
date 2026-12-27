//! A read-only MCP Apps client. A transcript can identify a tool, but can
//! never supply the executable, URL, headers, or UI resource to fetch.
use std::io::{BufRead, Read};
use std::path::Path;
use std::time::Duration;

use agent_history_lib::{Harness, ToolCall, ToolKind, ToolStatus};
use anyhow::{bail, ensure, Context, Result};
use interlinked_host::mcp::{Server, Transport};
use rune::El;
use rune_kit::{Button, ButtonVariant, Kit};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

use super::interactive::{resource_html, Preview, MAX_HTML};
use super::{App, Message, OpenSession};
use crate::catalog::SessionKey;

const LIMIT: u64 = 2 * 1024 * 1024;
const WAIT: Duration = Duration::from_secs(20);

pub struct Event {
    key: SessionKey,
    dark: bool,
    result: Result<Step, String>,
}

enum Step {
    Confirm {
        server: Server,
        cwd: String,
        tool: String,
        invocation: Value,
    },
    Show(Preview),
}

fn launch(
    app: &App,
    key: SessionKey,
    dark: bool,
    work: impl FnOnce() -> Result<Step> + Send + 'static,
) {
    let out = app.workers.outbox();
    std::thread::spawn(move || {
        let result = work().map_err(|e| e.to_string());
        out.send(Message::McpApp(Box::new(Event { key, dark, result })));
    });
}

fn confirm(server: &Server) -> bool {
    let target = match &server.transport {
        Transport::Stdio { command, .. } => {
            format!("Start {command} in the session folder with your Mac account.")
        }
        Transport::Http { url, .. } => match url::Url::parse(url) {
            Ok(url) => format!("Connect to {}.", url.origin().ascii_serialization()),
            Err(_) => return false,
        },
    };
    let text=format!("Load an app from {}?\n\n{target} Interlinked will read its UI resource without repeating the tool call. The app can see this tool’s input and saved result. Only load apps you trust.",server.name);
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn interlinked_confirm_app(text: *const std::ffi::c_char) -> bool;
        }
        std::ffi::CString::new(text)
            .is_ok_and(|text| unsafe { interlinked_confirm_app(text.as_ptr()) })
    }
    #[cfg(not(target_os = "macos"))]
    {
        drop(text);
        false
    }
}

impl Event {
    pub fn apply(self, s: &mut App) -> bool {
        if s.demo.is_some()
            || !s
                .open
                .iter()
                .chain(s.split.other.iter())
                .any(|o| o.key == self.key)
        {
            return false;
        }
        match self.result {
            Ok(Step::Confirm {
                server,
                cwd,
                tool,
                invocation,
            }) => {
                if confirm(&server) {
                    s.toast("Loading app…", None, false);
                    launch(s, self.key, self.dark, move || {
                        let html = fetch(server, &cwd, &tool)?;
                        Ok(Step::Show(Preview {
                            html,
                            app: Some(invocation),
                        }))
                    });
                }
            }
            Ok(Step::Show(preview)) => preview.show(s, self.dark),
            Err(error) => s.toast("App unavailable", Some(error), true),
        }
        true
    }
}

fn identity(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix("mcp__")
        .and_then(|n| n.split_once("__"))
        .or_else(|| name.split_once('.'))
        .filter(|(server, tool)| {
            !server.is_empty() && !tool.is_empty() && server.len() <= 64 && tool.len() <= 256
        })
}

pub fn button(s: &App, open: &OpenSession, call: &ToolCall, k: &'static Kit) -> Option<El> {
    if s.demo.is_some() || call.status != ToolStatus::Succeeded || call.kind != ToolKind::Other {
        return None;
    }
    let (name, tool) = identity(&call.name)?;
    let cwd = open.meta.path.clone()?;
    if !Path::new(&cwd).is_absolute()
        || call.output.as_ref().is_some_and(|o| o.len() > MAX_HTML)
        || call.input.to_string().len() > MAX_HTML
    {
        return None;
    }
    let name = name.to_owned();
    let tool = tool.to_owned();
    let input = call.input.clone();
    let result = call.output.clone().unwrap_or_default();
    let key = open.key.clone();
    let harness = call
        .key
        .split_once('/')
        .and_then(|(badge, _)| Harness::all().iter().find(|h| h.badge() == badge))
        .copied()
        .unwrap_or(open.meta.harness);
    Some(Button::new("Load MCP app…").variant(ButtonVariant::Outline).on_press(move|s:&mut App|{
        if s.demo.is_some(){return;}
        let (cwd,name,tool)=(cwd.clone(),name.clone(),tool.clone());
        let settings=s.settings.clone();
        let args=input.clone();
        let output=result.clone();
        launch(s,key.clone(),k.dark,move||{
            let server=interlinked_host::mcp::enabled(&settings,harness,&cwd)?.into_iter().find(|s|s.name==name)
                .context("This server is not enabled under Managed servers.")?;
            let result=serde_json::from_str::<Value>(&output).ok().filter(|v|v["content"].is_array())
                .unwrap_or_else(||json!({"content":[{"type":"text","text":output}]}));
            let invocation=json!({"arguments":if args.is_object(){args}else{json!({})},"result":result});
            Ok(Step::Confirm{server,cwd,tool,invocation})
        });
    }).build(k))
}

enum Client {
    Command {
        child: Box<tokio::process::Child>,
        input: tokio::process::ChildStdin,
        output: tokio::process::ChildStdout,
    },
    Http {
        url: String,
        bearer: Option<String>,
        session: Option<String>,
        agent: ureq::Agent,
    },
}

impl Client {
    fn new(server: Server, cwd: &str) -> Result<Self> {
        server.validate()?;
        match server.transport {
            Transport::Stdio { command, args, env } => {
                use std::process::Stdio;
                let mut cmd = tokio::process::Command::new(command);
                let mut allowed = vec![
                    "HOME",
                    "USER",
                    "PATH",
                    "LANG",
                    "SHELL",
                    "TMPDIR",
                    "SystemRoot",
                    "USERPROFILE",
                    "APPDATA",
                    "LOCALAPPDATA",
                    "TEMP",
                    "PATHEXT",
                ];
                allowed.extend(env.iter().map(String::as_str));
                cmd.env_clear();
                for name in allowed {
                    if let Some(value) = std::env::var_os(name) {
                        cmd.env(name, value);
                    }
                }
                let mut child = cmd
                    .args(args)
                    .current_dir(cwd)
                    .kill_on_drop(true)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .context("Cannot start the configured MCP server")?;
                let input = child.stdin.take().context("Missing MCP input")?;
                let output = child.stdout.take().context("Missing MCP output")?;
                Ok(Self::Command {
                    child: Box::new(child),
                    input,
                    output,
                })
            }
            Transport::Http { url, bearer } => {
                let bearer = bearer
                    .map(|name| {
                        std::env::var(name)
                            .context("The server’s bearer token variable is unavailable")
                    })
                    .transpose()?;
                Ok(Self::Http {
                    url,
                    bearer,
                    session: None,
                    agent: ureq::AgentBuilder::new()
                        .redirects(0)
                        .timeout(Duration::from_secs(6))
                        .build(),
                })
            }
        }
    }

    async fn request(&mut self, method: &str, id: Option<u32>, params: Value) -> Result<Value> {
        let mut frame = json!({"jsonrpc":"2.0","method":method,"params":params});
        if let Some(id) = id {
            frame["id"] = id.into();
        }
        let response = match self {
            Client::Command { input, output, .. } => {
                input.write_all(format!("{frame}\n").as_bytes()).await?;
                input.flush().await?;
                let Some(id) = id else { return Ok(Value::Null) };
                let mut incoming = tokio::io::BufReader::new(output.take(LIMIT));
                loop {
                    let mut line = String::new();
                    let n = incoming.read_line(&mut line).await?;
                    ensure!(n != 0, "MCP server closed or exceeded the response limit");
                    let value: Value =
                        serde_json::from_str(&line).context("Invalid MCP response")?;
                    if value["id"] == id {
                        break value;
                    }
                }
            }
            Client::Http {
                url,
                bearer,
                session,
                agent,
            } => {
                let mut req = agent
                    .post(url)
                    .set("Content-Type", "application/json")
                    .set("Accept", "application/json, text/event-stream");
                if let Some(token) = bearer {
                    req = req.set("Authorization", &format!("Bearer {token}"));
                }
                if let Some(key) = session.as_deref() {
                    req = req.set("Mcp-Session-Id", key);
                }
                if method != "initialize" {
                    req = req.set("Mcp-Protocol-Version", "2025-06-18");
                }
                let response = req.send_string(&frame.to_string()).map_err(|_| {
                    anyhow::anyhow!("MCP request failed. Check the URL and authentication.")
                })?;
                ensure!(
                    (200..300).contains(&response.status()),
                    "MCP server refused the request"
                );
                if method == "initialize" {
                    if let Some(key) = response.header("Mcp-Session-Id") {
                        ensure!(
                            key.len() <= 4096 && key.bytes().all(|b| b.is_ascii_graphic()),
                            "Invalid MCP session ID"
                        );
                        *session = Some(key.to_owned());
                    }
                }
                let Some(id) = id else { return Ok(Value::Null) };
                let stream = response.content_type() == "text/event-stream";
                let body = response.into_reader().take(LIMIT);
                if stream {
                    let mut parsed = None;
                    for line in std::io::BufReader::new(body).lines() {
                        let line = line?;
                        if let Some(data) = line.strip_prefix("data:") {
                            if let Ok(value) = serde_json::from_str::<Value>(data.trim()) {
                                if value["id"] == id {
                                    parsed = Some(value);
                                    break;
                                }
                            }
                        }
                    }
                    parsed.context("Missing MCP event")?
                } else {
                    serde_json::from_reader(body).context("Invalid MCP response")?
                }
            }
        };
        ensure!(
            response["id"] == json!(id) && response["result"].is_object(),
            "MCP request failed"
        );
        Ok(response["result"].clone())
    }

    async fn read(&mut self, tool: &str) -> Result<String> {
        self.request("initialize",Some(1),json!({
            "protocolVersion":"2025-06-18",
            "capabilities":{"extensions":{"io.modelcontextprotocol/ui":{"mimeTypes":["text/html;profile=mcp-app"]}}},
            "clientInfo":{"name":"Interlinked","version":env!("CARGO_PKG_VERSION")}
        })).await?;
        self.request("notifications/initialized", None, json!({}))
            .await?;
        let mut params = json!({});
        for id in 2..10 {
            let page = self.request("tools/list", Some(id), params).await?;
            let tools = page["tools"].as_array().context("Missing tool list")?;
            if let Some(entry) = tools.iter().find(|t| t["name"] == tool) {
                let meta = &entry["_meta"];
                let uri = meta["ui"]["resourceUri"]
                    .as_str()
                    .or_else(|| meta["ui/resourceUri"].as_str())
                    .filter(|url| url.starts_with("ui://") && url.len() <= 4096)
                    .context("This tool has no MCP app")?;
                let resource = self
                    .request("resources/read", Some(10), json!({"uri":uri}))
                    .await?;
                let item = resource["contents"]
                    .as_array()
                    .and_then(|v| v.iter().find(|r| r["uri"] == uri))
                    .context("Missing app resource")?;
                return resource_html(&json!({"type":"resource","resource":item}))
                    .context("Unsupported app resource or larger than 512 KiB");
            }
            let cursor = page["nextCursor"]
                .as_str()
                .context("Tool is no longer available")?;
            params = json!({"cursor":cursor});
        }
        bail!("Tool list exceeded eight pages")
    }
}

fn fetch(server: Server, cwd: &str, tool: &str) -> Result<String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut client = Client::new(server, cwd)?;
            let result = tokio::time::timeout(WAIT, client.read(tool)).await;
            if let Client::Command { child, .. } = &mut client {
                let _ = child.kill().await;
            }
            result.context("MCP app timed out")?
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_tool_names_are_resolved_without_executing_them() {
        assert_eq!(
            identity("mcp__diagrams__new_chart"),
            Some(("diagrams", "new_chart"))
        );
        assert_eq!(
            identity("diagrams.new_chart"),
            Some(("diagrams", "new_chart"))
        );
        assert_eq!(identity("Bash"), None);
    }
    #[cfg(unix)]
    #[test]
    fn ui_discovery_handles_notifications_and_read_only_resource_fetch() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = dir.path().join("fixture.sh");
        std::fs::write(&fixture,r#"
while read -r msg; do
    printf '%s\n' "$msg" >> seen
    case "$msg" in
      *'"method":"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}' ;;
      *'"method":"tools/list"'*) echo '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}'
        echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"plot","_meta":{"ui":{"resourceUri":"ui://chart/output"}}}]}}' ;;
      *'"method":"resources/read"'*) echo '{"jsonrpc":"2.0","id":10,"result":{"contents":[{"uri":"ui://chart/output","mimeType":"text/html;profile=mcp-app","text":"<button>View</button>"}]}}' ;;
    esac
done
"#).unwrap();
        let server = Server {
            name: "chart".into(),
            enabled: true,
            harness: None,
            folder: None,
            transport: Transport::Stdio {
                command: "/bin/sh".into(),
                env: Vec::new(),
                args: vec![fixture.to_string_lossy().into_owned()],
            },
        };
        let html = fetch(server, &dir.path().to_string_lossy(), "plot").unwrap();
        assert_eq!(html, "<button>View</button>");
        let log = std::fs::read_to_string(dir.path().join("seen")).unwrap();
        assert!(log.contains("io.modelcontextprotocol/ui"));
        assert!(!log.contains("tools/call"));
        assert_eq!(log.lines().count(), 4);
    }
}
