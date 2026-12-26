//! One SDK connection per turn. The harness keeps the conversation and releases
//! its writer lock when the turn ends.
mod approvals;
pub use approvals::{Approval, Prompt, Reply};

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use agent_history_lib::{AgentHistory, ConversationMeta, Harness, SessionOperation};
use anyhow::{bail, ensure, Context, Result};
use claude_agents_sdk::{
    ClaudeAgentOptions, ClaudeClient, Message as ClaudeMessage, PermissionMode, PermissionResult,
    SettingSource, SystemPromptConfig, SystemPromptPreset,
};
use codex_sdk_rs::{
    ApprovalMode, AsyncCodex, CodexConfig, NotificationPayload, Sandbox, ThreadItem,
    ThreadResumeOptions, TurnStatus,
};

use tokio::sync::watch;
use tokio::time::timeout;
use tokio_stream::StreamExt;

pub enum Update {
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

    async fn stopped(&self) {
        let _ = self.stop.clone().wait_for(|stop| *stop).await;
    }

    fn working(&self, text: &str) {
        (self.emit)(Update::Working(text.into()));
    }
}

struct Request {
    id: String,
    cwd: String,
    binary: PathBuf,
    path: OsString,
    home: PathBuf,
    prompt: String,
}

fn executable(harness: Harness) -> Result<(PathBuf, OsString)> {
    let (binary, variable) = match harness {
        Harness::Codex => ("codex", "CODEX_BINARY"),
        Harness::Claude => ("claude", "CLAUDE_BINARY"),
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
    let exe = which::which_in(name, Some(&path), "/")
        .with_context(|| format!("Install {binary} or set {variable} to its executable path"))?;
    Ok((exe, path))
}

pub fn run(
    history: &AgentHistory,
    meta: ConversationMeta,
    prompt: String,
    channel: Channel,
) -> Result<()> {
    ensure!(
        history.supports(&meta, SessionOperation::Continue),
        "This session cannot be continued"
    );
    ensure!(
        meta.file.is_file(),
        "Session file is missing. Refresh the session list."
    );
    if let Some(blocker) = history.blocker(&meta) {
        bail!("{}", blocker.reason("continue here"));
    }
    let cwd = meta.path.context("Session has no working directory")?;
    let dir = std::path::Path::new(&cwd);
    ensure!(
        dir.is_absolute() && dir.is_dir(),
        "Working directory is unavailable: {cwd}"
    );
    let (binary, path) = executable(meta.harness)?;
    let home = match meta.harness {
        Harness::Codex => history.codex_reader().home().root(),
        Harness::Claude => history
            .claude_projects_dir()
            .parent()
            .context("Missing Claude config directory")?,
        _ => bail!("Unsupported harness"),
    }
    .to_owned();
    let request = Request {
        id: meta.id,
        cwd,
        binary,
        path,
        home,
        prompt,
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        match meta.harness {
            Harness::Codex => codex(request, &channel).await,
            Harness::Claude => claude(request, &channel).await,
            _ => bail!("Unsupported harness"),
        }
    })
}

const INTERRUPT_WAIT: Duration = Duration::from_secs(3);

async fn codex(req: Request, ui: &Channel) -> Result<()> {
    let approvals = ui.clone();
    let thread_id = req.id.clone();
    let config = CodexConfig {
        codex_bin: Some(req.binary),
        cwd: Some(req.cwd.clone().into()),
        env: [
            ("PATH".into(), req.path),
            ("CODEX_HOME".into(), req.home.into()),
        ]
        .into(),
        client_name: "meta_harness".into(),
        client_title: "Meta Harness".into(),
        ..Default::default()
    }
    .with_async_approval_handler(move |request| {
        let approvals = approvals.clone();
        let thread_id = thread_id.clone();
        async move { Ok(approvals.review(&thread_id, request).await) }
    });
    let client = AsyncCodex::new(config);
    let result = async {
        let options = ThreadResumeOptions {
            cwd: Some(req.cwd),
            sandbox: Some(Sandbox::WorkspaceWrite),
            approval_mode: Some(ApprovalMode::User),
            include_turns: Some(false),
            ..Default::default()
        };
        let thread = tokio::select! {
            biased;
            _ = ui.stopped() => return Ok(()),
            resumed = client.thread_resume_with(&req.id, &options) =>
                resumed.context("Codex could not resume this session")?,
        };
        ensure!(thread.id == req.id, "Codex returned a different thread");
        // An approval may reach the UI before the task receives the turn ID.
        // Keep the start response long enough to interrupt that exact turn.
        let start = thread.turn(req.prompt);
        tokio::pin!(start);
        let turn = tokio::select! {
            turn = &mut start => turn?,
            _ = ui.stopped() => match timeout(INTERRUPT_WAIT, &mut start).await {
                Ok(Ok(turn)) => turn,
                _ => return Ok(()),
            }
        };
        ui.working("Working");
        let mut events = turn.stream()?;
        loop {
            let event = tokio::select! {
                _ = ui.stopped() => {
                    let _ = timeout(INTERRUPT_WAIT, turn.interrupt()).await;
                    return Ok(());
                }
                event = events.next() => event.context("Codex disconnected before completing the turn")??,
            };
            match event.payload {
                NotificationPayload::AgentMessageDelta(delta) => (ui.emit)(Update::Delta(delta.delta)),
                NotificationPayload::ItemStarted(item) => {
                    if let ThreadItem::Other(raw) = item.item {
                        match raw.kind() {
                            Some("commandExecution") => ui.working("Running command"),
                            Some("fileChange") => {
                                ui.working("Editing files");
                                if let (Some(id), Some(changes)) = (raw.id(), raw.fields.get("changes").and_then(|v| v.as_array())) {
                                    if !changes.is_empty() {
                                        (ui.emit)(Update::FileChange {
                                            item_id: id.into(),
                                            description: approvals::describe_changes(changes),
                                        });
                                    }
                                }
                            }
                            Some("mcpToolCall") => ui.working("Using tool"),
                            Some("reasoning") => ui.working("Thinking"),
                            _ => {}
                        }
                    }
                }
                NotificationPayload::ItemCompleted(item) => {
                    if let ThreadItem::AgentMessage(message) = item.item {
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

async fn claude(req: Request, ui: &Channel) -> Result<()> {
    let approvals = ui.clone();
    let mut env = HashMap::from([("PATH".into(), req.path.to_string_lossy().into_owned())]);
    // On macOS, even an explicit ~/.claude selects a separate Claude Code login.
    // Leave the default profile's environment exactly as the app inherited it.
    if dirs::home_dir().is_none_or(|home| req.home != home.join(".claude")) {
        env.insert(
            "CLAUDE_CONFIG_DIR".into(),
            req.home.to_string_lossy().into_owned(),
        );
    }
    let options = ClaudeAgentOptions {
        cli_path: Some(req.binary),
        cwd: Some(req.cwd.into()),
        resume: Some(req.id.clone()),
        include_partial_messages: true,
        permission_mode: Some(PermissionMode::Default),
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
        async move {
            if approvals
                .ask(
                    Prompt::Once,
                    format!("Allow {tool}?"),
                    approvals::pretty(&input),
                )
                .await
                == Reply::Allow
            {
                PermissionResult::allow()
            } else {
                PermissionResult::deny_with_message("Declined in Meta Harness")
            }
        }
    });
    let mut client = ClaudeClient::new(Some(options));
    let result = tokio::select! {
        biased;
        _ = ui.stopped() => {
            let _ = timeout(INTERRUPT_WAIT, client.interrupt()).await;
            Ok(())
        }
        result = async {
            client.connect().await.context("Could not start Claude Code")?;
            client.query(&req.prompt).await?;
            ui.working("Working");
            let mut messages = client.receive_messages();
            while let Some(message) = messages.next().await {
                match message? {
                    ClaudeMessage::System(system) if system.subtype == "init" => {
                        if let Some(id) = system.data["session_id"].as_str() {
                            ensure!(id == req.id, "Claude Code returned a different session");
                        }
                    }
                    ClaudeMessage::StreamEvent(part) if part.parent_tool_use_id.is_none() => {
                        ensure!(part.session_id == req.id, "Claude Code stream belongs to a different session");
                        if let Some(text) = part.event["delta"]["text"].as_str() {
                            (ui.emit)(Update::Delta(text.into()));
                        }
                    }
                    ClaudeMessage::Assistant(message) if message.parent_tool_use_id.is_none() => {
                        let text = message.text();
                        if !text.is_empty() {
                            (ui.emit)(Update::Text(text));
                        }
                        for tool in message.tool_uses() {
                            ui.working(&format!("Using {}", tool.name));
                        }
                    }
                    ClaudeMessage::Result(result) => {
                        if result.is_error {
                            bail!("{}", result.result.unwrap_or(result.subtype));
                        }
                        ensure!(result.session_id == req.id, "Claude Code completed a different session");
                        if let Some(text) = result.result.filter(|text| !text.is_empty()) {
                            (ui.emit)(Update::Text(text));
                        }
                        return Ok(());
                    }
                    _ => {}
                }
            }
            bail!("Claude Code disconnected before completing the turn")
        } => result,
    };
    let _ = timeout(INTERRUPT_WAIT, client.disconnect()).await;
    result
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
            _ => unreachable!(),
        };
        fs::write(&binary, script).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        (
            dir,
            Request {
                id: "session-1".into(),
                cwd: root.display().to_string(),
                home: root.join("test home"),
                path: "/usr/bin:/bin".into(),
                binary,
                prompt: PROMPT.into(),
            },
        )
    }

    async fn exercise(harness: Harness, stop_at_approval: bool) -> (String, Vec<Value>) {
        let (dir, req) = fixture(harness);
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
        let mut streamed = false;
        let mut asked = false;
        let mut edit = None;
        let mut change = None;
        let mut answer = None;
        while let Ok(update) = rx.recv_timeout(Duration::from_secs(10)) {
            match update {
                Update::Delta(text) => streamed = text == "Hi",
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
        if !stop_at_approval {
            assert!(streamed);
            if harness == Harness::Codex {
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn codex_resumes_in_place_streams_and_honors_decline() {
        let (args, messages) = exercise(Harness::Codex, false).await;
        assert!(args.contains("app-server"));
        let request =
            |method: &str| &messages.iter().find(|msg| msg["method"] == method).unwrap()["params"];
        assert_eq!(request("thread/resume")["threadId"], "session-1");
        assert_eq!(request("thread/resume")["sandbox"], "workspace-write");
        assert_eq!(request("thread/resume")["approvalsReviewer"], "user");
        assert_eq!(request("turn/start")["threadId"], "session-1");
        assert_eq!(request("turn/start")["input"][0]["text"], PROMPT);
        assert!(messages
            .iter()
            .any(|m| m["result"]["decision"] == "decline"));
        assert!(!messages.iter().any(|m| m["method"] == "thread/start"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stopping_during_an_approval_declines_and_interrupts() {
        let (_, messages) = exercise(Harness::Codex, true).await;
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
        let (args, messages) = exercise(Harness::Claude, false).await;
        assert!(args.contains("--resume\nsession-1\n"));
        assert!(!args.contains("--fork-session"));
        assert!(args.contains("--permission-prompt-tool\nstdio\n"));
        assert!(messages.iter().any(|m| m["message"]["content"] == PROMPT));
        assert!(messages
            .iter()
            .any(|m| m["response"]["response"]["behavior"] == "allow"));
    }
}
