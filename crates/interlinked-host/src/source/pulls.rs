use super::{git, Repo};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    List,
    View(u64),
    ReviewBoard {
        number: u64,
        head: String,
        base: String,
    },
    Patch {
        number: u64,
        head: String,
        base: String,
    },
    Create {
        branch: String,
        head: String,
        base: String,
        title: String,
        body: String,
        draft: bool,
    },
    Act {
        number: u64,
        head: String,
        base: String,
        action: Action,
    },
    Stack {
        branch: String,
        head: String,
        operation: Stack,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Stack {
    Init(Vec<String>),
    Rebase,
    Continue,
    Abort,
    Submit,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Action {
    Comment(String),
    Approve(String),
    Changes(String),
    Retarget(String),
    Ready,
    Inline {
        path: String,
        line: usize,
        left: bool,
        body: String,
    },
    Reply {
        id: u64,
        body: String,
    },
    Resolve {
        thread: String,
        resolved: bool,
    },
    Viewed {
        path: String,
        viewed: bool,
    },
    Reviewer(String),
    AutoMerge(bool),
    Revert,
    Merge(Method),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum Method {
    Merge,
    Rebase,
    Squash,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pull {
    pub number: u64,
    pub title: String,
    pub head_ref_name: String,
    pub head_ref_oid: String,
    pub base_ref_name: String,
    pub is_draft: bool,
    pub is_cross_repository: bool,
    pub state: String,
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Detail {
    pub pull: Pull,
    pub body: String,
    pub decision: String,
    pub merge_state: String,
    pub checks: Vec<(String, String)>,
    pub comments: Vec<(String, String)>,
    #[serde(default)]
    pub feedback_ids: Vec<String>,
    #[serde(default)]
    pub failed_runs: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Board(Value),
    List {
        repo: String,
        default: String,
        pulls: Vec<Pull>,
    },
    Detail(Box<Detail>),
    Patch(String),
    Done(String),
}

const FIELDS: &str =
    "number,title,headRefName,headRefOid,baseRefName,isDraft,isCrossRepository,state,url";

fn slug(url: &str) -> Result<String> {
    let repo = url
        .trim()
        .strip_prefix("git@github.com:")
        .or_else(|| url.trim().strip_prefix("ssh://git@github.com/"))
        .or_else(|| url.trim().strip_prefix("https://github.com/"))
        .context("Choose a github.com remote")?
        .trim_end_matches('/');
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let valid = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
    };
    ensure!(
        repo.split_once('/')
            .is_some_and(|(a, b)| valid(a) && valid(b)),
        "Invalid GitHub remote"
    );
    Ok(repo.into())
}

fn detail(v: Value) -> Result<Detail> {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    let mut comments = Vec::new();
    let mut feedback_ids = Vec::new();
    let mut failed_runs = Vec::new();
    for field in ["comments", "reviews"] {
        for item in v[field].as_array().into_iter().flatten() {
            let body = text(&item["body"]);
            if let Some(id) = item["id"].as_str() {
                feedback_ids.push(format!("{field}/{id}/{}", text(&item["state"])));
            }
            if !body.is_empty() {
                comments.push((text(&item["author"]["login"]), body));
            }
        }
    }
    let checks = v["statusCheckRollup"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|check| {
            let first = |keys: &[&str]| {
                keys.iter()
                    .filter_map(|k| check[*k].as_str())
                    .find(|s| !s.is_empty())
                    .unwrap_or("Unknown")
                    .to_owned()
            };
            let label = first(&["name", "context"]);
            let result = first(&["conclusion", "status", "state"]);
            if matches!(
                result.as_str(),
                "FAILURE" | "ERROR" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE"
            ) {
                failed_runs.push(format!(
                    "{label}/{}",
                    first(&["detailsUrl", "targetUrl", "completedAt"])
                ));
            }
            (label, result)
        })
        .collect();
    Ok(Detail {
        body: text(&v["body"]),
        decision: text(&v["reviewDecision"]),
        merge_state: text(&v["mergeStateStatus"]),
        checks,
        comments,
        feedback_ids,
        failed_runs,
        pull: serde_json::from_value(v)?,
    })
}

pub(super) fn repository(repo: &Repo) -> Result<(String, String)> {
    let remotes = repo.git(&["remote"])?;
    let remote = if remotes.lines().any(|r| r == "origin") {
        "origin"
    } else {
        ensure!(
            remotes.lines().count() == 1,
            "Configure an origin remote for GitHub"
        );
        remotes.trim()
    };
    let name = slug(&repo.git(&["remote", "get-url", "--", remote])?)?;
    Ok((name, remote.to_string()))
}
pub fn execute(repo: &Repo, expected: &str, request: Request) -> Result<Response> {
    let (name, remote) = repository(repo)?;
    ensure!(
        matches!(request, Request::List) || name == expected,
        "Repository changed. Refresh the list of pull requests."
    );
    dispatch(repo, &name, &remote, request, |args| repo.gh(args))
}

fn board(
    name: &str,
    number: u64,
    head: &str,
    base: &str,
    gh: &impl Fn(&[&str]) -> Result<String>,
) -> Result<Value> {
    let (owner, repo) = name.split_once('/').context("Invalid repository")?;
    let query="query=query($owner:String!,$repo:String!,$number:Int!){repository(owner:$owner,name:$repo){pullRequest(number:$number){headRefOid baseRefName files(first:100){totalCount nodes{path additions deletions viewerViewedState}} reviewThreads(first:50){totalCount nodes{id isResolved viewerCanResolve viewerCanUnresolve path line comments(first:20){nodes{databaseId body author{login}}}}}}}}";
    let raw = gh(&[
        "api",
        "graphql",
        "-f",
        query,
        "-f",
        &format!("owner={owner}"),
        "-f",
        &format!("repo={repo}"),
        "-F",
        &format!("number={number}"),
    ])?;
    let mut result: Value = serde_json::from_str(&raw)?;
    let data = &mut result["data"]["repository"]["pullRequest"];
    ensure!(
        data["headRefOid"] == head && data["baseRefName"] == base,
        "Pull request changed. Refresh first."
    );
    Ok(data.take())
}

fn dispatch(
    repo: &Repo,
    name: &str,
    remote: &str,
    request: Request,
    gh: impl Fn(&[&str]) -> Result<String>,
) -> Result<Response> {
    let view = |n: u64, fields: &str| -> Result<Value> {
        ensure!(n > 0, "Invalid pull request number");
        Ok(serde_json::from_str(&gh(&[
            "pr",
            "view",
            &n.to_string(),
            "--repo",
            name,
            "--json",
            fields,
        ])?)?)
    };
    let result = match request {
        Request::List => {
            let base = gh(&[
                "repo",
                "view",
                name,
                "--json",
                "defaultBranchRef",
                "--jq",
                ".defaultBranchRef.name",
            ])?;
            let raw = gh(&[
                "pr", "list", "--repo", name, "--state", "open", "--limit", "100", "--json", FIELDS,
            ])?;
            Response::List {
                repo: name.into(),
                default: base.trim().to_owned(),
                pulls: serde_json::from_str(&raw)?,
            }
        }
        Request::ReviewBoard { number, head, base } => {
            Response::Board(board(name, number, &head, &base, &gh)?)
        }
        Request::View(n) => {
            let v=view(n,&format!("{FIELDS},body,reviewDecision,mergeStateStatus,statusCheckRollup,comments,reviews"))?;
            Response::Detail(Box::new(detail(v)?))
        }
        Request::Patch { number, head, base } => {
            let text = gh(&[
                "pr",
                "diff",
                &number.to_string(),
                "--repo",
                name,
                "--color",
                "never",
            ])?;
            let current = view(number, "headRefOid,baseRefName")?;
            ensure!(
                current["headRefOid"] == head && current["baseRefName"] == base,
                "Pull request changed. Refresh first."
            );
            ensure!(
                text.len() <= 1024 * 1024,
                "Patch exceeds 1 MiB. Review on GitHub."
            );
            Response::Patch(text)
        }
        Request::Create {
            branch,
            head,
            base,
            title,
            body,
            draft,
        } => {
            git::branch(repo, &branch)?;
            git::branch(repo, &base)?;
            ensure!(
                branch != base && !title.trim().is_empty(),
                "Enter a title and a different base branch"
            );
            let s = git::status(repo)?;
            ensure!(
                s.branch == branch && s.head == head,
                "The current branch changed"
            );
            let tip = repo.git(&[
                "ls-remote",
                "--heads",
                "--",
                remote,
                &format!("refs/heads/{branch}"),
            ])?;
            ensure!(
                tip.split_whitespace().next() == Some(&head),
                "Push this branch to the selected repository first."
            );
            let mut args = vec![
                "pr", "create", "--repo", name, "--head", &branch, "--base", &base, "--title",
                &title, "--body", &body,
            ];
            if draft {
                args.push("--draft");
            }
            Response::Done(gh(&args)?.trim().to_owned())
        }
        Request::Act {
            number,
            head,
            base,
            action,
        } => {
            let current = view(number, "id,headRefOid,baseRefName,state")?;
            let pr_id = || current["id"].as_str().context("Missing pull request ID");
            ensure!(
                current["state"]
                    == if matches!(action, Action::Revert) {
                        "MERGED"
                    } else {
                        "OPEN"
                    }
                    && current["headRefOid"] == head
                    && current["baseRefName"] == base,
                "Pull request changed. Refresh and review it first."
            );
            let n = number.to_string();
            match action {
                Action::Inline {
                    path,
                    line,
                    left,
                    body,
                } => {
                    ensure!(
                        !path.is_empty() && line > 0 && !body.trim().is_empty(),
                        "Select a line and write feedback."
                    );
                    gh(&[
                        "api",
                        "--method",
                        "POST",
                        &format!("repos/{name}/pulls/{number}/comments"),
                        "-f",
                        &format!("commit_id={head}"),
                        "-f",
                        &format!("path={path}"),
                        "-F",
                        &format!("line={line}"),
                        "-f",
                        if left { "side=LEFT" } else { "side=RIGHT" },
                        "-f",
                        &format!("body={body}"),
                    ])?;
                }
                Action::Reply { id, body } => {
                    ensure!(id > 0 && !body.trim().is_empty(), "Enter a reply.");
                    gh(&[
                        "api",
                        "--method",
                        "POST",
                        &format!("repos/{name}/pulls/{number}/comments/{id}/replies"),
                        "-f",
                        &format!("body={body}"),
                    ])?;
                }
                Action::Resolve { thread, resolved } => {
                    let data = board(name, number, &head, &base, &gh)?;
                    let permission = if resolved {
                        "viewerCanResolve"
                    } else {
                        "viewerCanUnresolve"
                    };
                    ensure!(
                        data["reviewThreads"]["nodes"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|node| node["id"] == thread && node[permission] == true),
                        "Thread changed or missing permission."
                    );
                    let op = if resolved {
                        "resolveReviewThread"
                    } else {
                        "unresolveReviewThread"
                    };
                    gh(&["api","graphql","-f",&format!("query=mutation($id:ID!){{{op}(input:{{threadId:$id}}){{thread{{isResolved}}}}}}"),"-f",&format!("id={thread}")])?;
                }
                Action::Viewed { path, viewed } => {
                    let op = if viewed {
                        "markFileAsViewed"
                    } else {
                        "unmarkFileAsViewed"
                    };
                    gh(&["api","graphql","-f",&format!("query=mutation($id:ID!,$path:String!){{{op}(input:{{pullRequestId:$id,path:$path}}){{clientMutationId}}}}"),"-f",&format!("id={}",pr_id()?),"-f",&format!("path={path}")])?;
                }
                Action::Reviewer(login) => {
                    ensure!(
                        login.starts_with(|c: char| c.is_ascii_alphanumeric())
                            && login.len() <= 39
                            && login
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
                        "Enter one GitHub username."
                    );
                    gh(&["pr", "edit", &n, "--repo", name, "--add-reviewer", &login])?;
                }
                Action::AutoMerge(enable) => {
                    if enable {
                        gh(&[
                            "pr",
                            "merge",
                            &n,
                            "--repo",
                            name,
                            "--auto",
                            "--squash",
                            "--match-head-commit",
                            &head,
                        ])?;
                    } else {
                        gh(&["pr", "merge", &n, "--repo", name, "--disable-auto"])?;
                    }
                }
                Action::Revert => {
                    let raw=gh(&["api","graphql","-f","query=mutation($id:ID!){revertPullRequest(input:{pullRequestId:$id,draft:true}){revertPullRequest{url}}}","-f",&format!("id={}",pr_id()?)])?;
                    let v: Value = serde_json::from_str(&raw)?;
                    return Ok(Response::Done(
                        v["data"]["revertPullRequest"]["revertPullRequest"]["url"]
                            .as_str()
                            .context("Check GitHub for the revert PR.")?
                            .into(),
                    ));
                }
                Action::Merge(method) => {
                    let flag = match method {
                        Method::Merge => "--merge",
                        Method::Rebase => "--rebase",
                        Method::Squash => "--squash",
                    };
                    gh(&[
                        "pr",
                        "merge",
                        &n,
                        "--repo",
                        name,
                        flag,
                        "--match-head-commit",
                        &head,
                    ])?;
                }
                Action::Ready => {
                    gh(&["pr", "ready", &n, "--repo", name])?;
                }
                Action::Retarget(branch) => {
                    git::branch(repo, &branch)?;
                    gh(&["pr", "edit", &n, "--repo", name, "--base", &branch])?;
                }
                review => {
                    let (event, body) = match review {
                        Action::Comment(body) => ("COMMENT", body),
                        Action::Approve(body) => ("APPROVE", body),
                        Action::Changes(body) => ("REQUEST_CHANGES", body),
                        _ => unreachable!(),
                    };
                    ensure!(
                        event == "APPROVE" || !body.trim().is_empty(),
                        "Enter review feedback"
                    );
                    gh(&[
                        "api",
                        "--hostname",
                        "github.com",
                        "--method",
                        "POST",
                        &format!("repos/{name}/pulls/{number}/reviews"),
                        "-f",
                        &format!("event={event}"),
                        "-f",
                        &format!("commit_id={head}"),
                        "-f",
                        &format!("body={body}"),
                    ])?;
                }
            }
            Response::Done(format!("GitHub accepted the update to #{number}"))
        }
        Request::Stack {
            branch,
            head,
            operation,
        } => {
            let status = git::status(repo)?;
            ensure!(
                status.branch == branch && status.head == head,
                "The checkout changed. Refresh before updating the stack."
            );
            if !matches!(operation, Stack::Continue | Stack::Abort) {
                ensure!(
                    status.changes.is_empty() && !status.merging,
                    "A stack needs a clean checkout"
                );
            }
            ensure!(
                remote == "origin" && repo.git(&["remote"])?.lines().count() == 1,
                "Use the terminal for a stack with multiple remotes or no origin"
            );
            let result = match operation {
                Stack::Init(names) => {
                    if names.len() < 2 {
                        bail!("Enter two or more local branches, bottom first")
                    }
                    for branch in &names {
                        git::branch(repo, branch)?;
                        ensure!(
                            status.branches.contains(branch),
                            "Unknown local branch {branch}"
                        );
                    }
                    let mut args = vec!["stack", "init"];
                    args.extend(names.iter().map(String::as_str));
                    gh(&args)
                }
                Stack::Submit => gh(&["stack", "submit", "--auto"]),
                Stack::Rebase => gh(&["stack", "rebase"]),
                Stack::Continue => gh(&["stack", "rebase", "--continue"]),
                Stack::Abort => gh(&["stack", "rebase", "--abort"]),
            }
            .context("Check gh stack on the checkout host")?;
            Response::Done(if result.trim().is_empty() {
                "Stack updated".into()
            } else {
                result.trim().chars().take(500).collect()
            })
        }
    };
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::tests::project;
    use serde_json::json;
    use std::cell::RefCell;

    #[test]
    fn github_checks_support_actions_and_legacy_contexts() {
        let d = detail(json!({
            "number":7,"title":"Fix retry","headRefName":"topic","baseRefName":"trunk",
            "headRefOid":"a","state":"OPEN","isDraft":false,"isCrossRepository":false,
            "url":"https://github.com/acme/demo/pull/7",
            "comments":[{"body":"first","author":{"login":"dev"}}],
            "reviews":[{"body":"second","author":{"login":"author"}}],
            "statusCheckRollup":[
                {"context":"build","state":"SUCCESS"},
                {"name":"smoke","status":"IN_PROGRESS","conclusion":""}
            ]
        }))
        .unwrap();
        assert_eq!(
            d.checks,
            [
                ("build".into(), "SUCCESS".into()),
                ("smoke".into(), "IN_PROGRESS".into())
            ]
        );
        assert_eq!(d.comments.len(), 2);
        for remote in [
            "https://github.com/acme/demo.git",
            "git@github.com:acme/demo",
            "ssh://git@github.com/acme/demo.git",
        ] {
            assert_eq!(slug(remote).unwrap(), "acme/demo");
        }
        assert!(slug("git@other:acme/demo").is_err());
    }

    #[test]
    fn mutations_revalidate_repo_base_and_head_and_pin_the_reviewed_commit() {
        let (_dir, r, _) = project();
        r.git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/demo.git",
        ])
        .unwrap();
        let act = |head: &str, base: &str, action| Request::Act {
            number: 7,
            head: head.into(),
            base: base.into(),
            action,
        };
        let approve = Action::Approve("LGTM".into());
        assert!(execute(&r, "other/project", act("a", "trunk", approve.clone())).is_err());
        let writes = RefCell::new(Vec::new());
        let run = |request| {
            dispatch(&r, "acme/demo", "origin", request, |args| {
                if args.starts_with(&["pr", "view"]) {
                    return Ok(
                        json!({"state":"OPEN","headRefOid":"a","baseRefName":"trunk"}).to_string(),
                    );
                }
                if args.starts_with(&["pr", "diff"]) {
                    return Ok("patch".into());
                }
                writes.borrow_mut().push(args.join(" "));
                Ok(String::new())
            })
        };
        let patch = |head: &str, base: &str| Request::Patch {
            number: 7,
            head: head.into(),
            base: base.into(),
        };
        assert!(run(patch("b", "trunk")).is_err());
        assert!(run(patch("a", "wrong")).is_err());
        assert!(
            matches!(run(patch("a", "trunk")).unwrap(), Response::Patch(text) if text == "patch")
        );
        assert!(run(act("b", "trunk", approve.clone())).is_err());
        assert!(run(act("a", "wrong", approve.clone())).is_err());
        assert!(run(act("a", "wrong", Action::Merge(Method::Merge))).is_err());
        assert!(writes.borrow().is_empty());
        run(act("a", "trunk", approve)).unwrap();
        run(act("a", "trunk", Action::Merge(Method::Squash))).unwrap();
        assert!(run(act("b", "trunk", Action::AutoMerge(true))).is_err());
        assert!(run(act("a", "trunk", Action::Reviewer("--repo".into()))).is_err());
        assert!(run(act("a", "trunk", Action::Revert)).is_err());
        run(act(
            "a",
            "trunk",
            Action::Inline {
                path: "file.rs".into(),
                line: 7,
                left: true,
                body: "Rename".into(),
            },
        ))
        .unwrap();
        run(act("a", "trunk", Action::AutoMerge(true))).unwrap();
        let calls = writes.borrow();
        assert!(calls[2].contains("commit_id=a -f path=file.rs -F line=7 -f side=LEFT"));
        assert!(calls[3].contains("--auto --squash --match-head-commit a"));
        assert!(
            calls[0].contains("repos/acme/demo/pulls/7/reviews -f event=APPROVE -f commit_id=a")
        );
        assert_eq!(
            calls[1],
            "pr merge 7 --repo acme/demo --squash --match-head-commit a"
        );
    }

    #[test]
    fn create_requires_a_pushed_tip_and_stack_uses_ordered_local_branches() {
        let (dir, r, _) = project();
        let bare = dir.path().join("remote.git");
        r.git(&["init", "--bare", bare.to_str().unwrap()]).unwrap();
        r.git(&["remote", "add", "origin", bare.to_str().unwrap()])
            .unwrap();
        r.git(&["switch", "-c", "first"]).unwrap();
        r.git(&["branch", "second"]).unwrap();
        let head = git::head(&r).unwrap();
        let create = Request::Create {
            branch: "first".into(),
            head: head.clone(),
            base: "trunk".into(),
            title: "One".into(),
            body: "Body".into(),
            draft: true,
        };
        let writes = RefCell::new(Vec::new());
        let run = |req| {
            dispatch(&r, "acme/demo", "origin", req, |args| {
                writes.borrow_mut().push(args.join(" "));
                Ok(String::new())
            })
        };
        assert!(run(create.clone()).is_err());
        r.git(&["push", "origin", "first"]).unwrap();
        run(create).unwrap();
        for operation in [Stack::Rebase, Stack::Submit] {
            assert!(run(Request::Stack {
                branch: "second".into(),
                head: head.clone(),
                operation,
            })
            .is_err());
        }
        run(Request::Stack {
            branch: "first".into(),
            head: head.clone(),
            operation: Stack::Init(vec!["first".into(), "second".into()]),
        })
        .unwrap();
        run(Request::Stack {
            branch: "first".into(),
            head,
            operation: Stack::Submit,
        })
        .unwrap();
        assert_eq!(*writes.borrow(),["pr create --repo acme/demo --head first --base trunk --title One --body Body --draft","stack init first second","stack submit --auto"]);
    }
}
