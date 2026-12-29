//! Project files and Git for phones that may use them.
use super::{bridge, server::Client, wire};
use crate::state::App;
use anyhow::{bail, ensure, Context, Result};
use interlinked_host::source::{mobile, Request, Response};
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub(super) fn supports(tag: &str) -> bool {
    ["projects.", "vcs.", "git.", "review."]
        .iter()
        .any(|prefix| tag.starts_with(prefix))
}

fn projects(app: &App) -> BTreeSet<String> {
    app.catalog
        .live()
        .entries()
        .filter(|e| bridge::exposed(app, e))
        .filter_map(|e| e.meta.path.clone())
        .collect()
}

fn resolve(app: &App, tag: &str, p: &Value) -> Result<String> {
    ensure!(
        app.remote.source,
        "Allow Files and Git for this phone in Settings → Phones on the host."
    );
    let roots = projects(app);
    let path = if let Some(cwd) = p["cwd"].as_str() {
        ensure!(roots.contains(cwd), "This checkout is not shared");
        ensure!(
            p["projectId"]
                .as_str()
                .is_none_or(|id| wire::project_id(cwd) == id),
            "Project mismatch"
        );
        cwd.to_string()
    } else {
        let id = p["projectId"].as_str().context("Select a project")?;
        roots
            .iter()
            .find(|r| wire::project_id(r) == id)
            .context("Project is not shared")?
            .clone()
    };
    if mobile::writes(tag) {
        for e in app
            .catalog
            .live()
            .entries()
            .filter(|e| e.meta.path.as_deref() == Some(&path))
        {
            let key = e.key();
            ensure!(
                !app.running(&key)
                    && !matches!(
                        app.native_blocker(&key),
                        Some(agent_history_lib::Blocker::RunningIn(_))
                    )
                    && app.computers.transferring.as_ref() != Some(&key),
                "Wait for the running session before changing this checkout"
            );
        }
        ensure!(!app.source_pinned(), "Finish editing on the Mac first");
    }
    Ok(path)
}

async fn run(desktop: &super::Desktop, tag: &str, mut payload: Value) -> Result<Value> {
    let method = tag.to_owned();
    let (history, cwd, payload) = desktop
        .request(move |app| {
            let cwd = resolve(app, &method, &payload)?;
            payload["cwd"] = json!(cwd);
            Ok((app.workers.history.clone(), cwd, payload))
        })
        .await?;
    let request = Request::Mobile(mobile::Call {
        tag: tag.to_owned(),
        payload,
    });
    let Response::Mobile(reply) =
        tokio::task::spawn_blocking(move || crate::source::run(&history, &cwd, request)).await??
    else {
        bail!("Update interlinked-host on this computer")
    };
    if mobile::writes(tag) {
        desktop
            .request(|app| {
                app.remote.notify(false);
                Ok(())
            })
            .await?;
    }
    Ok(reply)
}

pub(super) async fn command(client: &Client, tag: &str, p: &Value) -> Result<Value> {
    let _guard = if mobile::writes(tag) {
        Some(
            client
                .writes
                .try_lock()
                .context("A phone edit is already running")?,
        )
    } else {
        None
    };
    run(&client.desktop, tag, p.clone()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn phone_files_require_permission_an_exact_root_and_an_online_shared_computer() {
        let mut app = crate::demo_app(false);
        crate::computers::demo(&mut app);
        let tag = "projects.readFile";
        let root = app
            .catalog
            .entries()
            .find(|e| e.title == "Linux billing server")
            .unwrap()
            .meta
            .path
            .clone()
            .unwrap();
        let p = json!({"cwd":root});
        assert!(resolve(&app, tag, &p).is_err());
        app.remote.source = true;
        assert!(resolve(&app, tag, &p).is_err());
        app.share_computer("dev-linux");
        assert_eq!(resolve(&app, tag, &p).unwrap(), root);
        assert!(resolve(&app, tag, &json!({"cwd":format!("{root}/..")})).is_err());
        assert!(resolve(&app, tag, &json!({"cwd":root,"projectId":"another"})).is_err());
        app.share_computer("dev-linux");
        assert!(resolve(&app, tag, &p).is_err());
    }
}
