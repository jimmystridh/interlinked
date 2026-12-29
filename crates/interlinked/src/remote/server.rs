use super::{
    digest, protocol, qr, secret, tailnet, wire, Desktop, Grant, Store, ACCESS_SECONDS,
    PAIR_SECONDS,
};
use anyhow::{Context, Result};
use axum::{
    extract::{ws::WebSocketUpgrade, ConnectInfo, DefaultBodyLimit, Path, Query, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Form, Json, Router,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{oneshot, Mutex};
use uuid::Uuid;

const GRANT: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const SUBJECT: &str = "urn:t3:params:oauth:token-type:environment-bootstrap";
const ACCESS: &str = "urn:ietf:params:oauth:token-type:access_token";
const SCOPES: [&str; 2] = ["orchestration:read", "orchestration:operate"];

fn scopes(terminal: bool, source: bool, manage: bool) -> Vec<&'static str> {
    let mut list = SCOPES.to_vec();
    if manage {
        list.push("settings:write");
    }
    if source {
        list.extend([
            "source-control:write",
            "filesystem:read",
            "filesystem:write",
        ]);
    }
    if terminal {
        list.extend(["terminal:read", "terminal:operate", "preview:operate"]);
    }
    list
}

struct Credentials {
    store: Store,
    mobile_attempts: u8,
    pairing: Option<([u8; 32], i64)>,
    tickets: Vec<([u8; 32], i64)>,
    media: Vec<([u8; 32], i64)>,
}

pub(super) struct Host {
    pub source: bool,
    manage: bool,
    pub writes: Mutex<()>,
    pub desktop: Desktop,
    pub shells: super::terminals::Manager,
    pub terminal: bool,
    pub environment: Uuid,
    pub files: super::attachments::Files,
    pub(super) addr: SocketAddr,
    pub(super) tunnels: Arc<tokio::sync::Semaphore>,
    credentials: Mutex<Credentials>,
}

fn now() -> i64 {
    Utc::now().timestamp()
}

pub(super) async fn serve(
    desktop: Desktop,
    addr: SocketAddr,
    store: Store,
    mut stop: oneshot::Receiver<()>,
) -> Result<()> {
    let managed = store.pair_mobile || store.grant.as_ref().is_some_and(|g| g.mobile);
    // Tailscale Serve claims this port for a mobile grant, so one tailnet rule covers either client.
    let listener = if managed && !cfg!(test) {
        None
    } else {
        Some(
            tokio::net::TcpListener::bind(addr)
                .await
                .with_context(|| format!("Cannot listen on {addr}"))?,
        )
    };
    let addr = listener
        .as_ref()
        .map_or(Ok(addr), tokio::net::TcpListener::local_addr)?;
    let site = tokio::select! {
        _=&mut stop=>return Ok(()),
        result=super::mobile::prepare(managed)=>result?,
    };
    let domain = site.as_ref().map(|s| s.domain.clone());
    let code = (store.grant.is_none() && store.bootstrap.is_none()).then(|| {
        if managed {
            format!("{:012}", Uuid::new_v4().as_u128() % 1_000_000_000_000)
        } else {
            secret()
        }
    });
    let pairing = store
        .bootstrap
        .as_ref()
        .map(|b| (b.digest, b.until))
        .or_else(|| code.as_ref().map(|c| (digest(c), now() + PAIR_SECONDS)));
    let host = Arc::new(Host {
        source: store.source(),
        manage: store.grant.as_ref().is_some_and(|g| g.manage),
        writes: Default::default(),
        terminal: store.grant.as_ref().is_some_and(|g| g.terminal)
            || store.bootstrap.as_ref().is_some_and(|b| b.terminal),
        desktop: desktop.clone(),
        shells: Default::default(),
        files: super::attachments::Files::new(
            desktop
                .request(|app| Ok(app.roots.data_dir.clone()))
                .await?,
        ),
        environment: store.environment,
        addr,
        tunnels: Arc::new(tokio::sync::Semaphore::new(32)),
        credentials: Mutex::new(Credentials {
            mobile_attempts: 5,
            store,
            pairing,
            tickets: vec![],
            media: vec![],
        }),
    });
    if host.terminal {
        super::terminals::monitor(&host);
    }
    let app = Router::new()
        .route("/.well-known/t3/environment", get(descriptor))
        .route("/oauth/token", post(exchange))
        .route("/api/auth/session", get(session))
        .route("/api/auth/websocket-ticket", post(ticket))
        .route("/api/auth/websocket-ticket/rpc", post(ticket))
        .route("/api/auth/websocket-ticket/media", post(media_ticket))
        .route("/api/preview-stream/ws", get(super::stream::upgrade))
        .route("/api/preview/tunnel", get(super::tunnel::upgrade))
        .route("/read", get(super::reader::page))
        .route("/api/read", post(super::reader::open))
        .route("/api/read/page", post(super::reader::more))
        .route("/api/read/position", post(super::reader::position))
        .route("/api/orchestration/shell", get(shell))
        .route("/api/orchestration/threads/{id}", get(thread))
        .route("/api/orchestration/threads/{id}/bounded", get(thread))
        .route("/api/orchestration/threads/{id}/history", get(history))
        .route("/api/pull-requests/diff", post(diff))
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
    #[cfg(test)]
    let app = super::mobile::assets(app);
    let mobile = super::mobile::serve(app.clone(), site);
    let app = app.layer(middleware::from_fn_with_state(host.clone(), boundary));
    desktop.post(move |s| {
        s.remote.address = Some(addr);
        s.remote.mobile_url = domain.as_ref().map(|name| format!("https://{name}"));
        if managed {
            s.remote.mobile_code = code.clone();
        }
        let url = code.map(|c| match domain {
            Some(name) => format!("https://{name}/#token={c}"),
            None => format!("http://{addr}/#token={c}"),
        });
        s.remote.qr = url.as_deref().map(qr);
        #[cfg(test)]
        {
            s.remote.pairing_url = url;
        }
        true
    });
    let direct = async {
        let Some(listener) = listener else {
            return std::future::pending().await;
        };
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    };
    tokio::select! {
        biased;
        _ = &mut stop => Ok(()),
        result = mobile => result,
        result = watch_address(addr), if !cfg!(test) => result,
        result = direct => Ok(result?),
        _ = async {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let auth = host.credentials.lock().await;
                if auth.store.grant.as_ref().is_none_or(|g| g.expires <= now())
                    && auth.pairing.is_none_or(|(_, end)| end <= now()) { break; }
            }
        } => anyhow::bail!("Pairing expired. Pair again to reconnect."),
    }
}

async fn watch_address(addr: SocketAddr) -> Result<()> {
    let mut failures = 0;
    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let mut command = tokio::process::Command::from(super::tailscale_command()?);
        let probe = command.args(["ip", "-4"]).kill_on_drop(true).output();
        let address = tokio::time::timeout(Duration::from_secs(5), probe)
            .await
            .ok()
            .and_then(Result::ok)
            .filter(|o| o.status.success())
            .and_then(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .parse::<std::net::Ipv4Addr>()
                    .ok()
            })
            .filter(|ip| tailnet(*ip));
        match address {
            Some(ip) if ip == addr.ip() => failures = 0,
            Some(_) => anyhow::bail!("Tailscale address changed. Reconnecting…"),
            None if failures < 2 => failures += 1,
            None => {
                anyhow::bail!("Waiting for Tailscale. Interlinked will reconnect automatically.")
            }
        }
    }
}

async fn boundary(
    State(host): State<Arc<Host>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let addr = host.addr.to_string();
    let headers = request.headers();
    let allowed = matches!(peer.ip(),std::net::IpAddr::V4(ip) if tailnet(ip))
        || (cfg!(test) && host.addr.ip().is_loopback() && peer.ip().is_loopback());
    if !allowed
        || (cfg!(test) && host.addr.ip() != peer.ip())
        || headers.get("host").is_none_or(|v| v != addr.as_str())
        || headers
            .get("origin")
            .is_some_and(|v| v != format!("http://{addr}").as_str())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert("cache-control", "no-store".parse().unwrap());
    response
}

async fn descriptor(State(host): State<Arc<Host>>) -> Json<Value> {
    Json(wire::descriptor(host.environment))
}

fn denied() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(
            json!({"_tag":"EnvironmentAuthInvalidError","code":"auth_invalid",
        "reason":"invalid_credential","traceId":Uuid::new_v4().to_string()}),
        ),
    )
        .into_response()
}

#[derive(Deserialize)]
struct Exchange {
    grant_type: String,
    subject_token: String,
    subject_token_type: String,
    requested_token_type: String,
    scope: Option<String>,
}

async fn exchange(
    State(host): State<Arc<Host>>,
    headers: HeaderMap,
    Form(form): Form<Exchange>,
) -> Response {
    if form.grant_type != GRANT
        || form.subject_token_type != SUBJECT
        || form.requested_token_type != ACCESS
        || headers.contains_key("dpop")
        || form.scope.is_some_and(|s| {
            !SCOPES
                .iter()
                .all(|scope| s.split_ascii_whitespace().any(|v| v == *scope))
        })
    {
        return denied();
    }
    let mut auth = host.credentials.lock().await;
    let mobile = auth.store.pair_mobile;
    if mobile {
        if auth.mobile_attempts == 0 {
            return denied();
        }
        auth.mobile_attempts -= 1;
    }
    if auth
        .pairing
        .is_none_or(|(key, until)| until <= now() || key != digest(&form.subject_token))
    {
        return denied();
    }
    let token = secret();
    let grant = Grant {
        mobile,
        manage: false,
        source: host.source,
        terminal: host.terminal,
        digest: digest(&token),
        expires: now() + ACCESS_SECONDS,
        session: Uuid::new_v4(),
    };
    let environment = host.environment;
    let result = host
        .desktop
        .request(move |app| {
            let store = Store {
                pair_mobile: false,
                bootstrap: None,
                environment,
                grant: Some(grant),
            };
            store.save(&app.roots.data_dir)?;
            Ok(store)
        })
        .await;
    let Ok(store) = result else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    auth.store = store;
    auth.pairing = None;
    host.desktop.post(|s| {
        s.remote.qr = None;
        s.remote.mobile_code = None;
        s.remote.paired = true;
        s.toast("Phone paired", None, false);
        true
    });
    Json(
        json!({"access_token":token,"issued_token_type":ACCESS,"token_type":"Bearer",
        "expires_in":ACCESS_SECONDS,"scope":scopes(host.terminal,host.source,host.manage).join(" ")}),
    )
    .into_response()
}

impl Credentials {
    fn authorize(&self, headers: &HeaderMap) -> Option<&Grant> {
        let token = headers
            .get("authorization")?
            .to_str()
            .ok()?
            .strip_prefix("Bearer ")?;
        self.store
            .grant
            .as_ref()
            .filter(|g| g.expires > now() && g.digest == digest(token))
    }
}

// T3 treats a permissions array containing only orchestration scopes as a
// legacy grant. Its scopes-only path uses the split-scope marker in auth().
async fn session(State(host): State<Arc<Host>>, headers: HeaderMap) -> Json<Value> {
    let auth = host.credentials.lock().await;
    Json(match auth.authorize(&headers) {
        Some(grant) => {
            json!({"authenticated":true,"auth":wire::auth(),"sessionMethod":"bearer-access-token",
            "sessionId":grant.session.to_string(),"scopes":scopes(host.terminal,host.source,host.manage),"expiresAt":wire::date(grant.expires*1000)})
        }
        None => json!({"authenticated":false,"auth":wire::auth()}),
    })
}

impl Host {
    pub(super) async fn valid_media(&self, ticket: &str) -> bool {
        let auth = self.credentials.lock().await;
        let key = digest(ticket);
        auth.store
            .grant
            .as_ref()
            .is_some_and(|g| g.expires > now() && g.terminal)
            && auth
                .media
                .iter()
                .any(|(hash, expires)| *expires > now() && *hash == key)
    }
}

async fn media_ticket(State(host): State<Arc<Host>>, headers: HeaderMap) -> Response {
    issue_ticket(&host, &headers, true).await
}

async fn ticket(State(host): State<Arc<Host>>, headers: HeaderMap) -> Response {
    issue_ticket(&host, &headers, false).await
}

async fn issue_ticket(host: &Host, headers: &HeaderMap, media: bool) -> Response {
    let mut auth = host.credentials.lock().await;
    if auth.authorize(headers).is_none() || (media && !host.terminal) {
        return denied();
    }
    let token = secret();
    let until = now() + if media { 300 } else { 30 };
    let tickets = if media {
        &mut auth.media
    } else {
        &mut auth.tickets
    };
    tickets.retain(|(_, expires)| *expires > now());
    if tickets.len() >= 16 {
        tickets.remove(0);
    }
    tickets.push((digest(&token), until));
    Json(json!({"ticket":token,"expiresAt":wire::date(until*1000)})).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SocketQuery {
    ws_ticket: Option<String>,
    orchestration_protocol: Option<String>,
}

async fn upgrade(
    State(host): State<Arc<Host>>,
    Query(q): Query<SocketQuery>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if q.orchestration_protocol.is_some_and(|v| v != "2") {
        return StatusCode::UPGRADE_REQUIRED.into_response();
    }
    {
        let mut auth = host.credentials.lock().await;
        if let Some(ticket) = q.ws_ticket {
            let token = digest(&ticket);
            let Some(index) = auth
                .tickets
                .iter()
                .position(|(key, end)| *key == token && *end > now())
            else {
                return denied();
            };
            auth.tickets.swap_remove(index);
        } else if auth.authorize(&headers).is_none() {
            return denied();
        }
        if auth.store.grant.as_ref().is_none_or(|g| g.expires <= now()) {
            return denied();
        }
    }
    ws.max_message_size(512 * 1024)
        .max_frame_size(512 * 1024)
        .on_upgrade(move |socket| protocol::socket(host, socket))
}

async fn diff(
    State(host): State<Arc<Host>>,
    headers: HeaderMap,
    Json(input): Json<Value>,
) -> Response {
    if !host.source || host.credentials.lock().await.authorize(&headers).is_none() {
        return denied();
    }
    match super::source::command(&host, "pullRequests.diff", &input).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"_tag":"PullRequestOperationError","message":e.to_string()})),
        )
            .into_response(),
    }
}
async fn shell(State(host): State<Arc<Host>>, headers: HeaderMap) -> Response {
    if host.credentials.lock().await.authorize(&headers).is_none() {
        return denied();
    }
    match host.desktop.shell().await {
        Ok(v) => Json(v).into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn thread(
    State(host): State<Arc<Host>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if host.credentials.lock().await.authorize(&headers).is_none() {
        return denied();
    }
    match host.desktop.thread(id, None).await {
        Ok(v) => Json(v).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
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
    if host.credentials.lock().await.authorize(&headers).is_none() {
        return denied();
    }
    match host.desktop.thread(id, Some(page.cursor)).await {
        Ok(v) => Json(v).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}
