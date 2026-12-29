//! An app-server has a single reader. Install routes before writing turn/start.
use super::*;
use codex_sdk_rs::{
    ApprovalDecision, ApprovalRequest, ApprovalResponse, AsyncThread, AsyncTurnHandle,
    Notification, ThreadUnsubscribeStatus,
};
use futures_util::future::join_all;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Mutex, Weak};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

type Routes = Arc<Mutex<Table>>;

pub(super) const STOP_GRACE: Duration = Duration::from_millis(500);

#[derive(Default)]
struct Table {
    roots: HashSet<String>,
    routes: HashMap<String, Route>,
    closing: HashMap<String, oneshot::Sender<()>>,
    unconfirmed: HashSet<String>,
    retired: VecDeque<(String, String)>,
    early: VecDeque<Notification>,
    dead: bool,
}

#[derive(Clone)]
struct PendingStart {
    events: mpsc::Sender<Notification>,
    confirmed: watch::Receiver<Option<String>>,
}

#[derive(Clone)]
struct Route {
    root: String,
    turn: Option<String>,
    starting: bool,
    confirmation: Option<PendingStart>,
    mode: Mode,
    ui: watch::Receiver<Option<Channel>>,
    events: mpsc::Sender<Notification>,
    requests: watch::Sender<usize>,
}

struct PendingRequest(watch::Sender<usize>);

struct ChildRun {
    agent: BackgroundAgent,
    turn: Option<String>,
}

impl ChildRun {
    fn new(id: String, description: &str) -> Self {
        Self {
            agent: BackgroundAgent {
                id,
                description: description.into(),
                ..Default::default()
            },
            turn: None,
        }
    }

    fn bind(&mut self, root: &str, table: &Table) {
        let current = table
            .routes
            .get(&self.agent.id)
            .filter(|route| route.root == root && self.agent.id != root)
            .and_then(|route| route.turn.as_ref())
            .filter(|turn| !turn.is_empty());
        if self.turn.as_ref() != current {
            if self.turn.is_some() {
                self.agent.recent.clear();
                self.agent.detail.clear();
            }
            self.turn = current.cloned();
            self.agent.stop = current.map(|_| AgentStop::ready());
            self.agent.message = current.map(|_| AgentMessage::ready());
        }
    }

    fn begin_message(
        &mut self,
        root: &str,
        table: &Table,
        token: Uuid,
    ) -> Option<(String, String)> {
        self.bind(root, table);
        let turn = self.turn.clone()?;
        self.agent
            .begin_message(token)
            .then(|| (self.agent.id.clone(), turn))
    }

    fn begin_stop(&mut self, root: &str, table: &Table, token: Uuid) -> Option<(String, String)> {
        self.bind(root, table);
        if self.agent.stop.and_then(AgentStop::token) != Some(token) {
            return None;
        }
        let turn = self.turn.clone()?;
        self.agent.stop = Some(AgentStop::Stopping(token));
        Some((self.agent.id.clone(), turn))
    }
}

impl Drop for PendingRequest {
    fn drop(&mut self) {
        self.0.send_modify(|count| *count -= 1);
    }
}

fn children(event: &Notification) -> Vec<String> {
    if event.method != "item/completed" && event.method != "item/started" {
        return vec![];
    }
    let params = event.payload.params();
    let item = &params["item"];
    if item["type"] != "collabAgentToolCall"
        || item["status"] == "failed"
        || !matches!(
            item["tool"].as_str(),
            Some("spawnAgent" | "sendInput" | "resumeAgent")
        )
    {
        return vec![];
    }
    item["receiverThreadIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().filter(|s| !s.is_empty()).map(String::from))
        .collect()
}

impl Table {
    fn observe(&mut self, ev: Option<&Notification>) {
        let Some(ev) = ev else {
            self.dead = true;
            self.routes.clear();
            self.closing.clear();
            return;
        };
        if ev.method == "thread/started" {
            let p = ev.payload.params();
            let t = &p["thread"];
            if let (Some(id), Some(parent)) = (
                t["id"].as_str(),
                t["parentThreadId"].as_str().or_else(|| {
                    t["source"]["subAgent"]["thread_spawn"]["parent_thread_id"].as_str()
                }),
            ) {
                self.register(parent, id);
            }
        }
        let Some(id) = ev.thread_id() else { return };
        if ev.method == "thread/closed" {
            if let Some(tx) = self.closing.remove(id) {
                let _ = tx.send(());
            }
        }
        let Some(route) = self.routes.get_mut(id) else {
            if ev.turn_id().is_some() && !self.roots.contains(id) && !self.routes.is_empty() {
                if self.early.len() == 256 {
                    self.early.pop_front();
                }
                self.early.push_back(ev.clone());
            }
            return;
        };
        if route.ui.borrow().is_none() && route.turn.is_none() && ev.method != "turn/started" {
            if ev.method == "thread/closed" && route.root == id {
                self.routes.retain(|_, r| r.root != id);
            }
            return;
        }
        if let Some(turn) = ev.turn_id() {
            // turn/start is authoritative. A previous turn can still publish
            // items here. Replay through the normal filters once the ID is known.
            if let Some(start) = &route.confirmation {
                if start.events.try_send(ev.clone()).is_err() {
                    let key = route.root.clone();
                    self.routes.retain(|_, r| r.root != key);
                }
                return;
            }
            if self.retired.contains(&(id.into(), turn.into())) {
                // A background tool can finish after its parent. It may clear
                // outstanding work but must never bind a turn or register children.
                if ev.method == "item/completed" && route.events.try_send(ev.clone()).is_err() {
                    let key = route.root.clone();
                    self.routes.retain(|_, r| r.root != key);
                }
                return;
            }
            if route.turn.is_none() && (route.starting || ev.method == "turn/started") {
                route.turn = Some(turn.into());
            }
            if route.turn.as_deref() != Some(turn) {
                return;
            }
        }
        if route.events.try_send(ev.clone()).is_err() {
            let key = route.root.clone();
            self.routes.retain(|_, r| r.root != key);
            return;
        }
        for child in children(ev) {
            self.register(id, &child);
        }
    }

    fn register(&mut self, parent: &str, id: &str) {
        if self.roots.contains(id) || self.routes.contains_key(id) {
            return;
        }
        if let Some(from) = self.routes.get(parent) {
            self.routes.insert(
                id.into(),
                Route {
                    turn: None,
                    starting: true,
                    confirmation: None,
                    ..from.clone()
                },
            );
            let mut early = std::mem::take(&mut self.early);
            while let Some(event) = early.pop_front() {
                if event.thread_id() == Some(id) {
                    self.observe(Some(&event));
                } else {
                    self.early.push_back(event);
                }
            }
        }
    }

    fn approval(&mut self, request: &ApprovalRequest) -> Option<(String, Route, PendingRequest)> {
        let (thread, turn) = match request {
            ApprovalRequest::Command(v) => (&v.thread_id, Some(&v.turn_id)),
            ApprovalRequest::FileChange(v) => (&v.thread_id, Some(&v.turn_id)),
            ApprovalRequest::Permissions(v) => (&v.thread_id, Some(&v.turn_id)),
            ApprovalRequest::UserInput(v) => (&v.thread_id, Some(&v.turn_id)),
            ApprovalRequest::Elicitation(v) => (&v.thread_id, v.turn_id.as_ref()),
            _ => return None,
        };
        let route = self.routes.get_mut(thread)?;
        if let Some(turn) = turn {
            if self.retired.contains(&(thread.clone(), turn.clone())) {
                return None;
            }
            if route.confirmation.is_none() && route.starting && route.turn.is_none() {
                route.turn = Some(turn.clone())
            }
            if route.confirmation.is_none() && route.turn.as_ref() != Some(turn) {
                return None;
            }
        } else if route.turn.is_none() {
            return None;
        }
        let mut target = route.clone();
        target.turn = turn.cloned().or_else(|| route.turn.clone());
        route.requests.send_modify(|count| *count += 1);
        Some((
            thread.clone(),
            target,
            PendingRequest(route.requests.clone()),
        ))
    }
}

async fn answer(
    target: Option<(String, Route, PendingRequest)>,
    request: ApprovalRequest,
) -> ApprovalResponse {
    let Some((id, mut r, _pending)) = target else {
        return ApprovalResponse::Decline;
    };
    if let Some(mut confirmation) = r.confirmation.take() {
        let Ok(bound) = confirmation.confirmed.wait_for(Option::is_some).await else {
            return ApprovalResponse::Decline;
        };
        if *bound != r.turn {
            return ApprovalResponse::Decline;
        }
    }
    let ui = {
        let Ok(ready) = r.ui.wait_for(Option::is_some).await else {
            return ApprovalResponse::Decline;
        };
        ready.clone().unwrap()
    };
    if *ui.stop.borrow() {
        return ApprovalResponse::Decline;
    }
    match (r.mode, request) {
        (Mode::Full, ApprovalRequest::Command(_) | ApprovalRequest::FileChange(_)) => {
            ApprovalResponse::Decision(ApprovalDecision::Accept)
        }
        (Mode::Full, ApprovalRequest::Permissions(p)) => ApprovalResponse::Permissions {
            permissions: p.permissions,
            scope: codex_sdk_rs::PermissionGrantScope::Turn,
        },
        (Mode::Edits, ApprovalRequest::FileChange(c)) if c.grant_root.is_none() => {
            ApprovalResponse::Decision(ApprovalDecision::Accept)
        }
        (_, request) => ui.review(&id, request).await,
    }
}

struct Server {
    id: Uuid,
    client: AsyncCodex,
    routes: Routes,
    share: bool,
    shutdown: tokio::sync::OnceCell<()>,
    pid: Option<u32>,
}
type Cell = tokio::sync::OnceCell<Server>;
static POOL: OnceLock<Mutex<HashMap<[u8; 32], Weak<Cell>>>> = OnceLock::new();

impl Server {
    async fn start(req: &Request, probe: bool) -> Result<Self> {
        let routes = Routes::default();
        let table = routes.clone();
        let config = CodexConfig {
            config_overrides: req
                .servers
                .iter()
                .map(crate::mcp::Server::codex)
                .chain(crate::mcp::catalog::codex_skills(&req.hidden_skills))
                .collect(),
            codex_bin: Some(req.binary.clone()),
            cwd: Some(req.cwd.clone().into()),
            env: [
                ("PATH".into(), req.path.clone()),
                ("CODEX_HOME".into(), req.home.clone().into()),
            ]
            .into(),
            client_name: "interlinked".into(),
            client_title: "Interlinked".into(),
            ..Default::default()
        }
        .with_async_approval_handler(move |request| {
            let target = table.lock().unwrap().approval(&request);
            async move { Ok(answer(target, request).await) }
        });
        let client = AsyncCodex::new(config);
        let table = routes.clone();
        client
            .observe(move |event| table.lock().unwrap().observe(event))
            .await?;
        let pid = client.process_id().await;
        let share = probe
            && matches!(
                timeout(
                    Duration::from_secs(2),
                    client.unsubscribe_thread(&Uuid::new_v4().to_string())
                )
                .await,
                Ok(Ok(_))
            );
        Ok(Self {
            id: Uuid::new_v4(),
            client,
            routes,
            share,
            shutdown: Default::default(),
            pid,
        })
    }

    async fn stop(&self) {
        self.shutdown
            .get_or_init(|| async {
                let _ = self.client.close().await;
            })
            .await;
    }

    async fn unload(&self, thread: &str) -> bool {
        let (tx, rx) = oneshot::channel();
        self.routes
            .lock()
            .unwrap()
            .closing
            .insert(thread.into(), tx);
        let result = match self.client.unsubscribe_thread(thread).await {
            Ok(ThreadUnsubscribeStatus::Unsubscribed) => rx.await.is_ok(),
            Ok(ThreadUnsubscribeStatus::NotLoaded | ThreadUnsubscribeStatus::NotSubscribed) => true,
            Err(_) => false,
        };
        self.routes.lock().unwrap().closing.remove(thread);
        result
    }
}

pub(super) struct Connection {
    server: Arc<Cell>,
    thread: AsyncThread,
    children: HashSet<String>,
    dormant: Option<Dormant>,
}

struct Dormant {
    requests: watch::Receiver<usize>,
    gate: watch::Sender<Option<Channel>>,
    events: mpsc::Receiver<Notification>,
}

fn policy(mode: Mode) -> (Sandbox, ApprovalMode) {
    match mode {
        Mode::ReadOnly => (Sandbox::ReadOnly, ApprovalMode::DenyAll),
        Mode::Supervised | Mode::Edits => (Sandbox::WorkspaceWrite, ApprovalMode::User),
        Mode::Full => (Sandbox::FullAccess, ApprovalMode::DenyAll),
        Mode::Auto => (Sandbox::WorkspaceWrite, ApprovalMode::AutoReview),
    }
}

impl Connection {
    fn server(&self) -> &Server {
        self.server.get().unwrap()
    }
    pub(super) fn id(&self) -> &str {
        &self.thread.id
    }
    pub(super) fn runtime(&self) -> Uuid {
        self.server().id
    }
    pub(super) fn pid(&self) -> Option<u32> {
        self.server().pid
    }
    pub(super) fn alive(&self) -> bool {
        let table = self.server().routes.lock().unwrap();
        !table.dead && (self.dormant.is_none() || table.routes.contains_key(&self.thread.id))
    }

    pub(super) async fn open(req: &Request, pool: Option<[u8; 32]>) -> Result<Self> {
        let mut cell = if let Some(key) = pool {
            let mut cells = POOL.get_or_init(Default::default).lock().unwrap();
            cells.retain(|_, weak| weak.strong_count() > 0);
            let slot = cells.entry(key).or_default();
            slot.upgrade()
                .filter(|s| s.get().is_none_or(|v| !v.routes.lock().unwrap().dead))
                .unwrap_or_else(|| {
                    let s = Arc::new(Cell::new());
                    *slot = Arc::downgrade(&s);
                    s
                })
        } else {
            Arc::new(Cell::new())
        };
        let server = cell
            .get_or_try_init(|| Server::start(req, pool.is_some()))
            .await?;
        if pool.is_some() && !server.share && Arc::strong_count(&cell) > 1 {
            cell = Arc::new(Cell::new_with(Some(Server::start(req, false).await?)));
        }
        let server = cell.get().unwrap();
        let client = &server.client;
        let (sandbox, approval) = policy(req.mode);
        let thread = if let Some(parent) = &req.fork {
            client
                .thread_fork_with(
                    parent,
                    &codex_sdk_rs::ThreadForkOptions {
                        cwd: Some(req.cwd.clone()),
                        model: req.choice.model(),
                        sandbox: Some(sandbox),
                        approval_mode: Some(approval),
                        include_turns: Some(false),
                        ..Default::default()
                    },
                )
                .await
                .context("Codex could not fork this thread")?
        } else if req.new_session {
            client
                .thread_start_with(&ThreadStartOptions {
                    cwd: Some(req.cwd.clone()),
                    model: req.choice.model(),
                    sandbox: Some(sandbox),
                    approval_mode: approval,
                    ..Default::default()
                })
                .await
                .context("Codex could not start a session")?
        } else {
            client
                .thread_resume_with(
                    &req.id,
                    &ThreadResumeOptions {
                        cwd: Some(req.cwd.clone()),
                        model: req.choice.model(),
                        sandbox: Some(sandbox),
                        approval_mode: Some(approval),
                        include_turns: Some(false),
                        ..Default::default()
                    },
                )
                .await
                .context("Codex could not resume this session")?
        };
        ensure!(
            !thread.id.is_empty() && (req.new_session || thread.id == req.id),
            "Codex returned a different thread"
        );
        ensure!(
            req.fork.as_ref() != Some(&thread.id),
            "Codex returned the parent instead of a fork"
        );
        ensure!(
            server
                .routes
                .lock()
                .unwrap()
                .roots
                .insert(thread.id.clone()),
            "Codex thread already loaded"
        );
        Ok(Self {
            server: cell,
            thread,
            children: HashSet::new(),
            dormant: None,
        })
    }

    pub(super) async fn close(self) {
        let root = self.thread.id.clone();
        let server = self.server();
        server
            .routes
            .lock()
            .unwrap()
            .routes
            .retain(|_, r| r.root != root);
        let shared = {
            let mut pool = POOL.get_or_init(Default::default).lock().unwrap();
            let shared = Arc::strong_count(&self.server) > 1;
            if !shared {
                pool.retain(|_, s| !s.ptr_eq(&Arc::downgrade(&self.server)));
            }
            shared
        };
        if shared {
            self.unload_shared(&root).await;
        }
        server.routes.lock().unwrap().roots.remove(&root);
        if let Some(cell) = Arc::into_inner(self.server) {
            cell.get().unwrap().stop().await;
        }
    }

    async fn unload_shared(&self, root: &str) {
        let server = self.server();
        let mut unloads = join_all(
            std::iter::once(root)
                .chain(self.children.iter().map(String::as_str))
                .map(|id| server.unload(id)),
        );
        let mut pending = match timeout(INTERRUPT_WAIT, &mut unloads).await {
            Ok(results) if results.iter().all(|closed| *closed) => return,
            Ok(_) => false,
            Err(_) => true,
        };
        // Quarantine the server. Keep listening for the original confirmations:
        // a second unsubscribe cannot prove that the first one finished.
        POOL.get()
            .unwrap()
            .lock()
            .unwrap()
            .retain(|_, s| !s.ptr_eq(&Arc::downgrade(&self.server)));
        server
            .routes
            .lock()
            .unwrap()
            .unconfirmed
            .insert(root.to_owned());
        loop {
            let draining = server.routes.lock().unwrap().unconfirmed.len();
            if Arc::strong_count(&self.server) <= draining {
                server.stop().await;
                break;
            }
            if server.routes.lock().unwrap().dead {
                break;
            }
            tokio::select! {
                results = &mut unloads, if pending => {
                    if results.into_iter().all(|closed| closed) {
                        break;
                    }
                    pending = false;
                }
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
        server.routes.lock().unwrap().unconfirmed.remove(root);
    }

    pub(super) async fn execute(&mut self, req: &mut Request, ui: &Channel) -> Result<()> {
        let id = self.thread.id.clone();
        if req.compact {
            return compact_codex(&self.thread, ui).await;
        }
        if req.new_session {
            ui.send(Update::Bound(id.clone()));
        }
        let Some(input) = codex_input(
            &self.thread,
            ui,
            &req.prompt,
            &req.draft,
            req.transfer,
            &req.ledger,
        )
        .await?
        else {
            return Ok(());
        };
        let (sandbox, approval) = policy(req.mode);
        let mut options = TurnOptions {
            approval_mode: Some(approval),
            sandbox: Some(sandbox),
            model: req.choice.model(),
            service_tier: req.choice.tier.clone(),
            effort: req
                .choice
                .effort
                .clone()
                .map(serde_json::Value::String)
                .map(serde_json::from_value)
                .transpose()?,
            ..Default::default()
        };
        // The app-server remembers the previous mode. Explicitly leave Plan on normal turns.
        if let Some(model) = options.model.clone().or_else(|| self.thread.model.clone()) {
            use codex_sdk_rs::{CollaborationMode, CollaborationSettings};
            let settings = CollaborationSettings {
                model,
                reasoning_effort: options.effort.clone(),
            };
            options.collaboration_mode = Some(if req.draft.plan {
                CollaborationMode::Plan(settings)
            } else {
                CollaborationMode::Default(settings)
            });
        }
        let mut route = self.route(req.mode, ui)?;
        let result = self
            .turns(
                &options,
                &mut req.commands,
                ui,
                &mut route,
                Some(input),
                req.new_session,
            )
            .await;
        self.complete(result, route, ui).await
    }

    fn route(&mut self, mode: Mode, ui: &Channel) -> Result<Dormant> {
        let id = self.thread.id.clone();
        let (events, rx) = mpsc::channel(2048);
        let (gate, channel) = watch::channel(Some(ui.clone()));
        let (requests, count) = watch::channel(0);
        let route = Route {
            requests,
            events,
            mode,
            ui: channel,
            root: id.clone(),
            turn: None,
            starting: false,
            confirmation: None,
        };
        let mut table = self.server().routes.lock().unwrap();
        ensure!(
            !table.dead && (self.dormant.is_none() || table.routes.contains_key(&id)),
            "Codex disconnected before the send"
        );
        ensure!(
            !self.awakened(),
            "Native work just started. Wait for the Session to reconnect."
        );
        table.routes.retain(|_, r| r.root != id);
        table.routes.insert(id.clone(), route);
        for child in &self.children {
            table.register(&id, child);
        }
        Ok(Dormant {
            requests: count,
            gate,
            events: rx,
        })
    }
    pub(super) fn awakened(&self) -> bool {
        self.dormant.as_ref().is_some_and(|p| !p.events.is_empty())
    }
    pub(super) async fn resume_activity(
        &mut self,
        ui: &Channel,
        mut commands: tokio::sync::mpsc::UnboundedReceiver<TurnCommand>,
    ) -> Result<()> {
        let mut pending = self.dormant.take().context("No native activity")?;
        pending.gate.send_replace(Some(ui.clone()));
        let result = self
            .turns(
                &TurnOptions::default(),
                &mut commands,
                ui,
                &mut pending,
                None,
                false,
            )
            .await;
        self.complete(result, pending, ui).await
    }

    async fn complete(&mut self, result: Result<()>, route: Dormant, ui: &Channel) -> Result<()> {
        let parked = result.is_ok() && !*ui.stop.borrow();
        let id = self.thread.id.clone();
        let table = self.server().routes.clone();
        let mut interrupts = vec![];
        {
            let mut table = table.lock().unwrap();
            table.routes.retain(|thread, r| {
                if r.root != id {
                    return true;
                }
                if thread != &id {
                    self.children.insert(thread.clone());
                }
                if parked {
                    return true;
                }
                if let Some(turn) = &r.turn {
                    interrupts.push((thread.clone(), turn.clone()))
                }
                false
            });
        }
        if parked {
            self.dormant = Some(route);
        }
        if !interrupts.is_empty() {
            // A child can be waiting on its parent (or vice versa). Dispatch every
            // live interrupt before waiting for any acknowledgment.
            let client = &self.server().client;
            let requests = interrupts
                .iter()
                .map(|(thread, turn)| client.interrupt_turn(thread, turn));
            let _ = timeout(STOP_GRACE, join_all(requests)).await;
        }
        result
    }

    async fn steer(active: &AsyncTurnHandle, text: String, ui: &Channel) -> Result<()> {
        tokio::select! {
            biased;
            _ = ui.stopped() => bail!("Steering unconfirmed. Check the Session."),
            result = timeout(Duration::from_secs(10), active.steer(text)) => {
                result.context("Steering timed out")??;
                Ok(())
            }
        }
    }

    async fn turns(
        &self,
        options: &TurnOptions,
        commands: &mut tokio::sync::mpsc::UnboundedReceiver<TurnCommand>,
        ui: &Channel,
        route: &mut Dormant,
        input: Option<Vec<codex_sdk_rs::InputItem>>,
        new_session: bool,
    ) -> Result<()> {
        let Dormant {
            events,
            gate,
            requests,
        } = route;
        let thread = &self.thread;
        let table = &self.server().routes;
        let start = |input: Vec<codex_sdk_rs::InputItem>| async {
            let (confirmed, confirmation) = watch::channel(None);
            let (events, mut early) = mpsc::channel(2048);
            {
                let mut routes = table.lock().unwrap();
                let r = routes
                    .routes
                    .get_mut(&thread.id)
                    .context("Codex disconnected")?;
                ensure!(
                    r.turn.is_none(),
                    "Native work just started. Wait for the Session to reconnect."
                );
                r.confirmation = Some(PendingStart {
                    events,
                    confirmed: confirmation,
                });
            }
            let start = thread.turn_with(input, options);
            tokio::pin!(start);
            let turn = tokio::select! {
                result=&mut start=>result?,
                _=ui.stopped()=>timeout(STOP_GRACE,&mut start).await.context("Codex did not acknowledge the interrupted turn")??,
            };
            drop(turn.stream()?);
            {
                let mut routes = table.lock().unwrap();
                let r = routes
                    .routes
                    .get_mut(&thread.id)
                    .context("Codex disconnected")?;
                ensure!(
                    r.turn.as_ref().is_none_or(|t| t == &turn.id),
                    "Mismatched Codex turn"
                );
                r.confirmation = None;
                r.turn = Some(turn.id.clone());
                while let Ok(event) = early.try_recv() {
                    routes.observe(Some(&event));
                }
                ensure!(
                    routes.routes.contains_key(&thread.id),
                    "Codex disconnected during turn start"
                );
                confirmed.send_replace(Some(turn.id.clone()));
            }
            ui.send(Update::Foreground(turn.id.clone()));
            Ok::<_, anyhow::Error>(turn)
        };
        let native_activity = input.is_none();
        let mut first = native_activity;
        let mut automatic = None;
        let mut turn = if let Some(input) = input {
            Some(start(input).await?)
        } else {
            None
        };
        if !new_session {
            ui.send(Update::Bound(thread.id.clone()));
        }
        ui.working("Working");
        let mut summary = String::new();
        let mut questions = tokio::task::JoinSet::<Option<String>>::new();
        let mut pending = BTreeMap::<String, ChildRun>::new();
        let mut stops = futures_util::stream::FuturesUnordered::new();
        let mut messages = futures_util::stream::FuturesUnordered::new();
        let mut results = HashMap::<String, String>::new();
        let mut outstanding = BTreeMap::<(String, String, String), BackgroundAgent>::new();
        let mut sampled = HashMap::new();
        let mut launches = HashSet::new();
        let mut last = AgentActivity::default();
        loop {
            if !pending.is_empty() {
                let routes = table.lock().unwrap();
                for child in pending.values_mut() {
                    child.bind(&thread.id, &routes);
                }
            }
            let next = AgentActivity {
                waiting: turn.is_none() && automatic.is_none(),
                running: pending
                    .values()
                    .map(|child| &child.agent)
                    .chain(outstanding.values())
                    .cloned()
                    .collect(),
            };
            if next != last {
                last = next.clone();
                ui.send(Update::Agents(next));
            }
            if !first
                && turn.is_none()
                && automatic.is_none()
                && pending.is_empty()
                && outstanding.is_empty()
                && questions.is_empty()
            {
                let mut routes = table.lock().unwrap();
                if events.is_empty() && *requests.borrow() == 0 {
                    ensure!(
                        !routes.dead && routes.routes.contains_key(&thread.id),
                        "Codex disconnected before settlement"
                    );
                    for r in routes.routes.values_mut().filter(|r| r.root == thread.id) {
                        r.starting = false;
                    }
                    gate.send_replace(None);
                    return Ok(());
                }
            }
            let event = tokio::select! {
                biased;
                _=ui.stopped()=>return Ok(()),
                Some((token,accepted)) = futures_util::StreamExt::next(&mut messages), if !messages.is_empty() => {
                    for child in pending.values_mut() {
                        child.agent.receipt(token, accepted);
                    }
                    continue;
                }
                Some(token) = futures_util::StreamExt::next(&mut stops), if !stops.is_empty() => {
                    for stop in pending.values_mut().filter_map(|child| child.agent.stop.as_mut()) {
                        stop.unconfirmed(token);
                    }
                    continue;
                }
                Some(reply)=questions.join_next(), if !questions.is_empty()=>{
                    if let (Some(text),Some(active))=(reply?,turn.as_ref()){
                        match Self::steer(active,text,ui).await{
                            Ok(())=>ui.working("Answer sent"),
                            _=>ui.working("Could not confirm answer. Check the conversation."),
                        }
                    }
                    continue;
                }
                Ok(()) = requests.changed() => continue,
                event=events.recv()=>event.context("Codex disconnected before completing the turn")?,
                Some(command)=commands.recv()=>{
                    let text = match command {
                        TurnCommand::MessageAgent(token, text) => {
                            if text.trim().is_empty() {continue}
                            let target = {
                                let routes = table.lock().unwrap();
                                pending.values_mut().find_map(|run| run.begin_message(&thread.id, &routes, token))
                            };
                            let Some((child, turn_id)) = target else { continue };
                            let client = &self.server().client;
                            messages.push(async move {
                                let result = timeout(Duration::from_secs(10),client.steer_turn(&child,&turn_id,text)).await;
                                (token, matches!(result, Ok(Ok(reply)) if reply.turn_id==turn_id))
                            });
                            continue;
                        }
                        TurnCommand::StopAgent(token) => {
                            let target = {
                                let routes = table.lock().unwrap();
                                pending.values_mut().find_map(|run| run.begin_stop(&thread.id, &routes, token))
                                };
                            let Some((child, turn_id)) = target else { continue };
                            let client = &self.server().client;
                            stops.push(agent_stop::watch(token, async move {
                                client.interrupt_turn(&child, &turn_id).await
                            }));
                            continue;
                        }
                        TurnCommand::Steer(text) => text,
                        TurnCommand::SetPermissions { .. } => continue,
                    };
                    if native_activity || automatic.is_some(){ui.send(Update::Steered(Err("Wait for the native response before sending.".into())));continue}
                    if let Some(active)=&turn{
                        let result=Self::steer(active,text,ui).await;
                        ui.send(Update::Steered(result.map_err(|e|e.to_string())));
                    }else{
                        match start(vec![codex_sdk_rs::InputItem::text(text)]).await {
                            Ok(active)=>{turn=Some(active);ui.send(Update::Steered(Ok(())));}
                            Err(e)=>{ui.send(Update::Steered(Err("Follow-up unconfirmed. Check the Session.".into())));return Err(e)}
                        }
                    }
                    continue;
                }
            };
            first = false;
            let origin = event.thread_id().unwrap_or_default().to_owned();
            let native = event.turn_id().unwrap_or_default().to_owned();
            if event.method == "thread/closed" {
                if origin != thread.id
                    && pending.get(&origin).is_some_and(|run| {
                        matches!(
                            run.agent.stop,
                            Some(AgentStop::Stopping(_) | AgentStop::Unconfirmed(_))
                        )
                    })
                {
                    pending.remove(&origin);
                    results.remove(&origin);
                    outstanding.retain(|(id, _, _), _| id != &origin);
                    table.lock().unwrap().routes.remove(&origin);
                    continue;
                }
                if origin != thread.id && !pending.contains_key(&origin) {
                    continue;
                }
                bail!("Codex closed a thread before its work settled")
            }
            if event.method == "turn/completed" {
                let mut t = table.lock().unwrap();
                let pair = (origin.clone(), native.clone());
                if t.retired.contains(&pair) {
                    continue;
                }
                if t.retired.len() == 2048 {
                    t.retired.pop_front();
                }
                t.retired.push_back(pair);
                if let Some(route) = t.routes.get_mut(&origin) {
                    route.turn = None;
                    route.starting = false;
                }
            }
            let params = event.payload.params();
            if matches!(
                event.method.as_str(),
                "item/commandExecution/outputDelta" | "item/mcpToolCall/progress"
            ) {
                if let (Some(id), Some(text)) = (
                    params["itemId"].as_str(),
                    params["delta"]
                        .as_str()
                        .or_else(|| params["message"].as_str()),
                ) {
                    let key = (origin.clone(), native.clone(), id.into());
                    if let Some(task) = outstanding.get_mut(&key) {
                        let now = std::time::Instant::now();
                        if sampled.get(&key).is_none_or(|last| {
                            now.duration_since(*last) >= Duration::from_millis(500)
                        }) {
                            sampled.insert(key, now);
                            task.note(text);
                            if let Some(child) = pending.get_mut(&origin) {
                                child.agent.note(text);
                            }
                        }
                    }
                }
            }
            let item = &params["item"];
            let label = item["command"]
                .as_str()
                .or_else(|| item["tool"].as_str())
                .or_else(|| item["path"].as_str())
                .unwrap_or_default();
            if let Some(item_id) = item["id"].as_str() {
                let key = (origin.clone(), native.clone(), item_id.to_string());
                if event.method == "item/started"
                    && (matches!(
                        item["type"].as_str(),
                        Some("dynamicToolCall" | "mcpToolCall")
                    ) || (item["type"] == "commandExecution" && item["processId"].is_string()))
                {
                    outstanding.insert(
                        key,
                        BackgroundAgent {
                            id: format!("{origin}/{native}/{item_id}"),
                            description: if item["type"] == "commandExecution" {
                                "Command"
                            } else {
                                "Tool call"
                            }
                            .into(),
                            detail: label.chars().take(500).collect(),
                            is_task: true,
                            ..Default::default()
                        },
                    );
                } else if event.method == "item/completed" {
                    sampled.remove(&key);
                    outstanding.remove(&key);
                    if !turn.as_ref().is_some_and(|active| active.id == native)
                        && table
                            .lock()
                            .unwrap()
                            .retired
                            .contains(&(origin.clone(), native.clone()))
                    {
                        continue;
                    }
                }
            }
            for child in children(&event) {
                if !launches.insert((
                    origin.clone(),
                    native.clone(),
                    item["id"].as_str().unwrap_or("").to_string(),
                    child.clone(),
                )) {
                    continue;
                }
                if child != thread.id
                    && table
                        .lock()
                        .unwrap()
                        .routes
                        .get(&child)
                        .is_some_and(|r| r.root == thread.id)
                {
                    pending
                        .entry(child.clone())
                        .or_insert_with(|| ChildRun::new(child, "Background review"));
                }
            }
            if origin != thread.id {
                if native.is_empty() {
                    continue;
                }
                let work = &mut pending
                    .entry(origin.clone())
                    .or_insert_with(|| ChildRun::new(origin.clone(), "Background agent"))
                    .agent;
                match event.payload {
                    NotificationPayload::AgentMessageDelta(d) => {
                        let text = results.entry(origin).or_default();
                        if text.len() < 262144 {
                            let prior = text.len();
                            text.push_str(&d.delta);
                            if prior == 0 || prior / 256 != text.len() / 256 {
                                let start =
                                    text.floor_char_boundary(text.len().saturating_sub(600));
                                work.detail = text[start..].to_string();
                            }
                        }
                    }
                    NotificationPayload::ItemStarted(item) => {
                        let kind = item.item.kind().unwrap_or("Working");
                        work.detail = if label.is_empty() {
                            kind.to_owned()
                        } else {
                            label.chars().take(500).collect()
                        };
                        if !label.is_empty() {
                            work.note(label);
                        }
                    }
                    NotificationPayload::ItemCompleted(item) => {
                        if let ThreadItem::AgentMessage(m) = item.item {
                            work.note(&m.text);
                            results.insert(origin, m.text);
                        } else if let Some(output) = params["item"]["aggregatedOutput"].as_str() {
                            work.note(output);
                        }
                    }
                    NotificationPayload::TurnCompleted(done) => {
                        pending.remove(&origin);
                        if done.turn.status == TurnStatus::Interrupted {
                            results.remove(&origin);
                            outstanding.retain(|(id, turn, _), _| id != &origin || turn != &native);
                            continue;
                        }
                        let text = results
                            .remove(&origin)
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| {
                                format!(
                                    "Child Session ended ({:?}). Open its transcript to review.",
                                    done.turn.status
                                )
                            });
                        ui.send(Update::Review(Review {
                            thread: origin,
                            turn: native,
                            text,
                        }));
                    }
                    _ => {}
                }
                continue;
            }
            if turn.is_none() && event.method == "turn/started" {
                ui.send(Update::Foreground(native.clone()));
                automatic = Some(native.clone());
            }
            if !turn.as_ref().is_some_and(|active| active.id == native)
                && automatic.as_ref() != Some(&native)
            {
                continue;
            }
            match event.payload {
                NotificationPayload::Known(raw) | NotificationPayload::Unknown(raw)
                    if event.method == "turn/plan/updated" =>
                {
                    ui.plan_steps(raw.params.get("plan"));
                }
                NotificationPayload::Known(raw) | NotificationPayload::Unknown(raw)
                    if event.method == "item/reasoning/summaryTextDelta" =>
                {
                    if let Some(delta) = raw.params.get("delta").and_then(|v| v.as_str()) {
                        if summary.len() < 1800 {
                            summary.extend(delta.chars().take(1800 - summary.len()));
                            if summary.ends_with([' ', '.', '\n']) || summary.len() == delta.len() {
                                ui.working(&format!(
                                    "Thinking · {}",
                                    summary.trim().trim_matches('*')
                                ));
                            }
                        }
                    }
                }
                NotificationPayload::ThreadTokenUsageUpdated(u) => {
                    (ui.emit)(Update::Usage(ContextUsage {
                        used: u.token_usage.last.total_tokens,
                        limit: u.token_usage.model_context_window,
                    }))
                }
                NotificationPayload::AgentMessageDelta(delta) => {
                    (ui.emit)(Update::Delta(delta.delta))
                }
                NotificationPayload::ItemStarted(item) => {
                    if let ThreadItem::Other(raw) = item.item {
                        match raw.kind() {
                            Some("commandExecution") => {
                                let action =
                                    raw.fields.get("commandActions").and_then(|a| a.get(0));
                                let label = match action.and_then(|a| a["type"].as_str()) {
                                    Some("read") => file_activity(
                                        "Reading",
                                        action.and_then(|a| a["path"].as_str()),
                                    ),
                                    Some("search") => "Searching files".into(),
                                    Some("listFiles") => "Listing files".into(),
                                    _ => "Running".into(),
                                };
                                ui.working(&command_activity(
                                    &label,
                                    raw.fields.get("command").and_then(|s| s.as_str()),
                                ));
                            }
                            Some("fileChange") => {
                                let path = raw
                                    .fields
                                    .get("changes")
                                    .and_then(|a| a.get(0))
                                    .and_then(|v| v["path"].as_str());
                                ui.working(&file_activity("Editing", path));
                                if let (Some(id), Some(changes)) = (
                                    raw.id(),
                                    raw.fields.get("changes").and_then(|v| v.as_array()),
                                ) {
                                    if !changes.is_empty() {
                                        (ui.emit)(Update::FileChange {
                                            item_id: id.into(),
                                            description: approvals::describe_changes(changes),
                                        });
                                    }
                                }
                            }
                            Some("mcpToolCall" | "dynamicToolCall") => {
                                let tool = raw
                                    .fields
                                    .get("tool")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("tool");
                                ui.working(&format!("Using {tool}"));
                            }
                            Some("webSearch") => ui.working("Searching the web"),
                            Some("collabAgentToolCall") => ui.working("Coordinating agents"),
                            Some("contextCompaction") => ui.working("Compacting context…"),
                            Some("reasoning") => {
                                summary.clear();
                                ui.working("Thinking");
                            }
                            _ => {}
                        }
                    }
                }
                NotificationPayload::ItemCompleted(item) => {
                    if let ThreadItem::Other(raw) = &item.item {
                        if raw.kind() == Some("plan") {
                            ui.proposal(raw.fields.get("text"));
                        }
                        if raw.kind() == Some("reasoning") {
                            let provided = raw
                                .fields
                                .get("summary")
                                .and_then(|v| v.as_array())
                                .into_iter()
                                .flatten()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(" ");
                            let summary = if provided.is_empty() {
                                summary.as_str()
                            } else {
                                provided.as_str()
                            };
                            if !summary.trim().is_empty() {
                                ui.working(&format!(
                                    "Thinking · {}",
                                    summary
                                        .trim()
                                        .trim_matches('*')
                                        .chars()
                                        .take(1800)
                                        .collect::<String>()
                                ));
                            }
                        }
                        if matches!(
                            raw.kind(),
                            Some(
                                "commandExecution"
                                    | "fileChange"
                                    | "mcpToolCall"
                                    | "dynamicToolCall"
                                    | "webSearch"
                                    | "collabAgentToolCall"
                            )
                        ) {
                            ui.working("Working");
                        }
                    } else if let ThreadItem::AgentMessage(message) = item.item {
                        if message.delivery.as_ref().and_then(|v| v.as_str()) == Some("async") {
                            if let Some(batch) = message.questions.filter(|q| !q.is_empty()) {
                                let ui = ui.clone();
                                questions.spawn(async move {
                                    ui.async_questions(message.id, batch).await
                                });
                            }
                        }
                        (ui.emit)(Update::Text(message.text));
                    }
                }
                NotificationPayload::TurnCompleted(done) => {
                    if let Some(error) = done.turn.error {
                        bail!("{}", error.message);
                    }
                    ensure!(
                        done.turn.status == TurnStatus::Completed,
                        "Codex turn ended: {:?}",
                        done.turn.status
                    );
                    ui.send(Update::Settled);
                    turn = None;
                    automatic = None;
                }
                _ => {}
            }
        }
    }
}
