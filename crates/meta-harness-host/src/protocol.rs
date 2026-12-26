//! One operation per SSH channel. Data and decisions are JSON lines on stdin.
use std::io::{BufRead, Write};

use agent_history_lib::Harness;
use anyhow::{ensure, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::catalog::SessionKey;
use crate::models::{Choice, Model};
use crate::runner::{Prompt, Reply};
use crate::workspace::Mode;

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
    New { cwd: String },
    Resume { key: SessionKey, cwd: String },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    List,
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
    Stop,
    Answer { id: u64, reply: Reply },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Event {
    Hello {
        version: u32,
    },
    Catalog {
        os: String,
        home: String,
        available: Vec<Harness>,
        sessions: Vec<Session>,
    },
    Transcript {
        messages: Vec<Message>,
        older: Option<usize>,
    },
    Models(Vec<Model>),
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
