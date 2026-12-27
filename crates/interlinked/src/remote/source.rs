use super::{bridge, server::Host, wire};
use crate::state::App;
use anyhow::{bail, ensure, Context, Result};
use interlinked_host::source::{mobile, Request, Response};
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub(super) fn stream(tag: &str) -> bool {
    matches!(tag, "subscribeVcsStatus" | "subscribeVcsBranch")
}
pub(super) fn supports(tag: &str) -> bool {
    stream(tag)
        || ["projects.", "vcs.", "git.", "review.", "pullRequests."]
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
        "Allow phone files and Git in T3 Remote on the Mac."
    );
    let roots = projects(app);
    let path = if let Some(cwd) = p["cwd"].as_str() {
        let root = app
            .remote
            .checkouts
            .get(cwd)
            .map(String::as_str)
            .unwrap_or(cwd);
        ensure!(
            roots.contains(root) || roots.contains(cwd),
            "This checkout is not shared"
        );
        ensure!(
            p["projectId"]
                .as_str()
                .is_none_or(|id| wire::project_id(root) == id || wire::project_id(cwd) == id),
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

fn remote_path(cwd: &str, path: &str) -> String {
    crate::computers::split(cwd)
        .map_or_else(|| path.into(), |(name, _)| format!("ssh://{name}/{path}"))
}
async fn one(desktop: &super::Desktop, tag: &str, mut payload: Value) -> Result<Value> {
    let method = tag.to_string();
    let (history, cwd, payload) = desktop
        .request(move |app| {
            let cwd = resolve(app, &method, &payload)?;
            payload["cwd"] = json!(cwd);
            if method == "projects.writeFile" && payload["ifRevisions"].is_null() {
                let file = payload["relativePath"].as_str().context("Missing file")?;
                let old = app
                    .remote
                    .revisions
                    .get(&(cwd.clone(), file.into()))
                    .context("Open the file before saving")?;
                payload["ifRevisions"] = json!([old]);
            }
            if method == "vcs.removeWorktree" {
                let target = payload["path"]
                    .as_str()
                    .context("Missing worktree")?
                    .to_owned();
                ensure!(
                    app.remote.checkouts.get(&target) == Some(&cwd)
                        && !app
                            .catalog
                            .live()
                            .entries()
                            .any(|e| e.meta.path.as_deref() == Some(&target)),
                    "Only unused worktrees created by this phone can be removed"
                );
                payload["_remove"] = json!(target);
                let path = crate::computers::split(&target).map_or(target.as_str(), |(_, p)| p);
                payload["path"] = json!(path);
            }
            Ok((app.workers.history.clone(), cwd, payload))
        })
        .await?;
    let request = Request::Mobile(mobile::Call {
        tag: tag.to_owned(),
        payload: payload.clone(),
    });
    let location = cwd.clone();
    let Response::Mobile(mut reply) =
        tokio::task::spawn_blocking(move || crate::source::run(&history, &location, request))
            .await??
    else {
        bail!("Update interlinked-host on this computer")
    };
    let method = tag.to_string();
    desktop
        .request(move |app| {
            let checked = resolve(app, &method, &payload)?;
            ensure!(checked == cwd, "Project changed");
            if let Some(revision) = reply["_revision"].as_str() {
                let file = payload["relativePath"].as_str().context("Missing file")?;
                if app.remote.revisions.len() >= 512 {
                    app.remote.revisions.clear();
                }
                app.remote
                    .revisions
                    .insert((cwd.clone(), file.into()), revision.into());
                reply.as_object_mut().unwrap().remove("_revision");
            }
            if method == "pullRequests.list" {
                let stats = &mut app.remote.stats;
                if stats.len() > 10000 {
                    stats.clear();
                }
                for row in reply["entries"].as_array().into_iter().flatten() {
                    if let (Some(repo), Some(n), Some(a), Some(d)) = (
                        row["repository"].as_str(),
                        row["number"].as_u64(),
                        row["additions"].as_u64(),
                        row["deletions"].as_u64(),
                    ) {
                        stats.insert((wire::project_id(&cwd), repo.to_owned(), n), (a, d));
                    }
                }
            }
            if method == "projects.writeFile" {
                let file = payload["relativePath"].as_str().context("Missing file")?;
                let text = payload["contents"].as_str().context("Missing file text")?;
                use sha2::{Digest, Sha256};
                app.remote.revisions.insert(
                    (cwd.clone(), file.into()),
                    format!(
                        "{}:{:x}",
                        text.encode_utf16().count(),
                        Sha256::digest(text.as_bytes())
                    ),
                );
            }
            if let Some(path) = payload["_remove"]
                .as_str()
                .filter(|_| method == "vcs.removeWorktree")
            {
                app.remote.checkouts.remove(path);
            }
            if let Some(path) = reply.pointer_mut("/worktree/path") {
                let path_text = remote_path(&cwd, path.as_str().context("Missing worktree")?);
                app.remote.checkouts.insert(path_text.clone(), cwd.clone());
                *path = json!(path_text);
            }
            if let Some(path) = reply["worktreePath"].as_str() {
                let path = remote_path(&cwd, path);
                app.remote.checkouts.insert(path.clone(), cwd.clone());
                reply["worktreePath"] = json!(path);
            }
            if mobile::writes(&method) {
                app.remote.notify(false);
            }
            Ok(reply)
        })
        .await
}

async fn list(host: &Host, p: &Value) -> Result<Value> {
    let roots = host.desktop.request(|app| Ok(projects(app))).await?;
    let mut entries = vec![];
    let mut errors = vec![];
    let mut providers = vec![];
    let mut truncated = false;
    let mut selected = roots
        .into_iter()
        .map(|path| (wire::project_id(&path), path))
        .filter(|(id, _)| {
            p["projectId"].as_str().is_none_or(|v| v == id)
                && p["projectIds"]
                    .as_array()
                    .is_none_or(|ids| ids.iter().any(|i| i == id))
        })
        .collect::<Vec<_>>();
    truncated |= selected.len() > 100;
    selected.truncate(100);
    let mut unique = BTreeSet::new();
    use futures_util::{stream, StreamExt};
    let mut pending = stream::iter(selected)
        .map(|(id, path)| {
            let mut query = p.clone();
            query["projectId"] = json!(id);
            query["cwd"] = json!(path);
            async move {
                (
                    id,
                    path,
                    one(&host.desktop, "pullRequests.list", query).await,
                )
            }
        })
        .buffer_unordered(4);
    while let Some((id, path, response)) = pending.next().await {
        match response{
                Ok(v)=>{
                    if let Some(rows)=v["entries"].as_array(){
                        for row in rows{
                            if unique.insert(row["url"].to_string()){entries.push(row.clone());}
                        }
                    }
                    providers.extend(v["providers"].as_array().into_iter().flatten().cloned());
                    truncated|=v["truncated"]==true;
                }
                Err(e)=>errors.push(json!({"projectId":id,"projectTitle":crate::computers::project_folder(&path),"message":e.to_string()}))
            }
    }
    entries.sort_by(|a, b| b["updatedAt"].as_str().cmp(&a["updatedAt"].as_str()));
    Ok(
        json!({"entries":entries,"providers":providers,"viewers":{},"errors":errors,"truncated":truncated,"nextCursors":{}}),
    )
}

pub(super) async fn command(host: &Host, tag: &str, p: &Value) -> Result<Value> {
    ensure!(host.source, "Enable phone files and Git in T3 Remote");
    let _guard = if mobile::writes(tag) {
        Some(
            host.writes
                .try_lock()
                .context("A phone edit is already running")?,
        )
    } else {
        None
    };
    match tag {
        "pullRequests.list" => list(host, p).await,
        "pullRequests.listStats" => {
            let refs = p["refs"]
                .as_array()
                .context("Missing pull requests")?
                .clone();
            ensure!(refs.len() <= 500, "Too many pull requests");
            host.desktop
                .request(move |app| {
                    let shared = projects(app)
                        .iter()
                        .map(|path| wire::project_id(path))
                        .collect::<BTreeSet<_>>();
                    let mut stats = Vec::new();
                    for mut row in refs {
                        let Some(id) = row["projectId"].as_str().filter(|id| shared.contains(*id))
                        else {
                            continue;
                        };
                        let key = (
                            id.to_owned(),
                            row["repository"].as_str().unwrap_or_default().into(),
                            row["number"].as_u64().unwrap_or_default(),
                        );
                        if let Some((a, d)) = app.remote.stats.get(&key) {
                            row["additions"] = json!(a);
                            row["deletions"] = json!(d);
                            stats.push(row);
                        }
                    }
                    Ok(json!({"stats":stats}))
                })
                .await
        }
        "pullRequests.reportState" | "pullRequests.invalidate" => {
            host.desktop
                .request(|app| {
                    app.remote.stats.clear();
                    app.remote.notify(false);
                    Ok(Value::Null)
                })
                .await
        }
        "pullRequests.linkedThreads" => {
            let p = p.clone();
            host.desktop.request(move|app|{
                let mut threads=vec![];
                let root=resolve(app,"pullRequests.linkedThreads",&p)?;
                for e in app.catalog.live().entries().filter(|e|e.meta.path.as_deref()==Some(&root)&&bridge::exposed(app,e)){
                    if app.pull_links(&e.key()).iter().any(|l|p["repository"]==l.repo&&p["number"]==l.number){
                        threads.push(json!({"id":bridge::thread_id(app,&e.key()),"projectId":p["projectId"],"title":e.title,"archivedAt":null}))
                    }
                }
                Ok(json!({"threads":threads}))
            }).await
        }
        _ => one(&host.desktop, tag, p.clone()).await,
    }
}

/// A native Harness resume is bound to its original directory. Keep that session
/// and give the phone a context fork when it explicitly moves into a worktree.
pub(super) fn metadata(
    app: &mut App,
    key: &crate::catalog::SessionKey,
    cmd: &Value,
    id: &str,
) -> Result<()> {
    use crate::catalog::SessionKey;
    use crate::workspace::{Kind, Record, Relation, Start};
    ensure!(
        app.remote.source
            && !app.running(key)
            && cmd["continuation"].is_null()
            && cmd["title"].is_null(),
        "Only idle branch and worktree changes are supported"
    );
    let entry = app.catalog.live().get(key).context("Session missing")?;
    let cwd = entry.meta.path.as_deref().context("Missing checkout")?;
    let c = &app.composers[key];
    let root = c.record.phone_root.as_deref().unwrap_or(cwd);
    let branch = cmd["branch"].as_str().map(str::to_owned);
    let target = match cmd.get("worktreePath") {
        Some(Value::Null) => root,
        Some(Value::String(s)) => s,
        None => cwd,
        _ => bail!("Invalid worktree"),
    };
    ensure!(
        cmd.get("expectedWorktreePath")
            .is_none_or(|p| p.as_str() == c.record.phone_root.as_ref().map(|_| cwd)),
        "Worktree changed"
    );
    if target == cwd {
        app.composers.get_mut(key).unwrap().record.phone_branch = branch;
        app.save_draft(key);
        return Ok(());
    }
    ensure!(
        app.remote.checkouts.get(target).is_some_and(|p| p == root),
        "Select a managed worktree created by this phone"
    );
    ensure!(
        c.record.queue.is_empty()
            && c.record.active.is_none()
            && c.record.linking.is_none()
            && c.record.job.is_none()
            && app
                .resume_blocker(key, app.choice(key).id.harness)
                .is_none(),
        "Finish pending work before changing worktrees"
    );
    let root = root.to_owned();
    let target = target.to_owned();
    if app.work.local(key) {
        let c = app.composers.get_mut(key).unwrap();
        let start = c.record.start.as_mut().context("Missing draft")?;
        ensure!(start.bound.is_none(), "Wait for this session to start");
        start.cwd = target;
        start.fork = None;
        c.record.phone_root = Some(root);
        c.record.phone_branch = branch;
        let new = c.record.entry().context("Missing draft")?;
        app.catalog.live_mut().remove_local(key);
        app.catalog.live_mut().insert_local(new);
        app.save_draft(key);
    } else {
        let choice = app.choice(key);
        let draft = SessionKey {
            harness: choice.id.harness,
            id: app.computers.draft_id(&target),
        };
        let record = Record {
            remote_id: Some(id.to_owned()),
            phone_root: Some(root),
            phone_branch: branch,
            choice: Some(choice),
            start: Some(Start {
                key: draft.clone(),
                cwd: target,
                created: app.now_ms(),
                seed: Some(
                    cmd["_context"]
                        .as_str()
                        .context("Reload the original session")?
                        .into(),
                ),
                fork: None,
                bound: None,
            }),
            relation: Some(Relation {
                kind: Kind::Fork,
                parent: key.clone(),
                name: entry.title.clone(),
                ceiling: c.record.mode,
            }),
            mode: if c.record.mode == crate::workspace::Mode::ReadOnly {
                crate::workspace::Mode::ReadOnly
            } else {
                crate::workspace::Mode::Supervised
            },
            ..Default::default()
        };
        let original = uuid::Uuid::new_v4().to_string();
        app.composers.get_mut(key).unwrap().record.remote_id = Some(original);
        app.save_draft(key);
        app.catalog.live_mut().insert_local(record.entry().unwrap());
        app.work.set(&draft, Some(record));
    }
    app.rebuild_items();
    app.remote.notify(false);
    Ok(())
}

pub(super) async fn launch(desktop: &super::Desktop, cmd: &mut Value) -> Result<()> {
    let strategy = &cmd["workspaceStrategy"];
    if strategy["type"] != "worktree" {
        return Ok(());
    }
    ensure!(
        strategy["repositories"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "Select one Git checkout"
    );
    let mut payload = json!({"projectId":cmd["projectId"],"refName":strategy["baseRef"],"newRefName":strategy["branch"],"path":null});
    if strategy["startFromOrigin"] == true {
        let base = strategy["baseRef"].as_str().context("Select a branch")?;
        if !base.starts_with("origin/") {
            payload["baseRefName"] = json!(format!("origin/{base}"));
        }
    }
    let tree = one(desktop, "vcs.createWorktree", payload).await?;
    cmd["workspaceStrategy"] = json!({"type":"existing_worktree","worktreePath":tree["worktree"]["path"],"branch":tree["worktree"]["refName"]});
    Ok(())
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
        let child = format!("{root}/worktree");
        app.remote.checkouts.insert(child.clone(), root.clone());
        app.share_computer("dev-linux");
        assert!(resolve(&app, tag, &json!({"cwd":child})).is_err());
    }

    #[test]
    fn mobile_fork_keeps_original_and_sends_only_in_the_explicit_worktree() {
        let mut app = crate::demo_app(false);
        crate::scenes::open(&mut app, "Fix flaky webhook");
        let key = app.selected.clone().unwrap();
        let id = bridge::thread_id(&app, &key);
        let root = app.catalog.get(&key).unwrap().meta.path.clone().unwrap();
        let target = format!("{root}-checkout");
        app.remote.source = true;
        let cmd = json!({"type":"thread.metadata.update","commandId":"fork","threadId":id,"worktreePath":target,"branch":"topic","_context":"Prior context"});
        assert!(bridge::execute(&mut app, &cmd, false, [13; 32]).is_err());
        app.remote.checkouts.insert(target.clone(), root.clone());
        bridge::execute(&mut app, &cmd, false, [13; 32]).unwrap();
        let fork = bridge::lookup(&app, &id).unwrap();
        assert_ne!(fork, key);
        assert_eq!(
            app.catalog.get(&key).unwrap().meta.path.as_ref(),
            Some(&root)
        );
        assert_eq!(
            app.catalog.get(&fork).unwrap().meta.path.as_ref(),
            Some(&target)
        );
        app.ensure_composer(&fork);
        app.composers
            .get_mut(&fork)
            .unwrap()
            .record
            .queue
            .push_back(crate::workspace::Draft {
                text: "Work here".into(),
                ..Default::default()
            });
        app.dispatch(&fork, true, false);
        let r = &app.composers[&fork].record;
        assert_eq!(r.active.as_ref().unwrap().text, "Work here");
        assert_eq!(r.start.as_ref().unwrap().cwd, target);
        assert_eq!(
            r.start.as_ref().unwrap().seed.as_deref(),
            Some("Prior context")
        );
        assert!(!app.running(&key));
    }
}
