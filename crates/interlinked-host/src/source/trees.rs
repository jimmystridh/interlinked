use super::{git, Repo};
use agent_history_lib::AgentHistory;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    List,
    Create {
        branch: String,
        base: String,
        cleanup: bool,
    },
    Remove {
        id: Uuid,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tree {
    pub id: Uuid,
    pub main: String,
    pub path: String,
    pub branch: String,
    pub cleanup: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Created(Tree),
    List(Vec<Tree>),
    Removed,
}

pub(super) fn conventional_checkout(repo: &Repo) -> Result<String> {
    let common = repo.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let dir = Path::new(common.trim_end_matches(['\r', '\n']));
    ensure!(
        dir.is_absolute() && dir.ends_with(".git") && dir.is_dir(),
        "Upgrade Git to list this checkout"
    );
    Ok(dir
        .parent()
        .and_then(Path::to_str)
        .context("Invalid primary checkout")?
        .to_owned())
}

fn main_path(repo: &Repo) -> Result<String> {
    let result = repo.raw(&["worktree", "list", "--porcelain", "-z"])?;
    if result.status.code() == Some(129) {
        return conventional_checkout(repo);
    }
    let s = super::checked(result)?;
    let path = s
        .split('\0')
        .next()
        .and_then(|line| line.strip_prefix("worktree "))
        .context("Missing primary checkout")?;
    ensure!(Path::new(path).is_absolute(), "Invalid primary checkout");
    Ok(path.into())
}

fn directory(history: &AgentHistory) -> PathBuf {
    history.data_dir().join("worktrees")
}

fn load(history: &AgentHistory, id: Uuid) -> Result<Tree> {
    let folder = directory(history);
    let meta: Tree = serde_json::from_slice(&fs::read(folder.join(format!("{id}.json")))?)?;
    ensure!(
        meta.id == id && Path::new(&meta.path) == folder.join(id.to_string()),
        "Unknown worktree"
    );
    Ok(meta)
}

fn owned(history: &AgentHistory, path: &str) -> Option<Tree> {
    let id = Path::new(path).file_name()?.to_str()?.parse().ok()?;
    let tree = load(history, id).ok()?;
    (Path::new(path) == Path::new(&tree.path)).then_some(tree)
}

fn remove(history: &AgentHistory, tree: &Tree) -> Result<()> {
    let path = Path::new(&tree.path);
    ensure!(
        !path.is_symlink() && path.join(".git").is_file(),
        "Not a managed worktree"
    );
    let repo = Repo::open(path)?;
    ensure!(
        repo.root.canonicalize()? == path.canonicalize()? && main_path(&repo)? == tree.main,
        "Worktree has moved"
    );
    ensure!(
        repo.git(&["symbolic-ref", "--short", "HEAD"])?.trim() == tree.branch,
        "Worktree branch changed"
    );
    let root = path.canonicalize()?;
    ensure!(
        !history
            .list_sessions(None)
            .iter()
            .any(|m| m.path.as_ref().is_some_and(|p| {
                let p = Path::new(p);
                p.starts_with(path) || p.canonicalize().is_ok_and(|x| x.starts_with(&root))
            })),
        "A live session is using this worktree"
    );
    let workspace = history.data_dir().join("workspace/drafts.json");
    if workspace.try_exists()? {
        let data: serde_json::Value = serde_json::from_slice(&fs::read(workspace)?)?;
        if let Some(sessions) = data["sessions"].as_object() {
            ensure!(
                !sessions.values().any(|v| v["start"]["cwd"]
                    .as_str()
                    .is_some_and(|cwd| Path::new(cwd).starts_with(path))),
                "A session draft still uses this worktree"
            );
        }
    }
    ensure!(
        repo.git(&[
            "status",
            "--porcelain",
            "--ignored",
            "--untracked-files=all"
        ])?
        .is_empty(),
        "Keep this worktree. There are changed, untracked or ignored files."
    );
    ensure!(
        repo.git(&["ls-files", "-v", "-z"])?
            .split_terminator('\0')
            .all(|record| record.starts_with("H ")),
        "Keep this worktree. Git may be hiding changes to tracked files."
    );
    for name in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "BISECT_LOG",
    ] {
        let location = repo.git(&["rev-parse", "--git-path", name])?;
        ensure!(
            !path.join(location.trim_end()).try_exists()?,
            "Git operation in progress"
        );
    }
    Repo::open(Path::new(&tree.main))?.git(&["worktree", "remove", "--", &tree.path])?;
    Ok(())
}

pub fn execute(repo: &Repo, history: &AgentHistory, request: Request) -> Result<Response> {
    let main = main_path(repo)?;
    let folder = directory(history);
    match request {
        Request::List => {
            let mut list = Vec::new();
            if folder.try_exists()? {
                for entry in fs::read_dir(folder)? {
                    let entry = entry?;
                    let Some(id) = entry
                        .file_name()
                        .to_str()
                        .and_then(|s| s.strip_suffix(".json"))
                        .and_then(|s| s.parse().ok())
                    else {
                        continue;
                    };
                    if let Ok(t) = load(history, id) {
                        if t.main == main && Path::new(&t.path).is_dir() {
                            list.push(t);
                        }
                    }
                }
            }
            list.sort_by(|x, y| x.branch.cmp(&y.branch));
            Ok(Response::List(list))
        }
        Request::Create {
            branch,
            base,
            cleanup,
        } => {
            git::branch(repo, &branch)?;
            let base = if base.is_empty() {
                "HEAD"
            } else {
                base.as_str()
            };
            let oid = repo.git(&[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{base}^{{commit}}"),
            ])?;
            let id = Uuid::new_v4();
            fs::create_dir_all(&folder)?;
            ensure!(
                !folder
                    .canonicalize()?
                    .starts_with(repo.root.canonicalize()?),
                "Choose a repository outside the app's worktree storage"
            );
            let path = folder.join(id.to_string()).display().to_string();
            let tree = Tree {
                id,
                main,
                path,
                branch,
                cleanup,
            };
            let mut tmp = tempfile::NamedTempFile::new_in(&folder)?;
            serde_json::to_writer(&mut tmp, &tree)?;
            let manifest = folder.join(format!("{id}.json"));
            tmp.persist_noclobber(&manifest)?;
            if let Err(e) = repo.git(&[
                "worktree",
                "add",
                "-b",
                &tree.branch,
                "--",
                &tree.path,
                oid.trim(),
            ]) {
                if !Path::new(&tree.path).exists() {
                    let _ = fs::remove_file(manifest);
                }
                return Err(e);
            }
            Ok(Response::Created(tree))
        }
        Request::Remove { id } => {
            let tree = load(history, id)?;
            ensure!(
                tree.main == main
                    && repo.root.canonicalize()? != Path::new(&tree.path).canonicalize()?,
                "Use a different checkout to manage this worktree"
            );
            remove(history, &tree)?;
            Ok(Response::Removed)
        }
    }
}

pub(crate) fn archived(history: &AgentHistory, path: &str) {
    if let Some(tree) = owned(history, path).filter(|t| t.cleanup) {
        // A dirty or shared worktree must not prevent archiving the conversation.
        let _ = remove(history, &tree);
    }
}

pub(crate) fn restoring(history: &AgentHistory, path: &str) -> Result<()> {
    let Some(tree) = owned(history, path) else {
        return Ok(());
    };
    if !Path::new(&tree.path).try_exists()? {
        let main = Repo::open(Path::new(&tree.main))?;
        git::branch(&main, &tree.branch)?;
        main.git(&[
            "show-ref",
            "--verify",
            &format!("refs/heads/{}", tree.branch),
        ])?;
        main.git(&["worktree", "add", "--", &tree.path, &tree.branch])?;
    }
    Ok(())
}
