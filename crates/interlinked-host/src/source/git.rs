use super::Repo;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, io};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Status {
    pub root: String,
    pub branch: String,
    pub head: String,
    pub upstream: String,
    pub ahead: u64,
    pub behind: u64,
    pub merging: bool,
    pub branches: Vec<String>,
    pub remotes: Vec<String>,
    pub base: String,
    pub changes: Vec<Change>,
    pub revision: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    pub staged: char,
    pub unstaged: char,
    pub conflict: bool,
}

impl Change {
    pub fn deletes(&self, theirs: bool) -> bool {
        matches!(
            (self.staged, self.unstaged, theirs),
            ('D', 'D', _)
                | ('D', 'U', false)
                | ('U', 'A', false)
                | ('U', 'D', true)
                | ('A', 'U', true)
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    Status,
    Apply { revision: String, action: Action },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Action {
    Stage(Option<String>),
    Unstage(Option<String>),
    Commit(String),
    Switch(String),
    Create(String),
    Pull { merge: bool },
    Push(String),
    Resolve { path: String, theirs: bool },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    pub status: Status,
    pub message: String,
}

pub fn branch(repo: &Repo, name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && !name.starts_with('-')
            && name != "HEAD"
            && !name.contains("@{")
            && name.trim() == name,
        "Enter a valid branch name"
    );
    repo.git(&["check-ref-format", &format!("refs/heads/{name}")])?;
    Ok(())
}

pub fn head(repo: &Repo) -> Result<String> {
    Ok(repo
        .git(&["rev-parse", "--verify", "HEAD"])?
        .trim()
        .to_owned())
}

fn changes(raw: &str) -> Result<Vec<Change>> {
    raw.split_terminator('\0')
        .map(|line| {
            let b = line.as_bytes();
            ensure!(
                b.len() > 3 && b[2] == b' ' && b[..2].is_ascii(),
                "Invalid status record"
            );
            let (staged, unstaged) = (b[0] as char, b[1] as char);
            Ok(Change {
                path: line[3..].to_string(),
                staged,
                unstaged,
                conflict: staged == 'U' || unstaged == 'U' || matches!(&b[..2], b"AA" | b"DD"),
            })
        })
        .collect()
}

fn conflict_revision(repo: &Repo, changes: &[Change]) -> Result<String> {
    if !changes.iter().any(|change| change.conflict) {
        return Ok(String::new());
    }
    let mut revision = Sha256::new();
    revision.update(repo.git(&["ls-files", "--unmerged", "-z"])?);
    for change in changes.iter().filter(|change| change.conflict) {
        let path = repo.root.join(&change.path);
        let mut content = Sha256::new();
        match path.symlink_metadata() {
            Ok(meta) if meta.is_symlink() => {
                content.update(b"link");
                content.update(fs::read_link(path)?.as_os_str().as_encoded_bytes());
            }
            Ok(meta) if meta.is_file() => {
                content.update(b"file");
                io::copy(&mut fs::File::open(path)?, &mut content)?;
            }
            Ok(_) => content.update(b"special"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => content.update(b"absent"),
            Err(e) => return Err(e.into()),
        }
        revision.update(content.finalize());
    }
    Ok(format!("{:x}", revision.finalize()))
}

pub fn status(repo: &Repo) -> Result<Status> {
    let raw = repo.git(&[
        "status",
        "--porcelain=v1",
        "-z",
        "--no-renames",
        "--untracked-files=all",
    ])?;
    let changes = changes(&raw)?;
    let branch = repo
        .git(&["symbolic-ref", "-q", "--short", "HEAD"])
        .unwrap_or_default()
        .trim()
        .to_owned();
    let head = head(repo).unwrap_or_default();
    let refs = repo.git(&[
        "for-each-ref",
        "--format=%(refname:strip=2)%00%(upstream:short)",
        "refs/heads",
    ])?;
    let mut branches = Vec::new();
    let mut upstream = String::new();
    for line in refs.lines() {
        let (name, tracking) = line.split_once('\0').context("Invalid Git branch")?;
        if name == branch {
            upstream = tracking.to_string();
        }
        branches.push(name.to_string());
    }
    let (ahead, behind) = if upstream.is_empty() {
        (0, 0)
    } else {
        let s = repo
            .git(&["rev-list", "--left-right", "--count", "HEAD...@{upstream}"])
            .unwrap_or_default();
        let mut counts = s.split_whitespace().filter_map(|s| s.parse().ok());
        (
            counts.next().unwrap_or_default(),
            counts.next().unwrap_or_default(),
        )
    };
    let remotes = repo
        .git(&["remote"])?
        .lines()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let default = if remotes.iter().any(|r| r == "origin") {
        Some("origin")
    } else {
        remotes.first().map(String::as_str)
    };
    let base = default
        .and_then(|remote| {
            repo.git(&[
                "symbolic-ref",
                "--short",
                &format!("refs/remotes/{remote}/HEAD"),
            ])
            .ok()
        })
        .unwrap_or_default()
        .trim()
        .to_string();
    let merging = repo
        .raw(&["rev-parse", "-q", "--verify", "MERGE_HEAD"])?
        .status
        .success();
    let index = repo.git(&[
        "diff",
        "--cached",
        "--raw",
        "--no-abbrev",
        "--no-renames",
        "-z",
    ])?;
    let revision = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(
            &branch,
            &head,
            &upstream,
            &raw,
            index,
            merging,
            conflict_revision(repo, &changes)?
        ))?)
    );
    Ok(Status {
        root: repo.root.display().to_string(),
        branch,
        head,
        upstream,
        ahead,
        behind,
        merging,
        branches,
        remotes,
        base,
        changes,
        revision,
    })
}

fn pull(repo: &Repo, state: &Status, merge: bool) -> Result<()> {
    ensure!(!state.upstream.is_empty(), "This branch has no upstream");
    let tracking = repo.git(&[
        "for-each-ref",
        "--format=%(upstream:remotename)%00%(upstream:remoteref)",
        &format!("refs/heads/{}", state.branch),
    ])?;
    let (remote, reference) = tracking
        .trim_end()
        .split_once('\0')
        .context("Missing tracking branch")?;
    ensure!(
        (remote == "." || state.remotes.iter().any(|name| name == remote))
            && !remote.starts_with('-')
            && reference.starts_with("refs/heads/"),
        "Select a tracked branch before pulling"
    );
    repo.git(&["check-ref-format", reference])?;
    repo.git(&[
        "fetch",
        "--no-tags",
        "--no-recurse-submodules",
        "--",
        remote,
        reference,
    ])?;
    ensure!(
        status(repo)?.revision == state.revision
            && repo.git(&["rev-parse", "--verify", "FETCH_HEAD"])?
                == repo.git(&["rev-parse", "--verify", "@{upstream}"])?,
        "The checkout or upstream changed during fetch. Refresh before pulling."
    );
    let policy = if merge { "--ff" } else { "--ff-only" };
    repo.git(&[
        "merge",
        "--no-overwrite-ignore",
        "--no-edit",
        policy,
        "@{upstream}",
    ])?;
    Ok(())
}

pub fn execute(repo: &Repo, request: Request) -> Result<Response> {
    let state = status(repo)?;
    let Request::Apply { revision, action } = request else {
        return Ok(Response {
            status: state,
            message: String::new(),
        });
    };
    ensure!(
        revision == state.revision,
        "The checkout or index changed. Refresh and review it first."
    );
    let change = |path: &str| {
        state
            .changes
            .iter()
            .find(|c| c.path == path)
            .context("This path is no longer changed")
    };
    let clean = || {
        ensure!(
            !state.merging && state.changes.is_empty(),
            "Commit or set aside your local changes first"
        );
        Ok::<(), anyhow::Error>(())
    };
    let message = match action {
        Action::Stage(path) => {
            if let Some(path) = path {
                change(&path)?;
                repo.git(&["add", "--", &path])?;
            } else {
                ensure!(
                    !state.changes.iter().any(|c| c.conflict),
                    "Resolve conflicts individually"
                );
                repo.git(&["add", "-A", "--", "."])?;
            }
            "Staged changes"
        }
        Action::Unstage(path) => {
            let mut args = if state.head.is_empty() {
                vec!["rm", "--cached", "--ignore-unmatch", "-r", "--"]
            } else {
                vec!["restore", "--staged", "--"]
            };
            if let Some(path) = &path {
                ensure!(!change(path)?.conflict, "Resolve conflicts first");
                args.push(path);
            } else {
                ensure!(
                    !state.changes.iter().any(|c| c.conflict),
                    "Resolve conflicts first"
                );
                args.push(".");
            }
            repo.git(&args)?;
            "Unstaged changes"
        }
        Action::Commit(message) => {
            ensure!(!message.trim().is_empty(), "Enter a commit message");
            ensure!(
                !state.changes.iter().any(|c| c.conflict),
                "Resolve conflicts first"
            );
            ensure!(
                !state.branch.is_empty(),
                "Create a branch before committing"
            );
            repo.git(&["commit", "-m", message.trim()])?;
            "Committed staged changes"
        }
        Action::Create(name) => {
            branch(repo, &name)?;
            ensure!(!state.merging, "Complete the merge first");
            repo.git(&["switch", "-c", &name])?;
            "Created and switched branches"
        }
        Action::Switch(name) => {
            clean()?;
            ensure!(
                state.branches.contains(&name),
                "Choose an existing local branch"
            );
            repo.git(&["switch", "--no-overwrite-ignore", "--no-guess", "--", &name])?;
            "Switched branches"
        }
        Action::Push(remote) => {
            branch(repo, &state.branch)?;
            ensure!(
                state.remotes.contains(&remote) && !remote.starts_with('-'),
                "Select a remote"
            );
            ensure!(!state.merging, "Complete the merge first");
            if state.upstream.is_empty() {
                repo.git(&[
                    "push",
                    "-u",
                    "--",
                    &remote,
                    &format!("HEAD:refs/heads/{}", state.branch),
                ])?;
            } else {
                let target = state
                    .upstream
                    .strip_prefix(&format!("{remote}/"))
                    .context("Push to the tracking remote")?;
                repo.git(&["push", "--", &remote, &format!("HEAD:refs/heads/{target}")])?;
            }
            "Pushed branch"
        }
        Action::Pull { merge } => {
            clean()?;
            pull(repo, &state, merge)?;
            "Pulled upstream changes"
        }
        Action::Resolve { path, theirs } => {
            let entry = change(&path)?;
            ensure!(entry.conflict, "File is no longer conflicted");
            if entry.deletes(theirs) {
                repo.git(&["rm", "--", &path])?;
            } else {
                let side = if theirs { "--theirs" } else { "--ours" };
                repo.git(&["checkout", side, "--", &path])?;
                repo.git(&["add", "--", &path])?;
            }
            "Resolved and staged file"
        }
    };
    Ok(Response {
        status: status(repo).context("Action completed. Refresh to see the new status")?,
        message: message.into(),
    })
}
