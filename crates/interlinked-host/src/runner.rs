//! One SDK connection per turn. The harness keeps the conversation and releases
//! its writer lock when the turn ends.
mod antigravity;
mod approvals;
mod claude_agents;
mod project_access;
pub use approvals::{Approval, Prompt, QuestionOption, Reply};
pub use claude_agents::{AgentActivity, BackgroundAgent};
pub use project_access::{check_project_folder, is_project_access_error};

use crate::models::{Choice, Model, ModelId};
use crate::workspace::{ContextUsage, Draft, Mode};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use agent_history_lib::{AgentHistory, ConversationMeta, Harness, SessionOperation};
use anyhow::{bail, ensure, Context, Result};
use claude_agents_sdk::_internal::{Query, SubprocessTransport, Transport};
use claude_agents_sdk::{
    ClaudeAgentOptions, ClaudeClient, ControlRequestPayload, Message as ClaudeMessage,
    PermissionResult, SettingSource, SystemPromptConfig, SystemPromptPreset,
};
use codex_sdk_rs::{
    ApprovalMode, AsyncCodex, CodexConfig, NotificationPayload, Sandbox, ThreadItem,
    ThreadResumeOptions, ThreadStartOptions, TurnOptions, TurnStatus,
};

use tokio::sync::watch;
use tokio::time::timeout;
use tokio_stream::StreamExt;

pub enum Update {
    Agents(AgentActivity),
    Permissions(PermissionReport),
    Replaying,
    Bound(String),
    Steered(Result<(), String>),
    Usage(ContextUsage),
    Compacted,
    Working(String),
    Delta(String),
    Text(String),
    FileChange {
        item_id: String,
        description: String,
    },
    Approval(Approval),
    Withdraw(u64),
    Finished(Result<(), String>),
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TurnCommand {
    Steer(String),
    SetPermissions { id: uuid::Uuid, mode: Mode },
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct PermissionReport {
    pub active: Mode,
    pub request: Option<uuid::Uuid>,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct Channel {
    emit: Arc<dyn Fn(Update) + Send + Sync>,
    stop: watch::Receiver<bool>,
}

impl Channel {
    pub fn new(emit: impl Fn(Update) + Send + Sync + 'static) -> (Self, watch::Sender<bool>) {
        let (cancel, stop) = watch::channel(false);
        (
            Self {
                emit: Arc::new(emit),
                stop,
            },
            cancel,
        )
    }

    pub fn send(&self, update: Update) {
        (self.emit)(update);
    }

    pub async fn stopped(&self) {
        self.stop_requested().await;
    }

    /// A closed observer detaches from a durable turn. Only an explicit Stop cancels it.
    pub async fn stop_requested(&self) -> bool {
        self.stop.clone().wait_for(|stop| *stop).await.is_ok()
    }

    fn working(&self, text: &str) {
        (self.emit)(Update::Working(text.into()));
    }
}

struct Request {
    servers: Vec<crate::mcp::Server>,
    hidden_skills: std::collections::BTreeSet<String>,
    new_session: bool,
    fork: Option<String>,
    choice: Choice,
    id: String,
    cwd: String,
    binary: PathBuf,
    path: OsString,
    home: PathBuf,
    prompt: String,
    draft: Draft,
    mode: Mode,
    transfer: bool,
    ledger: agent_history_lib::Settings,
    compact: bool,
    commands: tokio::sync::mpsc::UnboundedReceiver<TurnCommand>,
}

pub fn executable(harness: Harness) -> Result<(PathBuf, OsString)> {
    let (binary, variable) = match harness {
        Harness::Codex => ("codex", "CODEX_BINARY"),
        Harness::Claude => ("claude", "CLAUDE_BINARY"),
        Harness::Antigravity => ("agy", "AGY_BINARY"),
        _ => bail!("Unsupported harness"),
    };
    let mut dirs: Vec<_> = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|dir| dir.is_absolute())
        .collect();
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".local/share/fnm/aliases/default/bin"));
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    let path = std::env::join_paths(dirs)?;
    let name = std::env::var_os(variable).unwrap_or_else(|| binary.into());
    let exe = which::which_in(name, Some(&path), std::env::current_dir()?)
        .with_context(|| format!("Install {binary} or set {variable} to its executable path"))?;
    Ok((exe, path))
}

pub struct RunSpec {
    pub browser: Option<crate::browser::Access>,
    pub linked: Vec<crate::catalog::SessionKey>,
    pub settings: agent_history_lib::Settings,
    pub source: ConversationMeta,
    pub target: Option<ConversationMeta>,
    pub choice: Choice,
    pub draft: Draft,
    pub mode: Mode,
    pub start: Option<crate::workspace::Start>,
    pub usage: Option<ContextUsage>,
    pub commands: tokio::sync::mpsc::UnboundedReceiver<TurnCommand>,
    pub compact: bool,
}

pub fn run(history: &AgentHistory, spec: RunSpec, channel: Channel) -> Result<()> {
    let RunSpec {
        browser,
        linked,
        settings,
        source,
        target,
        choice,
        draft,
        mode,
        start,
        usage,
        commands,
        compact,
    } = spec;
    let harness = choice.id.harness;
    let new_session = target.is_none();
    ensure!(
        !compact || !new_session,
        "Start a session before compacting it"
    );
    ensure!(
        target.as_ref().is_none_or(|m| m.harness == harness),
        "Mismatched target harness"
    );
    let meta = target.as_ref().unwrap_or(&source);
    let _turn_lock;
    let mut prompt = draft.display();
    let mut transfer = false;
    let mut fork = None;
    if let Some(start) = start {
        ensure!(
            start.key == crate::catalog::SessionKey::of(&source)
                && source.file.as_os_str().is_empty()
                && start.bound.is_none()
                && new_session
                && source.id.starts_with("draft-"),
            "Waiting for the new session to appear. Refresh the session list."
        );
        if let Some(parent) = start.fork.filter(|p| p.harness == harness) {
            fork = Some(parent.id);
        } else if let Some(seed) = start.seed.filter(|s| !s.is_empty()) {
            prompt.insert_str(0, &seed);
            transfer = true;
        }
    } else {
        ensure!(
            source.harness != harness || !new_session,
            "Refusing to replace a missing session"
        );
        ensure!(
            history.supports(meta, SessionOperation::Continue)
                && history.supports(&source, SessionOperation::Continue),
            "This session cannot be continued"
        );
        ensure!(
            meta.file.is_file() && source.file.is_file(),
            "Session file is missing. Refresh the session list."
        );
        if let Some(blocker) = target.as_ref().and_then(|m| history.blocker(m)) {
            bail!("{}", blocker.reason("continue here"));
        }
        _turn_lock = target.as_ref().map(|m| history.lock_turn(m)).transpose()?;
        if source.harness != harness && !compact {
            channel.working("Preparing handoff…");
            let packed = crate::handoff::prepare(
                history,
                &linked,
                &source,
                target.as_ref(),
                prompt.clone(),
                usage.as_ref(),
            )?;
            transfer = packed != prompt;
            prompt = packed;
        }
    }
    ensure!(
        source.path == meta.path
            || source
                .path
                .as_ref()
                .zip(meta.path.as_ref())
                .is_some_and(|(a, b)| {
                    std::fs::canonicalize(a)
                        .is_ok_and(|a| std::fs::canonicalize(b).is_ok_and(|b| a == b))
                }),
        "The linked sessions have different working directories"
    );
    let cwd = meta
        .path
        .clone()
        .context("Session has no working directory")?;
    let dir = std::path::Path::new(&cwd);
    if harness == Harness::Claude {
        project_access::before_launch(dir, &channel)?;
    } else {
        ensure!(
            dir.is_absolute() && dir.is_dir(),
            "Working directory is unavailable: {cwd}"
        );
    }
    let hidden_skills = crate::mcp::catalog::hidden(&settings, &cwd);
    ensure!(
        draft.skills.iter().all(|(name,_)| !hidden_skills.contains(name)),
        "A skill in the draft is disabled for this project. Remove it or enable the skill before sending."
    );
    let (binary, path) = executable(harness)?;
    let home = match harness {
        Harness::Antigravity => dir,
        Harness::Codex => history.codex_reader().home().root(),
        Harness::Claude => history
            .claude_projects_dir()
            .parent()
            .context("Missing Claude config directory")?,
        _ => bail!("Unsupported harness"),
    }
    .to_owned();
    let recording = crate::rewind::Recording::begin(history, dir, target.as_ref())?;
    let sent = draft.display();
    let root = cwd.clone();
    let bound = Arc::new(OnceLock::new());
    let Channel { emit, stop } = channel;
    let session = bound.clone();
    let channel = Channel {
        stop,
        emit: Arc::new(move |update| {
            if let Update::Bound(id) = &update {
                let _ = session.set(id.clone());
            }
            emit(update);
        }),
    };
    let mut servers = crate::mcp::enabled(&settings, harness, &cwd)?;
    let _browser_file = browser
        .filter(|_| mode != Mode::ReadOnly && !compact)
        .map(|access| access.provision(&mut servers))
        .transpose()?;
    let request = Request {
        servers,
        hidden_skills,
        new_session,
        fork,
        choice,
        id: if new_session {
            uuid::Uuid::new_v4().to_string()
        } else {
            meta.id.clone()
        },
        cwd,
        binary,
        path,
        home,
        prompt,
        draft,
        mode,
        transfer,
        compact,
        commands,
        ledger: crate::handoff::ledger(history),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        match harness {
            Harness::Codex => codex(request, &channel).await,
            Harness::Claude => claude(request, &channel).await,
            Harness::Antigravity => antigravity::run(request, &channel).await,
            _ => bail!("Unsupported harness"),
        }
    });
    if let (Some(rec), Some(id)) = (recording, bound.get()) {
        let _ = rec.finish(history, harness, id, &root, &sent);
    }
    result
}

const INTERRUPT_WAIT: Duration = Duration::from_secs(3);

async fn codex(mut req: Request, ui: &Channel) -> Result<()> {
    use codex_sdk_rs::{ApprovalDecision, ApprovalRequest, ApprovalResponse};
    let (sandbox, approval) = match req.mode {
        Mode::ReadOnly => (Sandbox::ReadOnly, ApprovalMode::DenyAll),
        Mode::Supervised | Mode::Edits => (Sandbox::WorkspaceWrite, ApprovalMode::User),
        Mode::Full => (Sandbox::FullAccess, ApprovalMode::DenyAll),
        Mode::Auto => (Sandbox::WorkspaceWrite, ApprovalMode::AutoReview),
    };
    let mode = req.mode;
    let approvals = ui.clone();
    let identity = Arc::new(OnceLock::<String>::new());
    let thread_id = identity.clone();
    let config = CodexConfig {
        config_overrides: req.servers.iter().map(crate::mcp::Server::codex)
            .chain(crate::mcp::catalog::codex_skills(&req.hidden_skills))
            .collect(),
        codex_bin: Some(req.binary),
        cwd: Some(req.cwd.clone().into()),
        env: [
            ("PATH".into(), req.path),
            ("CODEX_HOME".into(), req.home.into()),
        ]
        .into(),
        client_name: "interlinked".into(),
        client_title: "Interlinked".into(),
        ..Default::default()
    }
    .with_async_approval_handler(move |request| {
        let approvals = approvals.clone();
        let thread_id = thread_id.clone();
        async move {
            if *approvals.stop.borrow() {
                return Ok(ApprovalResponse::Decline);
            }
            match thread_id.get() {
                Some(id) if mode == Mode::Full => match request {
                    ApprovalRequest::Command(cmd) if cmd.thread_id == *id =>
                        Ok(ApprovalResponse::Decision(ApprovalDecision::Accept)),
                    ApprovalRequest::FileChange(change) if change.thread_id == *id =>
                        Ok(ApprovalResponse::Decision(ApprovalDecision::Accept)),
                    ApprovalRequest::Permissions(req) if req.thread_id == *id =>
                        Ok(ApprovalResponse::Permissions {
                            permissions: req.permissions,
                            scope: codex_sdk_rs::PermissionGrantScope::Turn,
                        }),
                    other => Ok(approvals.review(id, other).await),
                },
                Some(id) if mode == Mode::Edits && matches!(&request,
                    ApprovalRequest::FileChange(change) if change.thread_id == *id && change.grant_root.is_none()
                ) => Ok(ApprovalResponse::Decision(ApprovalDecision::Accept)),
                Some(id) => Ok(approvals.review(id, request).await),
                None => Ok(codex_sdk_rs::ApprovalResponse::Decline),
            }
        }
    });
    let client = AsyncCodex::new(config);
    let result = async {
        let connect = async {
            if let Some(parent)=&req.fork{
                client.thread_fork_with(parent,&codex_sdk_rs::ThreadForkOptions{
                    cwd: Some(req.cwd),model:req.choice.model(),sandbox:Some(sandbox),
                    approval_mode:Some(approval.clone()),include_turns:Some(false),..Default::default()
                }).await.context("Codex could not fork this thread")
            }else if req.new_session {
                client.thread_start_with(&ThreadStartOptions {
                    cwd: Some(req.cwd),
                    model: req.choice.model(),
                    sandbox: Some(sandbox),
                    approval_mode: approval.clone(),
                    ..Default::default()
                }).await.context("Codex could not start a session")
            } else {
                client.thread_resume_with(&req.id, &ThreadResumeOptions {
                    cwd: Some(req.cwd),
                    model: req.choice.model(),
                    sandbox: Some(sandbox),
                    approval_mode: Some(approval.clone()),
                    include_turns: Some(false),
                    ..Default::default()
                }).await.context("Codex could not resume this session")
            }
        };
        let thread = tokio::select! {
            biased;
            _ = ui.stopped() => return Ok(()),
            connected = connect => connected?,
        };
        ensure!(!thread.id.is_empty() && (req.new_session || thread.id == req.id), "Codex returned a different thread");
        ensure!(req.fork.as_ref()!=Some(&thread.id),"Codex returned the parent instead of a fork");
        let _ = identity.set(thread.id.clone());
        if req.compact {
            return compact_codex(&thread,ui).await;
        }
        if req.new_session { (ui.emit)(Update::Bound(thread.id.clone())); }
        let input = codex_input(&thread, ui, &req.prompt, &req.draft, req.transfer, &req.ledger).await?;
        let Some(input) = input else { return Ok(()); };
        let options = TurnOptions {
            approval_mode: (mode == Mode::Full).then_some(approval),
            sandbox: (mode == Mode::Full).then_some(sandbox),
            model: req.choice.model(),
            service_tier: req.choice.tier.clone(),
            effort: req.choice.effort.map(serde_json::Value::String)
                .map(serde_json::from_value).transpose()?,
            ..Default::default()
        };
        // An approval may reach the UI before the task receives the turn ID.
        // Keep the start response long enough to interrupt that exact turn.
        let start = thread.turn_with(input, &options);
        tokio::pin!(start);
        let turn = tokio::select! {
            turn = &mut start => turn?,
            _ = ui.stopped() => match timeout(INTERRUPT_WAIT, &mut start).await {
                Ok(Ok(turn)) => turn,
                _ => return Ok(()),
            }
        };
        if !req.new_session {(ui.emit)(Update::Bound(thread.id.clone()));}
        ui.working("Working");
        let mut events = turn.stream()?;
        let mut summary=String::new();
        let mut questions = tokio::task::JoinSet::<Option<String>>::new();
        loop {
            let event = tokio::select! {
                _ = ui.stopped() => {
                    let _ = timeout(INTERRUPT_WAIT, turn.interrupt()).await;
                    return Ok(());
                }
                Some(reply) = questions.join_next(), if !questions.is_empty() => {
                    if let Some(text) = reply? {
                        match timeout(Duration::from_secs(10),turn.steer(text)).await {
                            Ok(Ok(_)) => ui.working("Answer sent"),
                            _ => ui.working("Could not confirm answer. Check the conversation."),
                        }
                    }
                    continue;
                }
                Some(TurnCommand::Steer(text))=req.commands.recv()=>{
                    let result=timeout(Duration::from_secs(10),turn.steer(text)).await
                        .context("Steering timed out").and_then(|r|r.map(|_|()).map_err(Into::into));
                    (ui.emit)(Update::Steered(result.map_err(|e|e.to_string())));
                    continue;
                }
                event = events.next() => event.context("Codex disconnected before completing the turn")??,
            };
            match event.payload {
                NotificationPayload::Known(raw)|NotificationPayload::Unknown(raw) if event.method=="item/reasoning/summaryTextDelta"=>{
                    if let Some(delta)=raw.params.get("delta").and_then(|v|v.as_str()){
                        if summary.len()<1800 {
                            summary.extend(delta.chars().take(1800-summary.len()));
                            if summary.ends_with([' ','.','\n']) || summary.len()==delta.len(){ui.working(&format!("Thinking · {}",summary.trim().trim_matches('*')));}
                        }
                    }
                }
                NotificationPayload::ThreadTokenUsageUpdated(u) => (ui.emit)(Update::Usage(ContextUsage {
                    used: u.token_usage.last.total_tokens,
                    limit: u.token_usage.model_context_window,
                })),
                NotificationPayload::AgentMessageDelta(delta) => (ui.emit)(Update::Delta(delta.delta)),
                NotificationPayload::ItemStarted(item) => {
                    if let ThreadItem::Other(raw) = item.item {
                        match raw.kind() {
                            Some("commandExecution") => {
                                let action = raw.fields.get("commandActions").and_then(|a| a.get(0));
                                let label=match action.and_then(|a| a["type"].as_str()) {
                                    Some("read")=>file_activity("Reading",action.and_then(|a|a["path"].as_str())),
                                    Some("search")=>"Searching files".into(),
                                    Some("listFiles")=>"Listing files".into(),
                                    _=>"Running".into(),
                                };
                                ui.working(&command_activity(&label,raw.fields.get("command").and_then(|s|s.as_str())));
                            }
                            Some("fileChange") => {
                                let path = raw.fields.get("changes").and_then(|a| a.get(0)) .and_then(|v| v["path"].as_str());
                                ui.working(&file_activity("Editing", path));
                                if let (Some(id), Some(changes)) = (raw.id(), raw.fields.get("changes").and_then(|v| v.as_array())) {
                                    if !changes.is_empty() {
                                        (ui.emit)(Update::FileChange {
                                            item_id: id.into(),
                                            description: approvals::describe_changes(changes),
                                        });
                                    }
                                }
                            }
                            Some("mcpToolCall" | "dynamicToolCall") => {
                                let tool = raw.fields.get("tool").and_then(|v| v.as_str()).unwrap_or("tool");
                                ui.working(&format!("Using {tool}"));
                            }
                            Some("webSearch") => ui.working("Searching the web"),
                            Some("collabAgentToolCall") => ui.working("Coordinating agents"),
                            Some("contextCompaction") => ui.working("Compacting context…"),
                            Some("reasoning") => {summary.clear();ui.working("Thinking");},
                            _ => {}
                        }
                    }
                }
                NotificationPayload::ItemCompleted(item) => {
                    if let ThreadItem::Other(raw) = &item.item {
                        if raw.kind()==Some("reasoning"){
                            let provided=raw.fields.get("summary").and_then(|v|v.as_array()).into_iter().flatten().filter_map(|v|v.as_str()).collect::<Vec<_>>().join(" ");
                            let summary=if provided.is_empty(){summary.as_str()}else{provided.as_str()};
                            if !summary.trim().is_empty(){ui.working(&format!("Thinking · {}",summary.trim().trim_matches('*').chars().take(1800).collect::<String>()));}
                        }
                        if matches!(raw.kind(), Some("commandExecution" | "fileChange" | "mcpToolCall" | "dynamicToolCall" | "webSearch" | "collabAgentToolCall")) {
                            ui.working("Working");
                        }
                    } else if let ThreadItem::AgentMessage(message) = item.item {
                        if message.delivery.as_ref().and_then(|v|v.as_str())==Some("async") {
                            if let Some(batch) = message.questions.filter(|q| !q.is_empty()) {
                                let ui=ui.clone();
                                questions.spawn(async move {ui.async_questions(message.id,batch).await});
                            }
                        }
                        (ui.emit)(Update::Text(message.text));
                    }
                }
                NotificationPayload::TurnCompleted(done) => {
                    if let Some(error) = done.turn.error {
                        bail!("{}", error.message);
                    }
                    ensure!(done.turn.status == TurnStatus::Completed, "Codex turn ended: {:?}", done.turn.status);
                    return Ok(());
                }
                _ => {}
            }
        }
    }.await;
    let _ = timeout(INTERRUPT_WAIT, client.close()).await;
    result
}

pub fn command_activity(label: &str, command: Option<&str>) -> String {
    let command = command.unwrap_or_default().trim();
    if command.is_empty() {
        return if label == "Running" {
            "Running command".to_owned()
        } else {
            label.to_owned()
        };
    }
    let lower = command.to_ascii_lowercase();
    if [
        "password",
        "secret",
        "bearer ",
        "authorization:",
        "api_key",
        "api-key",
        "access_token",
        "token=",
        "--token ",
        "private key",
        "ghp_",
        "sk-proj-",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return format!("{label} · command hidden");
    }
    let mut command = command.chars().take(1500).collect::<String>();
    if let Some((shell, body)) = command.split_once(" -lc ") {
        if matches!(
            shell.rsplit('/').next(),
            Some("zsh" | "bash" | "sh" | "fish")
        ) {
            command = body
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
                .or_else(|| body.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
                .unwrap_or(body)
                .to_string();
        }
    }
    format!("{label} · {command}")
}

fn file_activity(verb: &str, path: Option<&str>) -> String {
    let name = path
        .and_then(|p| p.rsplit(['/', '\\']).next())
        .filter(|s| !s.is_empty() && !s.contains(char::is_control))
        .unwrap_or("files");
    format!("{verb} {name}")
}

async fn codex_input(
    thread: &codex_sdk_rs::AsyncThread,
    ui: &Channel,
    prompt: &str,
    draft: &Draft,
    transfer: bool,
    ledger: &agent_history_lib::Settings,
) -> Result<Option<Vec<codex_sdk_rs::InputItem>>> {
    use codex_sdk_rs::InputItem;
    let mut text = prompt;
    if transfer {
        if let Some(injection) = crate::handoff::Injection::from(text, &thread.id) {
            injection.record(ledger, true)?;
            let messages = [codex_sdk_rs::HistoryMessage::User(injection.context.into())];
            let delivered = tokio::select! {
                _=ui.stopped()=>return Ok(None),
                result=timeout(Duration::from_secs(45),thread.inject_history(&messages))=>result.context("Timed out delivering context. Check the destination before retrying.")?,
            };
            match delivered{
                    Ok(())=>{injection.record(ledger,false)?;text=injection.prompt;}
                    Err(codex_sdk_rs::Error::JsonRpc(e)) if e.code== -32601=>injection.unsupported(ledger)?,
                    Err(error)=>return Err(error).context("Unable to confirm context delivery. Review the destination before using /recover."),
                }
        }
    }
    let mut input = vec![InputItem::text(text)];
    for path in &draft.files {
        if path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "png" | "jpeg" | "jpg" | "webp" | "gif"
                )
            })
        {
            input.push(InputItem::local_image(path.display().to_string()));
        }
    }
    for (name, path) in &draft.skills {
        input.push(InputItem::skill(name, path.display().to_string()));
    }

    Ok(Some(input))
}

async fn compact_codex(thread: &codex_sdk_rs::AsyncThread, ui: &Channel) -> Result<()> {
    ui.working("Compacting context…");
    let turn = tokio::select! {
        _=ui.stopped()=>return Ok(()),
        result=thread.compact_turn()=>result?,
    };
    let result = tokio::select! {
        _=ui.stopped()=>{
            let _=timeout(INTERRUPT_WAIT,turn.interrupt()).await;
            return Ok(());
        }
        result=timeout(Duration::from_secs(300),turn.run())=>result.context("Timed out waiting for compaction")??,
    };
    ensure!(
        result.status == TurnStatus::Completed,
        "Codex compaction failed: {:?}",
        result.status
    );
    (ui.emit)(Update::Compacted);

    Ok(())
}

fn claude_usage(value: &serde_json::Value) -> Option<ContextUsage> {
    let used = value["input_tokens"].as_u64()?
        + value["cache_creation_input_tokens"].as_u64().unwrap_or(0)
        + value["cache_read_input_tokens"].as_u64().unwrap_or(0);
    (used > 0).then_some(ContextUsage {
        used,
        limit: value["context_window"].as_u64(),
    })
}

fn claude_mode(mode: Mode) -> &'static str {
    match mode {
        Mode::ReadOnly => "plan",
        Mode::Supervised => "default",
        Mode::Edits => "acceptEdits",
        Mode::Auto => "auto",
        Mode::Full => "bypassPermissions",
    }
}

fn reported_mode(data: &serde_json::Value) -> Option<Mode> {
    let name = data
        .get("permissionMode")
        .or_else(|| data.get("permission_mode"))?
        .as_str()?;
    Mode::ALL
        .into_iter()
        .find(|mode| claude_mode(*mode) == name)
}

// The pinned SDK's PermissionMode lacks auto. Its streaming Query accepts
// Claude's full set of mode names and acknowledges each control request.
struct ClaudeTurn {
    query: Query,
    messages: tokio::sync::mpsc::Receiver<claude_agents_sdk::Result<ClaudeMessage>>,
    policy: watch::Sender<Mode>,
}

impl ClaudeTurn {
    fn apply_mode(&self, active: Mode, requested: Mode) -> Result<bool> {
        ensure!(
            active != Mode::Full || requested == Mode::Full,
            "Stopped because Claude Code reported Full access without confirmation"
        );
        ensure!(
            requested != Mode::ReadOnly || active == Mode::ReadOnly,
            "Stopped because Claude Code could not keep this turn read only"
        );
        Ok(self.policy.send_replace(active) != active)
    }

    async fn set_permissions(
        &self,
        ui: &Channel,
        request: Option<uuid::Uuid>,
        mode: Mode,
        previous: Mode,
    ) -> Result<()> {
        if previous == Mode::Full && mode != Mode::Full {
            self.policy.send_replace(Mode::Supervised);
        }
        let response = timeout(
            Duration::from_secs(10),
            self.query
                .send_control_request(ControlRequestPayload::SetPermissionMode {
                    mode: claude_mode(mode).into(),
                }),
        )
        .await
        .context("Stopped because Claude Code did not confirm the permission change in time")?;
        let (active, error) = match response {
            Ok(data) => {
                let active = reported_mode(&data).unwrap_or(mode);
                (
                    active,
                    (active != mode).then(|| format!("Claude Code declined {}.", mode.label())),
                )
            }
            Err(error) => (previous, Some(error.to_string())),
        };
        self.apply_mode(active, mode)?;
        self.report(ui, request, error);
        Ok(())
    }

    fn report(&self, ui: &Channel, request: Option<uuid::Uuid>, error: Option<String>) {
        ui.send(Update::Permissions(PermissionReport {
            active: *self.policy.borrow(),
            request,
            error,
        }));
    }
}

// CLI stderr can include credentials, hook output and conversation text.
// Only known diagnostics may cross into the persistent turn journal.
fn claude_startup_hint(line: &str) -> Option<&'static str> {
    let line = line.to_ascii_lowercase();
    if line.contains("eintr") || line.contains("interrupted system call") {
        Some(project_access::CLAUDE_INTERRUPTED)
    } else if line.contains("eperm")
        || line.contains("eacces")
        || line.contains("permission denied")
        || line.contains("operation not permitted")
    {
        Some(project_access::CLAUDE_DENIED)
    } else if line.contains("no conversation found") || line.contains("session not found") {
        Some("Claude Code could not find this session. Check the selected profile and project folder.")
    } else if line.contains("failed to authenticate") || line.contains("not logged in") {
        Some("Claude Code could not authenticate. Sign in again with the selected profile.")
    } else {
        None
    }
}

async fn claude(mut req: Request, ui: &Channel) -> Result<()> {
    let approvals = ui.clone();
    let mut env = claude_env(&req.home, &req.path);
    env.insert("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS".into(), "1".into());
    env.insert("CLAUDE_CODE_BG_TASKS_REPORT_RUNNING".into(), "1".into());
    let mut extra_args = HashMap::new();
    if req.new_session {
        extra_args.insert("session-id".into(), Some(req.id.clone()));
    }
    if let Some(effort) = req.choice.effort {
        extra_args.insert("effort".into(), Some(effort));
    }
    let (policy, active) = watch::channel(req.mode);
    extra_args.insert("permission-mode".into(), Some(claude_mode(req.mode).into()));
    let mcp_file = crate::mcp::claude_file(&req.servers)?;
    let startup_hint = Arc::new(OnceLock::new());
    let hint = Arc::downgrade(&startup_hint);
    let options = ClaudeAgentOptions {
        stderr: Some(Arc::new(move |line| {
            if let Some(hint) = hint.upgrade() {
                if let Some(message) = claude_startup_hint(&line) {
                    let _ = hint.set(message);
                }
            }
        })),
        settings: crate::mcp::catalog::claude_skills(&req.hidden_skills),
        mcp_servers: mcp_file
            .as_ref()
            .map(|f| claude_agents_sdk::McpServersConfig::Path(f.path().to_owned()))
            .unwrap_or_default(),
        cli_path: Some(req.binary),
        cwd: Some(req.cwd.into()),
        fork_session: req.fork.is_some(),
        resume: req
            .fork
            .or_else(|| (!req.new_session).then(|| req.id.clone())),
        model: (!req.choice.id.slug.is_empty()).then_some(req.choice.id.slug),
        extra_args,
        include_partial_messages: true,
        system_prompt: Some(SystemPromptConfig::Preset(SystemPromptPreset {
            preset_type: "preset".into(),
            preset: "claude_code".into(),
            append: None,
        })),
        setting_sources: Some(vec![
            SettingSource::User,
            SettingSource::Project,
            SettingSource::Local,
        ]),
        env,
        ..Default::default()
    }
    .with_can_use_tool(move |tool, input, _| {
        let approvals = approvals.clone();
        let active = active.clone();
        async move {
            if *approvals.stop.borrow() {
                return PermissionResult::deny_with_message("Turn stopped");
            }
            if *active.borrow() == Mode::ReadOnly && tool == "ExitPlanMode" {
                return PermissionResult::deny_with_message("Read only selected in Interlinked");
            }
            if *active.borrow() == Mode::Full
                && !matches!(
                    tool.as_str(),
                    "AskUserQuestion" | "ExitPlanMode" | "EnterPlanMode"
                )
            {
                return PermissionResult::allow();
            }
            if approvals
                .ask(
                    Prompt::Once,
                    format!("Allow {tool}?"),
                    approvals::pretty(&input),
                )
                .await
                == Reply::Allow
                && !(tool == "ExitPlanMode" && *active.borrow() == Mode::ReadOnly)
            {
                PermissionResult::allow()
            } else {
                PermissionResult::deny_with_message("Declined in Interlinked")
            }
        }
    });
    let mut transport = SubprocessTransport::new(&options)?;
    transport
        .connect()
        .await
        .context("Could not start Claude Code")?;
    let (mut query, messages) = Query::new(transport, &options, None);
    query.start().await?;
    let mut client = ClaudeTurn {
        query,
        messages,
        policy,
    };
    let result = tokio::select! {
        biased;
        _ = ui.stopped() => {
            let _ = timeout(INTERRUPT_WAIT, client.query.interrupt()).await;
            Ok(())
        }
        result = claude_turn(&mut client, ui, &req.id, &req.prompt, req.compact, &mut req.commands, startup_hint) => result,
    };
    let _ = timeout(INTERRUPT_WAIT, client.query.stop()).await;
    result
}

async fn claude_turn(
    client: &mut ClaudeTurn,
    ui: &Channel,
    id: &str,
    prompt: &str,
    compact: bool,
    commands: &mut tokio::sync::mpsc::UnboundedReceiver<TurnCommand>,
    hint: Arc<OnceLock<&'static str>>,
) -> Result<()> {
    client.query.initialize().await.with_context(|| {
        let detail = hint
            .get()
            .copied()
            .unwrap_or("Could not initialize Claude Code.");
        format!("{detail} No prompt was sent.")
    })?;
    drop(hint);
    client
        .query
        .send_message(if compact { "/compact" } else { prompt })
        .await?;
    ui.working(if compact {
        "Compacting context…"
    } else {
        "Working"
    });
    let mut bound = false;
    let mut measured = false;
    let mut agents = claude_agents::Agents::default();
    let mut parent_replied = false;
    let mut session_running = None;
    loop {
        agents.publish(ui, parent_replied);
        // A task notification may start another parent turn. Prefer Claude's
        // idle signal and allow older CLIs without session state events to drain.
        let draining = parent_replied && !agents.running();
        if draining && session_running == Some(false) {
            return Ok(());
        }
        let message = tokio::select! {
            msg = client.messages.recv() => match msg {
                None if draining => return Ok(()),
                msg => msg.context("Claude Code disconnected before completing the turn")??,
            },
            _ = tokio::time::sleep(Duration::from_secs(3)), if draining && session_running.is_none() => return Ok(()),
            Some(command) = commands.recv(), if !compact => {
                match command {
                    TurnCommand::Steer(text) => {
                        let sent = client.query.send_message(&text).await.map_err(|e| e.to_string());
                        if sent.is_ok() {
                            parent_replied = false;
                        }
                        ui.send(Update::Steered(sent));
                    }
                    TurnCommand::SetPermissions { id, mode } => {
                        let previous = *client.policy.borrow();
                        client.set_permissions(ui, Some(id), mode, previous).await?;
                    }
                }
                continue;
            }
        };
        match message {
            ClaudeMessage::System(system) if system.subtype == "init" => {
                if let Some(reported_id) = system.data["session_id"].as_str() {
                    ensure!(
                        reported_id == id,
                        "Claude Code returned a different session"
                    );
                    if !compact {
                        (ui.emit)(Update::Bound(id.to_owned()));
                    }
                    if !bound && !compact {
                        let requested = *client.policy.borrow();
                        if let Some(active) =
                            reported_mode(&system.data).filter(|m| *m != requested)
                        {
                            client.set_permissions(ui, None, requested, active).await?;
                        } else {
                            client.report(ui, None, None);
                        }
                    }
                    bound = true;
                }
            }
            ClaudeMessage::System(system) if system.subtype == "status" && bound && !compact => {
                if let Some(active) = reported_mode(&system.data) {
                    let previous = *client.policy.borrow();
                    if client.apply_mode(active, previous)? {
                        client.report(ui, None, None);
                    }
                }
            }
            ClaudeMessage::System(system) if !compact => {
                let data = &system.data;
                if data["session_id"]
                    .as_str()
                    .is_some_and(|session| session != id)
                {
                    continue;
                }
                if system.subtype == "session_state_changed" {
                    session_running = match data["state"].as_str() {
                        Some("idle") => Some(false),
                        Some("running" | "requires_action") => Some(true),
                        _ => session_running,
                    };
                } else {
                    agents.system(&system.subtype, data, ui);
                }
            }
            ClaudeMessage::User(user) if !compact && user.parent_tool_use_id.is_none() => {
                if let Some(result) = user.tool_use_result {
                    agents.tool_result(&result);
                }
            }
            ClaudeMessage::StreamEvent(part) if part.parent_tool_use_id.is_none() => {
                parent_replied = false;
                ensure!(
                    part.session_id == id,
                    "Claude Code stream belongs to a different session"
                );
                let block = &part.event["content_block"];
                match block["type"].as_str() {
                    Some("thinking" | "redacted_thinking") => ui.working("Thinking"),
                    Some("tool_use") => {
                        if let Some(name) = block["name"].as_str() {
                            ui.working(&format!("Using {name}"));
                        }
                    }
                    _ => {}
                }
                if let Some(usage) = claude_usage(&part.event["message"]["usage"]) {
                    ui.working("Working");
                    measured = true;
                    (ui.emit)(Update::Usage(usage));
                }
                if let Some(text) = part.event["delta"]["text"].as_str() {
                    (ui.emit)(Update::Delta(text.into()));
                }
            }
            ClaudeMessage::Assistant(message) if message.parent_tool_use_id.is_none() => {
                parent_replied = false;
                let text = message.text();
                if !text.is_empty() {
                    (ui.emit)(Update::Text(text));
                }
                for tool in message.tool_uses() {
                    let path = tool.input["file_path"].as_str();
                    match tool.name.as_str() {
                        "Read" => ui.working(&file_activity("Reading", path)),
                        "Write" | "Edit" | "MultiEdit" => {
                            ui.working(&file_activity("Editing", path))
                        }
                        "Bash" => {
                            ui.working(&command_activity("Running", tool.input["command"].as_str()))
                        }
                        "Grep" | "Glob" => ui.working("Searching files"),
                        _ => ui.working(&format!("Using {}", tool.name)),
                    }
                }
            }
            ClaudeMessage::Result(result) => {
                if result.is_error {
                    bail!("{}", result.result.unwrap_or(result.subtype));
                }
                ensure!(
                    result.session_id == id,
                    "Claude Code completed a different session"
                );
                if compact {
                    (ui.emit)(Update::Compacted);
                    return Ok(());
                }
                if let Some(usage) = result
                    .usage
                    .as_ref()
                    .filter(|_| !measured)
                    .and_then(claude_usage)
                {
                    (ui.emit)(Update::Usage(usage));
                }
                if !bound {
                    (ui.emit)(Update::Bound(id.to_owned()));
                }
                if let Some(text) = result.result.filter(|text| !text.is_empty()) {
                    (ui.emit)(Update::Text(text));
                }
                if agents.running() {
                    parent_replied = true;
                    continue;
                }
                return Ok(());
            }
            _ => {}
        }
    }
}

fn claude_env(home: &std::path::Path, path: &std::ffi::OsStr) -> HashMap<String, String> {
    let mut env = HashMap::from([("PATH".into(), path.to_string_lossy().into_owned())]);
    if let Some((var, dir)) = crate::providers::env_home(Harness::Claude, home) {
        env.insert(var.into(), dir.display().to_string());
    }
    env
}

pub fn health(h: Harness, home: PathBuf) -> Result<crate::providers::Health> {
    let (binary, path) = executable(h)?;
    let dir = tempfile::tempdir()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            timeout(
                Duration::from_secs(30),
                check_account(h, home, binary, path, dir.path()),
            )
            .await
            .context("Account check timed out")?
        })
}

async fn check_account(
    h: Harness,
    home: PathBuf,
    binary: PathBuf,
    path: OsString,
    dir: &std::path::Path,
) -> Result<crate::providers::Health> {
    use crate::providers::{claude_account, limits, Health};
    use claude_agents_sdk::_internal::{SubprocessTransport, Transport};
    use serde_json::{json, Value};

    if h == Harness::Antigravity {
        return antigravity::health(binary, path, dir).await;
    }
    if h == Harness::Codex {
        let config = CodexConfig {
            codex_bin: Some(binary),
            cwd: Some(dir.into()),
            env: [("PATH".into(), path), ("CODEX_HOME".into(), home.into())].into(),
            ..Default::default()
        }
        .with_async_approval_handler(|_| async { Ok(codex_sdk_rs::ApprovalResponse::Decline) });
        let client = AsyncCodex::new(config);
        let result = async {
            let info = client.account().await?;
            let version = client
                .metadata()?
                .server_info
                .and_then(|m| m.version)
                .unwrap_or_default();
            let ready = info.account.is_some() || !info.requires_openai_auth;
            let account = match info.account {
                Some(codex_sdk_rs::Account::Chatgpt {
                    email, plan_type, ..
                }) => format!(
                    "{} · {}",
                    email.as_deref().unwrap_or("ChatGPT"),
                    plan_type.as_str()
                ),
                Some(codex_sdk_rs::Account::ApiKey) => "API key".into(),
                _ if ready => "Configured service".into(),
                _ => "Sign in required".into(),
            };
            let quota = if ready {
                timeout(Duration::from_secs(8), client.rate_limits())
                    .await
                    .ok()
                    .and_then(Result::ok)
            } else {
                None
            };
            Ok(Health {
                ready,
                account,
                version,
                limits: limits(&serde_json::json!(quota)),
                note: if ready && quota.is_none() {
                    "The CLI did not return rate limits. Check your login if requests fail.".into()
                } else {
                    String::new()
                },
            })
        }
        .await;
        let _ = timeout(INTERRUPT_WAIT, client.close()).await;

        return result;
    }
    let options = ClaudeAgentOptions {
        cli_path: Some(binary),
        cwd: Some(dir.into()),
        env: claude_env(&home, &path),
        setting_sources: Some(vec![SettingSource::User]),
        extra_args: [("no-session-persistence".into(), None)].into(),
        ..Default::default()
    };
    let mut transport = SubprocessTransport::new(&options)?;
    transport.connect().await?;
    let result = async {
        let mut rx = transport
            .take_stdout_rx()
            .context("No Claude response channel")?;
        let mut info = Value::Null;
        let mut usage = Value::Null;
        for (id, request) in [
            ("init", json!({"subtype":"initialize"})),
            (
                "limits",
                json!({"subtype":"get_usage","skipBehaviors":true}),
            ),
        ] {
            transport
                .write(
                    &json!({"type":"control_request","request_id":id,"request":request})
                        .to_string(),
                )
                .await?;
            let response = timeout(Duration::from_secs(10), async {
                while let Some(Ok(msg)) = rx.recv().await {
                    if msg["response"]["request_id"] == id {
                        return msg["response"]["response"].clone();
                    }
                }
                Value::Null
            })
            .await
            .unwrap_or_default();
            if id == "init" {
                info = response;
            } else {
                usage = response;
            }
        }
        claude_account(&info, &usage)
    }
    .await;
    let _ = timeout(INTERRUPT_WAIT, transport.close()).await;
    result
}

pub fn list_models(harness: Harness, home: PathBuf) -> Result<Vec<Model>> {
    let (binary, path) = executable(harness)?;
    let dir = tempfile::tempdir()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            timeout(Duration::from_secs(30), async {
                match harness {
                    Harness::Antigravity => antigravity::models(binary, path, dir.path()).await,
                    Harness::Codex => {
                        let config = CodexConfig {
                            codex_bin: Some(binary),
                            cwd: Some(dir.path().into()),
                            env: [("PATH".into(), path), ("CODEX_HOME".into(), home.into())].into(),
                            client_name: "interlinked".into(),
                            ..Default::default()
                        }
                        .with_async_approval_handler(|_| async {
                            Ok(codex_sdk_rs::ApprovalResponse::Decline)
                        });
                        let client = AsyncCodex::new(config);
                        let result = client.models_including_hidden(true).await;
                        let _ = timeout(INTERRUPT_WAIT, client.close()).await;
                        Ok(result?
                            .data
                            .into_iter()
                            .map(|m| Model {
                                id: ModelId {
                                    harness,
                                    slug: m.model,
                                },
                                title: m.display_name,
                                detail: m.description,
                                legacy: m.hidden,
                                tiers: m
                                    .service_tiers
                                    .filter(|tiers| !tiers.is_empty())
                                    .map(|tiers| {
                                        tiers
                                            .iter()
                                            .filter_map(|t| t["id"].as_str().map(str::to_owned))
                                            .collect()
                                    })
                                    .or(m.additional_speed_tiers)
                                    .unwrap_or_default(),
                                efforts: m
                                    .supported_reasoning_efforts
                                    .iter()
                                    .map(|o| o.reasoning_effort.as_str().into())
                                    .collect(),
                            })
                            .collect())
                    }
                    Harness::Claude => {
                        let mut client = ClaudeClient::new(Some(ClaudeAgentOptions {
                            cli_path: Some(binary),
                            cwd: Some(dir.path().into()),
                            setting_sources: Some(vec![SettingSource::User]),
                            env: claude_env(&home, &path),
                            extra_args: [("no-session-persistence".into(), None)].into(),
                            ..Default::default()
                        }));
                        client.connect().await?;
                        let info = client.get_server_info().await.unwrap_or_default();
                        let _ = timeout(INTERRUPT_WAIT, client.disconnect()).await;
                        claude_models(&info)
                    }
                    _ => bail!("Unsupported harness"),
                }
            })
            .await
            .context("Model discovery timed out")?
        })
}

fn claude_models(info: &serde_json::Value) -> Result<Vec<Model>> {
    let models = info["models"]
        .as_array()
        .context("Claude Code did not report models")?;
    Ok(models
        .iter()
        .filter_map(|m| {
            let slug = m["value"].as_str()?;
            let title = m["displayName"].as_str().unwrap_or(slug);
            Some(Model {
                id: ModelId {
                    harness: Harness::Claude,
                    slug: if slug == "default" {
                        String::new()
                    } else {
                        slug.to_string()
                    },
                },
                title: title.into(),
                detail: m["description"].as_str().unwrap_or_default().into(),
                legacy: false,
                tiers: Vec::new(),
                efforts: m["supportedEffortLevels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect(),
            })
        })
        .collect())
}

#[cfg(all(test, unix))]
mod tests {
    use serde_json::Value;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc;

    use super::*;

    const PROMPT: &str = "continue here\n'quoted' \"text\" 🦀";

    fn fixture(harness: Harness) -> (tempfile::TempDir, Request) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let binary = root.join("fake agent");
        let script = match harness {
            Harness::Codex => include_str!("../tests/fixtures/codex.sh"),
            Harness::Claude => include_str!("../tests/fixtures/claude.sh"),
            Harness::Antigravity => include_str!("../tests/fixtures/agy.sh"),
            _ => unreachable!(),
        };
        fs::write(&binary, script).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        (
            dir,
            Request {
                servers: Vec::new(),
                hidden_skills: Default::default(),
                new_session: false,
                fork: None,
                choice: Choice::default_for(harness),
                id: "session-1".into(),
                cwd: root.display().to_string(),
                home: root.join("test home"),
                path: "/usr/bin:/bin".into(),
                binary,
                prompt: PROMPT.into(),
                draft: Draft::default(),
                mode: Mode::Supervised,
                transfer: false,
                compact: false,
                ledger: agent_history_lib::Settings::at(root.join("ledger.json")),
                commands: tokio::sync::mpsc::unbounded_channel().1,
            },
        )
    }

    fn calls(dir: &tempfile::TempDir) -> Vec<Value> {
        fs::read_to_string(dir.path().join("requests"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn decline(update: Update) {
        if let Update::Approval(a) = update {
            a.answer.send(Reply::Decline).unwrap();
        }
    }

    #[tokio::test]
    async fn full_access_runs_tools_without_asking_again() {
        for harness in [Harness::Codex, Harness::Claude, Harness::Antigravity] {
            let (dir, mut request) = fixture(harness);
            request.mode = Mode::Full;
            let (tx, rx) = mpsc::channel();
            let (channel, _stop) = Channel::new(move |update| {
                if let Update::Approval(a) = update {
                    tx.send(a.title).unwrap();
                    let _ = a.answer.send(Reply::Decline);
                }
            });
            let run = async {
                match harness {
                    Harness::Codex => codex(request, &channel).await,
                    Harness::Claude => claude(request, &channel).await,
                    Harness::Antigravity => antigravity::run(request, &channel).await,
                    _ => unreachable!(),
                }
            };
            timeout(Duration::from_secs(10), run)
                .await
                .unwrap()
                .unwrap();
            assert!(rx.try_recv().is_err(), "{harness:?} asked for approval");
            let messages = calls(&dir);
            match harness {
                Harness::Codex => {
                    let params = |method: &str| {
                        &messages.iter().find(|r| r["method"] == method).unwrap()["params"]
                    };
                    assert_eq!(params("thread/resume")["sandbox"], "danger-full-access");
                    assert_eq!(params("turn/start")["approvalPolicy"], "never");
                    assert_eq!(
                        params("turn/start")["sandboxPolicy"]["type"],
                        "dangerFullAccess"
                    );
                    for id in ["check", "edit"] {
                        assert!(messages
                            .iter()
                            .any(|m| m["id"] == id && m["result"]["decision"] == "accept"));
                    }
                }
                Harness::Claude => {
                    assert!(fs::read_to_string(dir.path().join("args"))
                        .unwrap()
                        .contains("bypassPermissions"));
                    assert!(messages
                        .iter()
                        .any(|m| m["response"]["response"]["behavior"] == "allow"));
                }
                Harness::Antigravity => {
                    assert!(messages.iter().any(|m| m["params"]["modeId"] == "yolo"));
                    assert!(messages
                        .iter()
                        .any(|m| m["result"]["outcome"]["optionId"] == "allow"));
                }
                _ => unreachable!(),
            }
        }
    }

    #[tokio::test]
    async fn injection_falls_back_only_for_a_missing_method() {
        use agent_history_lib::{Part, Role, Transcript, Turn};
        let transcript = Transcript {
            turns: vec![Turn {
                key: "one".into(),
                role: Role::User,
                model: None,
                timestamp_ms: None,
                parts: vec![Part::Text {
                    key: "start".into(),
                    text: "prior question".into(),
                }],
            }],
            usage: None,
            ..Default::default()
        };
        let source = crate::catalog::SessionKey {
            harness: Harness::Claude,
            id: "peer".into(),
        };
        let seed = crate::handoff::excerpt(&source, &transcript, None);
        for case in ["success", "old-cli", "disconnect"] {
            let (dir, mut req) = fixture(Harness::Codex);
            let store = req.ledger.clone();
            fs::write(dir.path().join(case), "").unwrap();
            req.transfer = true;
            req.prompt = format!("{seed}{PROMPT}");
            req.draft.files.push(dir.path().join("screenshot.png"));
            req.draft
                .skills
                .push(("check".into(), dir.path().join("SKILL.md")));
            req.mode = Mode::Edits;
            let (channel, _stop) = Channel::new(decline);
            let result = timeout(Duration::from_secs(8), codex(req, &channel))
                .await
                .unwrap();
            let requests = calls(&dir);
            let inject = requests
                .iter()
                .find(|r| r["method"] == "thread/inject_items")
                .unwrap();
            assert!(inject["params"]["items"][0]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("prior question"));
            let send = requests.iter().find(|r| r["method"] == "turn/start");
            if case == "disconnect" {
                assert!(result.is_err() && send.is_none());
                assert_eq!(
                    store.section("deliveries").values().next().unwrap()["pending"],
                    true
                );
                continue;
            }
            result.unwrap();
            let input = &send.unwrap()["params"]["input"];
            assert_eq!(input[1]["type"], "localImage");
            assert_eq!(input[2]["type"], "skill");
            if case == "old-cli" {
                assert_eq!(input[0]["text"], format!("{seed}{PROMPT}"));
                assert!(store.section("deliveries").is_empty());
            } else {
                assert_eq!(input[0]["text"], PROMPT);
                assert_eq!(
                    store.section("deliveries").values().next().unwrap()["pending"],
                    false
                );
            }
            let edit = requests.iter().find(|r| r["id"] == "edit").unwrap();
            assert_eq!(edit["result"]["decision"], "accept");
        }
    }

    #[tokio::test]
    async fn antigravity_resumes_and_streams_without_falling_back_on_failure() {
        for fail in [true, false] {
            let (dir, mut req) = fixture(Harness::Antigravity);
            req.choice.id.slug = "test-model".into();
            if fail {
                fs::write(dir.path().join("mismatch"), "1").unwrap();
            }
            let (tx, rx) = mpsc::channel();
            let (ui, _stop) = Channel::new(move |u| match u {
                Update::Delta(text) => tx.send(text).unwrap(),
                other => decline(other),
            });
            let result = timeout(Duration::from_secs(8), antigravity::run(req, &ui))
                .await
                .unwrap();
            let messages = calls(&dir);
            assert!(messages.iter().any(
                |m| m["method"] == "session/resume" && m["params"]["sessionId"] == "session-1"
            ));
            assert!(!messages.iter().any(|m| m["method"] == "session/new"));
            if fail {
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains("different session"));
                assert!(!messages.iter().any(|m| m["method"] == "session/prompt"));
            } else {
                result.unwrap();
                assert_eq!(rx.try_recv().unwrap(), "hello");
                assert!(messages
                    .iter()
                    .any(|m| m["result"]["outcome"]["outcome"] == "cancelled"));
                assert!(messages.iter().any(|m| m["method"] == "session/prompt"
                    && m["params"]["prompt"][0]["text"] == PROMPT));
            }
        }
    }

    #[tokio::test]
    async fn managed_servers_reach_both_clis_on_resume() {
        use crate::mcp::{Server, Transport};
        for h in [Harness::Codex, Harness::Claude] {
            let (dir, mut req) = fixture(h);
            req.hidden_skills.insert("hidden-here".into());
            req.servers.push(Server {
                name: "example".into(),
                enabled: true,
                folder: None,
                harness: None,
                transport: Transport::Stdio {
                    command: "my tool".into(),
                    args: vec!["a b".into(), "quoted\"".into()],
                    env: vec![],
                },
            });
            let (channel, _stop) = Channel::new(decline);
            timeout(Duration::from_secs(8), async {
                if h == Harness::Codex {
                    codex(req, &channel).await
                } else {
                    claude(req, &channel).await
                }
            })
            .await
            .unwrap()
            .unwrap();
            let args = fs::read_to_string(dir.path().join("args")).unwrap();
            assert!(args.contains("hidden-here"));
            if h == Harness::Codex {
                let line = args
                    .lines()
                    .find(|line| line.starts_with("mcp_servers.example="))
                    .unwrap();
                let doc = line.parse::<toml_edit::DocumentMut>().unwrap();
                let server = &doc["mcp_servers"]["example"];
                assert_eq!(server["command"].as_str(), Some("my tool"));
                assert_eq!(server["args"][1].as_str(), Some("quoted\""));
            } else {
                let file = args
                    .split_once("--mcp-config\n")
                    .unwrap()
                    .1
                    .lines()
                    .next()
                    .unwrap();
                assert!(!std::path::Path::new(file).exists());
                let json: Value =
                    serde_json::from_slice(&fs::read(dir.path().join("mcp.json")).unwrap())
                        .unwrap();
                assert_eq!(json["mcpServers"]["example"]["args"][0], "a b");
                assert!(!args.contains("my tool"));
            }
        }
    }

    #[tokio::test]
    async fn claude_reapplies_auto_if_resume_restores_plan_and_reports_refusals() {
        for refuse in [false, true] {
            let (dir, mut req) = fixture(Harness::Claude);
            req.mode = Mode::Auto;
            fs::write(dir.path().join("resumed-plan"), "").unwrap();
            if refuse {
                fs::write(dir.path().join("refuse-mode"), "").unwrap();
            }
            let (tx, rx) = mpsc::channel();
            let (channel, _stop) = Channel::new(move |update| match update {
                Update::Permissions(p) => tx.send(p).unwrap(),
                other => decline(other),
            });
            timeout(Duration::from_secs(8), claude(req, &channel))
                .await
                .unwrap()
                .unwrap();
            let report = rx.try_recv().unwrap();
            assert_eq!(
                report.active,
                if refuse { Mode::ReadOnly } else { Mode::Auto }
            );
            assert_eq!(
                report
                    .error
                    .as_deref()
                    .is_some_and(|s| s.contains("Auto unavailable")),
                refuse
            );
            let args = fs::read_to_string(dir.path().join("args")).unwrap();
            assert!(args.contains("--resume\nsession-1\n"));
            assert!(args.contains("--permission-mode\nauto\n"));
            assert!(calls(&dir)
                .iter()
                .any(|m| m["request"]["subtype"] == "set_permission_mode"
                    && m["request"]["mode"] == "auto"));
        }
    }

    #[tokio::test]
    async fn claude_tool_callback_tracks_the_confirmed_mode_during_a_turn() {
        for (start, next) in [(Mode::Full, Mode::Auto), (Mode::Supervised, Mode::Full)] {
            let (dir, mut req) = fixture(Harness::Claude);
            req.mode = start;
            fs::write(dir.path().join("after-mode"), "").unwrap();
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            req.commands = rx;
            let id = uuid::Uuid::new_v4();
            let (approvals, shown) = mpsc::channel();
            let (channel, _stop) = Channel::new(move |update| match update {
                Update::Permissions(p) if p.request.is_none() => {
                    tx.send(TurnCommand::SetPermissions { id, mode: next })
                        .unwrap();
                }
                Update::Permissions(p) => {
                    assert_eq!(p.request, Some(id));
                    assert_eq!(p.active, next);
                    tx.send(TurnCommand::Steer("next-tool".into())).unwrap();
                }
                Update::Approval(a) => {
                    approvals.send(a.title).unwrap();
                    a.answer.send(Reply::Decline).unwrap();
                }
                _ => {}
            });
            timeout(Duration::from_secs(8), claude(req, &channel))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(shown.try_recv().is_ok(), next != Mode::Full);
            let behavior = if next == Mode::Full { "allow" } else { "deny" };
            assert!(calls(&dir)
                .iter()
                .any(|m| m["response"]["response"]["behavior"] == behavior));
        }
    }

    #[tokio::test]
    async fn claude_startup_failure_explains_denial_without_leaking_stderr_or_sending() {
        let (dir, req) = fixture(Harness::Claude);
        fs::write(dir.path().join("startup-error"), "").unwrap();
        let (channel, _stop) = Channel::new(|update| assert!(!matches!(update, Update::Bound(_))));
        let error = timeout(Duration::from_secs(8), claude(req, &channel))
            .await
            .unwrap()
            .unwrap_err();
        let detail = format!("{error:#}");
        assert!(detail.contains("file access"), "{detail}");
        assert!(detail.contains("No prompt was sent"));
        assert!(!detail.contains("private-token"));
        assert!(calls(&dir).iter().all(|m| m["type"] == "control_request"));
        assert!(claude_startup_hint("arbitrary hook output").is_none());
    }

    #[tokio::test]
    async fn claude_rejects_an_unexpected_native_id_before_binding() {
        let (_dir, mut req) = fixture(Harness::Claude);
        req.id = "expected".into();
        let (channel, _stop) = Channel::new(|update| assert!(!matches!(update, Update::Bound(_))));
        let error = timeout(Duration::from_secs(8), claude(req, &channel))
            .await
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("different session"));
    }

    #[tokio::test]
    async fn async_questions_steer_the_live_turn_and_round_trip_as_answers() {
        let (dir, mut req) = fixture(Harness::Codex);
        req.mode = Mode::Full;
        fs::write(dir.path().join("questions"), "").unwrap();
        let (channel, _stop) = Channel::new(|update| {
            if let Update::Approval(a) = update {
                let text = match a.prompt.question_id() {
                    "0" => a.prompt.options()[1].label.clone(),
                    "1" => "Two \"machines\"".into(),
                    _ => panic!("unexpected question"),
                };
                a.answer.send(Reply::Answer(text)).unwrap();
            }
        });
        timeout(Duration::from_secs(8), codex(req, &channel))
            .await
            .unwrap()
            .unwrap();
        let requests = calls(&dir);
        let steer = requests
            .iter()
            .find(|r| r["method"] == "turn/steer")
            .unwrap();
        assert_eq!(steer["params"]["expectedTurnId"], "turn-1");
        let text = steer["params"]["input"][0]["text"].as_str().unwrap();
        let parts = agent_history_lib::question_replies("k", text).unwrap();
        assert!(
            matches!(parts.as_slice(), [agent_history_lib::Part::Answer{question,answer,..},agent_history_lib::Part::Answer{answer:other,..}] if question=="Wake it?" && answer=="Yes" && other=="Two \"machines\"")
        );
    }

    #[tokio::test]
    async fn claude_keeps_background_agents_alive_across_parent_results_and_followups() {
        let (dir, mut req) = fixture(Harness::Claude);
        fs::write(dir.path().join("background-agents"), "").unwrap();
        let (commands, rx) = tokio::sync::mpsc::unbounded_channel();
        req.commands = rx;
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (channel, _stop) = Channel::new(move |u| tx.send(u).unwrap());
        let worker = tokio::spawn(async move { claude(req, &channel).await });
        timeout(Duration::from_secs(8), async {
            let mut replies = Vec::new();
            let mut followed = false;
            let mut progress = false;
            while let Some(event) = events.recv().await {
                match event {
                    Update::Text(text) => replies.push(text),
                    Update::Agents(a) if a.waiting && a.running.len() == 2 => {
                        assert_eq!(a.running[1].description, "Check Mac app");
                        assert_eq!(replies, ["Started both"]);
                        commands
                            .send(TurnCommand::Steer("follow-up".into()))
                            .unwrap();
                        followed = true;
                    }
                    Update::Agents(a) => {
                        progress |= a
                            .running
                            .iter()
                            .any(|agent| agent.detail == "Read · 7 tool calls");
                    }
                    _ => {}
                }
            }
            worker.await.unwrap().unwrap();
            assert!(followed && progress);
            assert_eq!(replies, ["Started both", "Still working", "Both finished"]);
            assert_eq!(
                calls(&dir).iter().filter(|m| m["type"] == "user").count(),
                2
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_revived_claude_agent_keeps_the_worker_until_idle_or_explicit_stop() {
        for cancel in [false, true] {
            let (dir, req) = fixture(Harness::Claude);
            fs::write(dir.path().join("background-idle"), "").unwrap();
            if cancel {
                fs::write(dir.path().join("wait-for-stop"), "").unwrap();
            }
            let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
            let (channel, stop) = Channel::new(move |u| tx.send(u).unwrap());
            let task = tokio::spawn(async move { claude(req, &channel).await });
            timeout(Duration::from_secs(8), async {
                let mut waiting = false;
                let mut drained = false;
                while let Some(event) = events.recv().await {
                    if let Update::Agents(a) = event {
                        if a.waiting && a.running.len() == 1 {
                            waiting = true;
                            if cancel {
                                stop.send(true).unwrap();
                            }
                        }
                        drained |= a.running.is_empty();
                    }
                }
                task.await.unwrap().unwrap();
                assert!(waiting);
                assert_eq!(drained, !cancel);
                assert_eq!(
                    calls(&dir)
                        .iter()
                        .any(|m| m["request"]["subtype"] == "interrupt"),
                    cancel
                );
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn both_clis_accept_steering_on_the_original_session() {
        for h in [Harness::Codex, Harness::Claude] {
            let (dir, mut req) = fixture(h);
            fs::write(dir.path().join("steer"), "").unwrap();
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            req.commands = rx;
            req.mode = Mode::ReadOnly;
            let (events, updates) = mpsc::channel();
            let (channel, _stop) = Channel::new(move |u| {
                events.send(u).unwrap();
            });
            tx.send(TurnCommand::Steer("redirect".into())).unwrap();
            timeout(Duration::from_secs(6), async {
                if h == Harness::Codex {
                    codex(req, &channel).await
                } else {
                    claude(req, &channel).await
                }
            })
            .await
            .unwrap()
            .unwrap();
            let updates: Vec<_> = updates.try_iter().collect();
            assert!(updates.iter().any(|u| matches!(u, Update::Steered(Ok(())))));
            let requests = calls(&dir);
            if h == Harness::Codex {
                let steer = requests
                    .iter()
                    .find(|v| v["method"] == "turn/steer")
                    .unwrap();
                assert_eq!(steer["params"]["expectedTurnId"], "turn-1");
                assert_eq!(steer["params"]["threadId"], "session-1");
                let resume = requests
                    .iter()
                    .find(|v| v["method"] == "thread/resume")
                    .unwrap();
                assert_eq!(resume["params"]["sandbox"], "read-only");
                assert_eq!(resume["params"]["approvalPolicy"], "never");
            } else {
                assert!(fs::read_to_string(dir.path().join("args"))
                    .unwrap()
                    .contains("plan"));
                assert!(updates
                    .iter()
                    .any(|u| matches!(u, Update::Usage(ContextUsage { used: 610, .. }))));
                assert_eq!(requests.iter().filter(|r| r["type"] == "user").count(), 2);
            }
        }
    }

    #[tokio::test]
    async fn a_native_fork_keeps_its_own_id_and_targets_the_original_parent() {
        for h in [Harness::Codex, Harness::Claude] {
            let (dir, mut req) = fixture(h);
            req.fork = Some("parent".into());
            req.new_session = true;
            let (channel, _stop) = Channel::new(decline);
            timeout(Duration::from_secs(8), async {
                if h == Harness::Codex {
                    codex(req, &channel).await
                } else {
                    claude(req, &channel).await
                }
            })
            .await
            .unwrap()
            .unwrap();
            if h == Harness::Codex {
                let requests = calls(&dir);
                assert!(requests
                    .iter()
                    .any(|r| r["method"] == "thread/fork" && r["params"]["threadId"] == "parent"));
                assert!(
                    requests
                        .iter()
                        .any(|r| r["method"] == "turn/start"
                            && r["params"]["threadId"] == "session-1")
                );
            } else {
                let args = fs::read_to_string(dir.path().join("args")).unwrap();
                assert!(args.contains("--resume\nparent\n"));
                assert!(args.contains("--fork-session\n"));
                assert!(args.contains("--session-id\nsession-1\n"));
            }
        }
    }

    #[tokio::test]
    async fn compaction_uses_the_selected_session_and_waits_for_completion() {
        for h in [Harness::Codex, Harness::Claude] {
            let (dir, mut req) = fixture(h);
            req.compact = true;
            let (tx, rx) = mpsc::channel();
            let (channel, _stop) = Channel::new(move |u| {
                if matches!(u, Update::Compacted) {
                    tx.send(()).unwrap();
                }
                decline(u);
            });
            timeout(Duration::from_secs(6), async {
                if h == Harness::Codex {
                    codex(req, &channel).await
                } else {
                    claude(req, &channel).await
                }
            })
            .await
            .unwrap()
            .unwrap();
            assert!(rx.try_recv().is_ok());
            let requests = calls(&dir);
            if h == Harness::Codex {
                assert!(requests
                    .iter()
                    .any(|r| r["method"] == "thread/compact/start"
                        && r["params"]["threadId"] == "session-1"));
                assert!(!requests.iter().any(|r| r["method"] == "turn/start"));
            } else {
                assert!(requests
                    .iter()
                    .any(|r| r["message"]["content"] == "/compact"));
            }
        }
    }

    async fn exercise(
        harness: Harness,
        stop_at_approval: bool,
        new_session: bool,
    ) -> (String, Vec<Value>) {
        let (dir, mut req) = fixture(harness);
        req.new_session = new_session;
        req.choice.id.slug = "test-model".into();
        req.choice.effort = Some("high".into());
        if harness == Harness::Codex {
            req.choice.tier = Some("priority".into());
        }
        let home = req.home.display().to_string();
        let (tx, rx) = mpsc::channel();
        let (channel, stop) = Channel::new(move |update| tx.send(update).unwrap());
        if stop_at_approval {
            fs::write(dir.path().join("wait-for-stop"), "").unwrap();
        }
        let task = tokio::spawn(async move {
            match harness {
                Harness::Claude => claude(req, &channel).await,
                Harness::Codex => codex(req, &channel).await,
                _ => unreachable!(),
            }
        });
        let mut bound = None;
        let mut streamed = false;
        let mut activity = Vec::new();
        let mut asked = false;
        let mut edit = None;
        let mut change = None;
        let mut answer = None;
        while let Ok(update) = rx.recv_timeout(Duration::from_secs(10)) {
            match update {
                Update::Bound(id) => bound = Some(id),
                Update::Delta(text) => streamed = text == "Hi",
                Update::Working(status) => activity.push(status),
                Update::Text(text) => answer = Some(text),
                Update::FileChange {
                    item_id,
                    description,
                } => {
                    assert_eq!(description, "add notes.txt\n+test");
                    change = Some(item_id);
                }
                Update::Approval(question) => {
                    if let Prompt::FileChange(id) = question.prompt {
                        assert_eq!(question.detail, "Write notes");
                        edit = Some(id);
                    } else {
                        asked = question.detail.contains("example");
                    }
                    if stop_at_approval {
                        stop.send(true).unwrap();
                    } else {
                        question
                            .answer
                            .send(if harness == Harness::Claude {
                                Reply::Allow
                            } else {
                                Reply::Decline
                            })
                            .unwrap();
                    }
                }
                _ => {}
            }
        }
        timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(asked);
        assert_eq!(bound.as_deref(), Some("session-1"));
        if !stop_at_approval {
            assert!(streamed);
            if harness == Harness::Codex {
                assert!(
                    activity
                        .iter()
                        .any(|a| a == "Thinking · Checking the build."),
                    "{activity:?}"
                );
                assert!(
                    activity.iter().any(|a| a == "Running · cargo check"),
                    "{activity:?}"
                );
                assert_eq!(edit.as_deref(), Some("edit-1"));
                assert_eq!(edit, change);
            }
        }
        if harness == Harness::Claude {
            assert_eq!(answer.as_deref(), Some("Hi there"));
        }
        let read = |file| fs::read_to_string(dir.path().join(file)).unwrap();
        assert_eq!(read("home"), home);
        let messages = read("requests")
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        (read("args"), messages)
    }

    #[test]
    fn command_activity_hides_credentials_and_keeps_command_arguments() {
        assert_eq!(
            command_activity("Running", Some("/bin/zsh -lc 'cargo test'")),
            "Running · cargo test"
        );
        assert_eq!(
            command_activity("Running", Some("wc -lc file")),
            "Running · wc -lc file"
        );
        assert_eq!(
            command_activity("Running", Some("tool --token example")),
            "Running · command hidden"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn codex_resumes_in_place_streams_and_honors_decline() {
        let (args, messages) = exercise(Harness::Codex, false, false).await;
        assert!(args.contains("app-server"));
        let request =
            |method: &str| &messages.iter().find(|msg| msg["method"] == method).unwrap()["params"];
        assert_eq!(request("thread/resume")["threadId"], "session-1");
        assert_eq!(request("thread/resume")["sandbox"], "workspace-write");
        assert_eq!(request("thread/resume")["approvalsReviewer"], "user");
        assert_eq!(request("turn/start")["threadId"], "session-1");
        assert_eq!(request("turn/start")["model"], "test-model");
        assert_eq!(request("turn/start")["effort"], "high");
        assert_eq!(request("turn/start")["serviceTier"], "priority");
        assert_eq!(request("turn/start")["input"][0]["text"], PROMPT);
        assert!(messages
            .iter()
            .any(|m| m["result"]["decision"] == "decline"));
        assert!(!messages.iter().any(|m| m["method"] == "thread/start"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn first_handoff_starts_one_session_with_user_approvals_and_a_selected_model() {
        let (_, messages) = exercise(Harness::Codex, false, true).await;
        assert!(!messages.iter().any(|m| m["method"] == "thread/resume"));
        let start = &messages
            .iter()
            .find(|m| m["method"] == "thread/start")
            .unwrap()["params"];
        assert_eq!(start["approvalsReviewer"], "user");
        assert_eq!(start["model"], "test-model");
        let (args, _) = exercise(Harness::Claude, false, true).await;
        assert!(args.contains("--session-id\nsession-1\n"));
        assert!(args.contains("--model\ntest-model\n"));
        assert!(args.contains("--effort\nhigh\n"));
        assert!(!args.contains("--resume"));
    }

    #[test]
    fn claude_model_discovery_maps_default_alias_and_supported_efforts() {
        let models = claude_models(&serde_json::json!({"models":[
            {"value":"default","displayName":"Default (recommended)","supportedEffortLevels":["low","max"]},
            {"value":"sonnet","description":"Balanced"}
        ]})).unwrap();
        assert_eq!(models[0].id, Choice::default_for(Harness::Claude).id);
        assert_eq!(models[0].efforts, ["low", "max"]);
        assert_eq!(models[1].id.slug, "sonnet");
        assert_eq!(models[1].detail, "Balanced");
        assert!(models[1].efforts.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stopping_during_an_approval_declines_and_interrupts() {
        let (_, messages) = exercise(Harness::Codex, true, false).await;
        assert!(messages.iter().any(|m| m["method"] == "turn/interrupt"));
        assert!(!messages.iter().any(|m| m["result"]["decision"] == "accept"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn claude_default_profile_preserves_the_inherited_login_environment() {
        let (dir, mut req) = fixture(Harness::Claude);
        req.home = dirs::home_dir().unwrap().join(".claude");
        let (channel, _stop) = Channel::new(|update| {
            if let Update::Approval(question) = update {
                question.answer.send(Reply::Decline).unwrap();
            }
        });
        timeout(Duration::from_secs(10), claude(req, &channel))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("home")).unwrap(),
            std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_else(|_| "<unset>".into())
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn claude_resumes_in_place_and_approves_only_on_request() {
        let (args, messages) = exercise(Harness::Claude, false, false).await;
        assert!(args.contains("--resume\nsession-1\n"));
        assert!(!args.contains("--fork-session"));
        assert!(args.contains("--model\ntest-model\n"));
        assert!(args.contains("--effort\nhigh\n"));
        assert!(args.contains("--permission-prompt-tool\nstdio\n"));
        assert!(messages.iter().any(|m| m["message"]["content"] == PROMPT));
        assert!(messages
            .iter()
            .any(|m| m["response"]["response"]["behavior"] == "allow"));
    }
}
