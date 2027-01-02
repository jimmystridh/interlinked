use std::fs;
use std::io::BufReader;
use std::path::Path;
use std::process::{Command, Stdio};

use agent_history_lib::Harness;
use interlinked_host::catalog::SessionKey;
use interlinked_host::models::Choice;
use interlinked_host::protocol::{self, Control, Event, Request, Target};
use interlinked_host::runner::Reply;
use interlinked_host::workspace::Mode;

fn sample(root: &Path) -> SessionKey {
    let dir = root.join(".codex/sessions");
    fs::create_dir_all(&dir).unwrap();
    let header = serde_json::json!({"type":"session_meta","payload":{"id":"session-1","cwd":root}});
    let message = serde_json::json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Remote project"}]}});
    fs::write(
        dir.join("rollout-sample.jsonl"),
        format!("{header}\n{message}\n"),
    )
    .unwrap();
    SessionKey {
        harness: Harness::Codex,
        id: "session-1".into(),
    }
}

fn start(
    root: &Path,
    request: Request,
) -> (
    std::process::Child,
    BufReader<std::process::ChildStdout>,
    std::process::ChildStdin,
) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_interlinked-host"))
        .current_dir(root)
        .arg("--stdio")
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root)
        .env("XDG_DATA_HOME", root)
        .env("CLAUDE_CONFIG_DIR", root.join(".claude"))
        .env("CODEX_HOME", root.join(".codex"))
        .env("CODEX_BINARY", root.join("fixture"))
        .env("CLAUDE_BINARY", root.join("fixture"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut stdin = child.stdin.take().unwrap();
    assert!(matches!(
        protocol::read(&mut stdout).unwrap(),
        Event::Hello {
            version: protocol::VERSION
        }
    ));
    protocol::write(&mut stdin, &request).unwrap();
    (child, stdout, stdin)
}

fn invoke(root: &Path, request: Request) -> Vec<Event> {
    let (mut child, mut stdout, mut stdin) = start(root, request);
    let mut events = vec![];
    loop {
        let event: Event = protocol::read(&mut stdout).unwrap();
        if let Event::Approval { id, .. } = &event {
            protocol::write(
                &mut stdin,
                &Control::Answer {
                    id: id + 100,
                    reply: Reply::Allow,
                },
            )
            .unwrap();
            protocol::write(
                &mut stdin,
                &Control::Answer {
                    id: *id,
                    reply: Reply::Decline,
                },
            )
            .unwrap();
        }
        let done = matches!(event, Event::Done(_));
        events.push(event);
        if done {
            break;
        }
    }
    drop(stdin);
    assert!(child.wait().unwrap().success());
    events
}

#[test]
fn remote_tools_keep_their_order_and_status_without_shipping_private_details() {
    use agent_history_lib::{Part, ToolKind, ToolStatus};
    use std::io::Write;
    let temp = tempfile::tempdir().unwrap();
    let key = sample(temp.path());
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(temp.path().join(".codex/sessions/rollout-sample.jsonl"))
        .unwrap();
    for payload in [
        serde_json::json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Checking"}]}),
        serde_json::json!({"type":"custom_tool_call","name":"exec","call_id":"c1","input":r#"await tools.exec_command({cmd:"cargo build"})"#}),
        serde_json::json!({"type":"custom_tool_call_output","call_id":"c1","output":r#"{"output":"private output","metadata":{"exit_code":1}}"#}),
        serde_json::json!({"type":"reasoning","summary":[{"text":"private reasoning"}]}),
        serde_json::json!({"type":"function_call","name":"exec_command","call_id":"c2","arguments":r#"{"cmd":"cat lib.rs","env":"private input"}"#}),
        serde_json::json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done"}]}),
    ] {
        writeln!(
            file,
            "{}",
            serde_json::json!({"type":"response_item","payload":payload})
        )
        .unwrap();
    }
    drop(file);
    let read = |structured| {
        let events = invoke(
            temp.path(),
            Request::Read {
                key: key.clone(),
                cwd: temp.path().display().to_string(),
                before: None,
                structured,
            },
        );
        let Event::Transcript { mut messages, .. } = events.into_iter().next().unwrap() else {
            panic!("missing transcript")
        };
        messages.pop().unwrap()
    };
    let msg = read(true);
    assert!(!serde_json::to_string(&msg).unwrap().contains("private"));
    let turn = msg.into_turn();
    let [Part::Text { text: before, .. }, Part::ToolCall(cmd), Part::ToolCall(read_file), Part::Text { text: after, .. }] =
        turn.parts.as_slice()
    else {
        panic!("wrong part order")
    };
    assert_eq!((before.as_str(), after.as_str()), ("Checking", "Done"));
    assert_eq!(
        (cmd.key.as_str(), cmd.target.as_str()),
        ("c1", "cargo build")
    );
    assert_eq!(
        (cmd.kind, cmd.status),
        (ToolKind::Command, ToolStatus::Failed)
    );
    assert_eq!(
        (read_file.kind, read_file.status),
        (ToolKind::Read, ToolStatus::Running)
    );
    assert!(cmd.deferred);
    assert_eq!(cmd.exit_code, Some(1));
    let events = invoke(
        temp.path(),
        Request::Detail {
            key: key.clone(),
            cwd: temp.path().display().to_string(),
            archived: false,
            child: None,
            call: cmd.key.clone(),
        },
    );
    let Event::Detail(detail) = &events[0] else {
        panic!("missing tool detail")
    };
    assert_eq!(detail.output.as_deref(), Some("private output"));
    assert_eq!(detail.command.as_deref(), Some("cargo build"));
    assert!(!serde_json::to_string(&detail)
        .unwrap()
        .contains("private input"));
    assert!(read(false).body.contains("exec · cargo build · Failed"));
}

#[test]
fn remote_replies_survive_structured_and_legacy_history() {
    use agent_history_lib::{Part, Role, Turn};
    let raw = r#"<send_user_message_question_reply>[{"question":"Which tests?","answer":"All"}]</send_user_message_question_reply>"#;
    let turn = Turn {
        key: "u".into(),
        role: Role::User,
        model: None,
        timestamp_ms: None,
        parts: agent_history_lib::question_replies("u", raw).unwrap(),
    };
    let summary = protocol::Message::from_turn(&turn, true).unwrap();
    let bytes = protocol::encode(&summary).unwrap();
    let decoded: protocol::Message = serde_json::from_slice(&bytes).unwrap();
    let mut legacy = protocol::Message::from_turn(&turn, false).unwrap();
    assert_eq!(legacy.body, "Which tests?\nAll");
    legacy.body = raw.into();
    for message in [decoded, legacy] {
        assert!(
            matches!(message.into_turn().parts.as_slice(), [Part::Answer{question,answer,..}] if question=="Which tests?" && answer=="All")
        );
    }
}

#[test]
fn reads_the_selected_native_session_and_rejects_a_moved_or_missing_target() {
    let temp = tempfile::tempdir().unwrap();
    let key = sample(temp.path());
    let cwd = temp.path().display().to_string();
    let events = invoke(
        temp.path(),
        Request::Read {
            key: key.clone(),
            cwd: cwd.clone(),
            before: None,
            structured: false,
        },
    );
    assert!(
        matches!(&events[..],[Event::Transcript{messages,..},Event::Done(Ok(()))] if messages[0].body=="Remote project")
    );
    let presence = invoke(
        temp.path(),
        Request::Presence {
            viewed: vec![],
            sync: None,
            watching: vec![(key.clone(), cwd.clone()), (key.clone(), "missing".into())],
        },
    );
    assert!(
        matches!(&presence[..],[Event::Presence{checked,..},Event::Done(Ok(()))] if checked==&[(key.clone(),None)])
    );
    for target in [
        Target::Resume {
            key,
            cwd: format!("{cwd}/other"),
        },
        Target::Resume {
            key: SessionKey {
                harness: Harness::Codex,
                id: "missing".into(),
            },
            cwd,
        },
    ] {
        let result = invoke(
            temp.path(),
            Request::Turn {
                target,
                choice: Choice::default_for(Harness::Codex),
                mode: Mode::Supervised,
                text: "test".into(),
            },
        );
        assert!(matches!(&result[..],[Event::Done(Err(e))] if e.contains("Session missing")));
    }
}

#[cfg(unix)]
#[test]
fn streams_and_routes_only_matching_approvals_for_new_and_resumed_sessions() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let cwd = root.display().to_string();
    let key = sample(root);
    fs::write(root.join("fixture"), include_str!("fixtures/codex.sh")).unwrap();
    fs::set_permissions(root.join("fixture"), fs::Permissions::from_mode(0o700)).unwrap();
    let events = invoke(root, Request::List);
    assert!(
        matches!(&events[..],[Event::Catalog{sessions,..},Event::Done(Ok(()))] if sessions.iter().any(|session|session.key==key && session.cwd==cwd))
    );
    for (target, new) in [
        (
            Target::Resume {
                key,
                cwd: cwd.clone(),
            },
            false,
        ),
        (Target::New { cwd }, true),
    ] {
        let events = invoke(
            root,
            Request::Turn {
                target,
                choice: Choice::default_for(Harness::Codex),
                mode: Mode::Supervised,
                text: "check\nwith quotes ' \"".into(),
            },
        );
        assert!(
            matches!(events.last(), Some(Event::Done(Ok(())))),
            "{events:?}"
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::Bound(id) if id=="session-1")));
        assert!(events
            .iter()
            .any(|e| matches!(e,Event::Delta(text) if text=="Hi")));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Approval { .. }))
                .count(),
            2
        );
        let requests = fs::read_to_string(root.join("requests")).unwrap();
        assert!(requests.contains(if new { "thread/start" } else { "thread/resume" }));
        assert!(requests.contains("decline"));
        assert!(!requests.contains("\"accept\""));
    }
}

#[test]
fn an_open_codex_rollout_is_readable_but_refuses_a_second_writer_even_without_sqlite() {
    use interlinked_host::protocol::Busy;
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let key = sample(root);
    let cwd = root.display().to_string();
    let dir = root.join(".codex/thread-writer-locks");
    fs::create_dir_all(&dir).unwrap();
    let lock = fs::File::create(dir.join(format!("{}.lock", key.id))).unwrap();
    lock.lock().unwrap();
    let presence = || {
        invoke(
            root,
            Request::Presence {
                viewed: vec![],
                sync: None,
                watching: vec![(key.clone(), cwd.clone())],
            },
        )
    };
    assert!(
        matches!(&presence()[..],[Event::Presence{owners,checked,..},Event::Done(Ok(()))] if owners.iter().any(|o|o.id==key.id && o.activity==agent_history_lib::Activity::Open) && checked==&[(key.clone(),Some(Busy::Open))])
    );
    let read = || {
        invoke(
            root,
            Request::Read {
                key: key.clone(),
                cwd: cwd.clone(),
                before: None,
                structured: false,
            },
        )
    };
    assert!(matches!(
        read().first(),
        Some(Event::Transcript {
            busy: Some(Busy::Open),
            ..
        })
    ));
    let events = invoke(
        root,
        Request::Turn {
            target: Target::Resume {
                key: key.clone(),
                cwd: cwd.clone(),
            },
            choice: Choice::default_for(Harness::Codex),
            mode: Mode::Supervised,
            text: "Never sent".into(),
        },
    );
    assert!(
        matches!(&events[..],[Event::Done(Err(error))] if error.contains("Open in Codex")),
        "{events:?}"
    );
    drop(lock);
    assert!(
        matches!(&presence()[..],[Event::Presence{owners,checked,..},Event::Done(Ok(()))] if owners.is_empty() && checked==&[(key.clone(),None)])
    );
    assert!(matches!(
        read().first(),
        Some(Event::Transcript { busy: None, .. })
    ));
}

#[cfg(unix)]
#[test]
fn live_claude_permissions_reach_the_worker_and_replay_without_answering_a_prompt() {
    use interlinked_host::protocol::Job;
    use interlinked_host::runner::TurnCommand;
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("fixture"), include_str!("fixtures/claude.sh")).unwrap();
    fs::set_permissions(root.join("fixture"), fs::Permissions::from_mode(0o700)).unwrap();
    let id = uuid::Uuid::new_v4();
    let request = Request::Start {
        id,
        live_permissions: true,
        live_agents: true,
        lifecycle: false,
        job: Box::new(Job {
            plan: false,
            guidance: Default::default(),
            browser: None,
            target: Target::New {
                cwd: root.display().to_string(),
            },
            choice: Choice::default_for(Harness::Claude),
            mode: Mode::ReadOnly,
            text: "plan".into(),
            files: vec![],
            usage: None,
            compact: false,
        }),
    };
    let (mut child, mut output, mut input) = start(root, request);
    let change = uuid::Uuid::new_v4();
    let mut approval = None;
    let mut confirmed = false;
    loop {
        match protocol::read(&mut output).unwrap() {
            Event::Approval { id, .. } => {
                approval = Some(id);
                protocol::write(
                    &mut input,
                    &Control::Turn(TurnCommand::SetPermissions {
                        id: change,
                        mode: Mode::Auto,
                    }),
                )
                .unwrap();
            }
            Event::Permissions(report) if report.request == Some(change) => {
                assert_eq!(report.active, Mode::Auto);
                assert!(report.error.is_none());
                confirmed = true;
                protocol::write(
                    &mut input,
                    &Control::Answer {
                        id: approval.unwrap(),
                        reply: Reply::Decline,
                    },
                )
                .unwrap();
            }
            Event::Withdraw(_) => assert!(confirmed),
            Event::Heartbeat => panic!("worker did not confirm the permission change"),
            Event::Done(outcome) => {
                outcome.unwrap();
                break;
            }
            _ => {}
        }
    }
    drop(input);
    assert!(child.wait().unwrap().success());
    assert!(confirmed);
    let replay = invoke(
        root,
        Request::Follow {
            id,
            live_permissions: true,
            live_agents: true,
            lifecycle: false,
        },
    );
    assert!(replay
        .iter()
        .any(|e| matches!(e, Event::Permissions(p) if p.active == Mode::Auto)));
    let legacy = invoke(
        root,
        Request::Follow {
            id,
            live_permissions: false,
            live_agents: false,
            lifecycle: false,
        },
    );
    assert!(!legacy.iter().any(|e| matches!(e, Event::Permissions(_))));
    let calls = fs::read_to_string(root.join("requests")).unwrap();
    assert_eq!(calls.matches("\"type\":\"user\"").count(), 1);
    assert_eq!(
        calls.matches("\"subtype\":\"set_permission_mode\"").count(),
        1
    );
    assert!(calls.contains("\"mode\":\"auto\""));
    assert!(calls.contains("\"behavior\":\"deny\""));
}

#[cfg(unix)]
#[test]
fn reconnecting_after_approval_never_restarts_the_turn() {
    use interlinked_host::protocol::{Attachment, Job};
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let key = sample(root);
    fs::write(root.join("fixture"), include_str!("fixtures/codex.sh")).unwrap();
    fs::set_permissions(root.join("fixture"), fs::Permissions::from_mode(0o700)).unwrap();
    let id = uuid::Uuid::new_v4();
    let request = || Request::Start {
        id,
        live_permissions: true,
        live_agents: true,
        lifecycle: false,
        job: Box::new(Job {
            plan: false,
            guidance: Default::default(),
            browser: None,
            target: Target::Resume {
                key: key.clone(),
                cwd: root.display().to_string(),
            },
            choice: Choice::default_for(Harness::Codex),
            mode: Mode::Supervised,
            text: "exactly once".into(),
            files: vec![Attachment {
                name: "notes.txt".into(),
                base64: "aGk=".into(),
            }],
            usage: None,
            compact: false,
        }),
    };
    let (mut observer, mut output, input) = start(root, request());
    loop {
        match protocol::read(&mut output).unwrap() {
            Event::Approval { .. } => break,
            Event::Done(result) => panic!("worker ended before approval: {result:?}"),
            _ => {}
        }
    }
    observer.kill().unwrap();
    observer.wait().unwrap();
    drop((input, output));
    let events = invoke(
        root,
        Request::Follow {
            id,
            live_permissions: true,
            live_agents: true,
            lifecycle: false,
        },
    );
    assert!(
        matches!(events.last(), Some(Event::Done(Ok(())))),
        "{events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::Approval { .. }))
            .count(),
        2
    );
    let replay = invoke(
        root,
        Request::Follow {
            id,
            live_permissions: true,
            live_agents: true,
            lifecycle: false,
        },
    );
    assert!(!replay.iter().any(|e| matches!(e, Event::Approval { .. })));
    assert!(
        matches!(&invoke(root,request())[..],[Event::Done(Err(e))] if e.contains("already submitted"))
    );
    let requests = fs::read_to_string(root.join("requests")).unwrap();
    assert_eq!(requests.matches("\"method\":\"turn/start\"").count(), 1);
    assert!(requests.contains("notes.txt"));
    assert!(requests.contains("thread/resume"));
}

#[cfg(unix)]
#[test]
fn remote_shell_treats_the_entire_directory_as_data() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("a space; $(exit 7) '");
    fs::create_dir(&dir).unwrap();
    let script = temp.path().join("shell");
    fs::write(&script, "#!/bin/sh\npwd -P\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_interlinked-host"))
        .env("SHELL", script)
        .arg("--shell")
        .arg(URL_SAFE_NO_PAD.encode(dir.to_str().unwrap()))
        .output()
        .unwrap();
    assert!(result.status.success());
    assert_eq!(
        String::from_utf8(result.stdout).unwrap().trim(),
        dir.canonicalize().unwrap().to_str().unwrap()
    );
}

#[cfg(unix)]
#[test]
fn remote_archive_can_be_read_and_restored_in_the_same_project() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    agent_history_lib::fixtures::build_fixture_home(root, 1_767_225_600_000).unwrap();
    let list = invoke(root, Request::List);
    let Event::Catalog { sessions, .. } = &list[0] else {
        panic!("{list:?}")
    };
    for harness in [Harness::Codex, Harness::Claude] {
        let session = sessions.iter().find(|s| s.key.harness == harness).unwrap();
        let key = session.key.clone();
        let cwd = session.cwd.clone();
        let change = |archive| {
            invoke(
                root,
                Request::Archive {
                    key: key.clone(),
                    cwd: cwd.clone(),
                    peer: None,
                    archive,
                },
            )
        };
        let moved = change(true);
        assert!(
            matches!(&moved[..], [Event::Archived, Event::Done(Ok(()))]),
            "{moved:?}"
        );
        assert!(
            matches!(invoke(root,Request::List).first(),Some(Event::Catalog{jobs:true,archived,sessions,..}) if !sessions.iter().any(|s|s.key==key) && archived.iter().any(|s|s.key==key))
        );
        assert!(matches!(
            invoke(
                root,
                Request::ReadArchive {
                    key: key.clone(),
                    cwd: cwd.clone(),
                    before: None,
                    structured: true,
                }
            )
            .first(),
            Some(Event::Transcript { .. })
        ));
        let restored = change(false);
        assert!(
            matches!(&restored[..], [Event::Archived, Event::Done(Ok(()))]),
            "{restored:?}"
        );
        assert!(
            matches!(invoke(root,Request::List).first(),Some(Event::Catalog{sessions,archived,..}) if !archived.iter().any(|s|s.key==key) && sessions.iter().any(|s|s.key==key))
        );
    }
}

#[cfg(unix)]
#[test]
fn transfer_round_trips_native_history_between_isolated_homes_over_stdio() {
    use interlinked_host::transfer::{Operation, Response, Source};
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir().unwrap();
    let cwd = dest.path().join("remote project");
    fs::create_dir(&cwd).unwrap();
    let path = cwd.to_str().unwrap().to_string();
    let cli = dest.path().join("fixture");
    fs::write(&cli, include_str!("fixtures/codex.sh")).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let key = sample(home.path());
    let source = Source {
        key: key.clone(),
        peer: None,
        cwd: home.path().display().to_string(),
    };
    let run = |root: &Path, op| {
        let mut events = invoke(root, Request::Transfer(op));
        assert!(
            matches!(events.last(), Some(Event::Done(Ok(())))),
            "{:?}",
            events.last()
        );
        let Event::Transfer(r) = events.remove(0) else {
            panic!()
        };
        r
    };
    let Response::Folders(f) = run(
        dest.path(),
        Operation::Browse {
            path: Some(dest.path().display().to_string()),
        },
    ) else {
        panic!()
    };
    assert_eq!(f.children, std::slice::from_ref(&path));
    let Response::Exported(sessions) = run(home.path(), Operation::Export(source.clone())) else {
        panic!()
    };
    let Response::Imported(ids) = run(
        dest.path(),
        Operation::Import {
            cwd: path.clone(),
            sessions,
        },
    ) else {
        panic!()
    };
    assert_ne!(ids[0], key);
    for (root, cwd, key) in [
        (home.path(), source.cwd, key),
        (dest.path(), path, ids[0].clone()),
    ] {
        let read = invoke(
            root,
            Request::Read {
                key,
                cwd,
                before: None,
                structured: false,
            },
        );
        assert!(
            matches!(&read[..],[Event::Transcript{messages,..},Event::Done(Ok(()))] if messages[0].body=="Remote project")
        );
    }
}

#[test]
fn usage_over_ssh_sends_measurements_without_prompt_text() {
    use std::io::Write;

    let temp = tempfile::tempdir().unwrap();
    sample(temp.path());
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(temp.path().join(".codex/sessions/rollout-sample.jsonl"))
        .unwrap();
    for row in [
        r#"{"type":"turn_context","payload":{"model":"demo-model"}}"#,
        r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Sensitive message"}]}}"#,
        r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":7}}}}"#,
    ] {
        writeln!(file, "{row}").unwrap();
    }
    drop(file);
    let events = invoke(temp.path(), Request::UsageReport);
    let [Event::UsageReport(samples), Event::Done(Ok(()))] = &events[..] else {
        panic!("Missing usage report");
    };
    let encoded = serde_json::to_string(samples).unwrap();
    assert!(!encoded.contains("Sensitive message"));
    assert!(!encoded.contains("Remote project"));
    let sample = samples
        .iter()
        .find(|s| s.model.as_deref() == Some("demo-model"))
        .unwrap();
    let tokens = sample.tokens.unwrap();
    assert_eq!((tokens.input, tokens.output, tokens.cached), (40, 7, 60));
}

#[test]
fn project_tools_returns_local_servers_without_secrets() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join(".mcp.json"), r#"{"mcpServers":{"fixture":{"type":"http","url":"https://example.test/mcp?token=private-value"}}}"#).unwrap();
    let events = invoke(
        dir,
        Request::ProjectTools {
            cwd: dir.display().to_string(),
            toggle: None,
        },
    );
    let [Event::ProjectTools(catalog), Event::Done(Ok(()))] = &events[..] else {
        panic!("missing catalog")
    };
    assert!(catalog.servers.iter().any(|server| server.name == "fixture"
        && server.origin.as_deref() == Some("https://example.test")));
    assert!(!serde_json::to_string(catalog)
        .unwrap()
        .contains("private-value"));
}

#[cfg(unix)]
#[test]
fn code_and_conversation_arrive_together_at_the_verified_worktree() {
    use interlinked_host::source::Repo;
    use interlinked_host::transfer::{
        code::{Request as Code, Response as Reply},
        Operation, Response, Source,
    };
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir().unwrap();
    let root = home.path();
    let remote = dest.path();
    let cli = remote.join("fixture");
    fs::write(&cli, include_str!("fixtures/codex.sh")).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let source = Source {
        key: sample(root),
        cwd: root.display().to_string(),
        peer: None,
    };
    let project = Repo {
        root: root.to_owned(),
    };
    let cwd = remote.join("repo").display().to_string();
    project.git(&["init", "--initial-branch=main"]).unwrap();
    for (name, value) in [
        ("user.email", "test@example.invalid"),
        ("user.name", "Example"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "disabled-hooks"),
    ] {
        project.git(&["config", name, value]).unwrap();
    }
    fs::write(
        root.join(".gitignore"),
        ".codex/\n.claude/\ninterlinked/\nmeta-harness/\n",
    )
    .unwrap();
    project.git(&["add", ".gitignore"]).unwrap();
    project.git(&["commit", "-m", "base"]).unwrap();
    project.git(&["clone", "--no-local", ".", &cwd]).unwrap();
    fs::write(root.join("new.txt"), "unpublished").unwrap();
    let transfer = |path: &Path, op| {
        let events = invoke(path, Request::Transfer(op));
        assert!(
            matches!(events.last(), Some(Event::Done(Ok(())))),
            "{:?}",
            events.last()
        );
        let Some(Event::Transfer(reply)) = events.into_iter().next() else {
            panic!()
        };
        reply
    };
    let code = |path: &Path, op| {
        let Response::Code(reply) = transfer(path, Operation::Code(op)) else {
            panic!()
        };
        reply
    };
    let Response::Exported(sessions) = transfer(root, Operation::Export(source.clone())) else {
        panic!()
    };
    let Reply::Base(base) = code(remote, Code::Base(cwd.clone())) else {
        panic!()
    };
    let Reply::Prepared {
        ticket,
        total,
        digest,
        workspace,
    } = code(
        root,
        Code::Prepare {
            source: source.clone(),
            base,
        },
    )
    else {
        panic!()
    };
    assert!(total > 0 && total < 4 * 1024 * 1024);
    let Reply::Data(data) = code(root, Code::Read { ticket, offset: 0 }) else {
        panic!()
    };
    code(
        remote,
        Code::Write {
            ticket,
            offset: 0,
            data,
        },
    );
    let prior = interlinked_host::transfer::revision(&sessions);
    let Reply::Imported {
        keys,
        cwd: worktree,
    } = code(
        remote,
        Code::Import {
            ticket,
            digest,
            cwd: cwd.clone(),
            sessions,
            layout: interlinked_host::source::trees::Layout::Wtm,
        },
    )
    else {
        panic!()
    };
    assert!(
        Path::new(&worktree)
            .starts_with(remote.canonicalize().unwrap().join("code/worktrees/repo")),
        "{worktree}"
    );
    assert_eq!(
        fs::read_to_string(Path::new(&worktree).join("new.txt")).unwrap(),
        "unpublished"
    );
    assert!(!Path::new(&cwd).join("new.txt").exists());
    let events = invoke(
        remote,
        Request::Read {
            key: keys[0].clone(),
            cwd: worktree,
            before: None,
            structured: false,
        },
    );
    assert!(
        matches!(&events[..],[Event::Transcript{messages,..},Event::Done(Ok(()))] if messages[0].body=="Remote project")
    );
    fs::write(root.join("new.txt"), "changed during transfer").unwrap();
    let events = invoke(
        root,
        Request::Transfer(Operation::Code(Code::Archive {
            source: source.clone(),
            history: prior,
            workspace,
        })),
    );
    assert!(matches!(events.last(), Some(Event::Done(Err(_)))));
    assert!(matches!(
        transfer(root, Operation::Export(source)),
        Response::Exported(_)
    ));
    code(root, Code::Discard(ticket));
    code(remote, Code::Discard(ticket));
}

#[test]
#[cfg(unix)]
fn individual_stop_after_follow_keeps_the_codex_parent_and_sibling_approval_alive() {
    use interlinked_host::runner::{AgentMessage, AgentStop, TurnCommand};
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let key = sample(root);
    fs::write(root.join("fixture"), include_str!("fixtures/codex.sh")).unwrap();
    fs::set_permissions(root.join("fixture"), fs::Permissions::from_mode(0o700)).unwrap();
    for flag in ["concurrent-child", "individual-stop"] {
        fs::write(root.join(flag), "").unwrap();
    }
    let job = uuid::Uuid::new_v4();
    let (mut child, mut out, input) = start(root, resume_job(root, &key, job));
    let (token, message) = loop {
        match protocol::read(&mut out).unwrap() {
            Event::Agents(a) if a.waiting && a.running.len() == 2 => {
                let first = a.running.iter().find(|r| r.id == "early").unwrap();
                let Some(AgentStop::Ready(token)) = first.stop else {
                    panic!("{a:?}")
                };
                break (token, first.message.and_then(AgentMessage::token).unwrap());
            }
            Event::Done(r) => panic!("ended early {r:?}"),
            Event::Heartbeat => panic!("missing reviews"),
            _ => {}
        }
    };
    child.kill().unwrap();
    child.wait().unwrap();
    drop((input, out));
    let (mut follower, mut events, mut controls) = start(
        root,
        Request::Follow {
            id: job,
            live_permissions: true,
            live_agents: true,
            lifecycle: true,
        },
    );
    let mut approval = None;
    let mut reviews = Vec::new();
    let mut answered = false;
    let mut accepted = false;
    loop {
        match protocol::read(&mut events).unwrap() {
            Event::CaughtUp => {
                for _ in 0..2 {
                    protocol::write(&mut controls, &Control::Turn(TurnCommand::MessageAgent(message, "inspect tests".into()))).unwrap();
                }
            }
            Event::Agents(a) if !accepted && a.running.iter().any(|r| matches!(r.message,Some(AgentMessage::Accepted(token,_)) if token==message)) => {
                assert!(a.waiting);
                accepted = true;
                protocol::write(&mut controls,&Control::Turn(TurnCommand::Steer("continue".into()))).unwrap();
            }
            Event::Approval { id, .. } => {
                approval = Some(id);
                for target in [uuid::Uuid::new_v4(), token, token] {
                    protocol::write(
                        &mut controls,
                        &Control::Turn(TurnCommand::StopAgent(target)),
                    )
                    .unwrap();
                }
            }
            Event::Agents(a) if approval.is_some() && a.running.len() == 1 && !answered => {
                assert_eq!(a.running[0].id, "later");
                assert!(!a.waiting);
                assert!(!fs::read_to_string(root.join("requests"))
                    .unwrap()
                    .contains("sibling"));
                answered = true;
                protocol::write(
                    &mut controls,
                    &Control::Answer {
                        id: approval.unwrap(),
                        reply: Reply::Allow,
                    },
                )
                .unwrap();
            }
            Event::Review(r) => reviews.push(r.text),
            Event::Done(r) => {
                r.unwrap();
                break;
            }
            Event::Heartbeat => panic!("stalled while stopping one agent"),
            _ => {}
        }
    }
    assert!(follower.wait().unwrap().success());
    assert!(answered);
    assert!(accepted);
    assert_eq!(reviews, ["Second result"]);
    let requests = fs::read_to_string(root.join("requests")).unwrap();
    assert_eq!(requests.matches("turn/steer").count(), 1);
    let direct: serde_json::Value = serde_json::from_str(
        requests
            .lines()
            .find(|line| line.contains("turn/steer"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(direct["params"]["threadId"], "early");
    assert_eq!(direct["params"]["expectedTurnId"], "e");
    let interrupts: Vec<_> = requests
        .lines()
        .filter(|l| l.contains("turn/interrupt"))
        .collect();
    assert_eq!(interrupts.len(), 1);
    let call: serde_json::Value = serde_json::from_str(interrupts[0]).unwrap();
    assert_eq!(
        call["params"],
        serde_json::json!({"threadId":"early","turnId":"e"})
    );
    assert_eq!(requests.matches("turn/start").count(), 2);
}

#[test]
#[cfg(unix)]
fn stopping_a_codex_follow_up_finishes_the_job_before_shared_cleanup() {
    check_stopped_follow_up(false);
}

#[test]
#[cfg(unix)]
fn a_late_child_close_releases_the_stopped_writer_while_a_peer_is_parked() {
    check_stopped_follow_up(true);
}

#[cfg(unix)]
fn check_stopped_follow_up(late_close: bool) {
    use interlinked_host::runner::TurnCommand;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let key = sample(root);
    let sessions = root.join(".codex/sessions");
    let second = fs::read_to_string(sessions.join("rollout-sample.jsonl"))
        .unwrap()
        .replace("session-1", "session-2");
    fs::write(sessions.join("rollout-peer.jsonl"), second).unwrap();
    fs::write(root.join("fixture"), include_str!("fixtures/codex.sh")).unwrap();
    fs::set_permissions(root.join("fixture"), fs::Permissions::from_mode(0o700)).unwrap();
    for flag in [
        "concurrent-child",
        "stop-follow-up",
        "multiplex",
        "defer-close",
        "stall-steer",
    ] {
        fs::write(root.join(flag), "").unwrap();
    }
    let (mut child, mut out, mut input) = start(root, resume_job(root, &key, uuid::Uuid::new_v4()));
    loop {
        match protocol::read(&mut out).unwrap() {
            Event::Agents(a) if a.waiting && a.running.len() == 2 => {
                protocol::write(
                    &mut input,
                    &Control::Turn(TurnCommand::Steer("continue".into())),
                )
                .unwrap();
            }
            Event::Steered(Ok(())) => break,
            Event::Done(r) => panic!("Follow-up ended early: {r:?}"),
            Event::Heartbeat => panic!("Missing follow-up"),
            _ => {}
        }
    }
    let peer = SessionKey {
        id: "session-2".into(),
        ..key.clone()
    };
    let (mut sibling, mut other, mut controls) =
        start(root, resume_job(root, &peer, uuid::Uuid::new_v4()));
    let approval = loop {
        match protocol::read(&mut other).unwrap() {
            Event::Approval { id, .. } => break id,
            Event::Done(r) => panic!("Sibling ended early: {r:?}"),
            Event::Heartbeat => panic!("Missing approval"),
            _ => {}
        }
    };
    assert_eq!(
        fs::read_to_string(root.join("lifecycle"))
            .unwrap()
            .matches("start ")
            .count(),
        1
    );
    protocol::write(
        &mut input,
        &Control::Turn(TurnCommand::Steer("one more".into())),
    )
    .unwrap();
    let until = Instant::now() + Duration::from_secs(3);
    while !root.join("steering").exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(20));
    }
    let began = Instant::now();
    protocol::write(&mut input, &Control::Stop).unwrap();
    loop {
        match protocol::read(&mut out).unwrap() {
            Event::Done(r) => {
                assert!(r.unwrap_err().contains("Stopped"));
                break;
            }
            Event::Heartbeat => panic!("Stop waited for another Session"),
            _ => {}
        }
    }
    eprintln!(
        "Stopped while steering with a missing child close: {:?}",
        began.elapsed()
    );
    assert!(began.elapsed() < Duration::from_secs(2));
    assert!(child.wait().unwrap().success());
    let mut roots = agent_history_lib::HistoryRoots::under_home(root);
    roots.data_dir = root.join("interlinked");
    roots.turn_locks = roots.data_dir.join("turn-locks");
    let history = agent_history_lib::AgentHistory::with_roots(roots);
    let meta = history
        .list_sessions(Some(Harness::Codex))
        .into_iter()
        .find(|m| m.id == key.id)
        .unwrap();
    assert!(history.lock_turn(&meta).is_err());
    let calls = fs::read_to_string(root.join("requests")).unwrap();
    assert_eq!(
        calls.matches("\"method\":\"thread/unsubscribe\"").count(),
        4
    );
    assert_eq!(calls.matches("\"method\":\"turn/start\"").count(), 3);
    assert_eq!(calls.matches("\"method\":\"turn/steer\"").count(), 1);
    assert!(!calls.contains("\"result\":{\"decision\""));
    assert!(sibling.try_wait().unwrap().is_none());
    let action = if late_close {
        // Cross the shared unload deadline before delivering the original close.
        std::thread::sleep(Duration::from_secs(3));
        assert!(history.lock_turn(&meta).is_err());
        fs::write(root.join("send-close"), "").unwrap();
        Control::Answer {
            id: approval,
            reply: Reply::Decline,
        }
    } else {
        Control::Stop
    };
    protocol::write(&mut controls, &action).unwrap();
    loop {
        match protocol::read(&mut other).unwrap() {
            Event::Done(r) => {
                assert_eq!(r.is_ok(), late_close, "{r:?}");
                break;
            }
            Event::Heartbeat => panic!("Sibling stuck stopping"),
            _ => {}
        }
    }
    assert!(sibling.wait().unwrap().success());
    let until = Instant::now() + Duration::from_secs(6);
    while history.lock_turn(&meta).is_err() {
        assert!(
            Instant::now() < until,
            "Stopped writer guard never released"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    if late_close {
        assert!(history.idle_worker(peer.harness, &peer.id));
        let mut sibling_meta = meta.clone();
        sibling_meta.id = peer.id;
        history.release_worker(&sibling_meta).unwrap();
    }
}

#[cfg(unix)]
fn resume_job(root: &Path, key: &SessionKey, id: uuid::Uuid) -> Request {
    Request::Start {
        id,
        live_permissions: true,
        live_agents: true,
        lifecycle: true,
        job: Box::new(interlinked_host::protocol::Job {
            plan: false,
            guidance: Default::default(),
            browser: None,
            target: Target::Resume {
                key: key.clone(),
                cwd: root.display().to_string(),
            },
            choice: Choice::default_for(key.harness),
            mode: Mode::Supervised,
            text: "single submission".into(),
            files: vec![],
            usage: None,
            compact: false,
        }),
    }
}

#[test]
#[cfg(unix)]
fn lifecycle_survives_detach_duplicate_start_idle_reuse_and_release() {
    use std::os::unix::fs::PermissionsExt;
    use uuid::Uuid;
    for harness in [Harness::Codex, Harness::Claude] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut key = sample(root);
        let script = if harness == Harness::Claude {
            key.harness = harness;
            let dir = root.join(".claude/projects/fixture");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("session-1.jsonl"),format!("{}\n",serde_json::json!({"type":"user","uuid":"abc","sessionId":"session-1","cwd":root,"timestamp":"2026-09-01T10:00:00Z","message":{"role":"user","content":"Review"}}))).unwrap();
            include_str!("fixtures/claude.sh")
        } else {
            include_str!("fixtures/codex.sh")
        };
        fs::write(root.join("fixture"), script).unwrap();
        fs::set_permissions(root.join("fixture"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.join("late-child"), "").unwrap();
        let request = |id| resume_job(root, &key, id);
        let first = Uuid::new_v4();
        let (mut child, mut out, input) = start(root, request(first));
        loop {
            match protocol::read(&mut out).unwrap() {
                Event::Settled => break,
                Event::Done(r) => panic!("{harness:?} ended early: {r:?}"),
                _ => {}
            }
        }
        child.kill().unwrap();
        child.wait().unwrap();
        drop((input, out));
        fs::write(root.join("complete"), "").unwrap();
        let events = invoke(
            root,
            Request::Follow {
                id: first,
                live_permissions: true,
                live_agents: true,
                lifecycle: true,
            },
        );
        let runtime = |events: &[Event], job| {
            assert!(
                matches!(events.last(), Some(Event::Done(Ok(())))),
                "{harness:?} {events:?}"
            );
            events
                .iter()
                .find_map(|e| {
                    if let Event::Activity(a) = e {
                        assert_eq!(a.job, job);
                        Some(a.runtime)
                    } else {
                        None
                    }
                })
                .unwrap()
        };
        let first_runtime = runtime(&events, first);
        assert_eq!(
            events
                .iter()
                .filter(|e| match e {
                    Event::Review(r) => r.text == "Review finished",
                    Event::Text(s) => s == "Review finished",
                    _ => false,
                })
                .count(),
            1,
            "{events:?}"
        );
        assert_eq!(runtime(&invoke(root, request(first)), first), first_runtime);
        let legacy = invoke(
            root,
            Request::Follow {
                id: first,
                live_permissions: false,
                live_agents: false,
                lifecycle: false,
            },
        );
        assert!(!legacy.iter().any(|e| matches!(
            e,
            Event::Activity(_) | Event::Review(_) | Event::Settled | Event::Agents(_)
        )));
        fs::write(root.join("reuse"), "").unwrap();
        let second = Uuid::new_v4();
        let start = std::time::Instant::now();
        assert_eq!(
            runtime(&invoke(root, request(second)), second),
            first_runtime
        );
        eprintln!("{harness:?} warm follow-up {:?}", start.elapsed());
        let data = root.join("interlinked");
        let starts = || {
            fs::read_to_string(root.join("lifecycle"))
                .unwrap()
                .lines()
                .filter(|l| l.starts_with("start "))
                .count()
        };
        assert_eq!(starts(), 1);
        assert!(fs::File::open(data.join(format!("turns/{first}/worker")))
            .unwrap()
            .try_lock()
            .is_ok());
        let mut roots = agent_history_lib::HistoryRoots::under_home(root);
        roots.data_dir = data.clone();
        roots.turn_locks = data.join("turn-locks");
        let history = agent_history_lib::AgentHistory::with_roots(roots);
        let meta = history.list_sessions(Some(harness)).remove(0);
        assert!(history.idle_worker(harness, &key.id));
        assert!(history.blocker(&meta).is_some());
        assert!(history.admission_blocker(&meta).is_none());
        assert!(history
            .visible_workers()
            .iter()
            .all(|worker| worker.harness != harness));
        history.release_worker(&meta).unwrap();
        assert!(history.lock_turn(&meta).is_ok());
        let third = Uuid::new_v4();
        fs::write(root.join("spontaneous"), "").unwrap();
        let resumed = runtime(&invoke(root, request(third)), third);
        assert_ne!(resumed, first_runtime);
        assert!(history.idle_worker(harness, &key.id));
        fs::write(root.join("wake"), "").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let successor = loop {
            if let Some((_, id)) = interlinked_host::jobs::continuations(&data)
                .into_iter()
                .find(|(prev, _)| *prev == third)
            {
                break id;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Missing {harness:?} continuation"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let activity = invoke(
            root,
            Request::Follow {
                id: successor,
                live_permissions: true,
                live_agents: true,
                lifecycle: true,
            },
        );
        assert_eq!(runtime(&activity, successor), resumed);
        assert_eq!(
            activity
                .iter()
                .filter(|e| matches!(e, Event::Text(s) if s=="Native continuation"))
                .count(),
            1,
            "{activity:?}"
        );
        assert_eq!(starts(), 2);
        history.release_worker(&meta).unwrap();
        let calls = fs::read_to_string(root.join("requests")).unwrap();
        assert_eq!(calls.matches("single submission").count(), 3);
        assert_eq!(
            calls
                .matches(if harness == Harness::Claude {
                    "\"initialize\""
                } else {
                    "\"thread/resume\""
                })
                .count(),
            2
        );
    }
}

#[test]
#[cfg(unix)]
fn a_dead_worker_and_torn_journal_cannot_restart_or_offer_a_stale_approval() {
    use interlinked_host::protocol::Job;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let key = sample(root);
    fs::write(root.join("fixture"), include_str!("fixtures/codex.sh")).unwrap();
    fs::set_permissions(root.join("fixture"), fs::Permissions::from_mode(0o700)).unwrap();
    let id = uuid::Uuid::new_v4();
    let dir = root.join("interlinked/turns").join(id.to_string());
    fs::DirBuilder::new().recursive(true).create(&dir).unwrap();
    fs::write(dir.join("lifecycle"), "").unwrap();
    let mut worker = Command::new(env!("CARGO_BIN_EXE_interlinked-host"))
        .current_dir(root)
        .arg("--turn-worker")
        .arg(id.to_string())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root)
        .env("XDG_DATA_HOME", root)
        .env("CODEX_HOME", root.join(".codex"))
        .env("CODEX_BINARY", root.join("fixture"))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let job = Job {
        plan: false,
        guidance: Default::default(),
        browser: None,
        target: Target::Resume {
            key,
            cwd: root.display().to_string(),
        },
        choice: Choice::default_for(Harness::Codex),
        mode: Mode::Supervised,
        text: "once at most".into(),
        files: vec![],
        usage: None,
        compact: false,
    };
    protocol::write(worker.stdin.take().unwrap(), &job).unwrap();
    let follow = || Request::Follow {
        id,
        live_permissions: true,
        live_agents: true,
        lifecycle: true,
    };
    let (mut observer, mut out, input) = start(root, follow());
    loop {
        match protocol::read(&mut out).unwrap() {
            Event::Approval { .. } => break,
            Event::Done(outcome) => panic!("missing approval: {outcome:?}"),
            _ => {}
        }
    }
    observer.kill().unwrap();
    observer.wait().unwrap();
    drop((input, out));
    worker.kill().unwrap();
    worker.wait().unwrap();
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(dir.join("events"))
        .unwrap();
    file.write_all(b"{\"Status\":\"unfinished").unwrap();
    let replay = invoke(root, follow());
    assert!(
        matches!(replay.last(),Some(Event::Done(Err(e))) if e.contains("exited unexpectedly")),
        "{replay:?}"
    );
    assert!(!replay.iter().any(|e| matches!(e, Event::Approval { .. })));
    let log = fs::read_to_string(root.join("requests")).unwrap();
    assert_eq!(log.matches("once at most").count(), 1);
    assert!(!log.contains("\"decision\""));
}

#[test]
fn scratch_workspace_is_owned_and_recovered_on_the_remote_computer() {
    use interlinked_host::scratch::Operation;
    let home = tempfile::tempdir().unwrap();
    let id = uuid::Uuid::new_v4();
    let run = |op| {
        let (mut child, mut rx, _stdin) = start(home.path(), Request::Scratch(id, op));
        let event: Event = protocol::read(&mut rx).unwrap();
        assert!(child.wait().unwrap().success());
        let Event::Scratch(report) = event else {
            panic!("Unexpected reply {event:?}")
        };
        report
    };
    let cwd = run(Operation::Create).path;
    assert!(Path::new(&cwd)
        .canonicalize()
        .unwrap()
        .starts_with(home.path().canonicalize().unwrap()));
    fs::remove_dir(&cwd).unwrap();
    assert!(run(Operation::Inspect).missing);
    assert_eq!(run(Operation::Recover).path, cwd);
    assert!(Path::new(&cwd).is_dir());
}
