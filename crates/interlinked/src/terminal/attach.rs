//! Only attach a terminal after the existing runtime confirms the native ID.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use agent_history_lib::{Activity, AgentHistory, Harness};
use anyhow::{ensure, Context, Result};
use futures_util::{SinkExt, StreamExt};
use portable_pty::CommandBuilder;
use serde_json::{json, Value};
use tokio::net::UnixStream;
use tokio_tungstenite::{client_async, tungstenite::Message};

use crate::catalog::SessionKey;

fn socket(home: &Path) -> PathBuf {
    home.join("app-server-control/app-server-control.sock")
}

pub fn loaded_threads(home: &Path) -> Result<HashSet<String>> {
    let path = socket(home);
    if !path.exists() {
        return Ok(HashSet::new());
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async { tokio::time::timeout(Duration::from_secs(2), loaded(&path)).await? })
}

async fn loaded(path: &Path) -> Result<HashSet<String>> {
    let stream = UnixStream::connect(path).await?;
    let (mut client, _) = client_async("ws://localhost/", stream).await?;
    let mut ids = HashSet::new();
    let mut cursor = Value::Null;
    for id in 0..=50 {
        let request = if id == 0 {
            json!({"id":0,"method":"initialize","params":{"clientInfo":{"name":"interlinked","title":"Interlinked","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}})
        } else {
            json!({"id":id,"method":"thread/loaded/list","params":{"limit":100,"cursor":cursor}})
        };
        client.send(Message::text(request.to_string())).await?;
        let result = loop {
            let frame = client.next().await.context("Codex server closed")??;
            if !frame.is_text() {
                continue;
            }
            let mut response: Value = serde_json::from_str(frame.to_text()?)?;
            if response["id"] == id && response.get("method").is_none() {
                break response
                    .get_mut("result")
                    .context("Codex declined runtime discovery")?
                    .take();
            }
        };
        if id == 0 {
            client
                .send(Message::text(json!({"method":"initialized"}).to_string()))
                .await?;
            continue;
        }
        ids.extend(serde_json::from_value::<Vec<String>>(
            result["data"].clone(),
        )?);
        cursor = result["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    let _ = client.close(None).await;
    Ok(ids)
}

pub fn command(history: Arc<AgentHistory>, key: SessionKey, cwd: String) -> Result<CommandBuilder> {
    ensure!(
        uuid::Uuid::parse_str(&key.id).is_ok(),
        "Invalid native session ID"
    );
    let (exe, path) = crate::runner::executable(key.harness)?;
    let mut cmd = CommandBuilder::new(exe);
    cmd.env("PATH", path);
    cmd.cwd(cwd);
    let owner = history
        .live_sessions()
        .into_iter()
        .rev()
        .find(|o| o.harness == key.harness && o.id == key.id)
        .context("Session is no longer open")?;
    ensure!(
        owner.activity != Activity::Interlinked,
        "Turn already running in Interlinked"
    );
    match key.harness {
        Harness::Codex => {
            let home = history.codex_reader().home().root();
            ensure!(
                loaded_threads(home)?.contains(&key.id),
                "Session is no longer loaded on the Codex server"
            );
            cmd.env("CODEX_HOME", home);
            cmd.args(["resume", "--remote"]);
            cmd.arg(format!("unix://{}", socket(home).display()));
        }
        Harness::Claude if owner.background => {
            cmd.env(
                "CLAUDE_CONFIG_DIR",
                history
                    .claude_projects_dir()
                    .parent()
                    .context("Missing Claude home")?,
            );
            cmd.arg("attach");
        }
        _ => anyhow::bail!("This window doesn't support attachment"),
    }
    cmd.arg(key.id);
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn discovery_only_lists_loaded_threads_and_follows_the_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("socket");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let mut ws = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            for method in [
                "initialize",
                "initialized",
                "thread/loaded/list",
                "thread/loaded/list",
            ] {
                let query: Value =
                    serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap())
                        .unwrap();
                assert_eq!(query["method"], method);
                if method == "initialized" {
                    continue;
                }
                let result = match query["id"].as_u64().unwrap() {
                    0 => json!({}),
                    1 => json!({"data":["one"],"nextCursor":"next"}),
                    _ => {
                        assert_eq!(query["params"]["cursor"], "next");
                        json!({"data":["two"]})
                    }
                };
                ws.send(Message::text(
                    json!({"id":query["id"],"result":result}).to_string(),
                ))
                .await
                .unwrap();
            }
        });
        assert_eq!(
            loaded(&path).await.unwrap(),
            HashSet::from(["one".into(), "two".into()])
        );
        server.await.unwrap();
    }
}
