//! Antigravity's Agent Client Protocol on stdio. The CLI owns its native history.
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::time::timeout;

use super::{
    AgentActivity, BackgroundAgent, Channel, Mode, Model, ModelId, Prompt, Reply, Request, Update,
};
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

type Commands = tokio::sync::mpsc::UnboundedReceiver<super::TurnCommand>;

const IDLE_RECONCILE: Duration = if cfg!(test) {
    Duration::from_millis(150)
} else {
    Duration::from_secs(2)
};

pub(super) struct Acp {
    child: Child,
    pending: Option<Value>,
    writer: ChildStdin,
    reader: tokio::sync::mpsc::Receiver<Result<Value>>,
    sequence: u64,
    session: Option<String>,
    home: Option<PathBuf>,
    mode: Mode,
}

// ACP exposes a tool's lifetime and output, but only a Session-wide cancel.
// Track toolCallId within the current prompt, never across resume or replay.
fn tool_update(tasks: &mut AgentActivity, update: &Value) -> bool {
    let Some(id) = update["toolCallId"].as_str().filter(|s| !s.is_empty()) else {
        return false;
    };
    let found = tasks.running.iter().position(|a| a.id == id);
    if matches!(
        update["status"].as_str(),
        Some("completed" | "failed" | "cancelled" | "canceled" | "error" | "aborted")
    ) {
        if let Some(index) = found {
            tasks.running.remove(index);
            return true;
        }
        return false;
    }
    if found.is_none()
        && update["sessionUpdate"] == "tool_call_update"
        && !matches!(update["status"].as_str(), Some("pending" | "in_progress"))
    {
        return false;
    }
    let mut task = found
        .map(|i| tasks.running[i].clone())
        .unwrap_or_else(|| BackgroundAgent {
            id: id.into(),
            description: "Tool call".into(),
            is_task: true,
            ..Default::default()
        });
    if let Some(title) = update["title"].as_str().filter(|s| !s.trim().is_empty()) {
        task.description = title.chars().take(180).collect();
    }
    if let Some(status) = update["status"].as_str() {
        task.detail = match status {
            "pending" => "Pending",
            "in_progress" => "Running",
            _ => "Working",
        }
        .into();
    }
    if let Some(command) = update["rawInput"]["command"].as_str() {
        task.note(command);
    }
    if let Some(items) = update["content"].as_array() {
        for item in items {
            if let Some(text) = item["content"]["text"].as_str() {
                task.note(text);
            }
        }
    }
    match found {
        Some(i) if tasks.running[i] == task => return false,
        Some(i) => tasks.running[i] = task,
        None => tasks.running.push(task),
    }
    true
}

impl Acp {
    async fn write(&mut self, mut message: Value) -> Result<()> {
        message["jsonrpc"] = json!("2.0");
        let mut bytes = serde_json::to_vec(&message)?;
        bytes.push(b'\n');
        self.writer.write_all(&bytes).await?;
        self.writer.flush().await?;
        Ok(())
    }

    async fn request(&mut self, ui: &Channel, method: &str, params: Value) -> Result<Value> {
        self.sequence += 1;
        self.write(json!({"id":self.sequence,"method":method,"params":params}))
            .await?;
        self.read(ui, Some(method), None).await
    }

    fn ours(&self, msg: &Value) -> bool {
        self.session
            .as_deref()
            .is_some_and(|s| Some(s) == msg["params"]["sessionId"].as_str())
    }

    pub(super) fn alive(&self) -> bool {
        !self.reader.is_closed() || !self.reader.is_empty() || self.pending.is_some()
    }

    pub(super) fn awakened(&mut self) -> bool {
        for _ in 0..self.reader.len() {
            if self.pending.is_some() {
                break;
            }
            match self.reader.try_recv() {
                Ok(Ok(msg)) => {
                    if msg["method"].is_string()
                        && (!msg["id"].is_null()
                            || (self.ours(&msg)
                                && matches!(
                                    msg["params"]["update"]["sessionUpdate"].as_str(),
                                    Some(
                                        "agent_message_chunk"
                                            | "tool_call"
                                            | "tool_call_update"
                                            | "plan"
                                    )
                                )))
                    {
                        self.pending = Some(msg);
                    }
                }
                _ => break,
            }
        }
        self.pending.is_some()
    }

    async fn prompt(&mut self, text: &str) -> Result<()> {
        self.sequence += 1;
        self.write(json!({"id":self.sequence,"method":"session/prompt","params":{"sessionId":self.session,"prompt":[{"type":"text","text":text}]}})).await
    }

    fn native_idle(&self) -> bool {
        let (Some(home), Some(id)) = (&self.home, &self.session) else {
            return false;
        };
        let reader = agent_history_lib::AntigravityReader::with_home(home.clone());
        reader.file_for(id).is_some() && !reader.not_fully_idle(id)
    }

    async fn read(
        &mut self,
        ui: &Channel,
        mut method: Option<&str>,
        mut commands: Option<&mut Commands>,
    ) -> Result<Value> {
        let mut tasks = AgentActivity {
            waiting: method.is_none(),
            ..Default::default()
        };
        let mut response = None;
        let active = method.is_none() || method == Some("session/prompt");
        loop {
            let settling = method.is_none() || response.is_some();
            let msg = if let Some(msg) = self.pending.take() {
                msg
            } else if settling && tasks.running.is_empty() {
                // Unsolicited ACP updates have no terminating JSON-RPC response.
                // Coalesce a burst, then park the same reader for later activity.
                match timeout(Duration::from_millis(250), self.reader.recv()).await {
                    Ok(Some(msg)) => msg?,
                    _ => return Ok(response.unwrap_or(Value::Null)),
                }
            } else {
                let reconcile = settling && self.home.is_some();
                tokio::select! {
                    biased;
                    message = self.reader.recv() => message.context("Antigravity closed the connection")??,
                    Some(command) = async { commands.as_mut()?.recv().await }, if commands.is_some() => {
                        if let super::TurnCommand::Steer(text) = command {
                            if !tasks.waiting || tasks.running.is_empty() {
                                ui.send(Update::Steered(Err("Wait for the Antigravity reply before sending.".into())));
                                continue;
                            }
                            if let Err(error) = self.prompt(&text).await {
                                ui.send(Update::Steered(Err("Follow-up unconfirmed. Check the Session.".into())));
                                return Err(error);
                            }
                            method = Some("session/prompt");
                            response = None;
                            tasks.waiting = false;
                            ui.send(Update::Steered(Ok(())));
                            ui.send(Update::Agents(tasks.clone()));
                        }
                        continue;
                    }
                    _ = tokio::time::sleep(IDLE_RECONCILE), if reconcile => {
                        if self.native_idle() {
                            tasks.running.clear();
                            tasks.waiting = false;
                            ui.send(Update::Agents(tasks));
                            return Ok(response.unwrap_or(Value::Null));
                        }
                        continue;
                    }
                }
            };
            let id = &msg["id"];
            let params = &msg["params"];
            let ours = self.ours(&msg);
            match msg["method"].as_str(){
                None if id.as_u64()==Some(self.sequence) && method.is_some() && response.is_none()=>{
                    if let Some(error)=msg.get("error"){bail!("Antigravity {}: {}",method.unwrap(),error["message"].as_str().unwrap_or("request failed"));}
                    let result=msg.get("result").cloned().context("Missing ACP response")?;
                    if method == Some("session/prompt") {
                        ensure!(result["stopReason"]=="end_turn","Antigravity stopped: {}",result["stopReason"]);
                        ui.send(Update::Settled);
                        if !tasks.running.is_empty() {
                            tasks.waiting = true;
                            ui.send(Update::Agents(tasks.clone()));
                            response = Some(result);
                            continue;
                        }
                    }
                    return Ok(result);
                }
                Some("session/update") if ours && active=>{
                    let u=&params["update"];
                    match u["sessionUpdate"].as_str(){
                        Some("plan") => ui.plan_steps(u.get("entries")),
                        Some("agent_message_chunk")=>if let Some(text)=u["content"]["text"].as_str(){(ui.emit)(Update::Delta(text.into()));},
                        Some("agent_thought_chunk")=>ui.working("Thinking"),
                        Some("usage_update")=>if let Some(used)=u["used"].as_u64(){
                            (ui.emit)(Update::Usage(crate::workspace::ContextUsage{used,limit:u["size"].as_u64()}));
                        },
                        Some("tool_call"|"tool_call_update")=>{
                            if let Some(title)=u["title"].as_str(){ui.working(title);}
                            if tool_update(&mut tasks,u) {
                                ui.send(Update::Agents(tasks.clone()));
                            }
                        },
                        _=>{}
                    }
                }
                Some("session/request_permission") if !id.is_null()=>{
                    let allow=params["options"].as_array().and_then(|opts|opts.iter().find(|o|o["kind"]=="allow_once")).and_then(|o|o["optionId"].as_str());
                    let tool=&params["toolCall"];
                    let title = tool["title"]
                        .as_str()
                        .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| "Allow Antigravity tool?".into());
                    let permitted = ours && active && allow.is_some()
                        && !*ui.stop.borrow() && self.mode != Mode::ReadOnly
                        && (self.mode == Mode::Full || ui.ask(
                            Prompt::Once,
                            title,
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

    async fn start(&mut self, req: &Request, ui: &Channel) -> Result<()> {
        let result=self.request(ui,"initialize",json!({"protocolVersion":1,"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false},"clientInfo":{"name":"interlinked","version":env!("CARGO_PKG_VERSION")}})).await?;
        ensure!(
            result["protocolVersion"] == 1,
            "Antigravity requires a different ACP version"
        );
        if let Some(methods) = result["authMethods"].as_array().filter(|v| !v.is_empty()) {
            let method = methods
                .iter()
                .find(|v| v["id"] == "oauth-personal")
                .context("Sign in with agy login before using Antigravity")?;
            self.request(ui, "authenticate", json!({"methodId":method["id"]}))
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
        let setup = self.request(ui, method, params).await?;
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
                    ui,
                    "session/set_config_option",
                    json!({"sessionId":id,"configId":option["id"],"value":mode}),
                )
                .await?;
            }
        } else if setup["modes"]["currentModeId"] != mode {
            self.request(
                ui,
                "session/set_mode",
                json!({"sessionId":id,"modeId":mode}),
            )
            .await?;
        }
        if let Some(model) = req.choice.model() {
            if setup["configOptions"]
                .as_array()
                .is_some_and(|a| a.iter().any(|o| o["id"] == "model"))
            {
                self.request(
                    ui,
                    "session/set_config_option",
                    json!({"sessionId":id,"configId":"model","value":model}),
                )
                .await?;
            } else {
                self.request(
                    ui,
                    "session/set_model",
                    json!({"sessionId":id,"modelId":model}),
                )
                .await?;
            }
        }
        Ok(())
    }
    pub(super) async fn open(req: &Request, ui: &Channel, home: Option<PathBuf>) -> Result<Self> {
        ensure!(
            !req.compact,
            "Use a summary in the Context panel for Antigravity"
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

        let mut lines = BufReader::new(child.stdout.take().context("No ACP output")?).lines();
        let (tx, reader) = tokio::sync::mpsc::channel(512);
        tokio::spawn(async move {
            loop {
                let message = tokio::select! {
                    _ = tx.closed() => break,
                    line = lines.next_line() => match line {
                        Ok(None) => break,
                        Ok(Some(line)) if line.trim().is_empty() => continue,
                        Ok(Some(line)) => serde_json::from_str(&line).context("Invalid response from agy acp"),
                        Err(err) => Err(err.into()),
                    }
                };
                let failed = message.is_err();
                if tx.send(message).await.is_err() || failed {
                    break;
                }
            }
        });
        let mut acp = Self {
            writer: child.stdin.take().context("No ACP input")?,
            child,
            reader,
            pending: None,
            sequence: 0,
            session: None,
            home,
            mode: req.mode,
        };
        tokio::select! {
            biased;
            _ = ui.stopped() => bail!("Antigravity setup cancelled"),
            result = timeout(Duration::from_secs(60),acp.start(req,ui)) =>
                result.context("Antigravity setup timed out")??,
        }
        Ok(acp)
    }

    pub(super) fn id(&self) -> &str {
        self.session.as_deref().expect("initialized ACP Session")
    }

    pub(super) async fn execute(
        &mut self,
        prompt: Option<&str>,
        ui: &Channel,
        commands: &mut Commands,
    ) -> Result<()> {
        ui.send(Update::Bound(self.id().to_owned()));
        tokio::select! {
            biased;
            _=ui.stopped()=>{
                let _=timeout(Duration::from_secs(1),self.write(json!({"method":"session/cancel","params":{"sessionId":self.session}}))).await;
            }
            result=async{
                if let Some(text)=prompt {
                    self.prompt(text).await?;
                    self.read(ui, Some("session/prompt"), Some(commands)).await
                } else {
                    self.read(ui,None,Some(commands)).await
                }
            }=>{result?;}
        }
        Ok(())
    }

    pub(super) async fn close(mut self) {
        drop(self.writer);
        if timeout(Duration::from_secs(2), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
    }
}

#[cfg(all(test, unix))]
pub(super) async fn run(req: Request, ui: &Channel) -> Result<()> {
    run_with_home(req, ui, None).await
}

#[cfg(all(test, unix))]
pub(super) async fn run_with_home(
    mut req: Request,
    ui: &Channel,
    home: Option<PathBuf>,
) -> Result<()> {
    let mut acp = Acp::open(&req, ui, home).await?;
    let result = acp.execute(Some(&req.prompt), ui, &mut req.commands).await;
    acp.close().await;
    result
}
