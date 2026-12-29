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

pub(super) fn start(app: &mut App, ip: Ipv4Addr) -> String {
    start_client(app, ip, false)
}

pub(super) fn start_client(app: &mut App, ip: Ipv4Addr, mobile: bool) -> String {
    let source = app.remote.source;
    let terminal = app.remote.terminal;
    let run = Uuid::new_v4();
    let desktop = Desktop {
        out: app.workers.outbox(),
        run,
    };
    let (tx, rx) = oneshot::channel();
    app.remote = Remote {
        source,
        terminal,
        run: Some(run),
        _stop: Some(tx),
        ..Default::default()
    };
    let mut store = Store::load(&app.roots.data_dir).unwrap();
    store.pair_mobile = mobile;
    let code = secret();
    if source || terminal {
        store.bootstrap = Some(direct::Pairing {
            terminal,
            source,
            digest: digest(&code),
            until: Utc::now().timestamp() + 120,
        });
    }
    let addr = SocketAddr::from((ip, 0));
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(server::serve(desktop, addr, store, rx))
            .unwrap();
    });
    let started = Instant::now();
    loop {
        app.drain();
        if let Some(addr) = app.remote.address.filter(|_| source || terminal) {
            return format!("http://{addr}/#token={code}");
        }
        if let Some(url) = app.remote.pairing_url.take() {
            return url;
        }
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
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

#[test]
fn pairing_is_opt_in_and_only_tailnet_addresses_are_accepted() {
    let mut app = fixture();
    app.start_remote(true);
    assert!(!app.remote.started());
    for ip in [
        "127.0.0.1",
        "0.0.0.0",
        "10.0.0.1",
        "100.63.255.255",
        "100.128.0.1",
    ] {
        assert!(!tailnet(ip.parse().unwrap()));
    }
    assert!(tailnet("100.64.1.2".parse().unwrap()));
    assert!(tailnet("100.127.255.254".parse().unwrap()));
}

#[test]
fn one_time_pairing_and_socket_ticket_reach_the_same_session() {
    let mut app = fixture();
    let selected = app.selected.clone().unwrap();
    app.composers.get_mut(&selected).unwrap().draft = rune::TextEdit::new("Mac draft");
    let url = start(&mut app, Ipv4Addr::LOCALHOST);
    let token = pump(&mut app, move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(client(url))
    });
    assert!(app.remote.paired);
    assert!(app.remote.last_connection.is_some());
    assert!(app.remote.qr.is_none());
    assert_eq!(app.selected.as_ref(), Some(&selected));
    let c = &app.composers[&selected];
    assert_eq!(c.draft.text, "Mac draft");
    assert_eq!(c.generation, 1);
    assert_eq!(c.preview.as_ref().unwrap().prompt, "From the phone");
    let saved = std::fs::read_to_string(app.roots.data_dir.join(FILE)).unwrap();
    assert!(!saved.contains(&token));
    assert_eq!(
        Store::load(&app.roots.data_dir)
            .unwrap()
            .grant
            .unwrap()
            .digest,
        digest(&token)
    );
    let stale = Desktop {
        out: app.workers.outbox(),
        run: app.remote.run.unwrap(),
    };
    app.stop_remote();
    assert!(Store::load(&app.roots.data_dir).unwrap().grant.is_none());
    stale.post(|_| panic!("revoked generation"));
    app.drain();
}

async fn client(url: String) -> String {
    let (base, token, http) = exchange(&url).await;
    let token = token.as_str();
    let shell = format!("{base}/api/orchestration/shell");
    assert_eq!(
        http.post(format!("{base}/api/auth/websocket-ticket/media"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let state = http
        .get(format!("{base}/api/auth/session"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(state["auth"]["serverUpdateScope"], "environment:maintain");
    assert_eq!(
        state["scopes"],
        json!(["orchestration:read", "orchestration:operate"])
    );
    assert!(state.get("permissions").is_none());
    let snapshot = http
        .get(&shell)
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let rows = snapshot["threads"].as_array().unwrap();
    let id = &rows
        .iter()
        .find(|r| {
            r["title"]
                .as_str()
                .is_some_and(|s| s.contains("Fix flaky webhook"))
        })
        .unwrap()["id"];
    let ticket = http
        .post(format!("{base}/api/auth/websocket-ticket/rpc"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let ws = format!(
        "{}/ws?orchestrationProtocol=2&wsTicket={}",
        base.replacen("http", "ws", 1),
        ticket["ticket"].as_str().unwrap()
    );
    let anonymous = format!("{}/ws", base.replacen("http", "ws", 1));
    assert!(connect_async(anonymous).await.is_err());
    let (mut socket, _) = connect_async(&ws).await.unwrap();
    assert!(connect_async(&ws).await.is_err());
    let dispatch = json!({"type":"message.dispatch","threadId":id,"commandId":"send","messageId":"m","text":"From the phone",
        "attachments":[],"dispatchMode":{"type":"start_immediately"}});
    for (n, (tag, payload)) in [
        ("subscribeServerConfig", json!({})),
        ("orchestration.subscribeThread", json!({"threadId":id})),
        ("orchestration.dispatchCommand", dispatch.clone()),
        ("orchestration.dispatchCommand", dispatch),
    ]
    .into_iter()
    .enumerate()
    {
        let request = json!({"_tag":"Request","id":n,"tag":tag,"payload":payload,"headers":[]});
        socket.send(Frame::text(request.to_string())).await.unwrap();
        loop {
            let frame = socket.next().await.unwrap().unwrap();
            let reply: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            if reply["requestId"] != n {
                continue;
            }
            if n == 0 {
                assert_eq!(
                    reply["values"][0]["config"]["providers"]
                        .as_array()
                        .unwrap()
                        .len(),
                    crate::models::PROVIDERS.len()
                );
            } else if n == 1 {
                assert_eq!(reply["values"][0]["projection"]["thread"]["id"], *id);
            } else {
                assert_eq!(reply["exit"]["_tag"], "Success", "{reply}");
            }
            break;
        }
    }
    token.to_string()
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
    let snapshot = wire::thread(Uuid::nil(), row, &Default::default(), None, None).unwrap();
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
    assert!(bridge::execute(&mut app, &cmd, false, [0; 32]).is_err());
    assert!(receive.try_recv().is_err());
    cmd["requestId"] = json!(bridge::request_id(&app, &key, 9));
    bridge::execute(&mut app, &cmd, false, [0; 32]).unwrap();
    assert_eq!(receive.try_recv(), Ok(Reply::Allow));
    assert!(bridge::execute(&mut app,&json!({"type":"thread.runtime-mode.set","threadId":id,"commandId":"b","runtimeMode":"full-access"}),false,[1;32]).is_err());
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
            assert!(bridge::execute(&mut app, &cmd, false, [0; 32]).is_err());
        }
        cmd["answers"] = json!({"tests":"All"});
        assert_eq!(
            bridge::execute(&mut app, &cmd, false, [0; 32]).is_err(),
            secret
        );
        if secret {
            assert!(receive.try_recv().is_err());
            app.composers.get_mut(&key).unwrap().approvals.clear();
        } else {
            assert_eq!(receive.try_recv(), Ok(Reply::Answer("All".into())));
        }
    }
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
    let new = json!({"commandId":"create","threadId":"phone","projectId":wire::project_id(&path),
        "modelSelection":{"instanceId":"codex","model":wire::DEFAULT},"runtimeMode":"approval-required","interactionMode":"default"});
    bridge::execute(&mut app, &new, true, [1; 32]).unwrap();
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
    let new = json!({"commandId":"create","threadId":"phone","projectId":wire::project_id(&path),
        "modelSelection":{"instanceId":"codex","model":wire::DEFAULT},"runtimeMode":"approval-required","interactionMode":"default"});
    assert!(bridge::execute(&mut app, &visit, false, [0; 32]).is_err());
    assert!(bridge::execute(&mut app, &new, true, [1; 32]).is_err());
    app.share_computer("dev-linux");
    bridge::execute(&mut app, &visit, false, [0; 32]).unwrap();
    bridge::execute(&mut app, &new, true, [1; 32]).unwrap();
    app.share_computer("dev-linux");
    for thread in [id.as_str(), "phone"] {
        visit["threadId"] = json!(thread);
        visit["commandId"] = json!("revisit");
        assert!(bridge::execute(&mut app, &visit, false, [2; 32]).is_err());
        let send = json!({"type":"message.dispatch","threadId":thread,"commandId":"message","messageId":"m","text":"Work"});
        assert!(bridge::execute(&mut app, &send, false, [3; 32]).is_err());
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
    bridge::execute(&mut app, &command, false, [4; 32]).unwrap();
    assert!(app.choice(&key).model().is_none());
    assert_eq!(wire::descriptor(Uuid::nil())["label"], "Interlinked");
}

#[test]
fn launching_uses_a_catalog_folder_and_does_not_change_desktop_selection() {
    let mut app = fixture();
    let selected = app.selected.clone();
    let path = app.selected_entry().unwrap().meta.path.as_deref().unwrap();
    let mut cmd = json!({"commandId":"new","threadId":"phone","projectId":"arbitrary","modelSelection":{"instanceId":"claudeAgent","model":wire::DEFAULT},
        "runtimeMode":"approval-required","interactionMode":"default","workspaceStrategy":{"type":"root"},"initialMessage":{"text":"Hello","attachments":[]}});
    let project = wire::project_id(path);
    assert!(bridge::execute(&mut app, &cmd, true, [3; 32]).is_err());
    cmd["projectId"] = json!(project);
    bridge::execute(&mut app, &cmd, true, [4; 32]).unwrap();
    assert_eq!(selected, app.selected);
    assert!(app
        .composers
        .values()
        .any(|c| c.record.remote_id.as_deref() == Some("phone") && c.running()));
    app.remote.commands = Default::default();
    assert_eq!(
        bridge::execute(&mut app, &cmd, true, [4; 32]).unwrap(),
        "phone"
    );
    assert!(bridge::execute(&mut app, &cmd, true, [5; 32]).is_err());
}

#[test]
#[ignore = "requires a T3 Code checkout with the contracts dependencies installed"]
fn t3_client_interop() {
    let path = std::env::var("T3_CONTRACTS").expect("path to T3 Code packages/contracts");
    let mut app = fixture();
    crate::computers::demo(&mut app);
    app.share_computer("dev-linux");
    let external = app
        .catalog
        .entries()
        .find(|e| e.title.contains("Fix flaky webhook"))
        .unwrap()
        .key();
    app.live.owners.insert(
        external,
        crate::presence::Owner {
            activity: agent_history_lib::Activity::Working,
            attach: false,
        },
    );
    let ip = if std::env::var_os("T3_TEST_TAILSCALE").is_some() {
        tailscale_ip().unwrap()
    } else {
        Ipv4Addr::LOCALHOST
    };
    let project = app.roots.data_dir.join("phone repo");
    std::fs::create_dir_all(&project).unwrap();
    let git = |args: &[&str]| {
        assert!(Command::new("git")
            .current_dir(&project)
            .args(args)
            .output()
            .unwrap()
            .status
            .success())
    };
    git(&["init", "--initial-branch=main"]);
    let mock = which::which("gh").is_ok_and(|bin| {
        bin == std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mobile-bin/gh")
    });
    if mock {
        git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/example/mobile-fixture.git",
        ]);
    }

    for (name, value) in [
        ("user.email", "mobile@example.invalid"),
        ("user.name", "Example"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "disabled-hooks"),
        ("core.autocrlf", "false"),
    ] {
        git(&["config", name, value]);
    }
    std::fs::write(project.join("example.txt"), "one 🪴\n").unwrap();
    git(&["add", "example.txt"]);
    git(&["commit", "-m", "fixture"]);
    let cwd = project.to_str().unwrap().to_owned();
    app.create_local(
        cwd.clone(),
        crate::models::Choice::default_for(agent_history_lib::Harness::Codex),
        None,
        None,
        None,
        String::new(),
    );
    let phone = app.selected.clone().unwrap();
    scenes::open(&mut app, "Retry billing client");
    scenes::example_answer(&mut app);
    let key = app.selected.clone().unwrap();
    let (answer, mut received) = oneshot::channel();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let c = app.composers.get_mut(&key).unwrap();
    c.cancel = Some(stop);
    c.preview = Some(crate::conversation::Preview::new(
        &Default::default(),
        "Review changes".into(),
    ));
    c.approvals.push_back(Approval {
        id: 41,
        title: "Run command".into(),
        detail: "echo test".into(),
        prompt: Prompt::Command,
        answer,
    });
    let (answer, mut reply) = oneshot::channel();
    c.approvals.push_back(Approval {
        id: 42,
        title: "Tests".into(),
        detail: "Which tests?".into(),
        prompt: Prompt::Question {
            secret: false,
            id: "tests".into(),
            options: vec![
                crate::runner::QuestionOption {
                    label: "All tests".into(),
                    description: "".into(),
                },
                crate::runner::QuestionOption {
                    label: "Quick tests".into(),
                    description: "Smoke tests only".into(),
                },
            ],
        },
        answer,
    });
    app.remote.source = true;
    let url = start(&mut app, ip);
    let status = pump(&mut app, move || {
        Command::new("bun")
            .args(["-e", include_str!("../../tests/t3-client.ts")])
            .env("T3_TEST_PROJECT", cwd)
            .env("T3_MOCK_GITHUB", if mock { "yes" } else { "no" })
            .env("PAIR_URL", url)
            .current_dir(path)
            .status()
            .unwrap()
    });
    assert!(status.success());
    if mock {
        let log = std::fs::read_to_string(project.join(".git/fixture-reviews")).unwrap();
        assert!(log.contains("event=APPROVE") && log.contains("commit_id="));
    }
    assert_ne!(
        app.work.records[&phone.row_key()]
            .start
            .as_ref()
            .unwrap()
            .cwd,
        project.to_str().unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(project.join("example.txt")).unwrap(),
        "two 🪴\n"
    );
    assert_eq!(received.try_recv(), Ok(Reply::Decline));
    assert_eq!(reply.try_recv(), Ok(Reply::Answer("Quick tests".into())));
    assert!(*stopped.borrow());
    assert!(app
        .work
        .records
        .values()
        .any(|r| r.remote_id.as_deref() == Some("another")
            && r.start
                .as_ref()
                .is_some_and(|s| s.cwd.starts_with("ssh://office-pc/"))));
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
    let error = bridge::execute(&mut app, &send, false, [3; 32]).unwrap_err();
    assert!(error.to_string().contains("Open in Codex"), "{error}");
    let c = &app.composers[&key];
    assert!(!c.running());
    assert_eq!(c.draft.text, "Mac draft");
    assert!(c.record.queue.is_empty());
}

async fn exchange(url: &str) -> (&str, String, reqwest::Client) {
    let (base, code) = url.split_once("/#token=").unwrap();
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let descriptor = http
        .get(format!("{base}/.well-known/t3/environment"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(descriptor["orchestrationProtocolVersion"], 2);
    let shell = format!("{base}/api/orchestration/shell");
    assert_eq!(http.get(&shell).send().await.unwrap().status(), 401);
    assert_eq!(
        http.get(&shell)
            .header("origin", "http://other.example")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let exchange = |code: &str| {
        http.post(format!("{base}/oauth/token")).form(&[
            (
                "grant_type",
                "urn:ietf:params:oauth:grant-type:token-exchange",
            ),
            (
                "subject_token_type",
                "urn:t3:params:oauth:token-type:environment-bootstrap",
            ),
            (
                "requested_token_type",
                "urn:ietf:params:oauth:token-type:access_token",
            ),
            ("subject_token", code),
        ])
    };
    assert_eq!(exchange("wrong").send().await.unwrap().status(), 401);
    let grant = exchange(code)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(exchange(code).send().await.unwrap().status(), 401);
    let token = grant["access_token"].as_str().unwrap();
    (base, token.to_string(), http)
}

#[test]
fn media_tickets_only_tunnel_loopback_and_reader_tickets_only_open_once() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut app = fixture();
    let key = app.selected.clone().unwrap();
    let id = bridge::thread_id(&app, &key);
    app.remote.terminal = true;
    let url = start(&mut app, Ipv4Addr::LOCALHOST);
    app.remote.paired = true;
    app.set_phone_tab(77, key.clone(), "https://example.test/".to_owned())
        .unwrap();
    let preview_thread = id.clone();
    let read = json!({"type":"message.dispatch","commandId":"read","messageId":"m","text":"!read","threadId":id});
    bridge::execute(&mut app, &read, false, [0; 32]).unwrap();
    let response = app.remote.controls.notice(&id).unwrap().reply;
    let ticket = response
        .split_once('#')
        .unwrap()
        .1
        .split_once(')')
        .unwrap()
        .0
        .to_string();
    let anchor = pump(&mut app, move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (base, token, http) = exchange(&url).await;
                let media = http
                    .post(format!("{base}/api/auth/websocket-ticket/media"))
                    .bearer_auth(&token)
                    .send()
                    .await
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap();
                let credential = media["ticket"].as_str().unwrap();
                let ws = base.replace("http://", "ws://");
                let preview=format!("{ws}/api/preview-stream/ws?threadId={preview_thread}&tabId=77&paused=true&wsTicket=");
                assert!(connect_async(format!("{preview}invalid")).await.is_err());
                let (mut viewer,_)=connect_async(format!("{preview}{credential}")).await.unwrap();
                let control:Value=serde_json::from_str(viewer.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
                assert_eq!(control["canOperate"],false);
                viewer.close(None).await.unwrap();
                let dial = |port: u16| {
                    connect_async(format!(
                        "{ws}/api/preview/tunnel?wsTicket={credential}&port={port}"
                    ))
                };
                let own = base.rsplit_once(':').unwrap().1.parse::<u16>().unwrap();
                assert!(dial(own).await.is_err());
                assert!(dial(mobile::PORT).await.is_err());
                assert!(connect_async(format!("{ws}/ws?wsTicket={credential}"))
                    .await
                    .is_err());
                let echo = loop {
                    let candidate = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                        .await
                        .unwrap();
                    if tunnel::allowed(candidate.local_addr().unwrap().port(), own) {
                        break candidate;
                    }
                };
                let port = echo.local_addr().unwrap().port();
                let echo_task = tokio::spawn(async move {
                    for _ in 0..2 {
                        let (mut client, _) = echo.accept().await.unwrap();
                        let mut buf = [0; 5];
                        client.read_exact(&mut buf).await.unwrap();
                        client.write_all(&buf).await.unwrap();
                    }
                });
                for _ in 0..2 {
                    let (mut socket, _) = dial(port).await.unwrap();
                    let bytes = Frame::Binary(vec![0, 255, 1, 3, 7].into());
                    socket.send(bytes.clone()).await.unwrap();
                    assert_eq!(socket.next().await.unwrap().unwrap(), bytes);
                }
                echo_task.await.unwrap();
                let endpoint = format!("{base}/api/read");
                let reader = || http.post(&endpoint).bearer_auth(&ticket);
                let doc = reader()
                    .send()
                    .await
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap();
                assert_eq!(reader().send().await.unwrap().status(), 401);
                let anchor = doc["rows"][0]["key"].as_str().unwrap().to_string();
                let save = || {
                    http.post(format!("{endpoint}/position"))
                        .bearer_auth(doc["token"].as_str().unwrap())
                        .json(&json!({"sequence":1,"anchor":anchor}))
                };
                assert_eq!(save().send().await.unwrap().status(), 204);
                assert_eq!(save().send().await.unwrap().status(), 401);
                anchor
            })
    });
    assert!(!app.running(&key));
    assert_eq!(
        app.composers[&key]
            .record
            .reading
            .as_ref()
            .unwrap()
            .anchor
            .as_ref(),
        Some(&anchor)
    );
    app.work.flush().unwrap();
    let saved = crate::workspace::Workspace::load(&app.roots.data_dir, app.workers.outbox());
    let saved = saved.records[&key.row_key()].reading.clone().unwrap();
    assert_eq!(saved.anchor, Some(anchor));
    assert!(saved.visited.is_some());
    assert_eq!(reader::from_phone(&app), Some(key));
    app.stop_remote();
}

#[test]
fn phone_workspace_actions_use_session_ownership_and_separate_grants() {
    let mut app = fixture();
    crate::computers::demo(&mut app);
    app.share_computer("dev-linux");
    let entry = app
        .catalog
        .entries()
        .find(|e| e.title == "Linux billing server")
        .unwrap();
    let id = bridge::thread_id(&app, &entry.key());
    let action = |cmd: &str, text: &str| json!({"type":"message.dispatch","threadId":id,"commandId":cmd,"messageId":cmd,"text":text});
    let preview = action("preview", "!preview 3000");
    let rewind = action("rewind", "!rewind");
    app.remote.address = Some(SocketAddr::from((Ipv4Addr::LOCALHOST, 3774)));
    assert!(bridge::execute(&mut app, &preview, false, [1; 32]).is_err());
    app.remote.terminal = true;
    bridge::execute(&mut app, &preview, false, [1; 32]).unwrap();
    assert!(app
        .remote
        .controls
        .notice(&id)
        .unwrap()
        .reply
        .contains("localhost:64000"));
    assert!(bridge::execute(
        &mut app,
        &action("blocked", "!preview 3774"),
        false,
        [2; 32]
    )
    .is_err());
    assert!(bridge::execute(&mut app, &rewind, false, [3; 32]).is_err());
    app.share_computer("dev-linux");
    assert!(bridge::execute(
        &mut app,
        &action("unshared", "!preview 3000"),
        false,
        [4; 32]
    )
    .is_err());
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
    bridge::execute(&mut relay, &reply, false, [0; 32]).unwrap();
    let sent = continuity::snapshot(&relay, Some(&host));
    assert!(continuity::receive(&mut direct, None, sent.clone()));
    assert_eq!(result.try_recv(), Ok(Reply::Allow));
    assert!(!continuity::receive(&mut direct, None, sent));
    let ack = continuity::snapshot(&direct, None);
    continuity::receive(&mut relay, Some(&host), ack);
    assert!(bridge::row(&relay, &e).pending.is_none());
    let cancel = json!({"type":"queued-run.cancel","runId":bridge::queued_id(&row.queue[0],0),"commandId":"remove","threadId":row.id});
    bridge::execute(&mut relay, &cancel, false, [1; 32]).unwrap();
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
    bridge::execute(&mut app, &command, false, [3; 32]).unwrap();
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
    let snapshot = wire::thread(Uuid::nil(), a, &Default::default(), None, None).unwrap();
    assert_eq!(
        snapshot["projection"]["messages"]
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
