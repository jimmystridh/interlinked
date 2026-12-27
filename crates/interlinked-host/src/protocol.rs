//! One operation per SSH channel. Data and decisions are JSON lines on stdin.
use std::io::{BufRead, Write};

use agent_history_lib::{Blocker, Harness, Part, Role, ToolCall, ToolKind, ToolStatus, Turn};
use anyhow::{ensure, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::catalog::SessionKey;
use crate::models::{Choice, Model};
use crate::runner::{Prompt, Reply};
use crate::workspace::{ContextUsage, Mode};
use uuid::Uuid;

pub const VERSION: u32 = 1;
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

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

// Only the displayed target crosses SSH. Tool inputs, outputs, diffs and thinking stay on the host.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum SummaryPart {
    Text {
        key: String,
        text: String,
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
    },
}

impl From<SummaryPart> for Part {
    fn from(part: SummaryPart) -> Self {
        match part {
            SummaryPart::Text { key, text } => Self::Text { key, text },
            SummaryPart::Notice { key, text } => Self::Notice { key, text },
            SummaryPart::Tool {
                key,
                name,
                kind,
                target,
                status,
                duration_ms,
            } => Self::ToolCall(ToolCall {
                key,
                name,
                kind,
                target,
                status,
                duration_ms,
                input: serde_json::Value::Null,
                output: None,
                edits: vec![],
                child: None,
            }),
        }
    }
}

impl SummaryPart {
    fn size(&self) -> usize {
        match self {
            Self::Text { key, text } | Self::Notice { key, text } => key.len() + text.len() + 40,
            Self::Tool {
                key, name, target, ..
            } => key.len() + name.len() + target.len() + 128,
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
        if structured && assistant {
            let mut remaining = LIMIT;
            for part in &turn.parts {
                let mut summary = match part {
                    Part::Thinking { .. } => continue,
                    Part::Text { key, text } => SummaryPart::Text {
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
                        target: call.target.clone(),
                    },
                };
                let size = summary.size();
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
            vec![Part::Text {
                key: format!("{}/text", self.key),
                text: self.body,
            }]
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
    Transfer(crate::transfer::Operation),
    Start {
        id: Uuid,
        job: Box<Job>,
    },
    Follow {
        id: Uuid,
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
    Steer(String),
    Stop,
    Answer { id: u64, reply: Reply },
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
    Transfer(crate::transfer::Response),
    Hello {
        version: u32,
    },
    Presence {
        owners: Vec<agent_history_lib::LiveSession>,
        checked: Vec<(SessionKey, Option<Busy>)>,
    },
    Catalog {
        #[serde(default)]
        transfers: bool,
        #[serde(default)]
        presence: bool,
        #[serde(default)]
        jobs: bool,
        #[serde(default)]
        archived: Vec<Session>,
        os: String,
        home: String,
        available: Vec<Harness>,
        sessions: Vec<Session>,
    },
    Transcript {
        messages: Vec<Message>,
        older: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        busy: Option<Busy>,
    },
    Models(Vec<Model>),
    Archived,
    Heartbeat,
    Replay,
    Usage(ContextUsage),
    Steered(Result<(), String>),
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
