#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use agent_history_lib::{AgentHistory, ConversationMeta, Harness, HistoryRoots};
use interlinked_host::{
    catalog::SessionKey,
    models::Choice,
    workspace::{Draft, Mode},
};
use serde_json::{json, Value};

struct Host(Child);
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Needs a tailnet with HTTPS certificates, Node, Playwright and Chrome. Uses its own port.
#[test]
#[ignore = "serves a fixture home over Tailscale"]
fn a_host_without_a_window_gives_several_phones_a_real_terminal_and_files() {
    let home = tempfile::tempdir().unwrap();
    let roots = agent_history_lib::fixtures::build_fixture_home(
        home.path(),
        chrono::Utc::now().timestamp_millis(),
    )
    .unwrap();
    let project = home.path().join("code/acme-api");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("notes.md"), "first draft\n").unwrap();
    for args in [
        &["init", "--quiet", "--initial-branch", "main"][..],
        &["add", "."],
        &["commit", "--quiet", "--message", "Start"],
    ] {
        let status = Command::new("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.test"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(&project)
            .status();
        assert!(status.unwrap().success());
    }
    let cli = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_interlinked"));
        cmd.env_clear()
            .env("HOME", home.path())
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("SHELL", "/bin/sh")
            .env("INTERLINKED_PHONE_PORT", "3791")
            .args(args)
            .current_dir(home.path())
            .stdin(Stdio::null());
        cmd
    };
    assert!(!cli(&["--pair-url"]).status().unwrap().success());
    let mut host = Host(cli(&["--serve"]).spawn().unwrap());
    for _ in 0..100 {
        assert!(host.0.try_wait().unwrap().is_none());
        if roots.data_dir.join("direct.lock").exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let link = |args: &[&str]| {
        let link = cli(args).output().unwrap();
        let error = String::from_utf8_lossy(&link.stderr);
        assert!(link.status.success(), "{error}");
        String::from_utf8(link.stdout).unwrap().trim().to_owned()
    };
    let first = link(&["--pair-url", "--terminal", "--source-control"]);
    assert!(first.starts_with("https://") && first.contains(":3791/#pair="));
    let status = Command::new("node")
        .arg("tests/phone-work.cjs")
        .env("PAIRING", first)
        .status();
    assert!(status.unwrap().success());
    assert_eq!(
        std::fs::read_to_string(project.join("notes.md")).unwrap(),
        "first draft\nfrom the phone\n"
    );
    let second = link(&["--pair-url"]);
    let (url, code) = second.split_once("/#pair=").unwrap();
    let body = serde_json::json!({"code":code,"name":"iPad"}).to_string();
    let reply = Command::new("curl")
        .args(["--fail", "--silent", "--max-time", "40", "--json", &body])
        .arg(format!("{url}/api/pair"))
        .status();
    assert!(reply.unwrap().success());
    let unnamed = cli(&["--forget-phone"]).output().unwrap();
    assert!(String::from_utf8_lossy(&unnamed.stderr).contains("iPhone, iPad"));
    assert!(cli(&["--forget-phone", "ipad"]).status().unwrap().success());
    assert!(cli(&["--forget-phone"]).status().unwrap().success());
    let last = cli(&["--forget-phone"]).output().unwrap();
    assert!(String::from_utf8_lossy(&last.stderr).contains("No phones are paired"));
}

/// A fixture home with one Codex Session, a fake CLI and one saved turn.
struct Offline {
    _home: tempfile::TempDir,
    root: PathBuf,
    roots: HistoryRoots,
    history: AgentHistory,
    meta: ConversationMeta,
    key: String,
    codex: PathBuf,
    job: uuid::Uuid,
    prompt: Draft,
}

impl Offline {
    /// The fake CLI changes its behaviour when it finds these files.
    fn new(modes: &[&str]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let roots = HistoryRoots::under_home(&root);
        let dir = roots.codex_home.join("sessions");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("rollout-sample.jsonl"),format!("{}\n{}\n",
            json!({"type":"session_meta","payload":{"id":"session-1","cwd":root}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Review the client"}]}}))).unwrap();
        let history = AgentHistory::with_roots(roots.clone());
        let meta = history.list_sessions(Some(Harness::Codex)).remove(0);
        let codex = root.join("fake-codex");
        fs::write(
            &codex,
            include_str!("../../interlinked-host/tests/fixtures/codex.sh"),
        )
        .unwrap();
        fs::set_permissions(&codex, fs::Permissions::from_mode(0o700)).unwrap();
        for mode in modes {
            fs::write(root.join(mode), "").unwrap();
        }
        let config = root.join(".config/interlinked");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("config.json"),
            r#"{"service":{"background":true}}"#,
        )
        .unwrap();
        let job = uuid::Uuid::new_v4();
        let turn = roots.data_dir.join("turns").join(job.to_string());
        fs::create_dir_all(&turn).unwrap();
        fs::set_permissions(turn.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(turn.join("lifecycle"), "").unwrap();
        fs::create_dir_all(roots.data_dir.join("workspace")).unwrap();
        Self {
            _home: home,
            key: SessionKey::of(&meta).row_key(),
            root,
            roots,
            history,
            meta,
            codex,
            job,
            prompt: Draft {
                text: "one review only".into(),
                ..Default::default()
            },
        }
    }

    fn workspace(&self) -> PathBuf {
        self.roots.data_dir.join("workspace/drafts.json")
    }

    fn save(&self, record: Value) {
        fs::write(
            self.workspace(),
            json!({"sessions":{&self.key:record}}).to_string(),
        )
        .unwrap();
    }

    fn record(&self) -> Value {
        serde_json::from_slice::<Value>(&fs::read(self.workspace()).unwrap()).unwrap()["sessions"]
            [&self.key]
            .clone()
    }

    fn journal(&self) -> String {
        let turn = self.roots.data_dir.join("turns").join(self.job.to_string());
        fs::read_to_string(turn.join("events")).unwrap_or_default()
    }

    fn wait(&self, check: impl Fn() -> bool) {
        for _ in 0..140 {
            if check() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!(
            "Observer did not reconcile: {:?}, journal {:?}",
            self.record(),
            self.journal()
        );
    }

    fn cli(&self, arg: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_interlinked"));
        cmd.env_clear()
            .env("HOME", &self.root)
            .env("CODEX_HOME", &self.roots.codex_home)
            .env("CLAUDE_CONFIG_DIR", self.root.join(".claude"))
            .env("PATH", "/usr/bin:/bin")
            .env("CODEX_BINARY", &self.codex)
            .env("CLAUDE_BINARY", "/usr/bin/false")
            .env("AGY_BINARY", "/usr/bin/false")
            .env("XDG_DATA_HOME", self.root.join(".local/share"))
            .env("XDG_CONFIG_HOME", self.root.join(".config"))
            .arg(arg)
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        cmd
    }

    fn start_worker(&self) -> Host {
        let mut worker = Host(
            self.cli("--turn-worker")
                .arg(self.job.to_string())
                .stdin(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        interlinked_host::protocol::write(worker.0.stdin.take().unwrap(),&json!({"profile":self.roots.data_dir,"source":self.meta,"target":self.meta,"choice":Choice::default_for(Harness::Codex),"draft":self.prompt,"mode":Mode::Supervised,"compact":false})).unwrap();
        worker
    }

    fn prompts_sent(&self) -> usize {
        fs::read_to_string(self.root.join("requests"))
            .unwrap()
            .matches(&self.prompt.text)
            .count()
    }
}

#[test]
fn offline_direct_host_and_service_follow_the_same_saved_job_after_restart() {
    let desk = Offline::new(&["late-child", "revive-child"]);
    let data = &desk.roots.data_dir;
    desk.save(
        json!({"job":desk.job,"choice":Choice::default_for(Harness::Codex),
        "active":desk.prompt,"draft":{"text":"my unsent draft"}}),
    );
    let _worker = desk.start_worker();
    let first = Host(desk.cli("--serve").spawn().unwrap());
    desk.wait(|| desk.record()["parent_replied"] == true);
    let runtime = desk.record()["activity"]["runtime"].clone();
    drop(first);
    let mut service = Host(desk.cli("--background-service").spawn().unwrap());
    desk.wait(|| {
        fs::File::open(data.join("background.lock"))
            .is_ok_and(|f| matches!(f.try_lock_shared(), Err(fs::TryLockError::WouldBlock)))
    });
    let _second = Host(desk.cli("--serve").spawn().unwrap());
    desk.wait(|| {
        fs::File::open(data.join("background.lock")).is_ok_and(|f| f.try_lock_shared().is_ok())
    });
    assert!(service.0.wait().unwrap().success());
    assert_eq!(desk.record()["activity"]["runtime"], runtime);
    fs::write(desk.root.join("complete"), "").unwrap();
    desk.wait(|| desk.record()["job"].is_null());
    let saved = desk.record();
    assert_eq!(saved["draft"]["text"], "my unsent draft");
    assert_eq!(saved["reviews"].as_array().unwrap().len(), 1);
    assert_eq!(saved["reviews"][0]["text"], "Review finished");
    fs::write(desk.root.join("wake"), "").unwrap();
    desk.wait(|| {
        let saved = desk.record();
        saved["reviews"].as_array().is_some_and(|r| r.len() == 2) && saved["job"].is_null()
    });
    let saved = desk.record();
    assert_ne!(saved["last_worker_job"], desk.job.to_string());
    assert_eq!(saved["reviews"][1]["text"], "Follow-up findings");
    assert_eq!(saved["draft"]["text"], "my unsent draft");
    assert_eq!(desk.prompts_sent(), 1);
    desk.history.release_worker(&desk.meta).unwrap();
    assert!(desk.history.lock_turn(&desk.meta).is_ok());
}

#[test]
fn a_turn_killed_with_its_worker_or_app_is_offered_for_resume_after_restart() {
    let desk = Offline::new(&["steer"]);
    let saved = json!({"choice":Choice::default_for(Harness::Codex),"active":desk.prompt,
        "draft":{"text":"my unsent draft"},"queue":[{"text":"then commit"}]});
    let mut worker_died = saved.clone();
    worker_died["job"] = json!(desk.job);
    desk.save(worker_died);
    let worker = desk.start_worker();
    desk.wait(|| desk.journal().contains("\"Hi\""));
    drop(worker);
    let mut app_died = saved;
    app_died["activity"] = json!({"job":desk.job,"runtime":desk.job,"sequence":1,"tasks":[],
        "requests":[],"awaiting":[],"replies":0,"accepted":0});
    for record in [None, Some(app_died)] {
        if let Some(record) = record {
            desk.save(record);
        }
        let host = Host(desk.cli("--serve").spawn().unwrap());
        desk.wait(|| !desk.record()["interrupted"].is_null());
        drop(host);
        let saved = desk.record();
        assert_eq!(saved["interrupted"]["text"], desk.prompt.text);
        assert!(saved["active"].is_null() && saved["job"].is_null());
        assert_eq!(saved["queue"].as_array().unwrap().len(), 1);
        assert_eq!(saved["queue"][0]["text"], "then commit");
        assert_eq!(saved["draft"]["text"], "my unsent draft");
        assert_eq!(desk.prompts_sent(), 1);
    }
}
