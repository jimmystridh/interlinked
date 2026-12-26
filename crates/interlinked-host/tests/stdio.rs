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

fn invoke(root: &Path, request: Request) -> Vec<Event> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_interlinked-host"))
        .current_dir(root)
        .arg("--stdio")
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root)
        .env("XDG_DATA_HOME", root)
        .env("CLAUDE_CONFIG_DIR", root.join(".claude"))
        .env("CODEX_HOME", root.join(".codex"))
        .env("CODEX_BINARY", root.join("fixture"))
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
        },
    );
    assert!(
        matches!(&events[..],[Event::Transcript{messages,..},Event::Done(Ok(()))] if messages[0].body=="Remote project")
    );
    let presence = invoke(
        temp.path(),
        Request::Presence {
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
                watching: vec![(key.clone(), cwd.clone())],
            },
        )
    };
    assert!(
        matches!(&presence()[..],[Event::Presence{owners,checked},Event::Done(Ok(()))] if owners.iter().any(|o|o.id==key.id && o.activity==agent_history_lib::Activity::Open) && checked==&[(key.clone(),Some(Busy::Open))])
    );
    let read = || {
        invoke(
            root,
            Request::Read {
                key: key.clone(),
                cwd: cwd.clone(),
                before: None,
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
        matches!(&presence()[..],[Event::Presence{owners,checked},Event::Done(Ok(()))] if owners.is_empty() && checked==&[(key.clone(),None)])
    );
    assert!(matches!(
        read().first(),
        Some(Event::Transcript { busy: None, .. })
    ));
}
