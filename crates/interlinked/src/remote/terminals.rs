//! Mobile shells belong to the authenticated host, independently of WebSocket
//! lifetimes. Only a live, shared session can supply the host and directory.
use super::{bridge, server::Host};
use crate::shell::{self, Input, Output, Shell};
use anyhow::{bail, ensure, Context, Result};
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use uuid::Uuid;

pub(super) const META: &str = "subscribeTerminalMetadata";
pub(super) const ATTACH: &str = "terminal.attach";
pub(super) const OBSERVE: &str = "terminal.observe";
const LIMIT: usize = 512 * 1024;
type Key = (String, String);

pub(super) fn stream(tag: &str) -> bool {
    matches!(tag, META | ATTACH | OBSERVE)
}

fn key(p: &Value) -> Result<Key> {
    let id = |name: &str| {
        p[name]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 1024)
            .map(str::to_owned)
            .context("Invalid terminal ID")
    };
    Ok((id("threadId")?, id("terminalId")?))
}

fn size(p: &Value) -> Result<(u16, u16)> {
    let cols = p["cols"].as_u64().unwrap_or(100);
    let rows = p["rows"].as_u64().unwrap_or(24);
    ensure!(
        (1..=1000).contains(&cols) && (1..=500).contains(&rows),
        "Invalid terminal size"
    );
    Ok((cols as u16, rows as u16))
}

pub(super) struct Manager {
    sessions: Mutex<BTreeMap<Key, Session>>,
    pub updates: watch::Sender<()>,
}
impl Default for Manager {
    fn default() -> Self {
        Self {
            sessions: Default::default(),
            updates: watch::channel(()).0,
        }
    }
}
struct Session {
    shell: Shell,
    cwd: String,
    generation: Uuid,
    dimensions: (u16, u16),
    bytes: Vec<u8>,
    end: u64,
    exit: Option<String>,
    updated: String,
}

impl Session {
    fn new(shell: Shell, cwd: String, dimensions: (u16, u16)) -> Self {
        shell.send(Input::Resize(dimensions));
        Self {
            shell,
            cwd,
            generation: Uuid::new_v4(),
            dimensions,
            bytes: Vec::new(),
            end: 0,
            exit: None,
            updated: Utc::now().to_rfc3339(),
        }
    }

    fn drain(&mut self) -> bool {
        let mut changed = false;
        for _ in 0..16 {
            match self.shell.read() {
                None => break,
                Some(Output::Bytes(b)) => {
                    self.bytes.extend_from_slice(&b);
                    self.end += b.len() as u64;
                }
                Some(Output::Exited(e)) => self.exit = Some(e),
            }
            changed = true;
        }
        if changed {
            if self.bytes.len() > LIMIT {
                self.bytes.drain(..self.bytes.len() - LIMIT);
            }
            self.updated = Utc::now().to_rfc3339();
        }
        changed
    }

    fn summary(&self, k: &Key) -> Value {
        json!({"threadId":k.0,"terminalId":k.1,"cwd":self.cwd,"worktreePath":null,
        "status":if self.exit.is_some(){"exited"}else{"running"},"pid":null,
        "exitCode":null,"exitSignal":null,"hasRunningSubprocess":false,"label":"Shell","updatedAt":self.updated})
    }

    fn snapshot(&self, k: &Key, p: &Value) -> Value {
        let mut v = self.summary(k);
        let max = p["maxHistoryBytes"]
            .as_u64()
            .unwrap_or(LIMIT as u64)
            .min(LIMIT as u64) as usize;
        v["history"] = json!(String::from_utf8_lossy(
            &self.bytes[self.bytes.len().saturating_sub(max)..]
        ));
        v["cols"] = json!(self.dimensions.0);
        v["rows"] = json!(self.dimensions.1);
        v["sessionGeneration"] = json!(self.generation);
        if let Some(e) = &self.exit {
            v["error"] = json!(e);
        }
        v
    }

    fn change(&self, k: &Key, p: &Value, cursor: &mut Option<Cursor>) -> Option<Value> {
        let mut end = self.end;
        let mut events = vec![];
        if let Some(old) = cursor.filter(|c| {
            c.generation == self.generation && c.end >= self.end - self.bytes.len() as u64
        }) {
            let mut data = &self.bytes[self.bytes.len() - (self.end - old.end) as usize..];
            if self.exit.is_none() {
                if let Err(e) = std::str::from_utf8(data) {
                    if e.error_len().is_none() {
                        end -= (data.len() - e.valid_up_to()) as u64;
                        data = &data[..e.valid_up_to()];
                    }
                }
            }
            if !data.is_empty() {
                events.push(json!({"type":"output","threadId":k.0,"terminalId":k.1,"data":String::from_utf8_lossy(data)}));
            }
            if !old.exited && self.exit.is_some() {
                events.push(json!({"type":"exited","threadId":k.0,"terminalId":k.1,"exitCode":null,"exitSignal":null}));
            }
        } else {
            events.push(json!({"type":"snapshot","snapshot":self.snapshot(k,p)}));
        }
        *cursor = Some(Cursor {
            generation: self.generation,
            end,
            exited: self.exit.is_some(),
        });
        (!events.is_empty()).then_some(Value::Array(events))
    }
}
#[derive(Clone, Copy)]
pub(super) struct Cursor {
    generation: Uuid,
    end: u64,
    exited: bool,
}

pub(super) fn monitor(host: &Arc<Host>) {
    let weak = Arc::downgrade(host);
    tokio::spawn(async move {
        let mut last = tokio::time::Instant::now();
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(32)).await;
            let Some(host) = weak.upgrade() else { break };
            let mut changed = false;
            {
                let mut sessions = host.shells.sessions.lock().unwrap();
                if sessions.is_empty() {
                    continue;
                }
                for session in sessions.values_mut() {
                    changed |= session.drain();
                }
            }
            if last.elapsed().as_secs() >= 1 {
                let ids: HashSet<_> = host
                    .shells
                    .sessions
                    .lock()
                    .unwrap()
                    .keys()
                    .map(|k| k.0.clone())
                    .collect();
                let Ok(stale) = host
                    .desktop
                    .request(move |app| {
                        Ok(ids
                            .into_iter()
                            .filter(|id| bridge::lookup(app, id).is_err())
                            .collect::<HashSet<_>>())
                    })
                    .await
                else {
                    break;
                };
                let mut sessions = host.shells.sessions.lock().unwrap();
                sessions.retain(|(id, _), _| !stale.contains(id));
                changed = true;
                last = tokio::time::Instant::now();
            }
            if changed {
                host.shells.updates.send_replace(());
            }
        }
    });
}

pub(super) fn refresh(
    host: &Host,
    tag: &str,
    p: &Value,
    cursor: &mut Option<Cursor>,
) -> Result<Option<Value>> {
    ensure!(host.terminal, "Enable terminal access on the host first");
    let sessions = host.shells.sessions.lock().unwrap();
    if tag == META {
        let list = sessions
            .iter()
            .map(|(k, s)| s.summary(k))
            .collect::<Vec<_>>();
        return Ok(Some(
            json!([{"type":"snapshot","terminals":list,"managerId":host.desktop.run}]),
        ));
    }
    let k = key(p)?;
    if let Some(s) = sessions.get(&k) {
        return Ok(s.change(&k, p, cursor));
    }
    if cursor.take().is_some() {
        return Ok(Some(
            json!([{"type":"closed","threadId":k.0,"terminalId":k.1}]),
        ));
    }
    bail!("Terminal closed")
}

pub(super) async fn command(host: &Host, tag: &str, p: &Value) -> Result<Value> {
    ensure!(host.terminal, "Enable terminal access on the host first");
    if tag == META {
        return Ok(Value::Null);
    }
    let id = p["threadId"]
        .as_str()
        .context("Missing session")?
        .to_owned();
    let (path, route) = host
        .desktop
        .request(move |s| {
            ensure!(s.demo.is_none(), "No shell in demo mode");
            let key = bridge::lookup(s, &id)?;
            let entry = s.catalog.live().get(&key).context("Missing session")?;
            ensure!(!entry.meta.archived, "Restore the session first");
            Ok((
                entry.meta.path.clone().context("Missing directory")?,
                s.session_route(&key)?,
            ))
        })
        .await?;
    let mut sessions = host.shells.sessions.lock().unwrap();
    if tag == "terminal.close" && p["terminalId"].is_null() {
        sessions.retain(|k, _| k.0 != p["threadId"]);
        host.shells.updates.send_replace(());
        return Ok(Value::Null);
    }
    let k = key(p)?;
    let mut result = Value::Null;
    match tag {
        "terminal.open" | ATTACH | OBSERVE => {
            let dimensions = size(p)?;
            let create = sessions.get(&k).is_none_or(|s| {
                s.exit.is_some() && (p["restartIfNotRunning"] == true || tag == "terminal.open")
            });
            if create {
                ensure!(
                    tag != OBSERVE && p["cwd"].is_string(),
                    "Terminal unavailable"
                );
                ensure!(
                    sessions.len() < 16 || sessions.contains_key(&k),
                    "Close a terminal first"
                );
                let shell = match route {
                    Some(route) => Shell::spawn(None, move || shell::remote(&route)),
                    None => Shell::login(path.clone(), None),
                };
                sessions.insert(k.clone(), Session::new(shell, path, dimensions));
            }
            let session = sessions.get_mut(&k).unwrap();
            if tag != OBSERVE && p["cols"].is_number() && p["rows"].is_number() {
                session.dimensions = dimensions;
                session.shell.send(Input::Resize(dimensions));
            }
            if tag == "terminal.open" {
                result = session.snapshot(&k, p);
            }
        }
        "terminal.close" => {
            sessions.remove(&k);
        }
        _ => {
            let s = sessions.get_mut(&k).context("Terminal unavailable")?;
            ensure!(s.exit.is_none(), "Shell exited");
            match tag {
                "terminal.write" => {
                    ensure!(p["expectedPid"].is_null(), "Cannot verify terminal process");
                    let data = p["data"].as_str().context("Missing input")?;
                    ensure!(data.len() <= 262144, "Input too long");
                    let mut bytes = if p["binary"] == true {
                        data.chars()
                            .map(|c| u8::try_from(c as u32))
                            .collect::<std::result::Result<Vec<_>, _>>()?
                    } else {
                        data.as_bytes().to_vec()
                    };
                    match p["bracketedPaste"].as_str() {
                        Some("start") => bytes
                            .splice(0..0, b"\x1b[200~".iter().copied())
                            .for_each(drop),
                        Some("end" | "abort") => bytes.extend_from_slice(b"\x1b[201~"),
                        _ => {}
                    }
                    s.shell.send(Input::Write(bytes));
                }
                "terminal.resize" => {
                    s.dimensions = size(p)?;
                    s.shell.send(Input::Resize(s.dimensions));
                }
                "terminal.clear" => {
                    s.bytes.clear();
                    s.generation = Uuid::new_v4();
                    s.end = 0;
                }
                _ => bail!("Unknown terminal command"),
            }
        }
    }
    host.shells.updates.send_replace(());
    Ok(result)
}
