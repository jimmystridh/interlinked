//! One operation per SSH channel. Data and decisions are JSON lines on stdin.
use std::io::{BufRead, Write};

use agent_history_lib::{
    Blocker, ChildRef, FileEdit, Harness, Part, Role, ToolCall, ToolKind, ToolStatus, Turn,
};
use anyhow::{ensure, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::catalog::SessionKey;
use crate::models::{Choice, Model};
use crate::runner::{PermissionReport, Prompt, Reply, TurnCommand};
use crate::workspace::{ContextUsage, Mode};
use uuid::Uuid;

pub const VERSION: u32 = 1;
pub const MAX_FRAME: usize = 48 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub struct Session {
    pub key: SessionKey,
    pub cwd: String,
    pub title: String,
    pub updated: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub key: String,
    pub at: Option<i64>,
    pub assistant: bool,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    parts: Vec<SummaryPart>,
}

// Do not forward raw tool arguments, provider paths to child files or thinking.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Detail {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub shell: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<FileEdit>,
    pub started_ms: Option<i64>,
    pub exit_code: Option<i64>,
    pub child: Option<String>,
    pub deferred: bool,
}

impl Detail {
    pub fn from_call(call: &ToolCall, full: bool) -> Self {
        let mut detail = Self {
            started_ms: call.started_ms,
            exit_code: call.exit_code,
            child: call.child.as_ref().map(|c| c.id.clone()),
            ..Self::default()
        };
        match call.kind {
            ToolKind::Command | ToolKind::Read | ToolKind::Search => {
                if let Some(command) = call.command() {
                    detail.shell = true;
                    if !full && command.len() > 4096 {
                        detail.deferred = true;
                    } else if full || command != call.target {
                        detail.command = Some(command);
                    }
                }
            }
            ToolKind::Edit => {
                if full || serde_json::to_vec(&call.edits).is_ok_and(|b| b.len() <= 32 * 1024) {
                    detail.edits.clone_from(&call.edits);
                } else {
                    detail.edits = call
                        .edits
                        .iter()
                        .map(|edit| {
                            let (additions, deletions) = edit.change.line_stats();
                            use agent_history_lib::EditChange;
                            let change = if matches!(edit.change, EditChange::Delete) {
                                EditChange::Delete
                            } else {
                                EditChange::Summary {
                                    additions,
                                    deletions,
                                    created: matches!(edit.change, EditChange::Write { .. }),
                                }
                            };
                            FileEdit {
                                path: edit.path.clone(),
                                change,
                            }
                        })
                        .collect();
                    detail.deferred = true;
                }
            }
            ToolKind::SubAgent => {
                detail.command = call
                    .input
                    .get("prompt")
                    .or_else(|| call.input.get("message"))
                    .and_then(|v| v.as_str())
                    .map(String::from);
                if !full && detail.command.as_ref().is_some_and(|s| s.len() > 4096) {
                    detail.command = None;
                    detail.deferred = true;
                }
            }
            ToolKind::Other => return detail,
        }
        if !full && call.target.len() > 4096 {
            detail.deferred = true;
        }
        if full {
            detail.output.clone_from(&call.output);
        } else if call.output.is_some()
            && (call.kind != ToolKind::Edit || call.status == ToolStatus::Failed)
        {
            detail.deferred = true;
        }
        detail
    }

    pub fn apply(self, call: &mut ToolCall) {
        call.started_ms = self.started_ms;
        call.exit_code = self.exit_code;
        call.deferred = self.deferred;
        if let Some(command) = self
            .command
            .or_else(|| self.shell.then(|| call.target.clone()))
        {
            call.input = if call.kind == ToolKind::SubAgent {
                serde_json::json!({"prompt":command})
            } else {
                serde_json::json!({"command":command})
            };
        }
        call.edits = self.edits;
        call.output = self.output;
        call.child = self.child.map(|id| ChildRef { id, file: None });
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum SummaryPart {
    Text {
        key: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        question: Option<String>,
    },
    Notice {
        key: String,
        text: String,
    },
    Tool {
        key: String,
        name: String,
        kind: ToolKind,
        target: String,
        status: ToolStatus,
        duration_ms: Option<i64>,
        #[serde(default)]
        detail: Box<Detail>,
    },
}

impl From<SummaryPart> for Part {
    fn from(part: SummaryPart) -> Self {
        match part {
            SummaryPart::Text {
                key,
                text,
                question: Some(question),
            } => Self::Answer {
                key,
                question,
                answer: text,
            },
            SummaryPart::Text { key, text, .. } => Self::Text { key, text },
            SummaryPart::Notice { key, text } => Self::Notice { key, text },
            SummaryPart::Tool {
                key,
                name,
                kind,
                target,
                status,
                duration_ms,
                detail,
            } => {
                let mut call = ToolCall::new(key, name, serde_json::Value::Null)
                    .with_kind(kind)
                    .with_target(target);
                call.status = status;
                call.duration_ms = duration_ms;
                detail.apply(&mut call);
                Self::ToolCall(call)
            }
        }
    }
}

impl SummaryPart {
    fn size(&self) -> usize {
        match self {
            Self::Text {
                key,
                text,
                question,
            } => key.len() + text.len() + question.as_ref().map_or(0, String::len) + 60,
            Self::Notice { key, text } => key.len() + text.len() + 40,
            Self::Tool {
                key,
                name,
                target,
                detail,
                ..
            } => {
                key.len()
                    + name.len()
                    + target.len()
                    + 160
                    + serde_json::to_vec(detail).map_or(0, |v| v.len())
            }
        }
    }
}

impl Message {
    pub fn from_turn(turn: &Turn, structured: bool) -> Option<Self> {
        const LIMIT: usize = 256_000;
        const TRUNCATED: &str = "[Truncated on the remote computer]";
        let assistant = turn.role == Role::Assistant;
        let mut body = String::new();
        let mut parts = Vec::new();
        if structured && (assistant || turn.parts.iter().any(|p| matches!(p, Part::Answer { .. })))
        {
            let mut remaining = LIMIT;
            for part in &turn.parts {
                let mut summary = match part {
                    Part::Thinking { .. } => continue,
                    Part::Answer {
                        key,
                        question,
                        answer,
                    } => SummaryPart::Text {
                        key: key.clone(),
                        question: Some(question.clone()),
                        text: answer.clone(),
                    },
                    Part::Text { key, text } => SummaryPart::Text {
                        question: None,
                        key: key.clone(),
                        text: text.clone(),
                    },
                    Part::Notice { key, text } => SummaryPart::Notice {
                        key: key.clone(),
                        text: text.clone(),
                    },
                    Part::ToolCall(call) => SummaryPart::Tool {
                        key: call.key.clone(),
                        name: call.name.clone(),
                        kind: call.kind,
                        status: call.status,
                        duration_ms: call.duration_ms,
                        detail: Box::new(Detail::from_call(call, false)),
                        target: call.target
                            [..call.target.floor_char_boundary(call.target.len().min(4096))]
                            .to_owned(),
                    },
                };
                let mut size = summary.size();
                if size > remaining {
                    if let SummaryPart::Tool { detail, .. } = &mut summary {
                        if detail.command.take().is_some() || !detail.edits.is_empty() {
                            detail.edits.clear();
                            detail.deferred = true;
                        }
                    }
                    size = summary.size();
                }
                if size > remaining {
                    let value = match &mut summary {
                        SummaryPart::Text { text, .. } | SummaryPart::Notice { text, .. } => text,
                        SummaryPart::Tool { target, .. } => target,
                    };
                    if let Some(keep) = value.len().checked_sub(size - remaining) {
                        value.truncate(value.floor_char_boundary(keep));
                        parts.push(summary);
                    }
                    parts.push(SummaryPart::Notice {
                        key: format!("{}/truncated", turn.key),
                        text: TRUNCATED.into(),
                    });
                    break;
                }
                remaining -= size;
                parts.push(summary);
            }
        } else {
            for part in &turn.parts {
                let label;
                let text = match part {
                    Part::Answer {
                        question, answer, ..
                    } => {
                        label = format!("{question}\n{answer}");
                        &label
                    }
                    Part::Text { text, .. } | Part::Notice { text, .. } => text,
                    Part::ToolCall(call) => {
                        label = format!("{} · {} · {:?}", call.name, call.target, call.status);
                        &label
                    }
                    Part::Thinking { .. } => continue,
                };
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                body.push_str(text);
                if body.len() > LIMIT {
                    body.truncate(body.floor_char_boundary(LIMIT));
                    body.push_str("\n\n");
                    body.push_str(TRUNCATED);
                    break;
                }
            }
        }
        if parts.is_empty() && body.trim().is_empty() {
            return None;
        }
        Some(Self {
            key: turn.key.clone(),
            at: turn.timestamp_ms,
            assistant,
            body,
            parts,
        })
    }

    pub fn into_turn(self) -> Turn {
        let parts = if self.parts.is_empty() {
            let key = format!("{}/text", self.key);
            let answers = if self.assistant {
                None
            } else {
                agent_history_lib::question_replies(&key, &self.body)
            };
            answers.unwrap_or_else(|| {
                vec![Part::Text {
                    key,
                    text: self.body,
                }]
            })
        } else {
            self.parts.into_iter().map(Part::from).collect()
        };
        Turn {
            key: self.key,
            role: if self.assistant {
                Role::Assistant
            } else {
                Role::User
            },
            model: None,
            timestamp_ms: self.at,
            parts,
        }
    }

    pub fn size(&self) -> usize {
        self.body.len() + self.parts.iter().map(SummaryPart::size).sum::<usize>()
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Target {
    Branch {
        cwd: String,
        seed: Option<String>,
        fork: Option<SessionKey>,
    },
    Switch {
        #[serde(default)]
        linked: Vec<SessionKey>,
        cwd: String,
        source: SessionKey,
        destination: Option<SessionKey>,
    },
    New {
        cwd: String,
    },
    Resume {
        key: SessionKey,
        cwd: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Job {
    #[serde(default)]
    pub guidance: crate::workspace::Guidance,
    #[serde(default)]
    pub plan: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<crate::browser::Access>,
    pub target: Target,
    pub choice: Choice,
    pub mode: Mode,
    pub text: String,
    pub files: Vec<Attachment>,
    pub compact: bool,
    pub usage: Option<ContextUsage>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub base64: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    Scratch(uuid::Uuid, crate::scratch::Operation),
    Visualization {
        cwd: String,
        key: SessionKey,
        file: String,
        archived: bool,
    },
    ProjectFolder {
        cwd: String,
        create: bool,
    },
    Source {
        cwd: String,
        request: Box<crate::source::Request>,
    },
    ManageMcp {
        cwd: String,
        before: Option<Box<crate::mcp::Server>>,
        after: Option<Box<crate::mcp::Server>>,
    },
    ProjectTools {
        cwd: String,
        toggle: Option<(String, bool)>,
    },
    Rewind(crate::rewind::Request),
    UsageReport,
    AccountLimits,
    Detail {
        key: SessionKey,
        cwd: String,
        archived: bool,
        call: String,
        child: Option<String>,
    },
    Child {
        key: SessionKey,
        cwd: String,
        archived: bool,
        call: String,
        before: Option<usize>,
    },
    Transfer(crate::transfer::Operation),
    Start {
        id: Uuid,
        #[serde(default)]
        live_permissions: bool,
        #[serde(default)]
        live_agents: bool,
        #[serde(default)]
        lifecycle: bool,
        job: Box<Job>,
    },
    Follow {
        id: Uuid,
        #[serde(default)]
        live_permissions: bool,
        #[serde(default)]
        live_agents: bool,
        #[serde(default)]
        lifecycle: bool,
    },
    ArchiveGroup {
        key: SessionKey,
        cwd: String,
        peers: Vec<SessionKey>,
        archive: bool,
    },
    Archive {
        key: SessionKey,
        cwd: String,
        peer: Option<SessionKey>,
        archive: bool,
    },
    ReadArchive {
        key: SessionKey,
        cwd: String,
        before: Option<usize>,
        #[serde(default)]
        structured: bool,
    },
    List,
    Presence {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        viewed: Vec<SessionKey>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sync: Option<serde_json::Value>,
        watching: Vec<(SessionKey, String)>,
    },
    Read {
        key: SessionKey,
        cwd: String,
        before: Option<usize>,
        #[serde(default)]
        structured: bool,
    },
    Models(Harness),
    Turn {
        target: Target,
        choice: Choice,
        mode: Mode,
        text: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Control {
    Stop,
    Answer {
        id: u64,
        reply: Reply,
    },
    #[serde(untagged)]
    Turn(TurnCommand),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Busy {
    Open,
    Running,
    Interlinked,
}

impl From<Blocker> for Busy {
    fn from(blocker: Blocker) -> Self {
        match blocker {
            Blocker::RunningIn("Interlinked") => Self::Interlinked,
            Blocker::RunningIn(_) => Self::Running,
            Blocker::OpenIn(_) => Self::Open,
        }
    }
}

impl Busy {
    pub fn blocker(self, harness: Harness) -> Blocker {
        match self {
            Self::Open => Blocker::OpenIn(harness.label()),
            Self::Running => Blocker::RunningIn(harness.label()),
            Self::Interlinked => Blocker::RunningIn("Interlinked"),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Event {
    Scratch(crate::scratch::Report),
    Visualization(String),
    ProjectFolder(bool),
    Source(Box<crate::source::Response>),
    ProjectTools(Box<crate::mcp::catalog::Catalog>),
    Rewind(crate::rewind::Preview),
    UsageReport(Vec<crate::usage::Sample>),
    AccountLimits(Vec<crate::usage::Quota>),
    Detail(Box<Detail>),
    Transfer(crate::transfer::Response),
    Hello {
        version: u32,
    },
    Presence {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sync: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        continuations: Vec<(Uuid, Uuid)>,
        owners: Vec<agent_history_lib::LiveSession>,
        checked: Vec<(SessionKey, Option<Busy>)>,
    },
    Catalog {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        codex_default: Option<Choice>,
        #[serde(default)]
        transfers: bool,
        #[serde(default)]
        presence: bool,
        #[serde(default)]
        jobs: bool,
        #[serde(default)]
        team_turns: bool,
        #[serde(default)]
        lifecycle: bool,
        #[serde(default)]
        archived: Vec<Session>,
        os: String,
        home: String,
        available: Vec<Harness>,
        sessions: Vec<Session>,
    },
    Transcript {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runtime: Option<agent_history_lib::transcript::SessionRuntime>,
        messages: Vec<Message>,
        older: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        busy: Option<Busy>,
    },
    Models(Vec<Model>),
    Archived,
    Heartbeat,
    Replay,
    CaughtUp,
    Usage(ContextUsage),
    Steered(Result<(), String>),
    Permissions(PermissionReport),
    Agents(crate::runner::AgentActivity),
    Settled,
    Review(crate::runner::Review),
    Plan(crate::runner::PlanUpdate),
    Activity(crate::runner::Activity),
    Compacted,
    Bound(String),
    Status(String),
    Delta(String),
    Text(String),
    Change {
        item_id: String,
        description: String,
    },
    Approval {
        id: u64,
        title: String,
        detail: String,
        prompt: Prompt,
    },
    Withdraw(u64),
    Done(Result<(), String>),
}

pub fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value)?;
    ensure!(
        bytes.len() < MAX_FRAME,
        "SSH message exceeds the size limit"
    );
    bytes.push(b'\n');
    Ok(bytes)
}

pub fn write(mut out: impl Write, value: &impl Serialize) -> Result<()> {
    out.write_all(&encode(value)?)?;
    out.flush()?;
    Ok(())
}

pub fn read<T: DeserializeOwned>(reader: &mut impl BufRead) -> Result<T> {
    let mut line = Vec::new();
    std::io::Read::take(reader, MAX_FRAME as u64).read_until(b'\n', &mut line)?;
    ensure!(
        line.last() == Some(&b'\n'),
        "SSH channel closed or message exceeded the limit"
    );
    Ok(serde_json::from_slice(&line)?)
}
