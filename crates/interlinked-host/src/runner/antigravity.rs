//! Antigravity's Agent Client Protocol on stdio. The CLI owns its native history.
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

use super::{Channel, Mode, Model, ModelId, Prompt, Reply, Request, Update};
use crate::mcp::Transport;
use crate::providers::Health;
use agent_history_lib::Harness;

async fn query(binary: PathBuf, path: OsString, dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new(binary)
        .args(args)
        .current_dir(dir)
        .env("PATH", path)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    ensure!(
        out.status.success(),
        "agy {} failed. Sign in with agy login.",
        args[0]
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

pub(super) async fn health(binary: PathBuf, path: OsString, dir: &Path) -> Result<Health> {
    let version = query(binary.clone(), path.clone(), dir, &["--version"]).await?;
    let ready = query(binary, path, dir, &["usage", "--json"]).await.is_ok();
    Ok(Health {
        account: if ready {
            "Antigravity CLI"
        } else {
            "Run agy login"
        }
        .into(),
        version,
        ready,
        note: "Uses the current agy login on this Mac.".into(),
        limits: vec![],
    })
}

pub(super) async fn models(binary: PathBuf, path: OsString, dir: &Path) -> Result<Vec<Model>> {
    let output = query(binary, path, dir, &["models"]).await?;
    Ok(output
        .lines()
        .filter_map(|line| {
            let slug = line
                .trim_start_matches([' ', '*', '•'])
                .split_whitespace()
                .next()?;
            if !slug.contains('-')
                || !slug
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
            {
                return None;
            }
            Some(Model {
                id: ModelId {
                    harness: Harness::Antigravity,
                    slug: slug.into(),
                },
                title: slug.into(),
                detail: "Antigravity CLI".into(),
                efforts: vec![],
                tiers: vec![],
                legacy: false,
            })
        })
        .collect())
}

struct Acp<'a> {
    ui: &'a Channel,
    writer: ChildStdin,
    reader: Lines<BufReader<ChildStdout>>,
    sequence: u64,
    session: Option<String>,
    mode: Mode,
}

impl Acp<'_> {
    async fn write(&mut self, mut message: Value) -> Result<()> {
        message["jsonrpc"] = json!("2.0");
        let mut bytes = serde_json::to_vec(&message)?;
        bytes.push(b'\n');
        self.writer.write_all(&bytes).await?;
        self.writer.flush().await?;
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.sequence += 1;
        self.write(json!({"id":self.sequence,"method":method,"params":params}))
            .await?;
        loop {
            let line = self
                .reader
                .next_line()
                .await?
                .context("Antigravity closed the connection")?;
            if line.trim().is_empty() {
                continue;
            }
            let msg: Value =
                serde_json::from_str(&line).context("Invalid response from agy acp")?;
            let id = &msg["id"];
            let params = &msg["params"];
            let ours = self
                .session
                .as_deref()
                .is_some_and(|s| Some(s) == params["sessionId"].as_str());
            match msg["method"].as_str(){
                None if id.as_u64()==Some(self.sequence)=>{
                    if let Some(error)=msg.get("error"){bail!("Antigravity {method}: {}",error["message"].as_str().unwrap_or("request failed"));}
                    return msg.get("result").cloned().context("Missing ACP response");
                }
                Some("session/update") if ours && method=="session/prompt"=>{
                    let u=&params["update"];
                    match u["sessionUpdate"].as_str(){
                        Some("agent_message_chunk")=>if let Some(text)=u["content"]["text"].as_str(){(self.ui.emit)(Update::Delta(text.into()));},
                        Some("agent_thought_chunk")=>self.ui.working("Thinking"),
                        Some("usage_update")=>if let Some(used)=u["used"].as_u64(){
                            (self.ui.emit)(Update::Usage(crate::workspace::ContextUsage{used,limit:u["size"].as_u64()}));
                        },
                        Some("tool_call"|"tool_call_update")=>if let Some(title)=u["title"].as_str(){self.ui.working(title);},
                        _=>{}
                    }
                }
                Some("session/request_permission") if !id.is_null()=>{
                    let allow=params["options"].as_array().and_then(|opts|opts.iter().find(|o|o["kind"]=="allow_once")).and_then(|o|o["optionId"].as_str());
                    let tool=&params["toolCall"];
                    let permitted = ours && method == "session/prompt" && allow.is_some()
                        && !*self.ui.stop.borrow() && self.mode != Mode::ReadOnly
                        && (self.mode == Mode::Full || self.ui.ask(
                            Prompt::Once,
                            tool["title"].as_str().unwrap_or("Allow Antigravity tool?").into(),
                            super::approvals::pretty(tool),
                        ).await == Reply::Allow);
                    let decision=if permitted{json!({"outcome":"selected","optionId":allow})}else{json!({"outcome":"cancelled"})};
                    self.write(json!({"id":id,"result":{"outcome":decision}})).await?;
                }
                Some(_) if !id.is_null()=>self.write(json!({"id":id,"error":{"code":-32601,"message":"Unsupported client method"}})).await?,
                _=>{}
            }
        }
    }

    async fn start(&mut self, req: &Request) -> Result<()> {
        let result=self.request("initialize",json!({"protocolVersion":1,"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false},"clientInfo":{"name":"interlinked","version":env!("CARGO_PKG_VERSION")}})).await?;
        ensure!(
            result["protocolVersion"] == 1,
            "Antigravity requires a different ACP version"
        );
        if let Some(methods) = result["authMethods"].as_array().filter(|v| !v.is_empty()) {
            let method = methods
                .iter()
                .find(|v| v["id"] == "oauth-personal")
                .context("Sign in with agy login before using Antigravity")?;
            self.request("authenticate", json!({"methodId":method["id"]}))
                .await?;
        }
        let mut tools = Vec::new();
        for server in &req.servers {
            let var = |name: &String| {
                std::env::var(name).with_context(|| format!("Missing environment variable {name}"))
            };
            tools.push(match &server.transport {
                Transport::Stdio { command, args, env } => {
                    let env = env
                        .iter()
                        .map(|name| Ok(json!({"name":name,"value":var(name)?})))
                        .collect::<Result<Vec<_>>>()?;
                    json!({"name":server.name,"command":command,"args":args,"env":env})
                }
                Transport::Http { url, bearer } => {
                    let headers = if let Some(name) = bearer {
                        vec![
                            json!({"name":"Authorization","value":format!("Bearer {}",var(name)?)}),
                        ]
                    } else {
                        vec![]
                    };
                    json!({"type":"http","name":server.name,"url":url,"headers":headers})
                }
            });
        }
        let mut params = json!({"cwd":req.cwd,"mcpServers":tools});
        let method = if req.new_session {
            "session/new"
        } else {
            params["sessionId"] = json!(req.id);
            if result
                .pointer("/agentCapabilities/sessionCapabilities/resume")
                .is_some()
            {
                "session/resume"
            } else {
                ensure!(
                    result["agentCapabilities"]["loadSession"] == true,
                    "This agy does not advertise resume support"
                );
                "session/load"
            }
        };
        let setup = self.request(method, params).await?;
        let id = if req.new_session {
            setup["sessionId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .context("Antigravity did not return a session ID")?
        } else {
            ensure!(
                setup["sessionId"].is_null() || setup["sessionId"] == req.id,
                "Antigravity returned a different session"
            );
            &req.id
        };
        self.session = Some(id.into());
        (self.ui.emit)(Update::Bound(id.into()));
        let mode = match req.mode {
            Mode::ReadOnly => "plan",
            Mode::Supervised => "default",
            Mode::Edits => "auto_edit",
            Mode::Auto => "auto",
            Mode::Full => "yolo",
        };
        if let Some(option) = setup["configOptions"].as_array().and_then(|a| {
            a.iter()
                .find(|o| o["category"] == "mode" || o["id"] == "mode")
        }) {
            if option["currentValue"] != mode {
                self.request(
                    "session/set_config_option",
                    json!({"sessionId":id,"configId":option["id"],"value":mode}),
                )
                .await?;
            }
        } else if setup["modes"]["currentModeId"] != mode {
            self.request("session/set_mode", json!({"sessionId":id,"modeId":mode}))
                .await?;
        }
        if let Some(model) = req.choice.model() {
            if setup["configOptions"]
                .as_array()
                .is_some_and(|a| a.iter().any(|o| o["id"] == "model"))
            {
                self.request(
                    "session/set_config_option",
                    json!({"sessionId":id,"configId":"model","value":model}),
                )
                .await?;
            } else {
                self.request("session/set_model", json!({"sessionId":id,"modelId":model}))
                    .await?;
            }
        }
        Ok(())
    }
}

pub(super) async fn run(req: Request, ui: &Channel) -> Result<()> {
    ensure!(
        !req.compact,
        "Use agy conversations compact for Antigravity"
    );
    ensure!(
        req.fork.is_none(),
        "Use a side chat to branch an Antigravity session"
    );
    let mut child = Command::new(&req.binary)
        .arg("acp")
        .arg("--stdio")
        .current_dir(&req.cwd)
        .env("PATH", &req.path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut acp = Acp {
        writer: child.stdin.take().context("No ACP input")?,
        reader: BufReader::new(child.stdout.take().context("No ACP output")?).lines(),
        sequence: 0,
        session: None,
        ui,
        mode: req.mode,
    };
    let result = tokio::select! {
        biased;
        _=ui.stopped()=>{if let Some(id)=&acp.session{let _=timeout(Duration::from_secs(1),acp.write(json!({"method":"session/cancel","params":{"sessionId":id}}))).await;}Ok(())}
        result=async{
            timeout(Duration::from_secs(60),acp.start(&req)).await.context("Antigravity setup timed out")??;
            let response=acp.request("session/prompt",json!({"sessionId":acp.session,"prompt":[{"type":"text","text":req.prompt}]})).await?;
            ensure!(response["stopReason"]=="end_turn","Antigravity stopped: {}",response["stopReason"]);
            Ok(())
        }=>result
    };
    drop(acp);
    if timeout(Duration::from_secs(2), child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
    result
}
