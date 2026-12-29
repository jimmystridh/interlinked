//! Files and Git for a phone. All paths are relative to the checkout selected by the desktop.
mod diff;

use super::{git, pulls, review, Repo};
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
        "projects.writeFile" | "vcs.pull" | "git.runStackedAction"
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

pub(super) fn execute(repo: &Repo, call: Call) -> Result<Value> {
    let p = &call.payload;
    let tag = call.tag.as_str();
    match tag {
        "review.getDiffPreview" => diff::run(repo, p),
        "projects.listEntries" | "projects.searchEntries" => entries(repo, tag, p),
        "projects.readFile" | "projects.writeFile" => file(repo, tag, p),
        "vcs.refreshStatus" => status(repo),
        "vcs.pull" => pull(repo),
        "git.runStackedAction" => stacked(repo, p),
        _ => bail!("Unsupported source control request"),
    }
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
    ensure!(
        listed.split_terminator('\0').any(|s| s == path),
        "Only existing non-ignored project files can be opened"
    );
    let doc = review::document(repo, path)?;
    let revision = format!("{}:{}", doc.text.encode_utf16().count(), doc.revision);
    if tag == "projects.readFile" {
        return Ok(json!({"relativePath":path,"contents":doc.text,"_revision":revision}));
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

fn status(repo: &Repo) -> Result<Value> {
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
        files.push(json!({"path":change.path,"insertions":a,"deletions":d}));
    }
    let github = !st.remotes.is_empty() && pulls::repository(repo).is_ok();
    Ok(
        json!({"refName":nullable(&st.branch),"hasRemote":!st.remotes.is_empty(),"hasUpstream":!st.upstream.is_empty(),
        "aheadCount":st.ahead,"behindCount":st.behind,"github":github,
        "workingTree":{"files":files,"insertions":added,"deletions":removed}}),
    )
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
fn pull(repo: &Repo) -> Result<Value> {
    let after = apply(
        repo,
        &git::status(repo)?,
        git::Action::Pull { merge: false },
    )?;
    Ok(json!({"refName":after.branch}))
}

fn stacked(repo: &Repo, p: &Value) -> Result<Value> {
    let action = field(p, "action")?;
    ensure!(
        matches!(action, "commit" | "push" | "create_pr"),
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
    let mut result = json!({});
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
    if action == "commit" {
        ensure!(!st.changes.is_empty(), "Nothing to commit");
        let message = field(p, "commitMessage")?.trim();
        ensure!(message.len() <= 10_000, "Commit message is too long");
        if let Some(paths) = selected {
            ensure!(!st.branch.is_empty(), "Choose a branch first");
            let mut args = vec!["add", "-A", "--"];
            args.extend(paths.iter().copied());
            repo.git(&args)?;
            let mut args = vec!["commit", "--only", "-m", message, "--"];
            args.extend(paths);
            repo.git(&args)?;
        } else {
            st = apply(repo, &st, git::Action::Stage(None))?;
            apply(repo, &st, git::Action::Commit(message.into()))?;
        }
    }
    if action == "push" {
        let remote = st
            .upstream
            .split_once('/')
            .map(|(r, _)| r)
            .unwrap_or("origin");
        apply(repo, &st, git::Action::Push(remote.into()))?;
    }
    if action == "create_pr" {
        let pulls::Response::List {
            repo: name,
            default,
            pulls,
        } = pulls::execute(repo, "", pulls::Request::List)?
        else {
            unreachable!()
        };
        let url = if let Some(pr) = pulls
            .iter()
            .find(|pr| pr.head_ref_name == st.branch && !pr.is_cross_repository)
        {
            pr.url.clone()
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
            url
        };
        result["url"] = json!(url);
    }
    Ok(result)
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
