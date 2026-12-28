#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Host(Child);
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "uses the T3 Code Effect client over a separate Tailscale port"]
fn direct_host_serves_a_real_shell_from_a_fixture_home() {
    let output = Command::new("/Applications/Tailscale.app/Contents/MacOS/Tailscale")
        .env("TAILSCALE_BE_CLI", "1")
        .args(["ip", "-4"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let ip = String::from_utf8(output.stdout).unwrap();
    let busy = std::net::TcpListener::bind((ip.trim(), 0)).unwrap();
    let port = busy.local_addr().unwrap().port().to_string();
    let home = tempfile::tempdir().unwrap();
    let roots = agent_history_lib::fixtures::build_fixture_home(
        home.path(),
        chrono::Utc::now().timestamp_millis(),
    )
    .unwrap();
    let cli = |arg: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_interlinked"));
        cmd.env_clear()
            .env("HOME", home.path())
            .env("PATH", "/usr/bin:/bin")
            .env("SHELL", "/bin/sh")
            .env("INTERLINKED_T3_PORT", &port)
            .arg(arg)
            .current_dir(home.path())
            .stdin(Stdio::null());
        cmd
    };
    let mut host = Host(cli("--serve").spawn().unwrap());
    for _ in 0..100 {
        assert!(host.0.try_wait().unwrap().is_none());
        if roots.data_dir.join("direct.lock").exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let rejected = cli("--pair-url").output().unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("Cannot listen"));
    assert!(host.0.try_wait().unwrap().is_none());
    drop(busy);
    let code = cli("--pair-url").arg("--terminal").output().unwrap();
    assert!(
        code.status.success(),
        "{}",
        String::from_utf8_lossy(&code.stderr)
    );
    let url = String::from_utf8(code.stdout).unwrap();
    let client = Command::new("bun")
        .args(["-e", include_str!("t3-terminal.ts")])
        .env("PAIR_URL", url.trim())
        .current_dir(std::env::var("T3_CONTRACTS").unwrap())
        .status()
        .unwrap();
    assert!(client.success());
    assert!(!cli("--pair-url").output().unwrap().status.success());
    assert!(cli("--forget-phone").status().unwrap().success());
}

#[test]
fn offline_direct_host_and_service_follow_the_same_saved_job_after_restart() {
    use agent_history_lib::{AgentHistory, Harness, HistoryRoots};
    use interlinked_host::{
        catalog::SessionKey,
        models::Choice,
        workspace::{Draft, Mode},
    };
    use serde_json::{json, Value};
    use std::{fs, os::unix::fs::PermissionsExt};

    let home = tempfile::tempdir().unwrap();
    let root = home.path().canonicalize().unwrap();
    let roots = HistoryRoots::under_home(&root);
    let data = &roots.data_dir;
    let dir = roots.codex_home.join("sessions");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("rollout-sample.jsonl"),format!("{}\n{}\n",
        json!({"type":"session_meta","payload":{"id":"session-1","cwd":root}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Review the client"}]}}))).unwrap();
    let history = AgentHistory::with_roots(roots.clone());
    let meta = history.list_sessions(Some(Harness::Codex)).remove(0);
    let key = SessionKey::of(&meta).row_key();
    let fixture = root.join("fake-codex");
    fs::write(
        &fixture,
        include_str!("../../interlinked-host/tests/fixtures/codex.sh"),
    )
    .unwrap();
    fs::set_permissions(&fixture, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(root.join("late-child"), "").unwrap();
    let config = root.join(".config/interlinked");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.json"),
        r#"{"service":{"background":true}}"#,
    )
    .unwrap();
    let id = uuid::Uuid::new_v4();
    let job = data.join("turns").join(id.to_string());
    fs::create_dir_all(&job).unwrap();
    fs::set_permissions(job.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(root.join("revive-child"), "").unwrap();
    fs::write(job.join("lifecycle"), "").unwrap();
    let choice = Choice::default_for(Harness::Codex);
    let draft = Draft {
        text: "one review only".into(),
        ..Default::default()
    };
    let next = Draft {
        text: "my unsent draft".into(),
        ..Default::default()
    };
    let workspace = data.join("workspace/drafts.json");
    fs::create_dir_all(workspace.parent().unwrap()).unwrap();
    fs::write(
        &workspace,
        json!({"sessions":{&key:{"job":id,"choice":choice,"active":draft,"draft":next}}})
            .to_string(),
    )
    .unwrap();
    let cli = |arg: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_interlinked"));
        cmd.env_clear()
            .env("HOME", &root)
            .env("CODEX_HOME", &roots.codex_home)
            .env("CLAUDE_CONFIG_DIR", root.join(".claude"))
            .env("PATH", "/usr/bin:/bin")
            .env("CODEX_BINARY", &fixture)
            .env("CLAUDE_BINARY", "/usr/bin/false")
            .env("AGY_BINARY", "/usr/bin/false")
            .env("XDG_DATA_HOME", root.join(".local/share"))
            .env("XDG_CONFIG_HOME", root.join(".config"))
            .arg(arg)
            .current_dir(&root)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        cmd
    };
    let mut worker = Host(
        cli("--turn-worker")
            .arg(id.to_string())
            .stdin(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    interlinked_host::protocol::write(worker.0.stdin.take().unwrap(),&json!({"profile":data,"source":meta,"target":meta,"choice":choice,"draft":draft,"mode":Mode::Supervised,"compact":false})).unwrap();
    let record = || {
        serde_json::from_slice::<Value>(&fs::read(&workspace).unwrap()).unwrap()["sessions"][&key]
            .clone()
    };
    let wait = |check: &dyn Fn() -> bool| {
        for _ in 0..140 {
            if check() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!(
            "Observer did not reconcile: {:?}, journal {:?}",
            record(),
            fs::read_to_string(job.join("events"))
        );
    };
    let first = Host(cli("--serve").spawn().unwrap());
    wait(&|| record()["parent_replied"] == true);
    let runtime = record()["activity"]["runtime"].clone();
    drop(first);
    let mut service = Host(cli("--background-service").spawn().unwrap());
    wait(&|| {
        fs::File::open(data.join("background.lock"))
            .is_ok_and(|f| matches!(f.try_lock_shared(), Err(fs::TryLockError::WouldBlock)))
    });
    let _second = Host(cli("--serve").spawn().unwrap());
    wait(&|| {
        fs::File::open(data.join("background.lock")).is_ok_and(|f| f.try_lock_shared().is_ok())
    });
    assert!(service.0.wait().unwrap().success());
    assert_eq!(record()["activity"]["runtime"], runtime);
    fs::write(root.join("complete"), "").unwrap();
    wait(&|| record()["job"].is_null());
    let saved = record();
    assert_eq!(saved["draft"]["text"], "my unsent draft");
    assert_eq!(saved["reviews"].as_array().unwrap().len(), 1);
    assert_eq!(saved["reviews"][0]["text"], "Review finished");
    fs::write(root.join("wake"), "").unwrap();
    wait(&|| {
        let saved = record();
        saved["reviews"].as_array().is_some_and(|r| r.len() == 2) && saved["job"].is_null()
    });
    let saved = record();
    assert_ne!(saved["last_worker_job"], id.to_string());
    assert_eq!(saved["reviews"][1]["text"], "Follow-up findings");
    assert_eq!(saved["draft"]["text"], "my unsent draft");
    assert_eq!(
        fs::read_to_string(root.join("requests"))
            .unwrap()
            .matches("one review only")
            .count(),
        1
    );
    history.release_worker(&meta).unwrap();
    assert!(history.lock_turn(&meta).is_ok());
}
