//! Native connections belong to Sessions. Channels and controls belong to jobs.
mod session;
pub use session::{has_workers, release_all, shutdown_local};
mod activity;
pub use activity::{Activity, Review};
mod agent_stop;
pub use agent_stop::AgentStop;
mod antigravity;
mod approvals;
mod claude_agents;
mod codex;
mod plan;
pub use plan::{PlanStep, PlanUpdate, StepStatus};
mod project_access;
pub use approvals::{Approval, Prompt, QuestionOption, Reply};
pub use claude_agents::{AgentActivity, AgentMessage, BackgroundAgent};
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
#[cfg(all(test, unix))]
use tokio_stream::StreamExt;

pub enum Update {
    Settled,
    Foreground(String),
    Awaiting(Vec<String>),
    Review(Review),
    Plan(PlanUpdate),
    Activity(Activity),
    Agents(AgentActivity),
    Permissions(PermissionReport),
    Replaying,
    Restoring,
    CaughtUp,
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
    StopAgent(uuid::Uuid),
    MessageAgent(uuid::Uuid, String),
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

    pub(crate) fn stop_receiver(&self) -> watch::Receiver<bool> {
        self.stop.clone()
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
    run_job(history, spec, channel, None)
}

pub fn run_job(
    history: &AgentHistory,
    spec: RunSpec,
    channel: Channel,
    job: Option<uuid::Uuid>,
) -> Result<()> {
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
    let mode = if draft.plan { Mode::ReadOnly } else { mode };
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
    let mut prompt = draft.display();
    if !compact && !draft.guidance.instructions.is_empty() {
        prompt.push_str("\n\n<interlinked-context>\n");
        prompt.push_str(&draft.guidance.instructions);
        prompt.push_str("\n</interlinked-context>");
    }
    if draft.plan && !compact {
        prompt.push_str(plan::INSTRUCTIONS);
    }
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
        if let Some(b) = target.as_ref().and_then(|m| history.admission_blocker(m)) {
            bail!("{}", b.reason("continue here"));
        }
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
    let overlap = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ambiguous = overlap.clone();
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
            if matches!(&update, Update::Agents(a) if !a.running.is_empty())
                || matches!(&update, Update::Steered(Ok(())))
            {
                ambiguous.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            emit(update);
        }),
    };
    let mut servers = if draft.guidance.without_managed_tools {
        vec![]
    } else {
        crate::mcp::enabled(&settings, harness, &cwd)?
    };
    let _browser_file = browser
        .filter(|_| mode != Mode::ReadOnly && !compact && !draft.guidance.without_managed_tools)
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
    let mut native = meta.clone();
    native.harness = harness;
    native.id = request.id.clone();
    let mut owner = session::claim(history, &native, &request, job.is_some())?;
    let recording =
        crate::rewind::Recording::begin(history, std::path::Path::new(&root), target.as_ref())?;
    let result = session::runtime().block_on(owner.execute(
        history,
        native,
        request,
        channel,
        job,
        _browser_file.is_some(),
    ));
    if result.is_ok() && !overlap.load(std::sync::atomic::Ordering::Relaxed) {
        if let (Some(rec), Some(id)) = (recording, bound.get()) {
            let _ = rec.finish(history, harness, id, &root, &sent);
        }
    }
    owner.finish(result.is_ok());
    result
}

const INTERRUPT_WAIT: Duration = Duration::from_secs(3);

#[cfg(all(test, unix))]
async fn codex(mut req: Request, ui: &Channel) -> Result<()> {
    let mut connection = codex::Connection::open(&req, None).await?;
    let result = connection.execute(&mut req, ui).await;
    connection.close().await;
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
    planning: bool,
    invalid: bool,
    wake: Option<ClaudeMessage>,
    requested: Arc<std::sync::atomic::AtomicBool>,
    route: watch::Sender<Option<Channel>>,
    _config: Option<tempfile::NamedTempFile>,
    reused: bool,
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

async fn open_claude(req: &Request, ui: &Channel) -> Result<ClaudeTurn> {
    let (route, approvals) = watch::channel(Some(ui.clone()));
    let requested = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let wake = requested.clone();
    let mut env = claude_env(&req.home, &req.path);
    env.insert("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS".into(), "1".into());
    env.insert("CLAUDE_CODE_BG_TASKS_REPORT_RUNNING".into(), "1".into());
    let mut extra_args = HashMap::new();
    if req.new_session {
        extra_args.insert("session-id".into(), Some(req.id.clone()));
    }
    if let Some(effort) = req.choice.effort.clone() {
        extra_args.insert("effort".into(), Some(effort));
    }
    let (policy, active) = watch::channel(req.mode);
    extra_args.insert("permission-mode".into(), Some(claude_mode(req.mode).into()));
    let mcp_file = crate::mcp::claude_file(&req.servers)?;
    let startup_hint = Arc::new(OnceLock::new());
    let hint = Arc::downgrade(&startup_hint);
    let options = ClaudeAgentOptions {
        max_buffer_size: Some(16 * 1024 * 1024),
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
        cli_path: Some(req.binary.clone()),
        cwd: Some(req.cwd.clone().into()),
        fork_session: req.fork.is_some(),
        resume: req
            .fork
            .clone()
            .or_else(|| (!req.new_session).then(|| req.id.clone())),
        model: (!req.choice.id.slug.is_empty()).then(|| req.choice.id.slug.clone()),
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
        let mut channel = approvals.clone();
        let current = channel.borrow().clone();
        let wake = wake.clone();
        let active = active.clone();
        async move {
            let approvals = if let Some(current) = current {
                current
            } else {
                wake.store(true, std::sync::atomic::Ordering::Release);
                match channel.wait_for(Option::is_some).await {
                    Ok(ready) => ready.clone().unwrap(),
                    Err(_) => return PermissionResult::deny_with_message("Session closed"),
                }
            };
            drop(channel);
            if *approvals.stop.borrow() {
                return PermissionResult::deny_with_message("Turn stopped");
            }
            if tool == "AskUserQuestion" {
                return approvals.claude_questions(input).await;
            }
            if *active.borrow() == Mode::ReadOnly && tool == "ExitPlanMode" {
                approvals.proposal(input.get("plan"));
                return PermissionResult::deny_with_message("Remain in Plan mode. Return the plan as your final answer for the user to review.");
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

    let init = query.initialize().await.with_context(|| {
        let detail = startup_hint
            .get()
            .copied()
            .unwrap_or("Could not initialize Claude Code.");
        format!("{detail} No prompt was sent.")
    });
    if let Err(error) = init {
        let _ = timeout(INTERRUPT_WAIT, query.stop()).await;
        return Err(error);
    }
    Ok(ClaudeTurn {
        planning: req.draft.plan,
        invalid: false,
        wake: None,
        requested,
        query,
        messages,
        policy,
        route,
        _config: mcp_file,
        reused: false,
    })
}

#[cfg(all(test, unix))]
async fn claude(mut req: Request, ui: &Channel) -> Result<()> {
    let mut client = open_claude(&req, ui).await?;
    let result = client.execute(&mut req, ui).await;
    let _ = timeout(INTERRUPT_WAIT, client.query.stop()).await;
    result
}

impl ClaudeTurn {
    fn awakened(&mut self) -> bool {
        if self.wake.is_some() || self.requested.load(std::sync::atomic::Ordering::Acquire) {
            return true;
        }
        while let Ok(message) = self.messages.try_recv() {
            let Ok(message) = message else {
                self.invalid = true;
                return false;
            };
            if let ClaudeMessage::System(s) = &message {
                if matches!(s.subtype.as_str(), "status" | "init")
                    && reported_mode(&s.data).is_some_and(|mode| mode != *self.policy.borrow())
                {
                    self.invalid = true;
                    return false;
                }
            }
            if matches!(&message,ClaudeMessage::System(s) if (s.subtype=="session_state_changed" && s.data["state"]=="idle") || (s.subtype=="background_tasks_changed" && s.data["tasks"].as_array().is_some_and(Vec::is_empty)))
            {
                continue;
            }
            if matches!(&message,ClaudeMessage::System(s) if !matches!(s.subtype.as_str(),"task_started"|"background_tasks_changed"|"session_state_changed"|"task_notification"))
            {
                continue;
            }
            self.wake = Some(message);
            return true;
        }
        false
    }

    async fn execute(&mut self, req: &mut Request, ui: &Channel) -> Result<()> {
        self.planning = req.draft.plan;
        self.run(
            &req.id,
            Some(if req.compact {
                &req.draft.text
            } else {
                &req.prompt
            }),
            req.compact,
            &mut req.commands,
            ui,
        )
        .await
    }

    async fn run(
        &mut self,
        id: &str,
        prompt: Option<&str>,
        compact: bool,
        commands: &mut tokio::sync::mpsc::UnboundedReceiver<TurnCommand>,
        ui: &Channel,
    ) -> Result<()> {
        self.route.send_replace(Some(ui.clone()));
        self.requested
            .store(false, std::sync::atomic::Ordering::Release);
        let result = tokio::select! {
            biased;
            _ = ui.stopped() => {
                let _ = timeout(INTERRUPT_WAIT, self.query.interrupt()).await;
                Ok(())
            }
            result = claude_turn(self, ui, id,prompt,compact,commands) => result,
        };
        self.route.send_replace(None);
        self.reused = true;
        result
    }
}

async fn claude_turn(
    client: &mut ClaudeTurn,
    ui: &Channel,
    id: &str,
    prompt: Option<&str>,
    compact: bool,
    commands: &mut tokio::sync::mpsc::UnboundedReceiver<TurnCommand>,
) -> Result<()> {
    if client.reused {
        ui.send(Update::Bound(id.into()));
        client.report(ui, None, None);
    }
    if let Some(prompt) = prompt {
        if compact {
            let command = format!("/compact {}", prompt.trim());
            client.query.send_message(command.trim_end()).await?;
        } else {
            client.query.send_message(prompt).await?;
        }
    }
    ui.working(if compact {
        "Compacting context…"
    } else {
        "Working"
    });
    let mut bound = client.reused;
    let mut measured = false;
    let mut agents = claude_agents::Agents::default();
    let mut tasks = plan::ClaudeTasks::default();
    let mut stops = futures_util::stream::FuturesUnordered::new();
    let mut messages = futures_util::stream::FuturesUnordered::new();
    let mut parent_replied = prompt.is_none()
        && matches!(&client.wake,Some(ClaudeMessage::System(s)) if s.subtype=="task_started"||s.subtype=="background_tasks_changed");
    let mut session_running = None;
    loop {
        agents.publish(ui, parent_replied);
        // A task notification may start another parent turn. Prefer Claude's
        // idle signal and allow older CLIs without session state events to drain.
        let draining = parent_replied && !agents.running();
        if draining
            && agents.owed.is_empty()
            && session_running == Some(false)
            && client.messages.is_empty()
        {
            return Ok(());
        }
        let message = if let Some(message) = client.wake.take() {
            message
        } else {
            tokio::select! {
                biased;
                Some(token) = futures_util::StreamExt::next(&mut stops), if !stops.is_empty() => {
                    agents.unconfirmed(token);
                    continue;
                }
                Some((token, accepted)) = futures_util::StreamExt::next(&mut messages), if !messages.is_empty() => {
                    agents.receipt(token, accepted);
                    continue;
                }
                msg = client.messages.recv() => match msg {
                    None if draining && agents.owed.is_empty() => return Ok(()),
                    msg => msg.context("Claude Code disconnected before completing the turn")??,
                },
                _ = tokio::time::sleep(Duration::from_millis(150)), if draining && agents.owed.is_empty() && session_running.is_none() => return Ok(()),
                _ = tokio::time::sleep(Duration::from_secs(3)), if parent_replied && (agents.missing() || (draining && session_running != Some(true))) => {
                    ensure!(!agents.missing() && agents.owed.is_empty(), "Claude did not confirm the background result. Check the Session before continuing.");
                    return Ok(());
                },
                Some(command) = commands.recv(), if !compact => {
                    match command {
                        TurnCommand::MessageAgent(token, text) => {
                            if !text.trim().is_empty() {
                                if let Some(task) = agents.begin_message(token) {
                                    let query = &client.query;
                                    messages.push(async move {
                                        let result = timeout(Duration::from_secs(10), query.send_task_message(&task, &text)).await;
                                        (token, matches!(result, Ok(Ok(()))))
                                    });
                                }
                            }
                        }
                        TurnCommand::StopAgent(token) => {
                            if let Some(task) = agents.begin_stop(token) {
                                let query = &client.query;
                                stops.push(agent_stop::watch(token, async move { query.stop_task(&task).await }));
                            }
                        }
                        TurnCommand::Steer(text) => {
                            let sent = client.query.send_message(&text).await.map_err(|e| e.to_string());
                            if sent.is_ok() {
                                parent_replied = false;
                            }
                            ui.send(Update::Steered(sent));
                        }
                        TurnCommand::SetPermissions { id, mode } => {
                            if client.planning {
                                client.report(ui, Some(id), Some("Plan mode stays read only for this turn.".into()));
                                continue;
                            }
                            let previous = *client.policy.borrow();
                            client.set_permissions(ui, Some(id), mode, previous).await?;
                        }
                    }
                    continue;
                }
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
                    if !agents.owed.is_empty() {
                        ui.send(Update::Awaiting(agents.owed.iter().cloned().collect()));
                    }
                }
            }
            ClaudeMessage::User(user) if !compact && user.parent_tool_use_id.is_none() => {
                tasks.finish(&user, ui);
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
            ClaudeMessage::StreamEvent(part) if part.session_id == id => {
                if let Some(tool) = part.parent_tool_use_id.as_deref() {
                    agents.stream(tool, &part.event);
                }
            }
            ClaudeMessage::Assistant(message) if message.parent_tool_use_id.is_some() => {
                if let Some(agent) = message
                    .parent_tool_use_id
                    .as_deref()
                    .and_then(|id| agents.child(id))
                {
                    agent.note(&message.text());
                    for tool in message.tool_uses() {
                        let label = tool.input["command"]
                            .as_str()
                            .or_else(|| tool.input["file_path"].as_str())
                            .unwrap_or_default();
                        agent.note(&format!("{} {}", tool.name, label));
                    }
                }
            }
            ClaudeMessage::Assistant(message) if message.parent_tool_use_id.is_none() => {
                if parent_replied {
                    ui.send(Update::Foreground(uuid::Uuid::new_v4().to_string()));
                }
                parent_replied = false;
                let text = message.text();
                if !text.is_empty() {
                    (ui.emit)(Update::Text(text));
                }
                for tool in message.tool_uses() {
                    tasks.begin(&tool.id, &tool.name, &tool.input);
                    match tool.name.as_str() {
                        "TodoWrite" => ui.plan_steps(tool.input.get("todos")),
                        "ExitPlanMode" => ui.proposal(tool.input.get("plan")),
                        _ => {}
                    }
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
                agents.owed.clear();
                ui.send(Update::Settled);
                parent_replied = true;
                session_running = None;
                measured = false;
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

    /// Only ends a run that would never finish. Starting a fake agent can take
    /// seconds when every test does it at once, so speed checks use their own.
    const HANG_LIMIT: Duration = Duration::from_secs(60);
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

    #[tokio::test]
    async fn shared_codex_scopes_early_approvals_stop_and_unload_by_thread() {
        timeout(HANG_LIMIT, async {
            for (legacy, full) in [(false, false), (true, false), (false, true)] {
                let (dir, mut a) = fixture(Harness::Codex);
                fs::write(dir.path().join("multiplex"), "").unwrap();
                fs::write(dir.path().join("early-routing"), "").unwrap();
                if legacy {
                    fs::write(dir.path().join("old-cli"), "").unwrap();
                }
                let (_other, mut b) = fixture(Harness::Codex);
                b.id = "session-2".into();
                b.cwd = a.cwd.clone();
                b.binary = a.binary.clone();
                b.home = a.home.clone();
                a.mode = Mode::ReadOnly;
                if full {
                    b.mode = Mode::Full;
                }
                let key = Some([u8::from(legacy); 32]);
                let mut first = codex::Connection::open(&a, key).await.unwrap();
                let mut second = codex::Connection::open(&b, key).await.unwrap();
                assert_eq!(first.runtime() == second.runtime(), !legacy);
                let capture = || {
                    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                    let (output, deltas) = tokio::sync::mpsc::unbounded_channel();
                    let (ui, stop) = Channel::new(move |u| match u {
                        Update::Approval(a) => tx.send(a).unwrap(),
                        Update::Delta(text) => output.send(text).unwrap(),
                        _ => {}
                    });
                    (ui, stop, rx, deltas)
                };
                let (one, stop, mut ra, mut da) = capture();
                let (two, _keep, mut rb, mut db) = capture();
                let left = tokio::spawn(async move {
                    first.execute(&mut a, &one).await.unwrap();
                    first.close().await;
                });
                let right = tokio::spawn(async move {
                    second.execute(&mut b, &two).await.unwrap();
                    second.close().await;
                });
                assert_eq!(da.recv().await.unwrap(), "early output");
                assert_eq!(db.recv().await.unwrap(), "early output");
                let ask_a = ra.recv().await.unwrap();
                assert_eq!(ask_a.detail, "run session-1");
                if full {
                    right.await.unwrap();
                    assert!(rb.recv().await.is_none());
                    assert!(!left.is_finished());
                    assert!(calls(&dir)
                        .iter()
                        .any(|e| e["id"] == "review-session-2"
                            && e["result"]["decision"] == "accept"));
                    assert!(calls(&dir)
                        .iter()
                        .any(|e| e["id"] == "stale-session-2"
                            && e["result"]["decision"] == "decline"));
                    stop.send(true).unwrap();
                    left.await.unwrap();
                    continue;
                }
                let ask_b = rb.recv().await.unwrap();
                assert_eq!(ask_b.detail, "run session-2");
                stop.send(true).unwrap();
                left.await.unwrap();
                assert!(!right.is_finished());
                ask_b.answer.send(Reply::Allow).unwrap();
                right.await.unwrap();
                let log = calls(&dir);
                assert!(log
                    .iter()
                    .any(|e| e["method"] == "turn/interrupt"
                        && e["params"]["threadId"] == "session-1"));
                assert!(!log
                    .iter()
                    .any(|e| e["method"] == "turn/interrupt"
                        && e["params"]["threadId"] == "session-2"));
                assert_eq!(
                    log.iter().any(|e| e["method"] == "thread/unsubscribe"
                        && e["params"]["threadId"] == "session-1"),
                    !legacy
                );
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn stop_interrupts_the_current_codex_follow_up_and_both_reviews_without_waiting_for_replies(
    ) {
        let (dir, mut req) = fixture(Harness::Codex);
        for flag in ["concurrent-child", "stop-follow-up", "silence-interrupts"] {
            fs::write(dir.path().join(flag), "").unwrap();
        }
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        req.commands = rx;
        let (ready, mut foreground) = tokio::sync::mpsc::unbounded_channel();
        let (ui, stop) = Channel::new(move |u| match u {
            Update::Agents(a) if a.waiting && a.running.len() == 2 => {
                tx.send(TurnCommand::Steer("keep going".into())).unwrap();
            }
            Update::Foreground(id) if id == "root-2" => ready.send(()).unwrap(),
            _ => {}
        });
        let job = tokio::spawn(async move { codex(req, &ui).await });
        timeout(HANG_LIMIT, foreground.recv())
            .await
            .unwrap()
            .unwrap();
        let start = std::time::Instant::now();
        stop.send(true).unwrap();
        timeout(Duration::from_secs(2), job)
            .await
            .expect("Stop waited on a Codex turn")
            .unwrap()
            .unwrap();
        eprintln!("Stop with three silent turns: {:?}", start.elapsed());
        let log = calls(&dir);
        let mut interrupted = log
            .iter()
            .filter(|e| e["method"] == "turn/interrupt")
            .map(|e| {
                (
                    e["params"]["threadId"].as_str().unwrap(),
                    e["params"]["turnId"].as_str().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        interrupted.sort();
        assert_eq!(
            interrupted,
            [("early", "e"), ("later", "s"), ("session-1", "root-2")]
        );
        assert_eq!(
            log.iter().filter(|e| e["method"] == "turn/start").count(),
            2
        );
    }

    #[tokio::test]
    async fn follow_up_uses_a_new_codex_turn_and_preserves_both_concurrent_reviews() {
        let (dir, mut req) = fixture(Harness::Codex);
        fs::write(dir.path().join("concurrent-child"), "").unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        req.commands = rx;
        let (send, events) = mpsc::channel();
        let (ui, _stop) = Channel::new(move |u| {
            if matches!(&u, Update::Agents(a) if a.waiting && a.running.len()==2) {
                tx.send(TurnCommand::Steer("keep going".into())).unwrap();
            }
            send.send(u).unwrap();
        });
        timeout(HANG_LIMIT, codex(req, &ui)).await.unwrap().unwrap();
        let reviews = events
            .try_iter()
            .filter_map(|u| {
                if let Update::Review(r) = u {
                    Some(r.text)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(reviews, ["First result", "Second result"]);
        assert_eq!(
            calls(&dir)
                .iter()
                .filter(|v| v["method"] == "turn/start")
                .count(),
            2
        );
        assert!(calls(&dir).iter().all(|v| v["method"] != "turn/steer"));
    }

    #[tokio::test]
    async fn late_child_approval_holds_the_job_until_answered_or_withdrawn() {
        for withdraw in [false, true] {
            let (dir, req) = fixture(Harness::Codex);
            if withdraw {
                fs::write(dir.path().join("late-withdraw"), "").unwrap();
            }
            for flag in ["late-child", "late-approval"] {
                fs::write(dir.path().join(flag), "").unwrap();
            }
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let (ui, _stop) = Channel::new(move |u| {
                let _ = tx.send(u);
            });
            let worker = tokio::spawn(async move { codex(req, &ui).await });
            timeout(HANG_LIMIT, async {
                let mut answer = None;
                let mut reviewed = false;
                while !reviewed || answer.is_none() {
                    match rx.recv().await.unwrap() {
                        Update::Settled => fs::write(dir.path().join("complete"), "").unwrap(),
                        Update::Approval(a) => {
                            assert_eq!(a.detail, "review check");
                            answer = Some(a.answer);
                        }
                        Update::Review(_) => reviewed = true,
                        _ => {}
                    }
                }
                assert!(!worker.is_finished());
                assert!(calls(&dir).iter().all(|e| e["id"] != "late"));
                let mut answer = answer.unwrap();
                if withdraw {
                    fs::write(dir.path().join("withdraw"), "").unwrap();
                    answer.closed().await;
                } else {
                    answer.send(Reply::Decline).unwrap();
                }
                worker.await.unwrap().unwrap();
                if withdraw {
                    assert!(calls(&dir).iter().all(|e| e["id"] != "late"));
                }
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn late_child_turn_is_absent_from_codex_global_queue() {
        let (dir, req) = fixture(Harness::Codex);
        fs::write(dir.path().join("late-child"), "").unwrap();
        let client = AsyncCodex::new(
            CodexConfig {
                codex_bin: Some(req.binary),
                cwd: Some(req.cwd.into()),
                env: [("CODEX_HOME".into(), req.home.into())].into(),
                ..Default::default()
            }
            .with_async_approval_handler(|_| async { Ok(codex_sdk_rs::ApprovalResponse::Decline) }),
        );
        timeout(HANG_LIMIT, async {
            let thread = client.thread_resume(req.id).await.unwrap();
            let turn = thread.turn("review").await.unwrap();
            let mut events = turn.stream().unwrap();
            while let Some(event) = events.next().await {
                assert_eq!(event.unwrap().thread_id(), Some("session-1"));
            }
            drop(events);
            fs::write(dir.path().join("complete"), "").unwrap();
            assert_eq!(
                client.next_notification().await.unwrap().method,
                "fixture/drained"
            );
            client.close().await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn late_child_after_idle_parent_delivers_one_result_without_another_prompt() {
        for harness in [Harness::Claude, Harness::Codex] {
            let (dir, req) = fixture(harness);
            fs::write(dir.path().join("late-child"), "").unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let (ui, _stop) = Channel::new(move |u| {
                let _ = tx.send(u);
            });
            let worker = tokio::spawn(async move {
                match harness {
                    Harness::Codex => codex(req, &ui).await,
                    _ => claude(req, &ui).await,
                }
            });
            timeout(HANG_LIMIT, async {
                let mut replies = Vec::new();
                while let Some(event) = rx.recv().await {
                    if let Update::Text(text) | Update::Review(Review { text, .. }) = event {
                        replies.push(text);
                    }
                    if replies.len() == 1 {
                        fs::write(dir.path().join("complete"), "").unwrap();
                    }
                }
                worker.await.unwrap().unwrap();
                assert_eq!(
                    replies,
                    ["Started review", "Review finished"],
                    "{harness:?}"
                );
                assert_eq!(
                    calls(&dir)
                        .iter()
                        .filter(|v| v["type"] == "user" || v["method"] == "turn/start")
                        .count(),
                    1
                );
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn empty_claude_snapshot_without_confirmation_reports_recovery() {
        let (dir, req) = fixture(Harness::Claude);
        fs::write(dir.path().join("late-child"), "").unwrap();
        fs::write(dir.path().join("missing-notification"), "").unwrap();
        let (ui, _stop) = Channel::new(|_| {});
        let error = timeout(HANG_LIMIT, claude(req, &ui))
            .await
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("did not confirm"), "{error}");
        assert_eq!(
            calls(&dir).iter().filter(|v| v["type"] == "user").count(),
            1
        );
    }

    #[test]
    fn in_process_idle_deadlines_do_not_release_a_claimed_owner_or_replay_a_prompt() {
        use std::time::Instant;
        for harness in [Harness::Codex, Harness::Claude, Harness::Antigravity] {
            let (dir, req) = fixture(harness);
            let root = dir.path();
            let roots =
                agent_history_lib::fixtures::build_fixture_home(root, 1700000000000).unwrap();
            let history = AgentHistory::with_roots(roots);
            let mut meta = history.list_sessions(Some(harness)).remove(0);
            meta.id = req.id.clone();
            meta.path = Some(req.cwd.clone());
            let path = history.worker_path(harness, &meta.id);
            fs::write(root.join("reuse"), "").unwrap();
            let execute = |mut claim: session::Claim, req: Request| {
                let id = uuid::Uuid::new_v4();
                let (tx, rx) = mpsc::channel();
                let (ui, _stop) = Channel::new(move |u| {
                    if let Update::Activity(a) = u {
                        tx.send(a).unwrap();
                    }
                });
                session::runtime()
                    .block_on(claim.execute(&history, meta.clone(), req, ui, Some(id), false))
                    .unwrap();
                claim.finish(true);
                let last = rx.try_iter().last().unwrap();
                assert_eq!(last.job, id);
                last.runtime
            };
            let next = || {
                let (_tmp, mut req) = fixture(harness);
                let cwd = root.canonicalize().unwrap();
                req.binary = cwd.join("fake agent");
                req.cwd = cwd.display().to_string();
                req.home = cwd.join("test home");
                req
            };
            let run = execute(session::claim(&history, &meta, &req, true).unwrap(), req);
            history.view_worker(&meta);
            session::sweep(Instant::now() + Duration::from_secs(121), Some(&path));
            assert!(history.idle_worker(harness, &meta.id));
            let req = next();
            let claim = session::claim(&history, &meta, &req, true).unwrap();
            assert!(session::claim(&history, &meta, &req, true).is_err());
            session::sweep(Instant::now() + Duration::from_secs(5 * 3600), Some(&path));
            let started = Instant::now();
            assert_eq!(execute(claim, req), run, "{harness:?}");
            let warm = started.elapsed();
            let starts = || {
                fs::read_to_string(root.join("lifecycle"))
                    .unwrap()
                    .lines()
                    .filter(|l| l.starts_with("start "))
                    .count()
            };
            assert_eq!(starts(), 1);
            session::sweep(Instant::now() + Duration::from_secs(481), Some(&path));
            for _ in 0..100 {
                if history.blocker(&meta).is_none() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            assert!(history.lock_turn(&meta).is_ok());
            let req = next();
            let cold = execute(session::claim(&history, &meta, &req, true).unwrap(), req);
            assert_ne!(cold, run);
            let mut req = next();
            req.hidden_skills.insert("hidden".into());
            assert_ne!(
                execute(session::claim(&history, &meta, &req, true).unwrap(), req),
                cold
            );
            history.release_worker(&meta).unwrap();
            assert_eq!(
                calls(&dir)
                    .iter()
                    .filter(|v| v["method"] == "session/prompt"
                        || v["method"] == "turn/start"
                        || v["type"] == "user")
                    .count(),
                4
            );
            assert_eq!(starts(), 3);
            let mut runtimes = std::collections::HashSet::new();
            for send in 1..=2 {
                let req = next();
                let claim = session::claim(&history, &meta, &req, false).unwrap();
                let started = Instant::now();
                assert!(runtimes.insert(execute(claim, req)));
                if send == 2 {
                    eprintln!(
                        "{harness:?}: second send fresh {:?}, reused {warm:?}",
                        started.elapsed()
                    );
                }
                assert_eq!(starts(), 3 + send);
                assert!(history.lock_turn(&meta).is_ok());
            }
        }
    }

    fn decline(update: Update) {
        if let Update::Approval(a) = update {
            a.answer.send(Reply::Decline).unwrap();
        }
    }

    #[tokio::test]
    async fn native_plan_snapshots_and_read_only_turns_across_harnesses() {
        for harness in [Harness::Codex, Harness::Claude, Harness::Antigravity] {
            let (dir, mut request) = fixture(harness);
            fs::write(dir.path().join("planning"), "").unwrap();
            request.mode = Mode::ReadOnly;
            request.draft.plan = true;
            request.choice.id.slug = "fixture".into();
            let (tx, rx) = mpsc::channel();
            let (channel, _stop) = Channel::new(move |update| {
                if let Update::Plan(plan) = update {
                    tx.send(plan).unwrap();
                } else {
                    decline(update);
                }
            });
            let run = async {
                match harness {
                    Harness::Codex => {
                        let mut owner = codex::Connection::open(&request, None).await?;
                        owner.execute(&mut request, &channel).await?;
                        request.mode = Mode::Supervised;
                        request.draft.plan = false;
                        owner.execute(&mut request, &channel).await?;
                        owner.close().await;
                        Ok(())
                    }
                    Harness::Claude => claude(request, &channel).await,
                    Harness::Antigravity => antigravity::run(request, &channel).await,
                    _ => unreachable!(),
                }
            };
            timeout(HANG_LIMIT, run).await.unwrap().unwrap();
            let events = rx.try_iter().collect::<Vec<_>>();
            assert!(
                events.contains(&PlanUpdate::Steps(vec![PlanStep::new(
                    "Inspect",
                    StepStatus::Working
                )
                .unwrap()])),
                "{harness:?} {events:?}"
            );
            if harness != Harness::Antigravity {
                assert!(
                    events.contains(&PlanUpdate::Proposal("1. Verify".into())),
                    "{harness:?} {events:?}"
                );
            }
            let requests = calls(&dir);
            match harness {
                Harness::Codex => {
                    let turns: Vec<_> = requests
                        .iter()
                        .filter(|r| r["method"] == "turn/start")
                        .map(|r| &r["params"])
                        .collect();
                    assert_eq!(turns[0]["collaborationMode"]["mode"], "plan");
                    assert_eq!(
                        turns[0]["collaborationMode"]["settings"]["model"],
                        "fixture"
                    );
                    assert_eq!(turns[0]["sandboxPolicy"]["type"], "readOnly");
                    assert_eq!(turns[1]["collaborationMode"]["mode"], "default");
                    assert_eq!(turns[1]["sandboxPolicy"]["type"], "workspaceWrite");
                    assert_eq!(turns[0]["threadId"], turns[1]["threadId"]);
                }
                Harness::Claude => {
                    assert!(fs::read_to_string(dir.path().join("args"))
                        .unwrap()
                        .contains("--permission-mode\nplan\n"));
                    assert!(
                        requests
                            .iter()
                            .any(|r| r["response"]["response"]["behavior"] == "deny"),
                        "{requests:?}"
                    );
                }
                Harness::Antigravity => {
                    assert!(requests.iter().any(|r| r["params"]["modeId"] == "plan"));
                    assert!(requests
                        .iter()
                        .any(|r| r["result"]["outcome"]["outcome"] == "cancelled"));
                }
                _ => unreachable!(),
            }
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
            timeout(HANG_LIMIT, run).await.unwrap().unwrap();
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
            let result = timeout(HANG_LIMIT, codex(req, &channel)).await.unwrap();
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
            let result = timeout(HANG_LIMIT, antigravity::run(req, &ui))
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
            timeout(HANG_LIMIT, async {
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
            timeout(HANG_LIMIT, claude(req, &channel))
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
            timeout(HANG_LIMIT, claude(req, &channel))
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
        let error = timeout(HANG_LIMIT, claude(req, &channel))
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
        let error = timeout(HANG_LIMIT, claude(req, &channel))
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
        timeout(HANG_LIMIT, codex(req, &channel))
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
    async fn antigravity_orphaned_tool_call_settles_when_native_session_is_idle() {
        let (dir, req) = fixture(Harness::Antigravity);
        fs::write(dir.path().join("orphan-tool"), "").unwrap();
        let home = dir.path().join(".gemini");
        let conv_dir = home.join("antigravity-cli").join("conversations");
        fs::create_dir_all(&conv_dir).unwrap();
        fs::write(conv_dir.join("session-1.db"), b"").unwrap();
        let (events, rx) = mpsc::channel();
        let (ui, _stop) = Channel::new(move |u| match u {
            Update::Agents(a) => events.send(a).unwrap(),
            other => decline(other),
        });
        timeout(
            Duration::from_secs(5),
            antigravity::run_with_home(req, &ui, Some(home)),
        )
        .await
        .unwrap()
        .unwrap();
        let states: Vec<_> = rx.try_iter().collect();
        assert!(states.iter().any(|a| a.waiting && !a.running.is_empty()));
        assert!(states
            .last()
            .is_some_and(|a| !a.waiting && a.running.is_empty()));
    }

    #[tokio::test]
    async fn antigravity_delivers_a_late_review_once_after_end_turn() {
        let (dir, req) = fixture(Harness::Antigravity);
        fs::write(dir.path().join("late-acp"), "").unwrap();
        let done = dir.path().join("complete");
        let (tx, rx) = mpsc::channel();
        let (ui, _stop) = Channel::new(move |u| match u {
            Update::Agents(a) if a.waiting && !a.running.is_empty() => {
                fs::write(&done, "").unwrap()
            }
            Update::Delta(text) => tx.send(text).unwrap(),
            other => decline(other),
        });
        timeout(HANG_LIMIT, antigravity::run(req, &ui))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["late review"]);
        assert_eq!(
            calls(&dir)
                .iter()
                .filter(|v| v["method"] == "session/prompt")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn antigravity_parked_reader_wakes_only_its_session_without_sending() {
        let (dir, mut req) = fixture(Harness::Antigravity);
        fs::write(dir.path().join("parked-acp"), "").unwrap();
        let (tx, rx) = mpsc::channel();
        let (ui, _stop) = Channel::new(move |u| match u {
            Update::Delta(text) => tx.send(text).unwrap(),
            other => decline(other),
        });
        timeout(HANG_LIMIT, async {
            let mut acp = antigravity::Acp::open(&req, &ui, None).await.unwrap();
            acp.execute(Some(&req.prompt), &ui, &mut req.commands)
                .await
                .unwrap();
            assert!(!acp.awakened());
            fs::write(dir.path().join("wake"), "").unwrap();
            while !acp.awakened() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            acp.execute(None, &ui, &mut req.commands).await.unwrap();
            assert!(!acp.awakened());
            acp.close().await;
        })
        .await
        .unwrap();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["parked review"]);
        assert_eq!(
            calls(&dir)
                .iter()
                .filter(|v| v["method"] == "session/prompt")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn antigravity_waiting_review_accepts_one_follow_up_or_session_cancel() {
        for cancel in [false, true] {
            let (dir, mut req) = fixture(Harness::Antigravity);
            for flag in ["late-acp", "wait-command"] {
                fs::write(dir.path().join(flag), "").unwrap();
            }
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            req.commands = rx;
            let (events, mut updates) = tokio::sync::mpsc::unbounded_channel();
            let (ui, stop) = Channel::new(move |u| events.send(u).unwrap());
            timeout(HANG_LIMIT, async {
                let work = tokio::spawn(async move { antigravity::run(req, &ui).await });
                while !matches!(updates.recv().await.unwrap(),Update::Agents(a) if a.waiting) {}
                if cancel {
                    stop.send(true).unwrap();
                } else {
                    tx.send(TurnCommand::Steer("follow".into())).unwrap();
                }
                work.await.unwrap().unwrap();
            })
            .await
            .unwrap();
            let log = calls(&dir);
            assert_eq!(
                log.iter()
                    .filter(|v| v["method"] == "session/resume")
                    .count(),
                1
            );
            assert_eq!(
                log.iter()
                    .filter(|v| v["method"] == "session/prompt")
                    .count(),
                if cancel { 1 } else { 2 }
            );
            assert_eq!(
                log.iter()
                    .any(|v| v["method"] == "session/cancel"
                        && v["params"]["sessionId"] == "session-1"),
                cancel
            );
            if !cancel {
                assert!(log
                    .iter()
                    .any(|v| v["params"]["prompt"][0]["text"] == "follow"));
                assert!(matches!(
                    updates.recv().await,
                    Some(Update::Steered(Ok(())))
                ));
            }
        }
    }

    #[tokio::test]
    async fn live_work_scopes_tool_output_to_the_active_acp_prompt() {
        let (dir, req) = fixture(Harness::Antigravity);
        fs::write(dir.path().join("live-task"), "").unwrap();
        let (tx, rx) = mpsc::channel();
        let (ui, _stop) = Channel::new(move |u| match u {
            Update::Agents(a) => tx.send(a).unwrap(),
            other => decline(other),
        });
        timeout(HANG_LIMIT, antigravity::run(req, &ui))
            .await
            .unwrap()
            .unwrap();
        let stages: Vec<_> = rx.try_iter().collect();
        assert_eq!(stages.len(), 3);
        let task = &stages[1].running[0];
        assert_eq!(task.id, "build");
        assert!(task.is_task && task.message.is_none() && task.stop.is_none());
        assert_eq!(task.recent, ["cargo test", "fixture output"]);
        assert!(stages[2].running.is_empty());
    }

    #[tokio::test]
    async fn live_work_inspects_and_messages_one_child_after_its_parent_reply() {
        for harness in [Harness::Codex, Harness::Claude] {
            let (dir, mut req) = fixture(harness);
            for flag in ["concurrent-child", "direct-message"] {
                fs::write(dir.path().join(flag), "").unwrap();
            }
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            req.commands = rx;
            let (events, mut updates) = tokio::sync::mpsc::unbounded_channel();
            let (ui, stop) = Channel::new(move |u| events.send(u).unwrap());
            let worker = tokio::spawn(async move {
                if harness == Harness::Claude {
                    claude(req, &ui).await
                } else {
                    codex(req, &ui).await
                }
            });
            timeout(HANG_LIMIT, async {
                let mut sent = None;
                let mut stopped = false;
                loop {
                    let update = updates.recv().await.unwrap();
                    match update {
                        Update::Agents(a) if a.waiting => {
                            let child = a.running.iter().find(|c| c.id == "early").unwrap();
                            let sibling = a.running.iter().find(|c| c.id == "later").unwrap();
                            assert!(sibling.recent.is_empty());
                            if harness == Harness::Claude {
                                assert!(sibling.message.is_none());
                            }
                            if !child.recent.iter().any(|s| s == "fixture output") {
                                continue;
                            }
                            assert!(child.recent.iter().any(|s| s.contains("cargo test")));
                            if sent.is_none() {
                                let token = child.message.unwrap().token().unwrap();
                                sent = Some(token);
                                for t in [uuid::Uuid::new_v4(), token, token] {
                                    tx.send(TurnCommand::MessageAgent(t, "test focus".into()))
                                        .unwrap();
                                }
                            }
                            if let Some(AgentMessage::Accepted(token, next)) = child.message {
                                assert_eq!(sent, Some(token));
                                assert_ne!(token, next);
                                if stopped && !a.running.iter().any(|a| a.is_task) {
                                    break;
                                }
                                let task = a.running.iter().find(|a| a.is_task).unwrap();
                                assert!(task.message.is_none());
                                if harness == Harness::Codex {
                                    assert!(task.stop.is_none());
                                    assert_eq!(task.recent, ["fixture output"]);
                                    break;
                                }
                                if !stopped {
                                    tx.send(TurnCommand::StopAgent(
                                        task.stop.unwrap().token().unwrap(),
                                    ))
                                    .unwrap();
                                    stopped = true;
                                }
                            }
                        }
                        Update::Steered(_) => panic!("a child must not acknowledge parent input"),
                        Update::Text(text) | Update::Delta(text) => {
                            assert!(!text.contains("fixture output"))
                        }
                        _ => {}
                    }
                }
                stop.send(true).unwrap();
                worker.await.unwrap().unwrap();
            })
            .await
            .unwrap();
            let log = calls(&dir);
            let sent = log
                .iter()
                .filter(|e| {
                    e["method"] == "turn/steer" || e["request"]["subtype"] == "send_task_message"
                })
                .collect::<Vec<_>>();
            assert_eq!(sent.len(), 1);
            if harness == Harness::Codex {
                assert_eq!(sent[0]["params"]["threadId"], "early");
                assert_eq!(sent[0]["params"]["expectedTurnId"], "e");
                assert_eq!(sent[0]["params"]["input"][0]["text"], "test focus");
                assert_eq!(
                    log.iter().filter(|e| e["method"] == "turn/start").count(),
                    1
                );
            } else {
                assert_eq!(sent[0]["request"]["task_id"], "early");
                assert_eq!(sent[0]["request"]["message"], "test focus");
                assert!(log.iter().any(|e| e["request"]["subtype"] == "stop_task"
                    && e["request"]["task_id"] == "build"));
                assert_eq!(log.iter().filter(|e| e["type"] == "user").count(), 1);
            }
        }
    }

    #[tokio::test]
    async fn individual_stop_withdraws_only_the_cancelled_request_and_waits_for_a_terminal_event() {
        let (dir, mut req) = fixture(Harness::Claude);
        for flag in ["individual-stop", "stop-approval", "no-confirmation"] {
            fs::write(dir.path().join(flag), "").unwrap();
        }
        let (commands, rx) = tokio::sync::mpsc::unbounded_channel();
        req.commands = rx;
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (channel, stop) = Channel::new(move |u| tx.send(u).unwrap());
        let worker = tokio::spawn(async move { claude(req, &channel).await });
        timeout(HANG_LIMIT, async {
            let mut ask = None;
            let mut ready = None;
            let mut sent = false;
            let mut withdrawn = false;
            loop {
                match events.recv().await.unwrap() {
                    Update::Approval(a) => ask = Some(a),
                    Update::Withdraw(id) => {
                        assert_eq!(id, ask.as_ref().unwrap().id);
                        withdrawn = true;
                    }
                    Update::Agents(a) if a.waiting => {
                        assert_eq!(a.running.len(), 2);
                        match a.running[0].stop.unwrap() {
                            AgentStop::Ready(token) => ready = Some(token),
                            AgentStop::Unconfirmed(token) => {
                                assert_ne!(Some(token), ready);
                                assert!(withdrawn);
                                break;
                            }
                            AgentStop::Stopping(_) => {}
                        }
                    }
                    _ => {}
                }
                if let (false, Some(token), Some(_)) = (sent, ready, ask.as_ref()) {
                    commands.send(TurnCommand::StopAgent(token)).unwrap();
                    sent = true;
                }
            }
            let calls = calls(&dir);
            assert_eq!(
                calls
                    .iter()
                    .filter(|m| m["request"]["subtype"] == "stop_task")
                    .count(),
                1
            );
            assert!(
                calls
                    .iter()
                    .all(|m| m["type"] != "control_response"
                        && m["request"]["subtype"] != "interrupt")
            );
            stop.send(true).unwrap();
            worker.await.unwrap().unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn individual_stop_rejects_stale_claude_runs_and_allows_explicit_retry() {
        let (dir, mut req) = fixture(Harness::Claude);
        for flag in ["individual-stop", "refuse-stop"] {
            fs::write(dir.path().join(flag), "").unwrap();
        }
        let (commands, rx) = tokio::sync::mpsc::unbounded_channel();
        req.commands = rx;
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (channel, _stop) = Channel::new(move |u| tx.send(u).unwrap());
        let worker = tokio::spawn(async move { claude(req, &channel).await });
        timeout(HANG_LIMIT, async {
            let mut replies = Vec::new();
            let mut stale = None;
            let mut sent = false;
            let mut retried = false;
            let mut followed = false;
            while let Some(event) = events.recv().await {
                match event {
                    Update::Text(text) => replies.push(text),
                    Update::Agents(a) if !a.running.is_empty() => {
                        let first = &a.running[0];
                        match first.stop {
                            Some(AgentStop::Ready(token)) if first.description == "First" => {
                                stale = Some(token)
                            }
                            Some(AgentStop::Ready(token)) if a.waiting && !sent => {
                                assert_eq!(a.running.len(), 2);
                                assert_ne!(stale.unwrap(), token);
                                for t in [stale.unwrap(), token, token] {
                                    commands.send(TurnCommand::StopAgent(t)).unwrap();
                                }
                                sent = true;
                            }
                            Some(AgentStop::Unconfirmed(token)) if !retried => {
                                assert_eq!(a.running.len(), 2);
                                commands.send(TurnCommand::StopAgent(token)).unwrap();
                                retried = true;
                            }
                            _ if a.waiting && first.id == "a2" && !followed => {
                                assert!(retried);
                                commands
                                    .send(TurnCommand::Steer("continue".into()))
                                    .unwrap();
                                followed = true;
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            worker.await.unwrap().unwrap();
            assert!(followed);
            assert_eq!(replies, ["Started both", "Second result"]);
            let calls = calls(&dir);
            assert_eq!(calls.iter().filter(|m| m["type"] == "user").count(), 2);
            let stops: Vec<_> = calls
                .iter()
                .filter(|m| m["request"]["subtype"] == "stop_task")
                .collect();
            assert_eq!(stops.len(), 2);
            assert!(stops.iter().all(|m| m["request"]["task_id"] == "a1"));
            assert!(calls.iter().all(|m| m["request"]["subtype"] != "interrupt"));
        })
        .await
        .unwrap();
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
        timeout(HANG_LIMIT, async {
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
            timeout(HANG_LIMIT, async {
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
            timeout(HANG_LIMIT, async {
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
            timeout(HANG_LIMIT, async {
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
    async fn claude_focused_compaction_uses_the_existing_session_and_focus_only() {
        let (dir, mut req) = fixture(Harness::Claude);
        req.compact = true;
        req.draft.text = "Keep the design decisions".into();
        let (ui, _stop) = Channel::new(decline);
        timeout(HANG_LIMIT, claude(req, &ui))
            .await
            .unwrap()
            .unwrap();
        let msgs = calls(&dir);
        let inputs = msgs
            .iter()
            .filter(|r| r["type"] == "user")
            .collect::<Vec<_>>();
        assert_eq!(inputs.len(), 1);
        assert_eq!(
            inputs[0]["message"]["content"],
            "/compact Keep the design decisions"
        );
        assert!(fs::read_to_string(dir.path().join("args"))
            .unwrap()
            .contains("--resume\nsession-1\n"));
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
            timeout(HANG_LIMIT, async {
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
        while let Ok(update) = rx.recv_timeout(HANG_LIMIT) {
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
        timeout(HANG_LIMIT, task).await.unwrap().unwrap().unwrap();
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
        timeout(HANG_LIMIT, claude(req, &channel))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("home")).unwrap(),
            std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_else(|_| "<unset>".into())
        );
    }

    #[tokio::test]
    async fn claude_questions_require_answers_even_with_full_access() {
        for decline in [false, true] {
            let (dir, mut req) = fixture(Harness::Claude);
            req.mode = Mode::Full;
            fs::write(dir.path().join("questions"), "").unwrap();
            let (ui, _stop) = Channel::new(move |u| {
                if let Update::Approval(a) = u {
                    let reply = if a.detail == "Which?" {
                        assert!(a.prompt.multi());
                        assert_eq!(a.prompt.options()[0].description, "First");
                        Reply::Answer("A, B".into())
                    } else {
                        assert_eq!(a.detail, "Why?");
                        if decline {
                            Reply::Decline
                        } else {
                            Reply::Answer("Both matter".into())
                        }
                    };
                    a.answer.send(reply).unwrap();
                }
            });
            timeout(HANG_LIMIT, claude(req, &ui))
                .await
                .unwrap()
                .unwrap();
            let messages = calls(&dir);
            let answer = &messages
                .iter()
                .find(|m| m["response"]["request_id"] == "questions")
                .unwrap()["response"]["response"];
            if decline {
                assert_eq!(answer["behavior"], "deny");
                assert!(answer.get("updatedInput").is_none());
            } else {
                assert_eq!(answer["updatedInput"]["questions"][0]["header"], "Scope");
                assert_eq!(
                    answer["updatedInput"]["answers"],
                    serde_json::json!({"Which?":"A, B","Why?":"Both matter"})
                );
            }
        }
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
