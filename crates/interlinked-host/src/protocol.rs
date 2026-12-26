//! One operation per SSH channel. Data and decisions are JSON lines on stdin.
use std::io::{BufRead, Write};

use agent_history_lib::{Blocker, Harness};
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
    },
    List,
    Presence {
        watching: Vec<(SessionKey, String)>,
    },
    Read {
        key: SessionKey,
        cwd: String,
        before: Option<usize>,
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
