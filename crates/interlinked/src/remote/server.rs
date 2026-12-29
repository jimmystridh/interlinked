//! HTTP and WebSocket access for paired phones. Tailscale Serve is the only way in.
use super::{
    digest,
    phones::{Access, Phones},
    protocol, secret, site, terminals, Desktop,
};
use anyhow::Result;
use axum::{
    extract::{ws::WebSocketUpgrade, DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{ops::Deref, sync::Arc, time::Duration};
use tokio::sync::{oneshot, Mutex};
use uuid::Uuid;

const TICKET_SECONDS: i64 = 30;

struct Ticket {
    digest: [u8; 32],
    until: i64,
    phone: Uuid,
    preview: bool,
}

pub(super) struct Host {
    pub phones: Arc<Phones>,
    pub writes: Mutex<()>,
    pub shells: terminals::Manager,
    pub files: super::attachments::Files,
    pub previews: Arc<tokio::sync::Semaphore>,
    tickets: Mutex<Vec<Ticket>>,
    base: Desktop,
}

/// One authenticated phone. Work it asks for runs with its own permissions.
#[derive(Clone)]
pub(super) struct Client {
    host: Arc<Host>,
    pub phone: Uuid,
    pub access: Access,
    pub desktop: Desktop,
}

impl Deref for Client {
    type Target = Arc<Host>;
    fn deref(&self) -> &Self::Target {
        &self.host
    }
}

fn now() -> i64 {
    Utc::now().timestamp()
}

pub(super) async fn serve(
    desktop: Desktop,
    phones: Arc<Phones>,
    local: Option<tokio::net::TcpListener>,
    mut stop: oneshot::Receiver<()>,
) -> Result<()> {
    let site = tokio::select! {
        _ = &mut stop => return Ok(()),
        site = site::prepare(local) => site?,
    };
    let data = desktop
        .request(|app| Ok(app.roots.data_dir.clone()))
        .await?;
    let host = Arc::new(Host {
        phones: phones.clone(),
        writes: Default::default(),
        shells: Default::default(),
        files: super::attachments::Files::new(data),
        previews: Arc::new(tokio::sync::Semaphore::new(16)),
        tickets: Default::default(),
        base: desktop.clone(),
    });
    terminals::monitor(&host);
    let api = Router::new()
        .route("/api/pair", post(pair))
        .route("/api/session", get(session))
        .route("/api/ticket", post(socket_ticket))
        .route("/api/ticket/preview", post(preview_ticket))
        .route("/api/preview/ws", get(super::stream::upgrade))
        .route("/api/threads/{id}/history", get(history))
        .route("/ws", get(upgrade))
        .layer(DefaultBodyLimit::max(16384))
        .route(
            "/api/attachments/upload/{token}",
            post(super::attachments::upload)
                .layer(DefaultBodyLimit::max(super::attachments::LIMIT)),
        )
        .route(
            "/api/assets/{token}/attachment",
            get(super::attachments::download),
        )
        .with_state(host.clone());
    let origin = site.origin.clone();
    desktop.post(move |s| {
        s.remote.url = Some(origin);
        s.remote.show_code();
        true
    });
    tokio::select! {
        biased;
        _ = &mut stop => Ok(()),
        result = site::serve(api, site) => result,
        _ = watch_pairing(&host) => anyhow::bail!("The pairing code expired. Pair again to get a new one."),
    }
}

/// Ends when nobody is paired and no code can still be used.
async fn watch_pairing(host: &Host) {
    let mut pairing = host.phones.is_pairing();
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let open = host.phones.is_pairing();
        if pairing && !open {
            host.base.post(|s| {
                s.remote.hide_code();
                true
            });
        }
        pairing = open;
        if !pairing && host.phones.is_empty() {
            return;
        }
    }
}

fn denied() -> Response {
    StatusCode::UNAUTHORIZED.into_response()
}

#[derive(Deserialize)]
struct Pair {
    code: String,
    #[serde(default)]
    name: String,
}

async fn pair(State(host): State<Arc<Host>>, Json(input): Json<Pair>) -> Response {
    let Ok((token, phone)) = host.phones.redeem(&input.code, &input.name) else {
        return denied();
    };
    let name = phone.name;
    host.base.post(move |s| {
        s.remote.hide_code();
        s.remote.follow_phones();
        s.toast(&format!("{name} paired"), None, false);
        true
    });
    Json(json!({"token":token})).into_response()
}

impl Host {
    /// Work for the host itself rather than one phone.
    pub(super) fn base(&self) -> &Desktop {
        &self.base
    }

    fn client(self: &Arc<Self>, phone: Uuid) -> Option<Client> {
        let access = self.phones.access_of(phone)?;
        Some(Client {
            phone,
            access,
            desktop: Desktop {
                access: Some(access),
                ..self.base.clone()
            },
            host: self.clone(),
        })
    }

    fn authorize(self: &Arc<Self>, headers: &HeaderMap) -> Option<Client> {
        let token = headers
            .get("authorization")?
            .to_str()
            .ok()?
            .strip_prefix("Bearer ")?;
        self.client(self.phones.authorize(token)?.id)
    }

    async fn issue(&self, phone: Uuid, preview: bool) -> Response {
        let token = secret();
        let mut tickets = self.tickets.lock().await;
        tickets.retain(|t| t.until > now());
        if tickets.len() >= 64 {
            tickets.remove(0);
        }
        tickets.push(Ticket {
            digest: digest(&token),
            until: now() + TICKET_SECONDS,
            phone,
            preview,
        });
        Json(json!({"ticket":token})).into_response()
    }

    /// Browsers can't send headers with a WebSocket, so each socket uses up one ticket.
    pub(super) async fn redeem(self: &Arc<Self>, ticket: &str, preview: bool) -> Option<Client> {
        let key = digest(ticket);
        let mut tickets = self.tickets.lock().await;
        let index = tickets
            .iter()
            .position(|t| t.preview == preview && t.until > now() && t.digest == key)?;
        let phone = tickets.swap_remove(index).phone;
        drop(tickets);
        self.client(phone).filter(|c| !preview || c.access.terminal)
    }
}

async fn session(State(host): State<Arc<Host>>, headers: HeaderMap) -> Json<Value> {
    let phone = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok()?.strip_prefix("Bearer "))
        .and_then(|token| host.phones.authorize(token));
    Json(match phone {
        Some(phone) => {
            json!({"paired":true,"id":phone.id,"name":phone.name,"access":phone.access})
        }
        None => json!({"paired":false}),
    })
}

async fn socket_ticket(State(host): State<Arc<Host>>, headers: HeaderMap) -> Response {
    match host.authorize(&headers) {
        Some(client) => host.issue(client.phone, false).await,
        None => denied(),
    }
}

async fn preview_ticket(State(host): State<Arc<Host>>, headers: HeaderMap) -> Response {
    match host.authorize(&headers).filter(|c| c.access.terminal) {
        Some(client) => host.issue(client.phone, true).await,
        None => denied(),
    }
}

#[derive(Deserialize)]
struct SocketQuery {
    ticket: String,
}

async fn upgrade(
    State(host): State<Arc<Host>>,
    Query(q): Query<SocketQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(client) = host.redeem(&q.ticket, false).await else {
        return denied();
    };
    ws.max_message_size(512 * 1024)
        .max_frame_size(512 * 1024)
        .on_upgrade(move |socket| protocol::socket(client, socket))
}

#[derive(Deserialize)]
struct History {
    cursor: usize,
}

async fn history(
    State(host): State<Arc<Host>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(page): Query<History>,
) -> Response {
    let Some(client) = host.authorize(&headers) else {
        return denied();
    };
    match client.desktop.thread(id, Some(page.cursor)).await {
        Ok(v) => Json(v).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}
