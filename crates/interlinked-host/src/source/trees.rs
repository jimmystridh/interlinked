use super::wtm::{self, Placement};
use super::{git, Repo};
use agent_history_lib::AgentHistory;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Where a new worktree goes, and what it starts from when no base is given.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layout {
    /// Interlinked's data directory, from the current commit.
    #[default]
    Interlinked,
    /// The folder and base branch `wtm new` would use on the same computer.
    Wtm,
}

impl Layout {
    pub fn setting(self) -> &'static str {
        match self {
            Self::Interlinked => "interlinked",
            Self::Wtm => "wtm",
        }
    }

    pub fn from_setting(value: &str) -> Self {
        [Self::Interlinked, Self::Wtm]
            .into_iter()
            .find(|layout| layout.setting() == value)
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    List,
    Create {
        branch: String,
        base: String,
        cleanup: bool,
        #[serde(default)]
        layout: Layout,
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

fn record(history: &AgentHistory, id: Uuid) -> PathBuf {
    directory(history).join(format!("{id}.json"))
}

fn load(history: &AgentHistory, id: Uuid) -> Result<Tree> {
    let meta: Tree = serde_json::from_slice(&fs::read(record(history, id))?)?;
    ensure!(
        meta.id == id && Path::new(&meta.path).is_absolute(),
        "Unknown worktree"
    );
    Ok(meta)
}

fn saved(history: &AgentHistory) -> Result<Vec<Tree>> {
    let folder = directory(history);
    let mut trees = Vec::new();
    if folder.try_exists()? {
        for entry in fs::read_dir(folder)? {
            let name = entry?.file_name();
            let id = name
                .to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .and_then(|id| id.parse().ok());
            trees.extend(id.and_then(|id| load(history, id).ok()));
        }
    }
    Ok(trees)
}

fn owned(history: &AgentHistory, path: &str) -> Option<Tree> {
    saved(history)
        .ok()?
        .into_iter()
        .find(|tree| Path::new(path) == Path::new(&tree.path))
}

/// Git deletes this file with the worktree. A later worktree in the same
/// folder, made by the user or another tool, is therefore never ours.
fn marker(checkout: &Repo) -> Result<PathBuf> {
    let private = checkout.git(&["rev-parse", "--absolute-git-dir"])?;
    Ok(Path::new(private.trim_end_matches(['\r', '\n'])).join("interlinked-worktree"))
}

fn mark(tree: &Tree) -> Result<()> {
    let checkout = Repo::open(Path::new(&tree.path))?;
    Ok(fs::write(marker(&checkout)?, tree.id.to_string())?)
}

fn created_here(history: &AgentHistory, tree: &Tree) -> bool {
    let path = Path::new(&tree.path);
    path == directory(history).join(tree.id.to_string())
        || Repo::open(path)
            .and_then(|checkout| marker(&checkout))
            .and_then(|file| Ok(fs::read_to_string(file)?))
            .is_ok_and(|id| id == tree.id.to_string())
}

fn remove(history: &AgentHistory, tree: &Tree) -> Result<()> {
    let path = Path::new(&tree.path);
    ensure!(
        !path.is_symlink() && path.join(".git").is_file() && created_here(history, tree),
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
    let home = dirs::home_dir().context("Missing home directory")?;
    execute_for(&home, repo, history, request)
}

pub(super) fn execute_for(
    home: &Path,
    repo: &Repo,
    history: &AgentHistory,
    request: Request,
) -> Result<Response> {
    let main = main_path(repo)?;
    let folder = directory(history);
    match request {
        Request::List => {
            let mut list = saved(history)?;
            list.retain(|t| {
                t.main == main && Path::new(&t.path).is_dir() && created_here(history, t)
            });
            list.sort_by(|x, y| x.branch.cmp(&y.branch));
            Ok(Response::List(list))
        }
        Request::Create {
            branch,
            base,
            cleanup,
            layout,
        } => {
            let id = Uuid::new_v4();
            let Placement { path, branch, base } = match layout {
                Layout::Interlinked => Placement {
                    path: folder.join(id.to_string()),
                    branch,
                    base: if base.is_empty() { "HEAD".into() } else { base },
                },
                Layout::Wtm => wtm::place(repo, home, &main, &branch, &base)?,
            };
            git::branch(repo, &branch)?;
            let oid = repo.git(&[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{base}^{{commit}}"),
            ])?;
            let parent = path.parent().context("Invalid worktree folder")?;
            fs::create_dir_all(&folder)?;
            fs::create_dir_all(parent)?;
            ensure!(
                !parent
                    .canonicalize()?
                    .starts_with(repo.root.canonicalize()?),
                "Choose a repository that doesn't contain the worktree folder"
            );
            ensure!(
                path.symlink_metadata().is_err(),
                "{} already exists. Choose another branch name.",
                path.display()
            );
            let tree = Tree {
                id,
                main,
                path: path.display().to_string(),
                branch,
                cleanup,
            };
            let mut tmp = tempfile::NamedTempFile::new_in(&folder)?;
            serde_json::to_writer(&mut tmp, &tree)?;
            let manifest = record(history, id);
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
            mark(&tree)?;
            for replaced in saved(history)? {
                if replaced.path == tree.path && replaced.id != id {
                    fs::remove_file(record(history, replaced.id))?;
                }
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

/// Removes a managed worktree for a caller that has no other checkout at hand.
/// Archiving its last Session may already have removed it.
pub fn discard(history: &AgentHistory, id: Uuid) -> Result<()> {
    if !record(history, id).try_exists()? {
        return Ok(());
    }
    let tree = load(history, id)?;
    if Path::new(&tree.path).try_exists()? {
        remove(history, &tree)?;
    }
    Ok(())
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
        mark(&tree)?;
    }
    Ok(())
}
