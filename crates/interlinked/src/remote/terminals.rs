//! Phone shells belong to the host, independently of WebSocket lifetimes, so another phone or a
//! reconnect continues the same one. Only a live, shared session can supply the host and directory.
use super::{
    bridge,
    server::{Client, Host},
};
use crate::shell::{self, Input, Output, Shell};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use uuid::Uuid;

pub(super) const ATTACH: &str = "terminal.attach";
const LIMIT: usize = 512 * 1024;
type Key = (String, String);

pub(super) fn stream(tag: &str) -> bool {
    tag == ATTACH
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
    bytes: Vec<u8>,
    end: u64,
    exit: Option<String>,
}

impl Session {
    fn new(shell: Shell, cwd: String, dimensions: (u16, u16)) -> Self {
        shell.send(Input::Resize(dimensions));
        Self {
            shell,
            cwd,
            generation: Uuid::new_v4(),
            bytes: Vec::new(),
            end: 0,
            exit: None,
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
        if self.bytes.len() > LIMIT {
            self.bytes.drain(..self.bytes.len() - LIMIT);
        }
        changed
    }

    fn snapshot(&self) -> Value {
        json!({"history":String::from_utf8_lossy(&self.bytes),"cwd":self.cwd,"error":self.exit})
    }

    fn change(&self, cursor: &mut Option<Cursor>) -> Option<Value> {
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
                events.push(json!({"type":"output","data":String::from_utf8_lossy(data)}));
            }
            if !old.exited && self.exit.is_some() {
                events.push(json!({"type":"exited"}));
            }
        } else {
            events.push(json!({"type":"snapshot","snapshot":self.snapshot()}));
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
    let mut opened = host.shells.updates.subscribe();
    tokio::spawn(async move {
        let mut last = tokio::time::Instant::now();
        loop {
            let Some(host) = weak.upgrade() else { break };
            if host.shells.sessions.lock().unwrap().is_empty() {
                drop(host);
                if opened.changed().await.is_err() {
                    break;
                }
                continue;
            }
            drop(host);
            tokio::time::sleep(std::time::Duration::from_millis(32)).await;
            let Some(host) = weak.upgrade() else { break };
            let mut changed = false;
            {
                let mut sessions = host.shells.sessions.lock().unwrap();
                if !host.phones.access().terminal {
                    sessions.clear();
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
                    .base()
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
    client: &Client,
    p: &Value,
    cursor: &mut Option<Cursor>,
) -> Result<Option<Value>> {
    let sessions = client.shells.sessions.lock().unwrap();
    if let Some(s) = sessions.get(&key(p)?) {
        return Ok(s.change(cursor));
    }
    ensure!(cursor.take().is_some(), "Terminal closed");
    Ok(Some(json!([{"type":"closed"}])))
}

pub(super) async fn command(host: &Client, tag: &str, p: &Value) -> Result<Value> {
    ensure!(
        host.access.terminal,
        "Allow terminal for this phone in Settings → Phones on the host."
    );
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
    let k = key(p)?;
    match tag {
        ATTACH => {
            let dimensions = size(p)?;
            let create = sessions
                .get(&k)
                .is_none_or(|s| s.exit.is_some() && p["restart"] == true);
            if create {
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
            session.shell.send(Input::Resize(dimensions));
        }
        "terminal.close" => {
            sessions.remove(&k);
        }
        _ => {
            let s = sessions.get_mut(&k).context("Terminal unavailable")?;
            ensure!(s.exit.is_none(), "Shell exited");
            match tag {
                "terminal.write" => {
                    let data = p["data"].as_str().context("Missing input")?;
                    ensure!(data.len() <= 262144, "Input too long");
                    s.shell.send(Input::Write(data.as_bytes().to_vec()));
                }
                "terminal.resize" => s.shell.send(Input::Resize(size(p)?)),
                _ => bail!("Unknown terminal command"),
            }
        }
    }
    host.shells.updates.send_replace(());
    Ok(Value::Null)
}
