use super::*;
use pulls::{Action, Method, Request, Response};

const FIELDS:&str="number,title,url,author,headRefName,headRefOid,baseRefName,state,isDraft,isCrossRepository,mergeable,additions,deletions,createdAt,updatedAt,labels,reviewDecision";
fn actor(v: &Value) -> Value {
    let Some(login) = v["login"].as_str().filter(|s| !s.trim().is_empty()) else {
        return Value::Null;
    };
    json!({"login":login,"name":v["name"],"avatarUrl":v["avatarUrl"]})
}
fn items(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}
fn project(name: &str, p: &Value, pr: &Value) -> Value {
    let labels: Vec<_> = items(&pr["labels"])
        .map(|l| json!({"name":l["name"],"color":l["color"]}))
        .collect();
    let mut entry = json!({"provider":"github","host":"github.com","projectId":p["projectId"],"projectTitle":name,"repository":name,"number":pr["number"],
        "title":pr["title"],"url":pr["url"],"author":actor(&pr["author"]),"headBranch":pr["headRefName"],"baseBranch":pr["baseRefName"],"headSha":pr["headRefOid"],
        "state":pr["state"].as_str().unwrap_or("OPEN").to_lowercase(),"isDraft":pr["isDraft"],
        "mergeability":match pr["mergeable"].as_str(){Some("MERGEABLE")=>"mergeable",Some("CONFLICTING")=>"conflicting",_=>"unknown"},
        "additions":pr["additions"],"deletions":pr["deletions"],"createdAt":pr["createdAt"],"updatedAt":pr["updatedAt"],
        "viewerReviewRequested":false,"labels":labels});
    if let Some(decision) = pr["reviewDecision"].as_str().filter(|s| !s.is_empty()) {
        entry["reviewDecision"] = json!(decision.to_lowercase().replace('_', "-"));
    }
    entry
}
fn check(c: &Value) -> Value {
    let first = |keys: &[&str]| {
        keys.iter()
            .filter_map(|s| c[*s].as_str())
            .find(|s| !s.trim().is_empty())
    };
    let status = match first(&["conclusion", "state", "status"]) {
        Some("SUCCESS") => "success",
        Some("SKIPPED") => "skipped",
        Some("CANCELLED") => "cancelled",
        Some("NEUTRAL") => "neutral",
        Some("ACTION_REQUIRED") => "action-required",
        Some("FAILURE" | "ERROR" | "TIMED_OUT" | "STARTUP_FAILURE") => "failure",
        _ => "pending",
    };
    json!({"name":first(&["name","context"]).unwrap_or("Check"),"status":status,"url":first(&["detailsUrl","targetUrl"]),"description":c["description"]})
}
fn detail(name: &str, p: &Value, pr: &Value) -> Value {
    let mut entry = project(name, p, pr);
    let verdicts = if pr["author"]["login"] == p["_viewer"] {
        json!(["comment"])
    } else {
        json!(["comment", "approve", "request-changes"])
    };
    let repo = &p["_repository"];
    let methods = [
        ("merge", "allow_merge_commit"),
        ("squash", "allow_squash_merge"),
        ("rebase", "allow_rebase_merge"),
    ];
    let enabled: Vec<_> = methods
        .iter()
        .filter(|(_, key)| repo[*key] == true)
        .map(|(name, _)| *name)
        .collect();
    let actions = if pr["state"] != "OPEN" || repo["permissions"]["push"] != true {
        json!([])
    } else if pr["isDraft"] == true {
        json!(["ready"])
    } else {
        json!(["merge"])
    };
    let reviewers: Vec<_> = items(&pr["reviewRequests"])
        .map(actor)
        .filter(|a| !a.is_null())
        .collect();
    let info = json!({"workspaceRoot":p["cwd"],"body":pr["body"],"changedFiles":pr["changedFiles"],"mergedAt":pr["mergedAt"],"closedAt":pr["closedAt"],
        "reviewers":reviewers,"checks":items(&pr["statusCheckRollup"]).map(check).collect::<Vec<_>>(),
        "mergeCapabilities":{"merge":repo["allow_merge_commit"]==true,"squash":repo["allow_squash_merge"]==true,"rebase":repo["allow_rebase_merge"]==true},
        "capabilities":{"diff":true,"comment":true,"search":true,"actions":actions,"mergeMethods":enabled,
            "review":{"inlineComment":false,"reply":false,"resolve":false,"verdicts":verdicts},"reviewers":{"request":false,"listCandidates":false}},
        "viewerPermissions":{"actions":actions,"comment":true,"resolve":false,"verdicts":verdicts,"requestReviewers":false}});
    entry
        .as_object_mut()
        .unwrap()
        .extend(info.as_object().unwrap().clone());
    if let Some(login) = p["_viewer"].as_str() {
        entry["viewer"] = json!(login)
    }
    entry
}
fn activity(pr: &Value) -> Value {
    let mut comments = Vec::new();
    for (field, kind, date) in [
        ("comments", "issue-comment", "createdAt"),
        ("reviews", "review", "submittedAt"),
    ] {
        for c in items(&pr[field]).filter(|c| c[date].is_string()) {
            comments.push(json!({"id":c["id"],"kind":kind,"author":actor(&c["author"]),"body":c["body"],"createdAt":c[date],"url":c["url"],"path":null,"reviewState":c["state"]}));
        }
    }
    comments.sort_by(|a, b| a["createdAt"].as_str().cmp(&b["createdAt"].as_str()));
    let commits:Vec<_>=items(&pr["commits"]).map(|c|json!({"oid":c["oid"],"messageHeadline":c["messageHeadline"],"committedDate":c["committedDate"]})).collect();
    json!({"commentCount":comments.len(),"comments":comments,"commentsTruncated":false,"reviewThreads":[],"commits":commits})
}

fn list(repo: &Repo, name: &str, p: &Value) -> Result<Value> {
    let state = match p["state"].as_str() {
        Some("closed" | "merged" | "all") => field(p, "state")?,
        _ => "open",
    };
    let limit = p["limit"].as_u64().unwrap_or(50).clamp(1, 100).to_string();
    let mut args = vec![
        "pr", "list", "--repo", name, "--json", FIELDS, "--state", state, "--limit", &limit,
    ];
    let mut terms = Vec::new();
    if let Some(s) = p["query"].as_str() {
        terms.push(s);
    }
    match p["involvement"].as_str() {
        Some("reviewing") => terms.push("review-requested:@me"),
        Some("authored") => terms.push("author:@me"),
        _ => {}
    }
    match p["filters"]["draft"].as_str() {
        Some("only") => terms.push("is:draft"),
        Some("hide") => terms.push("-is:draft"),
        _ => {}
    }
    let query = terms.join(" ");
    if !query.is_empty() {
        args.extend(["--search", &query]);
    }
    let raw: Value = serde_json::from_str(&repo.gh(&args)?)?;
    let entries: Vec<_> = items(&raw)
        .filter(|pr| {
            pr["url"].as_str().is_some_and(|url| {
                url.to_lowercase()
                    .starts_with(&format!("https://github.com/{}/pull/", name.to_lowercase()))
            })
        })
        .map(|pr| project(name, p, pr))
        .collect();
    Ok(
        json!({"viewers":{},"providers":[{"host":"github.com","kind":"github","searchesOnHost":false,"actions":["ready","merge"],"projectCount":1,"projectIds":[p["projectId"]],"configured":true,"detail":null}],
        "truncated":entries.len().to_string()==limit,"entries":entries,"errors":[],"nextCursors":{}}),
    )
}

pub(super) fn run(repo: &Repo, tag: &str, p: &Value) -> Result<Value> {
    let (name, _) = pulls::repository(repo)?;
    ensure!(
        p["host"].as_str().is_none_or(|s| s == "github.com")
            && p["repository"]
                .as_str()
                .is_none_or(|s| s.eq_ignore_ascii_case(&name)),
        "GitHub project mismatch"
    );
    if tag == "pullRequests.list" {
        return list(repo, &name, p);
    }
    let mut p = p.clone();
    if tag == "pullRequests.detail" {
        p["_repository"] = serde_json::from_str(&repo.gh(&[
            "api",
            "--hostname",
            "github.com",
            &format!("repos/{name}"),
        ])?)?;
    }
    if matches!(
        tag,
        "pullRequests.routing" | "pullRequests.routingIdentity" | "pullRequests.detail"
    ) || !p["expectedAccountId"].is_null()
    {
        let user: Value =
            serde_json::from_str(&repo.gh(&["api", "--hostname", "github.com", "user"])?)?;
        let account = user["id"].as_u64().context("Missing account")?.to_string();
        ensure!(
            p["expectedAccountId"].as_str().is_none_or(|a| a == account),
            "GitHub account changed"
        );
        if tag.starts_with("pullRequests.routing") {
            return Ok(
                json!({"accountId":account,"host":"github.com","provider":"github","viewer":user["login"],"projectTitle":name,"workspaceRoot":p["cwd"]}),
            );
        }
        p["_viewer"] = user["login"].clone();
    }
    let n = p["number"]
        .as_u64()
        .filter(|n| *n > 0)
        .context("Invalid PR")?;
    let fields = match tag {
        "pullRequests.activity" => "comments,reviews,commits".into(),
        "pullRequests.checks" => "state,statusCheckRollup".into(),
        "pullRequests.detail" => {
            format!("{FIELDS},body,changedFiles,closedAt,mergedAt,reviewRequests,statusCheckRollup")
        }
        "pullRequests.summary" | "pullRequests.preview" => FIELDS.into(),
        "pullRequests.diff"
        | "pullRequests.submitReview"
        | "pullRequests.comment"
        | "pullRequests.runAction" => "headRefOid,baseRefName".into(),
        _ => bail!("This GitHub operation is unavailable"),
    };
    let pr: Value = serde_json::from_str(&repo.gh(&[
        "pr",
        "view",
        &n.to_string(),
        "--repo",
        &name,
        "--json",
        &fields,
    ])?)?;
    match tag {
        "pullRequests.summary" | "pullRequests.preview" => return Ok(project(&name, &p, &pr)),
        "pullRequests.detail" => return Ok(detail(&name, &p, &pr)),
        "pullRequests.activity" => return Ok(activity(&pr)),
        "pullRequests.checks" => {
            return Ok(
                json!({"state":field(&pr,"state")?.to_lowercase(),"checks":items(&pr["statusCheckRollup"]).map(check).collect::<Vec<_>>()}),
            )
        }
        _ => {}
    }
    let head = field(&pr, "headRefOid")?.to_string();
    let base = field(&pr, "baseRefName")?.to_string();
    ensure!(
        p["expectedHeadSha"].as_str().is_none_or(|s| s == head),
        "PR changed. Refresh first."
    );
    if tag == "pullRequests.diff" {
        ensure!(
            p["commit"].is_null() && p["cursor"].is_null(),
            "Open the complete PR diff"
        );
        let Response::Patch(patch) = pulls::execute(
            repo,
            &name,
            Request::Patch {
                number: n,
                head,
                base,
            },
        )?
        else {
            unreachable!()
        };
        return Ok(json!({"patch":patch,"truncated":false,"nextCursor":null}));
    }
    let body = p["body"].as_str().unwrap_or_default().to_owned();
    let action = match tag {
        "pullRequests.comment" => Action::Comment(body),
        "pullRequests.submitReview" => {
            ensure!(
                p["comments"].as_array().is_some_and(Vec::is_empty),
                "Post an overall review without inline comments"
            );
            match field(&p, "verdict")? {
                "comment" => Action::Comment(body),
                "approve" => Action::Approve(body),
                "request-changes" => Action::Changes(body),
                _ => bail!("Unknown verdict"),
            }
        }
        "pullRequests.runAction" => match field(&p, "action")? {
            "ready" => Action::Ready,
            "merge" => Action::Merge(match field(&p, "mergeMethod")? {
                "merge" => Method::Merge,
                "squash" => Method::Squash,
                "rebase" => Method::Rebase,
                _ => bail!("Unknown merge method"),
            }),
            _ => bail!("Only ready and merge are supported"),
        },
        _ => bail!("Unsupported GitHub action"),
    };
    pulls::execute(
        repo,
        &name,
        Request::Act {
            number: n,
            head,
            base,
            action,
        },
    )?;
    Ok(Value::Null)
}

pub(super) fn prepare(repo: &Repo, history: &AgentHistory, p: &Value, tag: &str) -> Result<Value> {
    let (name, remote) = pulls::repository(repo)?;
    let reference = field(p, "reference")?.trim_end_matches('/');
    let n = reference
        .strip_prefix(&format!("https://github.com/{name}/pull/"))
        .unwrap_or(reference)
        .trim_start_matches('#')
        .parse::<u64>()?;
    let Response::Detail(d) = pulls::execute(repo, &name, Request::View(n))? else {
        unreachable!()
    };
    let pr = d.pull;
    let mut result = json!({"pullRequest":{"number":pr.number,"title":pr.title,"url":pr.url,"baseBranch":pr.base_ref_name,"headBranch":pr.head_ref_name,"state":pr.state.to_lowercase()}});
    if tag == "git.preparePullRequestThread" {
        ensure!(p["mode"] == "worktree", "Use a new PR worktree");
        repo.git(&[
            "fetch",
            "--no-tags",
            "--",
            &remote,
            &format!("refs/pull/{n}/head"),
        ])?;
        ensure!(
            repo.git(&["rev-parse", "FETCH_HEAD"])?.trim() == pr.head_ref_oid,
            "PR changed. Refresh first."
        );
        let branch = format!(
            "session/pr-{n}-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        let tree = create_tree(repo, history, branch.clone(), &pr.head_ref_oid)?;
        result["branch"] = json!(branch);
        result["worktreePath"] = tree["worktree"]["path"].clone();
        result["isOnPullRequestHead"] = json!(true);
    }
    Ok(result)
}
