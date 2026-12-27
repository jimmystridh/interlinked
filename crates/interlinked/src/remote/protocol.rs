//! Effect RPC JSON frames. A subscription replaces its snapshot on change, so
//! reconnects never depend on an event log that the native harness doesn't keep.
use super::{bridge::Read, digest, server::Host, source, terminals, wire};
use anyhow::{bail, Context, Result};
use axum::extract::ws::{Message, WebSocket};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const SHELL: &str = "orchestration.subscribeShell";
const THREAD: &str = "orchestration.subscribeThread";
const CONFIG: &str = "subscribeServerConfig";
const LIFECYCLE: &str = "subscribeServerLifecycle";
const DISPATCH: &str = "orchestration.dispatchCommand";
const LAUNCH: &str = "orchestration.launchThread";

struct Subscription {
    preview_revision: u64,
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
                    let mut delta =
                        json!({"kind":format!("{kind}.updated"),"sequence":wire::sequence()});
                    delta[kind] = row.take();
                    if kind == "thread" {
                        delta["location"] = json!("active");
                    }
                    changes.push(delta);
                }
                current.insert(key, hash);
            }
        }
        self.rows = Some(current);
        if first {
            let marker = json!({"kind":"synchronized","eventLogId":value["eventLogId"]});
            return Some(chunk(
                &self.id,
                json!([{"kind":"snapshot","snapshot":value},marker]),
            ));
        }
        for ((kind, id), _) in previous.into_iter().rev() {
            changes.push(if kind=="thread" {
                json!({"kind":"thread.removed","sequence":wire::sequence(),"location":"active","threadId":id})
            } else {
                json!({"kind":"project.removed","sequence":wire::sequence(),"projectId":id})
            });
        }
        (!changes.is_empty()).then(|| chunk(&self.id, Value::Array(changes)))
    }

    async fn refresh(&mut self, host: &Host) -> Result<Option<Value>> {
        if self.tag == "subscribePreviewEvents" {
            let last = self.preview_revision;
            let (revision, events) = host
                .desktop
                .request(move |a| Ok(a.remote.streams.events(a, last)))
                .await?;
            self.preview_revision = revision;
            return Ok((!events.is_empty()).then(|| chunk(&self.id, json!(events))));
        }
        if source::stream(&self.tag) {
            let v = source::command(host, &self.tag, &self.payload).await?;
            let sum = digest(&v.to_string());
            if self.last.replace(sum) == Some(sum) {
                return Ok(None);
            }
            return Ok(Some(chunk(&self.id, json!([v]))));
        }
        if terminals::stream(&self.tag) {
            let Some(values) =
                terminals::refresh(host, &self.tag, &self.payload, &mut self.cursor)?
            else {
                return Ok(None);
            };
            if self.tag == terminals::META {
                let sum = digest(&values.to_string());
                if self.last.replace(sum) == Some(sum) {
                    return Ok(None);
                }
            }
            return Ok(Some(chunk(&self.id, values)));
        }
        if self.tag == LIFECYCLE {
            return Ok(Some(chunk(&self.id, wire::lifecycle(host.environment))));
        }
        let mut v = match self.tag.as_str() {
            SHELL => host.desktop.shell().await?,
            THREAD => host.desktop.thread(thread_id(&self.payload)?, None).await?,
            CONFIG => host.desktop.config(host.environment).await?,
            _ => unreachable!(),
        };
        if self.tag == SHELL {
            return Ok(self.shell(v));
        }
        let sequence = v.as_object_mut().unwrap().remove("snapshotSequence");
        let sum = digest(&v.to_string());
        if self.last.replace(sum) == Some(sum) {
            return Ok(None);
        }
        if let Some(sequence) = sequence {
            v["snapshotSequence"] = sequence;
        }
        let marker = json!({"kind":"synchronized","eventLogId":host.desktop.run.to_string()});
        let values = match self.tag.as_str() {
            THREAD => {
                v["kind"] = json!("snapshot");
                json!([v, marker])
            }
            _ => json!([{"version":1,"type":"snapshot","config":v}]),
        };
        Ok(Some(chunk(&self.id, values)))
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

async fn unary(host: &Host, tag: &str, payload: &Value) -> Result<Value> {
    if tag == "preview.list" {
        let id = thread_id(payload)?;
        return host
            .desktop
            .request(move |a| Ok(a.remote.streams.list(a, &id)))
            .await;
    }
    if tag.starts_with("terminal.") {
        return terminals::command(host, tag, payload).await;
    }
    let desktop = &host.desktop;
    if matches!(tag, DISPATCH | LAUNCH) {
        let message = if tag == LAUNCH || payload["type"] == "thread.create" {
            &payload["initialMessage"]
        } else {
            payload
        };
        host.files.retain(message).await?;
    }
    match tag {
        "orchestration.getArchivedShellSnapshot" => desktop.archived().await,
        "attachments.createUploadUrl" => host.files.upload_url(payload).await,
        "attachments.delete" => host.files.remove(&payload["attachmentId"]).await,
        "assets.createUrl" => host.files.asset(payload).await,
        "server.getSettings" => Ok(desktop.config(host.environment).await?["settings"].take()),
        "server.updateSettings" => {
            let patch = payload["patch"].clone();
            desktop
                .request(move |app| super::preferences::update(app, &patch))
                .await?;
            Ok(desktop.config(host.environment).await?["settings"].take())
        }
        "server.getConfig" => desktop.config(host.environment).await,
        "server.probe" => {
            Ok(json!({"serverTime":wire::date(chrono::Utc::now().timestamp_millis())}))
        }
        "server.refreshProviders" => {
            Ok(json!({"providers":desktop.config(host.environment).await?["providers"]}))
        }
        "server.getProviderRuntimeModeLimits" => Ok(json!({"limits":[]})),
        "orchestration.getThreadFamily" => desktop.project(thread_id(payload)?, Read::Family).await,
        "orchestration.getTurnDiff" | "orchestration.getFullThreadDiff" => {
            let from = payload["fromTurnCount"].as_u64().unwrap_or_default() as usize;
            let to = payload["toTurnCount"]
                .as_u64()
                .context("Missing review range")? as usize;
            desktop
                .project(thread_id(payload)?, Read::Diff { from, to })
                .await
        }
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
            desktop
                .command(payload.clone(), false, host.environment)
                .await?;
            Ok(json!({"sequence":wire::sequence()}))
        }
        LAUNCH => {
            let id = desktop
                .command(payload.clone(), true, host.environment)
                .await?;
            let projection = desktop.thread(id.clone(), None).await?["projection"].take();
            Ok(json!({"threadId":id,"projection":projection,"resumed":false}))
        }
        _ => bail!("Unavailable on Interlinked"),
    }
}

fn failure(id: &Value, tag: &str, p: &Value, err: anyhow::Error) -> Value {
    let message = err.to_string();
    let error = match tag {
        DISPATCH => {
            json!({"_tag":"OrchestrationV2DispatchCommandError","commandId":p["commandId"],"commandType":p["type"],"message":message})
        }
        LAUNCH => {
            json!({"_tag":"OrchestrationV2ThreadLaunchError","commandId":p["commandId"],"projectId":p["projectId"],"message":message})
        }
        t if source::supports(t) => {
            let scope = if t == "projects.writeFile" {
                "filesystem:write"
            } else if t.starts_with("projects.") {
                "filesystem:read"
            } else {
                "source-control:write"
            };
            json!({"_tag":"EnvironmentAuthorizationError","message":message,"requiredScope":scope})
        }
        t if terminals::stream(t) || t.starts_with("terminal.") => {
            json!({"_tag":"EnvironmentAuthorizationError","message":message,"requiredScope":"terminal:operate"})
        }
        _ => {
            json!({"_tag":"EnvironmentAuthorizationError","message":message,"requiredScope":"settings:write"})
        }
    };
    json!({"_tag":"Exit","requestId":id,"exit":{"_tag":"Failure","cause":[{"_tag":"Fail","error":error}]}})
}

async fn frame(host: &Host, streams: &mut Vec<Subscription>, m: Value) -> Result<Option<Value>> {
    match m["_tag"].as_str() {
        Some("Ping") => return Ok(Some(json!({"_tag":"Pong"}))),
        Some("Ack") => return Ok(None),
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
    if (matches!(
        tag,
        SHELL | THREAD | CONFIG | LIFECYCLE | "subscribePreviewEvents"
    ) || terminals::stream(tag)
        || source::stream(tag))
        && streams.len() < 32
    {
        if terminals::stream(tag) {
            if let Err(e) = terminals::command(host, tag, payload).await {
                return Ok(Some(failure(id, tag, payload, e)));
            }
        }
        let mut sub = Subscription {
            preview_revision: 0,
            cursor: None,
            id: id.clone(),
            tag: tag.to_owned(),
            payload: payload.clone(),
            last: None,
            rows: None,
        };
        let response = match sub.refresh(host).await {
            Ok(value) => value,
            Err(e) => return Ok(Some(failure(id, tag, payload, e))),
        };
        streams.push(sub);
        return Ok(response);
    }
    Ok(Some(match unary(host, tag, payload).await {
        Ok(value) => json!({"_tag":"Exit","requestId":id,"exit":{"_tag":"Success","value":value}}),
        Err(e) => failure(id, tag, payload, e),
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

pub(super) async fn socket(host: Arc<Host>, mut socket: WebSocket) {
    host.desktop.post(|s| {
        s.remote.connections += 1;
        s.remote.last_connection = Some(s.now_ms());
        true
    });
    let _ = connected(host.clone(), &mut socket).await;
    host.desktop.post(|s| {
        s.remote.connections = s.remote.connections.saturating_sub(1);
        s.remote.last_connection = Some(s.now_ms());
        true
    });
    let _ = socket.send(Message::Close(None)).await;
}

async fn connected(host: Arc<Host>, socket: &mut WebSocket) -> Result<()> {
    let mut source_jobs = tokio::task::JoinSet::new();
    let mut refresh = tokio::time::interval(Duration::from_secs(12));
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    refresh.tick().await;
    let mut events = host.shells.updates.subscribe();
    let mut streams = vec![];
    let mut changes = host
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
                if data["_tag"]=="Request" && source::supports(tag) && !source::stream(tag) {
                    if source_jobs.len()>=12{
                        send(socket,failure(&data["id"],tag,&data["payload"],anyhow::anyhow!("Too many requests"))).await?;
                        continue
                    }
                    let h=host.clone();
                    source_jobs.spawn(async move{
                        let id=&data["id"];
                        let tag=data["tag"].as_str().unwrap();
                        let p=&data["payload"];
                        match source::command(&h,tag,p).await{
                            Ok(value) if tag=="git.runStackedAction"=>vec![chunk(id,json!([value])),json!({"_tag":"Exit","requestId":id,"exit":{"_tag":"Success","value":null}})],
                            Ok(value)=>vec![json!({"_tag":"Exit","requestId":id,"exit":{"_tag":"Success","value":value}})],
                            Err(e)=>vec![failure(id,tag,p,e)]
                        }
                    });
                }else if let Some(response)=frame(&host,&mut streams,data).await? {send(socket,response).await?;}
            }
            Some(result)=source_jobs.join_next(),if !source_jobs.is_empty()=>{
                for response in result?{send(socket,response).await?;}
            }
            _=refresh.tick(),if host.source=>{
                for sub in streams.iter_mut().filter(|s|source::stream(&s.tag)){
                    if let Ok(Some(value))=sub.refresh(&host).await{send(socket,value).await?;}
                }
            }
            event=events.changed(), if host.terminal=>{
                event?;
                for sub in streams.iter_mut().filter(|s|terminals::stream(&s.tag)){
                    if let Ok(Some(value))=sub.refresh(&host).await{send(socket,value).await?;}
                }
            }
            changed = async {
                tokio::time::sleep_until(next).await;
                changes.changed().await
            }, if !streams.is_empty()=> {
                changed?;
                let revision = *changes.borrow_and_update();
                for sub in &mut streams {
                    if terminals::stream(&sub.tag)|| sub.tag==LIFECYCLE || (sub.tag!=THREAD && revision==shell) { continue; }
                    if let Ok(Some(value))=sub.refresh(&host).await {send(socket,value).await?;}
                }
                shell = revision;
                next = tokio::time::Instant::now() + Duration::from_millis(350);
            }
        }
    }
    Ok(())
}
