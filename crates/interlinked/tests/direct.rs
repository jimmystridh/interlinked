#![cfg(target_os = "macos")]

use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Host(Child);
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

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
