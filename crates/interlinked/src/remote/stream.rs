use super::{bridge, server::Host, wire};
use crate::{browser::Event, catalog::SessionKey, state::App};
use anyhow::{ensure, Context, Result};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
    time::Duration,
};

#[derive(Default)]
pub(crate) struct Tabs {
    tabs: BTreeMap<u64, (SessionKey, Value)>,
    revision: u64,
    history: VecDeque<Value>,
}
impl Tabs {
    pub fn ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.tabs.keys().copied()
    }
    fn visible(app: &App, key: &SessionKey) -> bool {
        app.remote.terminal
            && app.remote.paired
            && app
                .catalog
                .live()
                .get(key)
                .is_some_and(|e| bridge::exposed(app, e))
    }
    fn contains(&self, app: &App, thread: &str, id: u64) -> bool {
        self.tabs.get(&id).is_some_and(|(key, s)| {
            s["threadId"] == thread
                && Self::visible(app, key)
                && bridge::thread_id(app, key) == thread
        })
    }
    pub(super) fn list(&self, app: &App, thread: &str) -> Value {
        let sessions: Vec<_> = self
            .tabs
            .iter()
            .filter(|(id, _)| self.contains(app, thread, **id))
            .map(|(_, (_, s))| s)
            .collect();
        json!({"revision":self.revision,"serverEpoch":app.remote.run.unwrap_or_default().to_string(),"sessions":sessions})
    }
    pub(super) fn events(&self, app: &App, last: u64) -> (u64, Vec<Value>) {
        let events = self
            .history
            .iter()
            .filter(|e| {
                e["revision"].as_u64().unwrap_or_default() > last
                    && (e["type"] == "closed"
                        || self.contains(
                            app,
                            e["threadId"].as_str().unwrap(),
                            e["tabId"].as_str().unwrap().parse().unwrap(),
                        ))
            })
            .cloned()
            .collect();
        (self.revision, events)
    }
}
impl App {
    pub(crate) fn set_phone_tab(&mut self, id: u64, key: SessionKey, url: String) -> Result<()> {
        let closing = url.is_empty();
        if closing && !self.remote.streams.tabs.contains_key(&id) {
            return Ok(());
        }
        ensure!(
            closing || Tabs::visible(self, &key),
            "Pair T3 Mobile, allow phone terminals and share this computer first."
        );
        let now = wire::date(self.now_ms());
        let thread = bridge::thread_id(self, &key);
        let epoch = self.remote.run.unwrap_or_default().to_string();
        let tabs = &mut self.remote.streams;
        tabs.revision += 1;
        let mut event = json!({"threadId":thread,"tabId":id.to_string(),"createdAt":now,"serverEpoch":epoch,"revision":tabs.revision,"type":"closed"});
        if closing {
            tabs.tabs.remove(&id);
        } else {
            let snapshot = json!({"threadId":thread,"tabId":id.to_string(),"navStatus":{"_tag":"Success","url":url,"title":"Interlinked · Live view"},
            "canGoBack":false,"canGoForward":false,"runtime":"server","headless":true,"updatedAt":now});
            tabs.tabs.insert(id, (key, snapshot.clone()));
            event["type"] = json!("opened");
            event["snapshot"] = snapshot;
        }
        tabs.history.push_back(event);
        if tabs.history.len() > 128 {
            tabs.history.pop_front();
        }
        self.remote.notify(false);
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Target {
    ws_ticket: String,
    thread_id: String,
    tab_id: u64,
    max_width: Option<u64>,
    paused: Option<bool>,
}
pub(super) async fn upgrade(
    State(host): State<Arc<Host>>,
    Query(q): Query<Target>,
    ws: WebSocketUpgrade,
) -> Response {
    if !host.terminal || !host.valid_media(&q.ws_ticket).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(slot) = host.tunnels.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    ws.max_message_size(8192)
        .on_upgrade(move |socket| async move {
            let _slot = slot;
            let _ = serve(host, socket, q).await;
        })
}
async fn serve(host: Arc<Host>, mut socket: WebSocket, q: Target) -> Result<()> {
    let id = q.tab_id;
    let width = q.max_width.unwrap_or(1024).clamp(128, 1440);
    let mut paused = q.paused.unwrap_or(false);
    let mut waiting = false;
    let mut size = Value::Null;
    let mut clock = tokio::time::interval(Duration::from_millis(250));
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    socket.send(Message::Text(json!({"type":"control","canOperate":false,"controller":"unclaimed","generation":1,"dialog":null}).to_string().into())).await?;
    loop {
        tokio::select! {
            msg=socket.recv()=>match msg{
                Some(Ok(Message::Text(data)))=>match serde_json::from_str::<Value>(&data)?["type"].as_str(){
                    Some("ack")=>waiting=false,
                    Some("pause")=>paused=true,
                    Some("resume")=>paused=false,
                    _=>{}
                },
                Some(Ok(Message::Ping(_)|Message::Pong(_)))=>{},
                _=>break
            },
            _=clock.tick()=>{
                if !host.valid_media(&q.ws_ticket).await{break;}
                let thread=q.thread_id.clone();
                let capture=!paused&&!waiting;
                let frame=host.desktop.request(move|a|{
                    ensure!(a.remote.streams.contains(a,&thread,id),"Tab no longer shared");
                    Ok(capture.then(||a.stream_frame(id,width)))
                }).await?;
                let Some((request,rx))=frame else{continue};
                let response=tokio::task::spawn_blocking(move||rx.recv_timeout(Duration::from_secs(3))).await?;
                let Ok(response)=response else{
                    host.desktop.post(move|a|{a.browser_event(Event::Expired(request));false});break
                };
                let body:Value=serde_json::from_str(&response)?;
                let viewport=json!({"type":"viewport","width":body["width"],"height":body["height"]});
                let bytes=STANDARD.decode(body["jpeg"].as_str().context("Frame unavailable")?)?;
                ensure!(bytes.len()<=6*1024*1024,"Frame too large");
                if viewport!=size{socket.send(Message::Text(viewport.to_string().into())).await?;size=viewport;}
                socket.send(Message::Binary(bytes.into())).await?;
                waiting=true;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn streams_require_explicit_tab_and_current_computer_access() {
        let mut s = crate::demo_app(false);
        let key = s.first_visible().unwrap();
        let thread = super::bridge::thread_id(&s, &key);
        let url = "https://example.test/".to_owned();
        assert!(s.set_phone_tab(42, key.clone(), url.clone()).is_err());
        s.remote.terminal = true;
        s.remote.paired = true;
        s.set_phone_tab(42, key.clone(), url).unwrap();
        let tabs = &s.remote.streams;
        assert!(tabs.contains(&s, &thread, 42));
        assert!(!tabs.contains(&s, "different", 42));
        assert_eq!(tabs.list(&s, &thread)["sessions"][0]["runtime"], "server");
        assert_eq!(tabs.events(&s, 0).1[0]["type"], "opened");
        s.set_phone_tab(42, key, String::new()).unwrap();
        assert!(!s.remote.streams.contains(&s, &thread, 42));
        assert_eq!(s.remote.streams.events(&s, 1).1[0]["type"], "closed");
    }
}
