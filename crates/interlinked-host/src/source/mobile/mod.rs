//! T3 phone operations. All paths are relative to the checkout selected by the desktop.
mod diff;
mod github;

use super::{git, pulls, review, trees, Repo};
use agent_history_lib::AgentHistory;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Call {
    pub tag: String,
    pub payload: Value,
}
pub fn writes(tag: &str) -> bool {
    matches!(
        tag,
        "projects.writeFile"
            | "vcs.createRef"
            | "vcs.switchRef"
            | "vcs.pull"
            | "vcs.createWorktree"
            | "vcs.removeWorktree"
            | "git.runStackedAction"
            | "git.preparePullRequestThread"
            | "pullRequests.comment"
            | "pullRequests.submitReview"
            | "pullRequests.runAction"
    )
}

fn field<'a>(p: &'a Value, k: &str) -> Result<&'a str> {
    p[k].as_str()
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
        .with_context(|| format!("Missing {k}"))
}
fn nullable(s: &str) -> Option<&str> {
    (!s.is_empty()).then_some(s)
}

pub(super) fn execute(repo: &Repo, history: &AgentHistory, call: Call) -> Result<Value> {
    let p = &call.payload;
    let tag = call.tag.as_str();
    match tag {
        "review.getDiffPreview" | "review.getDiffFileContents" | "review.getBranchCommits" => {
            diff::run(repo, tag, p)
        }
        "projects.listEntries" | "projects.searchEntries" => entries(repo, tag, p),
        "projects.readFile" | "projects.writeFile" => file(repo, tag, p),
        "vcs.refreshBranch" | "subscribeVcsBranch" => {
            let branch = repo
                .git(&["symbolic-ref", "-q", "--short", "HEAD"])
                .unwrap_or_default();
            Ok(json!({"isRepo":true,"refName":nullable(branch.trim())}))
        }
        "subscribeVcsStatus" | "vcs.refreshStatus" => status(repo, p, tag == "subscribeVcsStatus"),
        "vcs.listRefs" => refs(repo, p),
        "vcs.createWorktree" => {
            ensure!(
                p["path"].is_null(),
                "Custom worktree locations are not allowed"
            );
            let branch = p["newRefName"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    format!(
                        "session/mobile-{}",
                        &uuid::Uuid::new_v4().simple().to_string()[..10]
                    )
                });
            let base = p["baseRefName"].as_str().unwrap_or(field(p, "refName")?);
            create_tree(repo, history, branch, base)
        }
        "vcs.removeWorktree" => {
            ensure!(p["force"] != true, "Force removal is unavailable");
            let path = field(p, "path")?;
            let trees::Response::List(trees) = trees::execute(repo, history, trees::Request::List)?
            else {
                unreachable!()
            };
            let tree = trees
                .iter()
                .find(|t| t.path == path)
                .context("Not a managed worktree")?;
            trees::execute(repo, history, trees::Request::Remove { id: tree.id })?;
            Ok(Value::Null)
        }
        "vcs.pull" | "vcs.createRef" | "vcs.switchRef" => branch_action(repo, tag, p),
        "git.runStackedAction" => stacked(repo, p),
        "git.resolvePullRequest" | "git.preparePullRequestThread" => {
            github::prepare(repo, history, p, tag)
        }
        tag if tag.starts_with("pullRequests.") => github::run(repo, tag, p),
        _ => bail!("Unsupported source control request"),
    }
}

fn create_tree(repo: &Repo, history: &AgentHistory, branch: String, base: &str) -> Result<Value> {
    let request = trees::Request::Create {
        branch,
        base: base.into(),
        cleanup: false,
    };
    let trees::Response::Created(t) = trees::execute(repo, history, request)? else {
        unreachable!()
    };
    Ok(json!({"worktree":{"path":t.path,"refName":t.branch}}))
}

fn names(repo: &Repo) -> Result<String> {
    repo.git(&[
        "ls-files",
        "--cached",
        "--others",
        "--exclude-standard",
        "-z",
    ])
}

fn entries(repo: &Repo, tag: &str, p: &Value) -> Result<Value> {
    let prefix = p["directoryPath"]
        .as_str()
        .filter(|s| !s.is_empty() && *s != ".")
        .map_or(String::new(), |s| format!("{}/", s.trim_end_matches('/')));
    let query = p["query"].as_str().unwrap_or_default().to_lowercase();
    let limit = p["limit"].as_u64().unwrap_or(4096).min(4096) as usize;
    let mut set = BTreeMap::new();
    let names = names(repo)?;
    for path in names.split_terminator('\0') {
        let Some(rest) = path.strip_prefix(&prefix) else {
            continue;
        };
        if tag == "projects.listEntries" {
            if let Some((folder, _)) = rest.split_once('/') {
                set.insert(&path[..prefix.len() + folder.len()], "directory");
            } else {
                set.insert(path, "file");
            }
        } else {
            for (i, _) in path.match_indices('/') {
                set.insert(&path[..i], "directory");
            }
            set.insert(path, "file");
        }
    }
    let mut entries: Vec<_> = set
        .into_iter()
        .filter(|(path, kind)| {
            p["kind"].as_str().is_none_or(|k| k == *kind) && path.to_lowercase().contains(&query)
        })
        .take(limit + 1)
        .map(|(path, kind)| json!({"path":path,"kind":kind}))
        .collect();
    let truncated = entries.len() > limit;
    entries.truncate(limit);
    Ok(json!({"entries":entries,"truncated":truncated}))
}

fn file(repo: &Repo, tag: &str, p: &Value) -> Result<Value> {
    let path = field(p, "relativePath")?;
    crate::rewind::checked_path(&repo.root, path)?;
    let listed = repo.git(&[
        "ls-files",
        "--cached",
        "--others",
        "--exclude-standard",
        "-z",
        "--",
        path,
    ])?;
    if !listed.split_terminator('\0').any(|s| s == path) {
        ensure!(
            tag == "projects.readFile" && p["allowMissing"] == true,
            "Only existing non-ignored project files can be opened"
        );
        return Ok(
            json!({"relativePath":path,"exists":false,"contents":"","byteLength":0,"truncated":false}),
        );
    }
    let doc = review::document(repo, path)?;
    let revision = format!("{}:{}", doc.text.encode_utf16().count(), doc.revision);
    if tag == "projects.readFile" {
        return Ok(
            json!({"relativePath":path,"contents":doc.text,"byteLength":doc.text.len(),"truncated":false,"exists":true,"_revision":revision}),
        );
    }
    let text = p["contents"].as_str().context("Missing contents")?;
    if text != doc.text {
        ensure!(
            p["ifRevisions"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id == &revision)),
            "File changed on disk. Reload it before saving."
        );
        review::save(repo, path, doc.revision, text.into())?;
    }
    Ok(json!({"relativePath":path}))
}

fn default_ref(st: &git::Status, name: &str) -> bool {
    if st.base.is_empty() {
        name == "main" || (name == "master" && !st.branches.iter().any(|s| s == "main"))
    } else {
        st.base.split_once('/').is_some_and(|(_, b)| b == name)
    }
}
fn refs(repo: &Repo, p: &Value) -> Result<Value> {
    let st = git::status(repo)?;
    let query = p["query"].as_str().unwrap_or_default().to_lowercase();
    let mut refs = vec![];
    let filter = p["refKind"].as_str();
    if filter != Some("remote") {
        for name in &st.branches {
            if name.to_lowercase().contains(&query) {
                refs.push(json!({"name":name,"isRemote":false,"current":name==&st.branch,"isDefault":default_ref(&st,name),"worktreePath":null}));
            }
        }
    }
    if filter != Some("local") {
        for name in repo
            .git(&[
                "for-each-ref",
                "--format=%(refname:strip=2)",
                "refs/remotes",
            ])?
            .lines()
        {
            if !name.ends_with("/HEAD") && name.to_lowercase().contains(&query) {
                refs.push(json!({"name":name,"isRemote":true,"remoteName":name.split('/').next(),"current":false,"isDefault":name==st.base,"worktreePath":null}));
            }
        }
    }
    let offset = p["cursor"].as_u64().unwrap_or_default() as usize;
    let limit = p["limit"].as_u64().unwrap_or(100).clamp(1, 500) as usize;
    let total = refs.len();
    let page: Vec<_> = refs.into_iter().skip(offset).take(limit).collect();
    let next = offset.saturating_add(page.len());
    Ok(
        json!({"isRepo":true,"isAtRepositoryRoot":true,"hasPrimaryRemote":!st.remotes.is_empty(),"refs":page,"nextCursor":(next<total).then_some(next),"totalCount":total}),
    )
}

fn status(repo: &Repo, p: &Value, stream: bool) -> Result<Value> {
    let st = git::status(repo)?;
    let mut counts = BTreeMap::new();
    if !st.head.is_empty() && !st.changes.is_empty() {
        for row in repo
            .git(&[
                "diff",
                "--no-ext-diff",
                "--no-renames",
                "--numstat",
                "-z",
                "HEAD",
                "--",
            ])?
            .split_terminator('\0')
        {
            let mut cells = row.splitn(3, '\t');
            let a = cells
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or_default();
            let d = cells
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or_default();
            if let Some(path) = cells.next() {
                counts.insert(path.to_owned(), (a, d));
            }
        }
    }
    let (mut added, mut removed) = (0, 0);
    let mut files = vec![];
    for change in &st.changes {
        let (a, d) = counts.get(&change.path).copied().unwrap_or_else(|| {
            let lines = if change.staged == '?' || st.head.is_empty() {
                review::document(repo, &change.path)
                    .map(|f| f.text.lines().count() as u64)
                    .unwrap_or_default()
            } else {
                0
            };
            (lines, 0)
        });
        added += a;
        removed += d;
        if p["omitWorkingTreeFiles"] != true {
            files.push(json!({"path":change.path,"insertions":a,"deletions":d}));
        }
    }
    let mut local = json!({"isRepo":true,"hasPrimaryRemote":!st.remotes.is_empty(),"isDefaultRef":default_ref(&st,&st.branch),"refName":nullable(&st.branch),
        "hasWorkingTreeChanges":!st.changes.is_empty(),"workingTree":{"files":files,"filesOmitted":p["omitWorkingTreeFiles"]==true,"fileCount":st.changes.len(),"insertions":added,"deletions":removed,"filesDigest":st.revision}});
    if !st.remotes.is_empty() && pulls::repository(repo).is_ok() {
        local["sourceControlProvider"] =
            json!({"kind":"github","name":"GitHub","baseUrl":"https://github.com"});
    }
    if !st.head.is_empty() {
        local["headSha"] = json!(st.head);
    }
    let remote = json!({"hasUpstream":!st.upstream.is_empty(),"aheadCount":st.ahead,"behindCount":st.behind,"pr":null});
    if stream {
        return Ok(json!({"_tag":"snapshot","local":local,"remote":remote}));
    }
    local
        .as_object_mut()
        .unwrap()
        .extend(remote.as_object().unwrap().clone());
    Ok(local)
}

fn apply(repo: &Repo, st: &git::Status, action: git::Action) -> Result<git::Status> {
    Ok(git::execute(
        repo,
        git::Request::Apply {
            revision: st.revision.clone(),
            action,
        },
    )?
    .status)
}
fn branch_action(repo: &Repo, tag: &str, p: &Value) -> Result<Value> {
    let st = git::status(repo)?;
    if tag == "vcs.pull" {
        let after = apply(repo, &st, git::Action::Pull { merge: false })?;
        return Ok(
            json!({"status":if st.head==after.head{"skipped_up_to_date"}else{"pulled"},"refName":after.branch,"upstreamRef":nullable(&after.upstream)}),
        );
    }
    let name = field(p, "refName")?;
    if tag == "vcs.createRef" && p["switchRef"] != true {
        git::branch(repo, name)?;
        repo.git(&["branch", "--", name])?;
        return Ok(json!({"refName":name}));
    }
    let after = if tag == "vcs.createRef" {
        apply(repo, &st, git::Action::Create(name.into()))?
    } else if name == st.branch {
        st
    } else if st.branches.iter().any(|b| b == name) {
        apply(repo, &st, git::Action::Switch(name.into()))?
    } else {
        ensure!(
            st.changes.is_empty() && !st.merging,
            "Commit or stash local work first"
        );
        let (remote, branch) = name.split_once('/').context("Unknown branch")?;
        ensure!(st.remotes.iter().any(|r| r == remote), "Unknown remote");
        git::branch(repo, branch)?;
        repo.git(&[
            "switch",
            "--no-overwrite-ignore",
            "--track",
            "-c",
            branch,
            "--",
            name,
        ])?;
        git::status(repo)?
    };
    Ok(json!({"refName":after.branch}))
}

fn stacked(repo: &Repo, p: &Value) -> Result<Value> {
    let id = field(p, "actionId")?;
    let action = field(p, "action")?;
    ensure!(
        matches!(
            action,
            "commit" | "push" | "commit_push" | "create_pr" | "commit_push_pr"
        ),
        "Unknown Git action"
    );
    let mut st = git::status(repo)?;
    ensure!(
        !st.merging && !st.changes.iter().any(|c| c.conflict),
        "Resolve conflicts first"
    );
    ensure!(
        p["expectedBranch"].as_str().is_none_or(|b| b == st.branch),
        "Branch changed. Refresh first."
    );
    let mut result = json!({"action":action,"branch":{"status":"skipped_not_requested"},"commit":{"status":"skipped_not_requested"},
        "push":{"status":"skipped_not_requested"},"pr":{"status":"skipped_not_requested"},"toast":{"title":"Git action complete","cta":{"kind":"none"}}});
    let selected = if let Some(paths) = p.get("filePaths") {
        let paths = paths
            .as_array()
            .context("Select files")?
            .iter()
            .map(|path| path.as_str().context("Invalid path"))
            .collect::<Result<BTreeSet<_>>>()?;
        ensure!(
            !paths.is_empty()
                && paths
                    .iter()
                    .all(|path| st.changes.iter().any(|c| &c.path == path)),
            "Selection changed. Refresh first."
        );
        Some(paths)
    } else {
        None
    };
    if p["featureBranch"] == true {
        let branch = format!(
            "session/mobile-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..10]
        );
        st = apply(repo, &st, git::Action::Create(branch))?;
        result["branch"] = json!({"status":"created","name":st.branch});
    }
    if action.starts_with("commit") {
        if st.changes.is_empty() {
            result["commit"]["status"] = json!("skipped_no_changes");
        } else {
            let message = p["commitMessage"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Update project files");
            ensure!(message.len() <= 10_000, "Commit message is too long");
            if let Some(paths) = selected {
                ensure!(!st.branch.is_empty(), "Choose a branch first");
                let mut args = vec!["add", "-A", "--"];
                args.extend(paths.iter().copied());
                repo.git(&args)?;
                let mut args = vec!["commit", "--only", "-m", message, "--"];
                args.extend(paths);
                repo.git(&args)?;
                st = git::status(repo)?;
            } else {
                st = apply(repo, &st, git::Action::Stage(None))?;
                st = apply(repo, &st, git::Action::Commit(message.into()))?;
            }
            result["commit"] =
                json!({"status":"created","commitSha":st.head,"subject":message.lines().next()});
        }
    }
    if action.contains("push") {
        let remote = st
            .upstream
            .split_once('/')
            .map(|(r, _)| r)
            .unwrap_or("origin");
        st = apply(repo, &st, git::Action::Push(remote.into()))?;
        result["push"] = json!({"status":"pushed","branch":st.branch});
    }
    if action.ends_with("pr") {
        let pulls::Response::List {
            repo: name,
            default,
            pulls,
        } = pulls::execute(repo, "", pulls::Request::List)?
        else {
            unreachable!()
        };
        let (url, step) = if let Some(pr) = pulls
            .iter()
            .find(|pr| pr.head_ref_name == st.branch && !pr.is_cross_repository)
        {
            (pr.url.clone(), "opened_existing")
        } else {
            let title = repo.git(&["log", "-1", "--format=%s"])?;
            let create = pulls::Request::Create {
                branch: st.branch.clone(),
                head: st.head,
                base: default,
                title: title.trim().into(),
                body: String::new(),
                draft: false,
            };
            let pulls::Response::Done(url) = pulls::execute(repo, &name, create)? else {
                unreachable!()
            };
            (url, "created")
        };
        result["pr"] = json!({"status":step,"url":url,"headBranch":st.branch});
        result["toast"]["cta"] = json!({"kind":"open_pr","url":url,"label":"Open PR"});
    }
    Ok(
        json!({"kind":"action_finished","actionId":id,"cwd":p["cwd"],"action":action,"result":result}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn phone_edits_match_utf16_revision_reject_stale_writes_and_stay_inside_the_checkout() {
        let (_dir, r, _) = super::super::tests::project();
        let path = "a [1].txt";
        fs::write(r.root.join(path), "one 🪴").unwrap();
        let read = |path: &str| file(&r, "projects.readFile", &json!({"relativePath":path}));
        let revision = read(path).unwrap()["_revision"].clone();
        assert!(revision.as_str().unwrap().starts_with("6:"));
        let save = |text: &str| {
            file(
                &r,
                "projects.writeFile",
                &json!({"relativePath":path,"contents":text,"ifRevisions":[revision]}),
            )
        };
        save("edited").unwrap();
        assert!(save("lost changes").is_err());
        assert_eq!(read(path).unwrap()["contents"], "edited");
        for bad in [
            "../secret",
            ".git/config",
            ".env",
            "/etc/passwd",
            "C:\\temp\\file",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn selected_commit_does_not_consume_other_staged_changes_or_switch_branches() {
        let (_dir, r, _) = super::super::tests::project();
        fs::write(r.root.join("other"), "unrelated").unwrap();
        r.git(&["add", "other"]).unwrap();
        fs::write(r.root.join("a [1].txt"), "edited\n").unwrap();
        let mut p = json!({"cwd":r.root,"action":"commit","actionId":"1","expectedBranch":"other","filePaths":["a [1].txt"],"commitMessage":"only one"});
        assert!(stacked(&r, &p).is_err());
        p["expectedBranch"] = json!("trunk");
        stacked(&r, &p).unwrap();
        assert_eq!(
            r.git(&["diff", "--cached", "--name-only"]).unwrap().trim(),
            "other"
        );
        assert_eq!(
            r.git(&["log", "-1", "--format=%s"]).unwrap().trim(),
            "only one"
        );
    }
}
