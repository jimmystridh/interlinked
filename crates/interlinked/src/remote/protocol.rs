//! JSON frames over one WebSocket. A subscription replaces its snapshot on change, so reconnects
//! never depend on an event log that the native harness doesn't keep.
use super::{bridge::Read, digest, server::Client, source, terminals};
use anyhow::{bail, Context, Result};
use axum::extract::ws::{Message, WebSocket};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

const SHELL: &str = "orchestration.subscribeShell";
const THREAD: &str = "orchestration.subscribeThread";
const CONFIG: &str = "subscribeServerConfig";
const DISPATCH: &str = "orchestration.dispatchCommand";

struct Subscription {
    cursor: Option<terminals::Cursor>,
    id: Value,
    tag: String,
    payload: Value,
    last: Option<[u8; 32]>,
    rows: Option<BTreeMap<(&'static str, String), [u8; 32]>>,
}

impl Subscription {
    fn shell(&mut self, mut value: Value) -> Option<Value> {
        let first = self.rows.is_none();
        let mut previous = self.rows.take().unwrap_or_default();
        let mut current = BTreeMap::new();
        let mut changes = vec![];
        for (field, kind) in [("projects", "project"), ("threads", "thread")] {
            for row in value[field].as_array_mut().unwrap() {
                let key = (kind, row["id"].as_str().unwrap().to_owned());
                let hash = digest(&row.to_string());
                if !first && previous.remove(&key) != Some(hash) {
                    let mut delta = json!({"kind":format!("{kind}.updated")});
                    delta[kind] = row.take();
                    changes.push(delta);
                }
                current.insert(key, hash);
            }
        }
        self.rows = Some(current);
        if first {
            return Some(chunk(
                &self.id,
                json!([{"kind":"snapshot","snapshot":value}]),
            ));
        }
        for ((kind, id), _) in previous.into_iter().rev() {
            changes.push(if kind == "thread" {
                json!({"kind":"thread.removed","threadId":id})
            } else {
                json!({"kind":"project.removed","projectId":id})
            });
        }
        (!changes.is_empty()).then(|| chunk(&self.id, Value::Array(changes)))
    }

    async fn refresh(&mut self, client: &Client) -> Result<Option<Value>> {
        if terminals::stream(&self.tag) {
            let values = terminals::refresh(client, &self.payload, &mut self.cursor)?;
            return Ok(values.map(|v| chunk(&self.id, v)));
        }
        let desktop = &client.desktop;
        let value = match self.tag.as_str() {
            SHELL => {
                let shell = desktop.shell().await?;
                return Ok(self.shell(shell));
            }
            THREAD => {
                let mut thread = desktop.thread(thread_id(&self.payload)?, None).await?;
                thread["kind"] = json!("snapshot");
                thread
            }
            CONFIG => json!({"config":desktop.config().await?}),
            _ => unreachable!(),
        };
        let sum = digest(&value.to_string());
        if self.last.replace(sum) == Some(sum) {
            return Ok(None);
        }
        Ok(Some(chunk(&self.id, json!([value]))))
    }
}

fn chunk(id: &Value, values: Value) -> Value {
    json!({"_tag":"Chunk","requestId":id,"values":values})
}

fn thread_id(payload: &Value) -> Result<String> {
    Ok(payload["threadId"]
        .as_str()
        .context("Missing thread ID")?
        .to_owned())
}

async fn unary(client: &Client, tag: &str, payload: &Value) -> Result<Value> {
    if tag.starts_with("terminal.") {
        return terminals::command(client, tag, payload).await;
    }
    let desktop = &client.desktop;
    match tag {
        "boards.list" => {
            desktop
                .request(|app| {
                    let boards = app
                        .boards
                        .list
                        .iter()
                        .map(|b| json!({"id":b.id,"name":b.name}))
                        .collect::<Vec<_>>();
                    Ok(json!({"boards":boards,"suggested":app.likely_board()}))
                })
                .await
        }
        "boards.get" => {
            let id = payload["boardId"]
                .as_str()
                .context("Missing Board")?
                .to_owned();
            desktop.request(move |app| {
                let board = app.boards.board(&id).context("Board not found")?;
                let columns = board.columns.iter().map(|c| json!({"id":c.id,"name":c.name})).collect::<Vec<_>>();
                let cards = board.cards.iter().map(|card| {
                    let threads = card.sessions.iter().filter_map(|session| {
                        let key = crate::catalog::SessionKey { harness: session.harness, id: session.session_id.clone() };
                        let entry = app.catalog.live().get(&key)?;
                        super::bridge::exposed(app, entry).then(|| super::bridge::thread_id(app, &key))
                    }).collect::<Vec<_>>();
                    json!({"column":card.column_id,"title":card.title,"notes":card.notes,"threads":threads})
                }).collect::<Vec<_>>();
                Ok(json!({"columns":columns,"cards":cards}))
            }).await
        }
        "preview.list" => {
            let id = thread_id(payload)?;
            desktop
                .request(move |a| Ok(a.remote.streams.list(a, &id)))
                .await
        }
        "orchestration.getArchivedShellSnapshot" => desktop.archived().await,
        "attachments.createUploadUrl" => client.files.upload_url(payload).await,
        "assets.createUrl" => client.files.asset(payload).await,
        "orchestration.getThreadFamily" => desktop.project(thread_id(payload)?, Read::Family).await,
        "orchestration.getTurnItem" => {
            let item = payload["itemId"]
                .as_str()
                .context("Missing item ID")?
                .into();
            desktop.project(thread_id(payload)?, Read::Item(item)).await
        }
        "orchestration.getThreadProjection" => {
            Ok(desktop.thread(thread_id(payload)?, None).await?["projection"].take())
        }
        DISPATCH => {
            if payload["type"] == "board.capture" {
                return Ok(json!({"boardId":desktop.command(payload.clone()).await?}));
            }
            let message = if payload["type"] == "thread.create" {
                &payload["initialMessage"]
            } else {
                payload
            };
            client.files.retain(message).await?;
            let id = desktop.command(payload.clone()).await?;
            Ok(json!({"threadId":id}))
        }
        _ => bail!("Unavailable on this host. Update Interlinked."),
    }
}

fn failure(id: &Value, err: anyhow::Error) -> Value {
    json!({"_tag":"Exit","requestId":id,"exit":{"_tag":"Failure","message":err.to_string()}})
}

fn success(id: &Value, value: Value) -> Value {
    json!({"_tag":"Exit","requestId":id,"exit":{"_tag":"Success","value":value}})
}

async fn frame(
    client: &Client,
    streams: &mut Vec<Subscription>,
    m: Value,
) -> Result<Option<Value>> {
    match m["_tag"].as_str() {
        Some("Ping") => return Ok(Some(json!({"_tag":"Pong"}))),
        Some("Interrupt") => {
            streams.retain(|s| s.id != m["requestId"]);
            return Ok(None);
        }
        Some("Request") => {}
        _ => bail!("Invalid RPC frame"),
    }
    let id = &m["id"];
    let tag = m["tag"].as_str().context("RPC method")?;
    let payload = &m["payload"];
    if !(id.is_string() || id.is_number()) || streams.iter().any(|s| s.id == *id) {
        bail!("Invalid RPC ID");
    }
    if (matches!(tag, SHELL | THREAD | CONFIG) || terminals::stream(tag)) && streams.len() < 32 {
        if terminals::stream(tag) {
            if let Err(e) = terminals::command(client, tag, payload).await {
                return Ok(Some(failure(id, e)));
            }
        }
        let mut sub = Subscription {
            cursor: None,
            id: id.clone(),
            tag: tag.to_owned(),
            payload: payload.clone(),
            last: None,
            rows: None,
        };
        let response = match sub.refresh(client).await {
            Ok(value) => value,
            Err(e) => return Ok(Some(failure(id, e))),
        };
        streams.push(sub);
        return Ok(response);
    }
    Ok(Some(match unary(client, tag, payload).await {
        Ok(value) => success(id, value),
        Err(e) => failure(id, e),
    }))
}

async fn send(socket: &mut WebSocket, frame: Value) -> Result<()> {
    tokio::time::timeout(
        Duration::from_secs(10),
        socket.send(Message::Text(frame.to_string().into())),
    )
    .await??;
    Ok(())
}

pub(super) async fn socket(client: Client, mut socket: WebSocket) {
    let redraw = || client.base().post(|_| true);
    let online = client.phones.connect(client.phone);
    redraw();
    let _ = connected(&client, &mut socket).await;
    drop(online);
    redraw();
    let _ = socket.send(Message::Close(None)).await;
}

/// Ends when this phone is forgotten or may do something else, so it reconnects with its new
/// permissions.
async fn permissions_changed(client: &Client) {
    let mut changed = client.phones.changed.subscribe();
    while client.phones.access_of(client.phone) == Some(client.access) {
        if changed.changed().await.is_err() {
            return;
        }
    }
}

async fn connected(client: &Client, socket: &mut WebSocket) -> Result<()> {
    let mut source_jobs = tokio::task::JoinSet::new();
    let revoked = permissions_changed(client);
    tokio::pin!(revoked);
    let mut events = client.shells.updates.subscribe();
    let mut streams = vec![];
    let mut changes = client
        .desktop
        .request(|s| {
            Ok(s.remote
                .changes
                .get_or_insert_with(|| tokio::sync::watch::channel(0).0)
                .subscribe())
        })
        .await?;
    let mut shell = *changes.borrow_and_update();
    let mut next = tokio::time::Instant::now();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(25));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.tick().await;
    let mut missed = 0;
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                if missed >= 2 { break; }
                tokio::time::timeout(Duration::from_secs(10),socket.send(Message::Ping(Default::default()))).await??;
                missed+=1;
            }
            msg = socket.recv() => {
                missed=0;
                let Some(msg) = msg else {break};
                let data:Value = match msg? {
                    Message::Text(s) => serde_json::from_str(&s)?,
                    Message::Binary(b) => serde_json::from_slice(&b)?,
                    Message::Close(_) => break,
                    _=>continue,
                };
                let tag=data["tag"].as_str().unwrap_or_default();
                if data["_tag"]=="Request" && source::supports(tag) {
                    if source_jobs.len()>=12 {
                        send(socket,failure(&data["id"],anyhow::anyhow!("Too many requests"))).await?;
                        continue
                    }
                    let client=client.clone();
                    source_jobs.spawn(async move {
                        let id=&data["id"];
                        match source::command(&client,data["tag"].as_str().unwrap(),&data["payload"]).await {
                            Ok(value)=>success(id,value),
                            Err(e)=>failure(id,e)
                        }
                    });
                } else if let Some(response)=frame(client,&mut streams,data).await? {send(socket,response).await?;}
            }
            Some(result)=source_jobs.join_next(),if !source_jobs.is_empty()=>send(socket,result?).await?,
            _=&mut revoked=>break,
            event=events.changed(), if client.access.terminal=>{
                event?;
                for sub in streams.iter_mut().filter(|s|terminals::stream(&s.tag)){
                    if let Ok(Some(value))=sub.refresh(client).await{send(socket,value).await?;}
                }
            }
            changed = async {
                tokio::time::sleep_until(next).await;
                changes.changed().await
            }, if !streams.is_empty()=> {
                changed?;
                let revision = *changes.borrow_and_update();
                for sub in &mut streams {
                    if terminals::stream(&sub.tag) || (sub.tag!=THREAD && revision==shell) { continue; }
                    if let Ok(Some(value))=sub.refresh(client).await {send(socket,value).await?;}
                }
                shell = revision;
                next = tokio::time::Instant::now() + Duration::from_millis(350);
            }
        }
    }
    Ok(())
}
