use super::*;
use crate::runner::{Approval, Prompt, Reply};
use crate::{demo_app, scenes};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio_tungstenite::{connect_async, tungstenite::Message as Frame};

pub(super) fn fixture() -> App {
    let mut app = demo_app(false);
    scenes::open(&mut app, "Fix flaky webhook");
    app
}

/// Serves the fixture on loopback and returns a pairing link.
pub(super) fn start(app: &mut App) -> String {
    let run = Uuid::new_v4();
    let desktop = Desktop {
        out: app.workers.outbox(),
        run,
        access: None,
    };
    let (tx, rx) = oneshot::channel();
    let phones = Phones::load(&app.roots.data_dir).unwrap();
    app.remote = Remote {
        phones: Some(phones.clone()),
        run: Some(run),
        _stop: Some(tx),
        ..Default::default()
    };
    std::thread::spawn({
        let phones = phones.clone();
        move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    server::serve(desktop, phones, Some(listener), rx).await
                })
                .unwrap();
        }
    });
    let code = phones.open_pairing();
    app.remote.code = Some(code.clone());
    let started = Instant::now();
    loop {
        app.drain();
        if let Some(url) = &app.remote.url {
            return site::pairing_link(url, &code);
        }
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Another code for a server that is already running.
fn pair_again(app: &mut App) -> String {
    let code = app.remote.phones.as_ref().unwrap().open_pairing();
    site::pairing_link(app.remote.url.as_ref().unwrap(), &code)
}

fn wait<T: Send + 'static>(
    app: &mut App,
    job: impl std::future::Future<Output = T> + Send + 'static,
) -> T {
    pump(app, move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(job)
    })
}

pub(super) fn pump<T>(app: &mut App, job: impl FnOnce() -> T + Send + 'static) -> T
where
    T: Send + 'static,
{
    let handle = std::thread::spawn(job);
    let started = Instant::now();
    while !handle.is_finished() {
        assert!(started.elapsed() < Duration::from_secs(80));
        app.drain();
        std::thread::sleep(Duration::from_millis(5));
    }
    app.drain();
    handle.join().unwrap()
}

struct Paired {
    base: String,
    token: String,
    http: reqwest::Client,
}

impl Paired {
    async fn new(link: String) -> Self {
        let (base, code) = link.split_once("/#pair=").unwrap();
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let pair = |code: &str| {
            http.post(format!("{base}/api/pair"))
                .json(&json!({"code":code,"name":"iPhone"}))
        };
        assert_eq!(pair("wrong").send().await.unwrap().status(), 401);
        let foreign = pair(code).header("origin", "http://other.example");
        assert_eq!(foreign.send().await.unwrap().status(), 403);
        let reply = pair(code).send().await.unwrap();
        let reply = reply.json::<Value>().await.unwrap();
        assert_eq!(pair(code).send().await.unwrap().status(), 401);
        Self {
            base: base.into(),
            token: reply["token"].as_str().unwrap().into(),
            http,
        }
    }

    async fn session(&self) -> Value {
        let request = self.http.get(format!("{}/api/session", self.base));
        let reply = request.bearer_auth(&self.token).send().await.unwrap();
        reply.json().await.unwrap()
    }

    async fn ticket(&self, kind: &str) -> std::result::Result<String, u16> {
        let request = self.http.post(format!("{}/api/ticket{kind}", self.base));
        let reply = request.bearer_auth(&self.token).send().await.unwrap();
        if !reply.status().is_success() {
            return Err(reply.status().as_u16());
        }
        let body = reply.json::<Value>().await.unwrap();
        Ok(body["ticket"].as_str().unwrap().into())
    }

    fn socket(&self, path: &str) -> String {
        format!("{}{path}", self.base.replacen("http", "ws", 1))
    }

    async fn connect(&self) -> Socket {
        let ticket = self.ticket("").await.unwrap();
        let url = self.socket(&format!("/ws?ticket={ticket}"));
        let (socket, _) = connect_async(&url).await.unwrap();
        assert!(connect_async(&url).await.is_err());
        Socket { socket, next: 0 }
    }
}

struct Socket {
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    next: u64,
}

impl Socket {
    async fn ask(&mut self, tag: &str, payload: Value) -> Value {
        self.next += 1;
        let request = json!({"_tag":"Request","id":self.next,"tag":tag,"payload":payload});
        let request = Frame::text(request.to_string());
        self.socket.send(request).await.unwrap();
        loop {
            let frame = self.socket.next().await.unwrap().unwrap();
            let Ok(reply) = serde_json::from_str::<Value>(frame.to_text().unwrap_or_default())
            else {
                continue;
            };
            if reply["requestId"] == self.next {
                return reply;
            }
        }
    }

    async fn closed(mut self) -> bool {
        let end = async {
            while let Some(Ok(frame)) = self.socket.next().await {
                if frame.is_close() {
                    break;
                }
            }
        };
        let limit = Duration::from_secs(5);
        tokio::time::timeout(limit, end).await.is_ok()
    }
}

#[test]
fn pairing_is_unavailable_in_the_demo() {
    let mut app = fixture();
    app.pair_phone();
    assert!(!app.remote.started() && app.remote.code.is_none());
}

#[test]
fn one_time_pairing_and_socket_ticket_reach_the_same_session() {
    let mut app = fixture();
    let selected = app.selected.clone().unwrap();
    app.composers.get_mut(&selected).unwrap().draft = rune::TextEdit::new("Mac draft");
    let url = start(&mut app);
    let id = bridge::thread_id(&app, &selected);
    let token = wait(&mut app, client(url, id));
    assert!(app.remote.paired);
    assert!(app.remote.qr.is_none() && app.remote.code.is_none());
    assert_eq!(app.selected.as_ref(), Some(&selected));
    let c = &app.composers[&selected];
    assert_eq!(c.draft.text, "Mac draft");
    assert_eq!(c.generation, 1);
    assert_eq!(c.preview.as_ref().unwrap().prompt, "From the phone");
    let phones = app.remote.phones.clone().unwrap();
    let (phone, _) = phones.list().remove(0);
    assert!(phone.seen.is_some());
    let stale = Desktop {
        out: app.workers.outbox(),
        run: app.remote.run.unwrap(),
        access: None,
    };
    app.demo = None;
    app.forget_phone(phone.id);
    assert!(phones.authorize(&token).is_none());
    assert!(!app.remote.started() && !app.remote.paired);
    stale.post(|_| panic!("revoked generation"));
    app.drain();
}

async fn client(link: String, id: String) -> String {
    let phone = Paired::new(link).await;
    let session = phone.session().await;
    assert_eq!(session["name"], "iPhone");
    assert_eq!(session["access"]["terminal"], false);
    assert_eq!(phone.ticket("/preview").await, Err(401));
    assert!(connect_async(phone.socket("/ws?ticket=")).await.is_err());
    let mut socket = phone.connect().await;
    let config = socket.ask("subscribeServerConfig", json!({})).await;
    let providers = config["values"][0]["config"]["providers"].as_array();
    assert_eq!(providers.unwrap().len(), crate::models::PROVIDERS.len());
    let thread = json!({"threadId":id});
    let thread = socket.ask("orchestration.subscribeThread", thread).await;
    let thread = &thread["values"][0];
    assert_eq!(thread["projection"]["thread"]["id"], id);
    assert_eq!(thread["draft"], "Mac draft");
    let dispatch = json!({"type":"message.dispatch","threadId":id,"commandId":"send","messageId":"m","text":"From the phone",
        "attachments":[],"dispatchMode":{"type":"start_immediately"}});
    for _ in 0..2 {
        let reply = socket.ask("orchestration.dispatchCommand", dispatch.clone());
        let reply = reply.await;
        assert_eq!(reply["exit"]["_tag"], "Success", "{reply}");
    }
    phone.token
}

#[test]
fn each_phone_has_its_own_permissions_and_forgetting_one_leaves_the_other_connected() {
    let mut app = fixture();
    let id = bridge::thread_id(&app, app.selected.as_ref().unwrap());
    let link = start(&mut app);
    let first = wait(&mut app, Paired::new(link));
    let link = pair_again(&mut app);
    let second = wait(&mut app, Paired::new(link));
    let phones = app.remote.phones.clone().unwrap();
    let ids: Vec<_> = phones.list().iter().map(|(p, _)| p.id).collect();
    app.demo = None;
    app.change_phone(ids[0], |a| a.manage = true);
    assert!(app.remote.manage);
    let mode = move |n: &str| json!({"type":"thread.runtime-mode.set","threadId":id,"commandId":n,"runtimeMode":"full-access"});
    let dispatch = "orchestration.dispatchCommand";
    let (allowed, refused, mut one, mut two) = wait(&mut app, async move {
        let mut one = first.connect().await;
        let mut two = second.connect().await;
        let refused = two.ask(dispatch, mode("two")).await;
        let allowed = one.ask(dispatch, mode("one")).await;
        (allowed, refused, one, two)
    });
    assert_eq!(allowed["exit"]["_tag"], "Success", "{allowed}");
    assert_eq!(refused["exit"]["_tag"], "Failure", "{refused}");
    assert!(phones.list().iter().all(|(_, online)| *online));

    app.change_phone(ids[1], |a| a.source = true);
    app.forget_phone(ids[0]);
    assert!(app.remote.started() && app.remote.paired && !app.remote.manage);
    let ended = wait(&mut app, async move {
        // The changed phone reconnects to pick up its new permissions.
        (
            one.socket.send(Frame::Ping(Default::default())).await.ok(),
            one.closed().await,
            two.socket.flush().await.ok(),
            two.closed().await,
        )
    });
    assert!(ended.1 && ended.3);
    assert_eq!(phones.list().len(), 1);
}

#[test]
fn phone_renders_file_citations_and_keeps_the_original_reply_for_copy() {
    let app = fixture();
    let key = app.selected.as_ref().unwrap();
    let row = bridge::row(&app, app.catalog.live().get(key).unwrap());
    let url = "https://docs.google.com/document/d/fixture/edit?usp=drivesdk";
    let raw = format!(r#":codex-file-citation{{path="{url}" purpose="output"}}"#);
    let transcript = Default::default();
    let mut preview = crate::conversation::Preview::new(&transcript, raw.clone());
    preview.reply = raw.clone();
    let snapshot = wire::thread(row, &transcript, Some(&preview), None).unwrap();
    let items = &snapshot["projection"]["turnItems"];
    assert_eq!(items[0]["text"], raw);
    assert!(items[0].get("markdown").is_none());
    assert_eq!(items[1]["text"], raw);
    let markdown = items[1]["markdown"].as_str().unwrap();
    assert!(markdown.contains(url));
    assert!(!markdown.contains(":codex-file-citation"));
}

#[test]
fn phone_mcp_confirmation_has_no_text_input_or_session_grant() {
    let mut app = fixture();
    let key = app.selected.clone().unwrap();
    let (answer, mut response) = oneshot::channel();
    app.composers
        .get_mut(&key)
        .unwrap()
        .approvals
        .push_back(Approval {
            id: 8,
            title: "Request from cua_repl".into(),
            detail: "Allow Computer Use to use Översikt?".into(),
            prompt: Prompt::McpConfirmation,
            answer,
        });
    let row = bridge::row(&app, app.catalog.live().get(&key).unwrap());
    let id = row.pending.as_ref().unwrap().id.clone();
    let snapshot = wire::thread(row, &Default::default(), None, None).unwrap();
    let req = snapshot["projection"]["turnItems"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(req["type"], "approval_request");
    assert_eq!(req["requestKind"], "mcp-elicitation");
    assert_eq!(
        req["options"],
        json!([
            {"decision":"accept","label":"Confirm"}, {"decision":"decline","label":"Decline"}
        ])
    );
    assert!(bridge::answer(
        &mut app,
        &key,
        &json!({"requestId":id,"decision":"acceptForSession"})
    )
    .is_err());
    assert!(bridge::answer(
        &mut app,
        &key,
        &json!({"requestId":id,"answers":{"answer":"{}"}})
    )
    .is_err());
    assert!(response.try_recv().is_err());
    bridge::answer(&mut app, &key, &json!({"requestId":id,"decision":"accept"})).unwrap();
    assert_eq!(response.try_recv(), Ok(Reply::Allow));
}

#[test]
fn remote_decisions_are_scoped_to_the_current_request_and_never_raise_the_mode() {
    let mut app = fixture();
    let key = app.selected.clone().unwrap();
    let id = format!("{}-{}", key.harness.badge(), key.id);
    let (send, mut receive) = oneshot::channel();
    app.composers
        .get_mut(&key)
        .unwrap()
        .approvals
        .push_back(Approval {
            id: 9,
            title: "Run command".into(),
            detail: "echo hello".into(),
            prompt: Prompt::Command,
            answer: send,
        });
    let mut cmd = json!({"type":"runtime-request.respond","threadId":id,"requestId":"stale","commandId":"a","decision":"accept"});
    assert!(bridge::execute(&mut app, &cmd, [0; 32]).is_err());
    assert!(receive.try_recv().is_err());
    cmd["requestId"] = json!(bridge::request_id(&app, &key, 9));
    bridge::execute(&mut app, &cmd, [0; 32]).unwrap();
    assert_eq!(receive.try_recv(), Ok(Reply::Allow));
    assert!(bridge::execute(&mut app,&json!({"type":"thread.runtime-mode.set","threadId":id,"commandId":"b","runtimeMode":"full-access"}), [1;32]).is_err());
}

#[test]
fn the_phone_cannot_answer_private_questions_or_reply_to_the_wrong_id() {
    let mut app = fixture();
    let key = app.selected.clone().unwrap();
    let id = format!("{}-{}", key.harness.badge(), key.id);
    for secret in [true, false] {
        let (send, mut receive) = oneshot::channel();
        let c = app.composers.get_mut(&key).unwrap();
        c.approvals.push_back(Approval {
            id: 10,
            title: "Question".into(),
            detail: "Which tests?".into(),
            prompt: Prompt::Question {
                multi: false,
                secret,
                id: "tests".into(),
                options: vec![],
            },
            answer: send,
        });
        let mut cmd = json!({"type":"runtime-request.respond","threadId":id,"requestId":bridge::request_id(&app,&key,10),"commandId":"a"});
        for answers in [
            json!({"answer":"other"}),
            json!({"tests":" "}),
            json!({"tests":["a","b"]}),
        ] {
            cmd["answers"] = answers;
            assert!(bridge::execute(&mut app, &cmd, [0; 32]).is_err());
        }
        cmd["answers"] = json!({"tests":"All"});
        assert_eq!(bridge::execute(&mut app, &cmd, [0; 32]).is_err(), secret);
        if secret {
            assert!(receive.try_recv().is_err());
            app.composers.get_mut(&key).unwrap().approvals.clear();
        } else {
            assert_eq!(receive.try_recv(), Ok(Reply::Answer("All".into())));
        }
    }
}

#[test]
fn phone_scratch_respects_permissions_and_retries() {
    let mut app = fixture();
    let selected = app.selected.clone();
    let cmd = json!({"type":"thread.create","commandId":"create","threadId":"phone","projectId":"scratch",
        "modelSelection":{"instanceId":"codex","model":wire::DEFAULT},"runtimeMode":"auto-accept-edits","interactionMode":"default"});
    assert!(bridge::execute(&mut app, &cmd, [1; 32]).is_err());
    app.remote.manage = true;
    for _ in 0..2 {
        bridge::execute(&mut app, &cmd, [1; 32]).unwrap();
    }
    let key = bridge::lookup(&app, "phone").unwrap();
    let scratch = app.scratch_session(&key).unwrap();
    assert!(scratch.owned.is_some());
    assert!(std::path::Path::new(&scratch.cwd).is_dir());
    assert!(matches!(
        app.composers[&key].record.mode,
        crate::workspace::Mode::Edits
    ));
    assert_eq!(app.selected, selected);
}

#[test]
fn phone_captures_an_idea_once_without_selecting_it() {
    let mut app = fixture();
    app.seed_demo_boards();
    let board = app.boards.list[0].id.clone();
    app.boards.active_board = Some(board.clone());
    let selected = app.boards.selected_card.clone();
    let count = app.boards.list[0].cards.len();
    let cmd =
        json!({"type":"board.capture","commandId":"capture","boardId":board,"text":"Phone idea"});
    for _ in 0..2 {
        bridge::execute(&mut app, &cmd, [1; 32]).unwrap();
    }
    assert_eq!(app.boards.board(&board).unwrap().cards.len(), count + 1);
    assert_eq!(app.boards.selected_card, selected);
}

#[test]
fn phone_keeps_live_sessions_and_drafts_while_desktop_browses_the_archive() {
    use agent_history_lib::SessionScope;
    let mut app = fixture();
    let live = app.selected.clone().unwrap();
    let id = bridge::thread_id(&app, &live);
    let path = app.selected_entry().unwrap().meta.path.clone().unwrap();
    app.set_scope(SessionScope::Archive);
    app.reload_catalog_now();
    let archived = app.selected.clone();
    assert!(app.catalog.get(&live).is_none());
    assert_eq!(bridge::lookup(&app, &id).unwrap(), live);
    assert!(app.can_send(&live));
    let new = json!({"type":"thread.create","commandId":"create","threadId":"phone","projectId":wire::project_id(&path),
        "modelSelection":{"instanceId":"codex","model":wire::DEFAULT},"runtimeMode":"approval-required","interactionMode":"default"});
    bridge::execute(&mut app, &new, [1; 32]).unwrap();
    let draft = bridge::lookup(&app, "phone").unwrap();
    assert!(app.catalog.get(&draft).is_none());
    assert_eq!(app.scope, SessionScope::Archive);
    assert_eq!(app.selected, archived);
    app.set_scope(SessionScope::Live);
    assert!(app.catalog.get(&draft).is_some());
    assert!(app.catalog.get(&live).is_some());
}

#[test]
fn the_phone_loses_access_to_existing_threads_and_projects_when_sharing_stops() {
    let mut app = fixture();
    crate::computers::demo(&mut app);
    let entry = app
        .catalog
        .entries()
        .find(|e| e.title == "Linux billing server")
        .unwrap()
        .clone();
    let key = entry.key();
    let id = format!("{}-{}", key.harness.badge(), key.id);
    let path = entry.meta.path.unwrap();
    let mut visit = json!({"type":"thread.visit","threadId":id,"commandId":"visit"});
    let new = json!({"type":"thread.create","commandId":"create","threadId":"phone","projectId":wire::project_id(&path),
        "modelSelection":{"instanceId":"codex","model":wire::DEFAULT},"runtimeMode":"approval-required","interactionMode":"default"});
    assert!(bridge::execute(&mut app, &visit, [0; 32]).is_err());
    assert!(bridge::execute(&mut app, &new, [1; 32]).is_err());
    app.share_computer("dev-linux");
    bridge::execute(&mut app, &visit, [0; 32]).unwrap();
    bridge::execute(&mut app, &new, [1; 32]).unwrap();
    app.share_computer("dev-linux");
    for thread in [id.as_str(), "phone"] {
        visit["threadId"] = json!(thread);
        visit["commandId"] = json!("revisit");
        assert!(bridge::execute(&mut app, &visit, [2; 32]).is_err());
        let send = json!({"type":"message.dispatch","threadId":thread,"commandId":"message","messageId":"m","text":"Work"});
        assert!(bridge::execute(&mut app, &send, [3; 32]).is_err());
    }
    assert!(!app.running(&key));
}

#[test]
fn a_paired_phone_can_still_send_the_previous_default_model_id() {
    let mut app = fixture();
    let key = app.selected.clone().unwrap();
    let id = format!("{}-{}", key.harness.badge(), key.id);
    let command = json!({"commandId":"default","threadId":id,"type":"thread.model-selection.set",
        "modelSelection":{"instanceId":wire::instance(key.harness),"model":"meta-harness-default"}});
    bridge::execute(&mut app, &command, [4; 32]).unwrap();
    assert!(app.choice(&key).model().is_none());
}

#[test]
fn launching_uses_a_catalog_folder_and_does_not_change_desktop_selection() {
    let mut app = fixture();
    let selected = app.selected.clone();
    let path = app.selected_entry().unwrap().meta.path.as_deref().unwrap();
    let mut cmd = json!({"type":"thread.create","commandId":"new","threadId":"phone","projectId":"arbitrary","modelSelection":{"instanceId":"claudeAgent","model":wire::DEFAULT},
        "runtimeMode":"approval-required","interactionMode":"default","initialMessage":{"text":"Hello","attachments":[]}});
    let project = wire::project_id(path);
    assert!(bridge::execute(&mut app, &cmd, [3; 32]).is_err());
    cmd["projectId"] = json!(project);
    bridge::execute(&mut app, &cmd, [4; 32]).unwrap();
    assert_eq!(selected, app.selected);
    assert!(app
        .composers
        .values()
        .any(|c| c.record.remote_id.as_deref() == Some("phone") && c.running()));
    app.remote.commands = Default::default();
    assert_eq!(bridge::execute(&mut app, &cmd, [4; 32]).unwrap(), "phone");
    assert!(bridge::execute(&mut app, &cmd, [5; 32]).is_err());
}

#[test]
fn phone_and_desktop_share_pending_steering_and_validate_the_target_turn() {
    let mut app = fixture();
    let key = app.selected.clone().unwrap();
    let (sender, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let c = app.composers.get_mut(&key).unwrap();
    c.cancel = Some(tokio::sync::watch::channel(false).0);
    c.turn_commands = Some(sender);
    c.generation = 7;
    app.insert_text(&key, "writing on Mac");
    bridge::send(
        &mut app,
        &key,
        &json!({"messageId":"m","text":"focus","dispatchMode":{"type":"queue_after_active"}}),
    )
    .unwrap();
    let row = bridge::row(&app, app.selected_entry().unwrap());
    let mut cmd = json!({"targetRunId":"previous", "queuedRunId":bridge::queued_id(&app.composers[&key].record.queue[0],0)});
    let kind = "queued-message.promote-to-steer";
    assert!(bridge::queue_command(&mut app, &key, kind, &cmd).is_err());
    cmd["targetRunId"] = json!(row.run);
    bridge::queue_command(&mut app, &key, kind, &cmd).unwrap();
    assert_eq!(
        rx.try_recv().unwrap(),
        crate::runner::TurnCommand::Steer("focus".into())
    );
    app.steer(&key);
    assert!(rx.try_recv().is_err());
    assert_eq!(app.composers[&key].draft.text, "writing on Mac");
    app.turn_update(
        key.clone(),
        7,
        crate::runner::Update::Steered(Err("rejected".into())),
    );
    let c = &app.composers[&key];
    assert!(c.paused);
    assert_eq!(bridge::queued_id(&c.record.queue[0], 0), cmd["queuedRunId"]);
}

#[test]
fn a_phone_resumes_an_interrupted_turn_ahead_of_the_queue() {
    for kind in ["interrupted-run.resume", "queue.resume"] {
        let mut app = fixture();
        let key = app.selected.clone().unwrap();
        let message = |text: &str| crate::workspace::Draft {
            text: text.into(),
            ..Default::default()
        };
        let c = app.composers.get_mut(&key).unwrap();
        c.paused = true;
        c.record.interrupted = Some(message("Fix the tests"));
        c.record.queue.push_back(message("Then commit"));
        let row = bridge::row(&app, app.selected_entry().unwrap());
        assert_eq!(row.status(), "interrupted");
        assert_eq!(row.interrupted.as_deref(), Some("Fix the tests"));
        let cmd = json!({"type":kind,"threadId":row.id,"commandId":"resume"});
        bridge::execute(&mut app, &cmd, [3; 32]).unwrap();
        let c = &app.composers[&key];
        assert_eq!(c.record.active.as_ref().unwrap().text, "resume");
        assert_eq!(c.record.queue[0].text, "Then commit");
        assert!(c.record.interrupted.is_none());
    }
}

#[test]
fn a_phone_send_reports_the_busy_harness_and_preserves_the_local_draft() {
    let mut app = fixture();
    let key = app.selected.clone().unwrap();
    let id = format!("{}-{}", key.harness.badge(), key.id);
    app.blockers.insert(
        key.clone(),
        Some(agent_history_lib::Blocker::OpenIn("Codex")),
    );
    app.composers.get_mut(&key).unwrap().draft = rune::TextEdit::new("Mac draft");
    let send = json!({"type":"message.dispatch","threadId": id, "commandId":"message", "messageId":"m","text":"Work"});
    let error = bridge::execute(&mut app, &send, [3; 32]).unwrap_err();
    assert!(error.to_string().contains("Open in Codex"), "{error}");
    let c = &app.composers[&key];
    assert!(!c.running());
    assert_eq!(c.draft.text, "Mac draft");
    assert!(c.record.queue.is_empty());
}

#[test]
fn a_preview_ticket_opens_only_the_shared_tab_until_the_phone_loses_terminal_access() {
    let mut app = fixture();
    let key = app.selected.clone().unwrap();
    let id = bridge::thread_id(&app, &key);
    let link = start(&mut app);
    let phone = wait(&mut app, Paired::new(link));
    let phones = app.remote.phones.clone().unwrap();
    let device = phones.list()[0].0.id;
    app.demo = None;
    app.change_phone(device, |a| a.terminal = true);
    app.set_phone_tab(77, key, "https://example.test/".to_owned())
        .unwrap();
    let viewer = wait(&mut app, async move {
        let path = |ticket: &str| {
            phone.socket(&format!(
                "/api/preview/ws?threadId={id}&tabId=77&paused=true&ticket={ticket}"
            ))
        };
        assert!(connect_async(path("invalid")).await.is_err());
        let socket = phone.ticket("").await.unwrap();
        assert!(connect_async(path(&socket)).await.is_err());
        let ticket = phone.ticket("/preview").await.unwrap();
        let other = phone.socket(&format!("/ws?ticket={ticket}"));
        assert!(connect_async(other).await.is_err());
        let (socket, _) = connect_async(path(&ticket)).await.unwrap();
        Socket { socket, next: 0 }
    });
    app.change_phone(device, |a| a.terminal = false);
    assert!(wait(&mut app, viewer.closed()));
}

#[test]
fn rewinding_needs_file_access_and_an_idle_shared_session() {
    let mut app = fixture();
    crate::computers::demo(&mut app);
    app.share_computer("dev-linux");
    let entry = app
        .catalog
        .entries()
        .find(|e| e.title == "Linux billing server")
        .unwrap();
    let id = bridge::thread_id(&app, &entry.key());
    let rewind = |cmd: &str, back: u64| json!({"type":"thread.rewind","threadId":id,"commandId":cmd,"back":back});
    let mut failure = |cmd: Value| {
        bridge::execute(&mut app, &cmd, [1; 32])
            .unwrap_err()
            .to_string()
    };
    assert!(failure(rewind("denied", 1)).contains("Files and Git"));
    assert!(failure(rewind("far", 21)).contains("last 20"));
}

#[test]
fn a_phone_replaces_the_shared_draft_without_sending_it() {
    let mut app = fixture();
    let key = app.selected.clone().unwrap();
    let id = bridge::thread_id(&app, &key);
    let cmd = json!({"type":"thread.draft.set","threadId":id,"commandId":"draft","text":"Later"});
    bridge::execute(&mut app, &cmd, [1; 32]).unwrap();
    assert_eq!(app.composers[&key].draft.text, "Later");
    assert!(!app.running(&key));
}

#[test]
fn shared_ssh_session_syncs_text_and_position_but_has_only_one_queue_owner() {
    let mut relay = fixture();
    crate::computers::demo(&mut relay);
    relay.share_computer("dev-linux");
    let host = relay.computers.hosts["dev-linux"].host.clone();
    let e = relay
        .catalog
        .entries()
        .find(|e| e.title == "Linux billing server")
        .unwrap()
        .clone();
    let key = e.key();
    let mut direct = fixture();
    let mut local = direct.selected_entry().unwrap().clone();
    local.meta.id = "same-id".into();
    local.meta.harness = key.harness;
    local.meta.path = Some("/home/sam/code/billing".into());
    let native = local.key();
    direct.catalog.insert_local(local);
    direct.ensure_composer(&native);
    relay.ensure_composer(&key);
    relay.remote.paired = true;
    direct.remote.paired = true;
    let (answer, mut result) = oneshot::channel();
    let c = direct.composers.get_mut(&native).unwrap();
    c.draft = rune::TextEdit::new("Continue here");
    c.paused = true;
    c.record.queue.push_back(crate::workspace::Draft {
        text: "Later".into(),
        ..Default::default()
    });
    c.approvals.push_back(Approval {
        id: 6,
        title: "Command".into(),
        prompt: Prompt::Command,
        detail: "pwd".into(),
        answer,
    });
    direct.save_draft(&native);
    reader::visit(&mut direct, &native, 123, true);
    let packet = continuity::snapshot(&direct, None);
    assert!(continuity::receive(&mut relay, Some(&host), packet.clone()));
    let record = &relay.composers[&key].record;
    assert_eq!(record.draft.text, "Continue here");
    assert_eq!(record.reading.as_ref().unwrap().visited, Some(123));
    assert!(record.queue.is_empty());
    let mut row = bridge::row(&relay, &e);
    continuity::project(&relay, &key, &mut row);
    assert_eq!(row.queue[0].text, "Later");
    let pending = row.pending.unwrap();
    let reply = json!({"type":"runtime-request.respond","requestId":pending.id,"decision":"accept","commandId":"from-phone","threadId":row.id});
    bridge::execute(&mut relay, &reply, [0; 32]).unwrap();
    let sent = continuity::snapshot(&relay, Some(&host));
    assert!(continuity::receive(&mut direct, None, sent.clone()));
    assert_eq!(result.try_recv(), Ok(Reply::Allow));
    assert!(!continuity::receive(&mut direct, None, sent));
    let ack = continuity::snapshot(&direct, None);
    continuity::receive(&mut relay, Some(&host), ack);
    assert!(bridge::row(&relay, &e).pending.is_none());
    let cancel = json!({"type":"queued-run.cancel","runId":bridge::queued_id(&row.queue[0],0),"commandId":"remove","threadId":row.id});
    bridge::execute(&mut relay, &cancel, [1; 32]).unwrap();
    let sent = continuity::snapshot(&relay, Some(&host));
    continuity::receive(&mut direct, None, sent);
    assert!(direct.composers[&native].record.queue.is_empty());
    relay.share_computer("dev-linux");
    assert!(continuity::hint(&relay, &key).is_none());
    assert!(continuity::snapshot(&relay, Some(&relay.computers.hosts["dev-linux"].host)).is_none());
}

#[test]
fn fresh_context_binds_a_new_native_session_and_keeps_the_original_thread() {
    let mut app = fixture();
    let key = app.selected.clone().unwrap();
    let id = bridge::thread_id(&app, &key);
    let next = crate::catalog::SessionKey {
        harness: key.harness,
        id: "fresh-native".into(),
    };
    let command = json!({"type":"message.dispatch","commandId":"fresh","messageId":"fresh-turn","text":"clean start","threadId":id,"freshContext":true});
    bridge::execute(&mut app, &command, [3; 32]).unwrap();
    let generation = app.composers[&key].generation;
    app.turn_update(
        key.clone(),
        generation,
        crate::runner::Update::Bound(next.id.clone()),
    );
    assert_eq!(app.pairs.active_key(&key), &next);
    assert_eq!(app.pairs.root(&next), &key);
    assert_eq!(bridge::thread_id(&app, &key), id);
    let pairs = crate::handoff::Pairs::load(&app.settings);
    let pair = pairs.pair(&key).unwrap();
    assert_eq!(pair.member(key.harness), Some(&next));
    assert_ne!(pair.prefix(&key), pair.prefix(&next));
    assert!(app.pairs.fresh(&app.settings, &key, key.clone()).is_err());
}

#[test]
fn late_reviews_and_equal_approval_numbers_stay_with_their_own_jobs() {
    use crate::runner::{Review, Update};
    let mut app = fixture();
    let first = app.selected.clone().unwrap();
    scenes::open(&mut app, "Retry billing client");
    let other = app.selected.clone().unwrap();
    let mut replies = vec![];
    for key in [&first, &other] {
        let c = app.composers.get_mut(key).unwrap();
        c.cancel = Some(tokio::sync::watch::channel(false).0);
        c.generation = 3;
        c.record.job = Some(Uuid::new_v4());
        let (answer, rx) = oneshot::channel();
        replies.push(rx);
        app.turn_update(
            key.clone(),
            3,
            Update::Approval(Approval {
                id: 1,
                title: "Reviewer".into(),
                detail: "cargo test".into(),
                prompt: Prompt::Command,
                answer,
            }),
        );
    }
    let review = Review {
        thread: "child".into(),
        turn: "n1".into(),
        text: "Only in the first Session".into(),
    };
    for _ in 0..2 {
        app.turn_update(first.clone(), 3, Update::Review(review.clone()));
    }
    let row = |key| bridge::row(&app, app.catalog.live().get(key).unwrap());
    let a = row(&first);
    let b = row(&other);
    assert_eq!(a.reviews, vec![review]);
    assert!(b.reviews.is_empty());
    let request = a.pending.as_ref().unwrap().id.clone();
    assert_ne!(request, b.pending.unwrap().id);
    let snapshot = wire::thread(a, &Default::default(), None, None).unwrap();
    assert_eq!(
        snapshot["projection"]["turnItems"]
            .to_string()
            .matches("Only in the first Session")
            .count(),
        1
    );
    let cmd = json!({"requestId":request,"decision":"accept"});
    assert!(bridge::answer(&mut app, &other, &cmd).is_err());
    assert!(replies[1].try_recv().is_err());
    bridge::answer(&mut app, &first, &cmd).unwrap();
    assert_eq!(replies[0].try_recv(), Ok(Reply::Allow));
    assert!(bridge::answer(&mut app, &first, &cmd).is_err());
}

#[test]
fn phone_plan_mode_preserves_desktop_drafts_and_shows_checklists() {
    use crate::runner::{PlanUpdate, Update};
    use crate::workspace::Mode;
    let mut app = fixture();
    let key = app.selected.clone().unwrap();
    let id = bridge::thread_id(&app, &key);
    app.composers.get_mut(&key).unwrap().draft.text = "Personal draft".into();
    let mode = json!({"type":"thread.interaction-mode.set","commandId":"plan","threadId":id,"interactionMode":"plan"});
    bridge::execute(&mut app, &mode, [1; 32]).unwrap();
    let message = json!({"type":"message.dispatch","threadId":id,"commandId":"phone-message","messageId":"m","text":"Plan work"});
    bridge::execute(&mut app, &message, [2; 32]).unwrap();
    let c = &app.composers[&key];
    assert_eq!(c.draft.text, "Personal draft");
    assert!(!c.record.draft.plan);
    assert!(c.record.active.as_ref().unwrap().plan);
    assert_eq!(c.current_mode(), Mode::ReadOnly);
    app.turn_update(
        key.clone(),
        c.generation,
        Update::Plan(PlanUpdate::Proposal("- [x] Check\n- [ ] Test".into())),
    );
    let row = bridge::row(&app, app.catalog.live().get(&key).unwrap());
    let snapshot = wire::thread(row, &Default::default(), None, None).unwrap();
    let thread = &snapshot["projection"]["thread"];
    assert_eq!(thread["interactionMode"], "plan");
    let work = &snapshot["work"];
    assert_eq!(work["title"], "Plan · 1/2");
    assert_eq!(work["summary"], "Test");
    assert_eq!(work["steps"][0]["status"], "completed");
    assert_eq!(work["steps"][1]["status"], "pending");
}

#[test]
fn multi_answer_on_phone_replaces_unsubmitted_mac_picks() {
    let mut app = fixture();
    let key = app.selected.clone().unwrap();
    let id = bridge::thread_id(&app, &key);
    let (send, mut receive) = oneshot::channel();
    let c = app.composers.get_mut(&key).unwrap();
    c.approvals.push_back(Approval {
        id: 77,
        title: "Select".into(),
        detail: "Which?".into(),
        prompt: Prompt::Question {
            multi: true,
            secret: false,
            id: "scope".into(),
            options: vec![],
        },
        answer: send,
    });
    c.pick(77, "local");
    assert_eq!(c.answer_picks, ["local"]);
    assert!(receive.try_recv().is_err());
    let cmd = json!({"type":"runtime-request.respond","threadId":id,"requestId":bridge::request_id(&app,&key,77),"commandId":"multi","answers":{"scope":["first","second"]}});
    bridge::execute(&mut app, &cmd, [0; 32]).unwrap();
    assert_eq!(
        receive.try_recv(),
        Ok(Reply::Answer("first, second".into()))
    );
    assert!(app.composers[&key].answer_picks.is_empty());
}
