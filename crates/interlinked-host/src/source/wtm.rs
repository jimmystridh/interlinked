//! Where `wtm`, a Git worktree manager, would put a worktree: one folder per
//! repository under a configured root, starting from a configured base branch.
//! Follows its configuration without running it, because `wtm new` deletes an
//! existing branch of the same name.
use super::{checked, Repo};
use anyhow::{ensure, Context, Result};
use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use toml_edit::{DocumentMut, Item};

pub(super) struct Placement {
    pub path: PathBuf,
    pub branch: String,
    pub base: String,
}

#[derive(Debug, Default, PartialEq)]
struct Project {
    root: Option<PathBuf>,
    base: Option<String>,
    prefix: bool,
}

#[derive(Debug, PartialEq)]
struct Config {
    root: PathBuf,
    projects: HashMap<String, Project>,
}

impl Config {
    fn standard(home: &Path) -> Self {
        Self {
            root: home.join("code/worktrees"),
            projects: HashMap::new(),
        }
    }

    fn load(home: &Path) -> Result<Self> {
        let folder = home.join(".config/wtm");
        let current = folder.join("config.toml");
        if current.try_exists()? {
            return Self::from_toml(home, &fs::read_to_string(&current)?)
                .with_context(|| format!("Cannot read {}", current.display()));
        }
        let original = folder.join("config");
        if original.try_exists()? {
            return Ok(Self::from_lines(home, &fs::read_to_string(original)?));
        }
        Ok(Self::standard(home))
    }

    fn from_toml(home: &Path, text: &str) -> Result<Self> {
        let document = text.parse::<DocumentMut>()?;
        let mut config = Self::standard(home);
        if let Some(root) = document
            .get("default_worktrees_root")
            .and_then(Item::as_str)
        {
            config.root = root.into();
        }
        let projects = document.get("repos").and_then(Item::as_table_like);
        for (name, project) in projects.into_iter().flat_map(|table| table.iter()) {
            let text = |key: &str| project.get(key).and_then(Item::as_str);
            config.projects.insert(
                name.to_owned(),
                Project {
                    root: text("worktrees_root").map(PathBuf::from),
                    base: text("base_branch").map(str::to_owned),
                    prefix: project
                        .get("prefix_branch")
                        .and_then(Item::as_bool)
                        .unwrap_or(false),
                },
            );
        }
        Ok(config)
    }

    /// The format of wtm's first version, which it still reads:
    /// `repository:worktrees_root:PATH:base_branch:BRANCH`. A line without a
    /// repository sets the default root.
    fn from_lines(home: &Path, text: &str) -> Self {
        let mut config = Self::standard(home);
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            let mut parts = line.split(':');
            let name = parts.next().unwrap_or_default();
            let mut project = Project::default();
            while let Some(key) = parts.next() {
                let target = match key {
                    "worktrees_root" | "base_branch" => parts.next(),
                    _ => continue,
                };
                let Some(value) = target.filter(|value| !value.is_empty()) else {
                    continue;
                };
                if key == "worktrees_root" {
                    project.root = Some(value.into());
                } else {
                    project.base = Some(value.into());
                }
            }
            if !name.is_empty() {
                config.projects.insert(name.to_owned(), project);
            } else if let Some(root) = project.root {
                config.root = root;
            }
        }
        config
    }
}

fn names_one_folder(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    )
}

fn project_name(repo: &Repo, main: &str) -> Result<String> {
    let origin = repo.raw(&["remote", "get-url", "origin"])?;
    if origin.status.success() {
        let url = checked(origin)?;
        let last = url.trim().rsplit('/').next().unwrap_or_default();
        let name = last.trim_end_matches(".git");
        if names_one_folder(name) {
            return Ok(name.to_owned());
        }
    }
    Ok(Path::new(main)
        .file_name()
        .and_then(|name| name.to_str())
        .context("Invalid primary checkout")?
        .to_owned())
}

fn exists(repo: &Repo, reference: &str) -> Result<bool> {
    Ok(repo
        .raw(&["show-ref", "--verify", "--quiet", reference])?
        .status
        .success())
}

const REMOTE: &str = "refs/remotes/origin";
const LOCAL: &str = "refs/heads";

fn main_branch(repo: &Repo) -> Result<Option<String>> {
    let head = repo.raw(&["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"])?;
    if head.status.success() {
        if let Some(branch) = checked(head)?
            .trim()
            .strip_prefix(REMOTE)
            .and_then(|rest| rest.strip_prefix('/'))
        {
            return Ok(Some(branch.to_owned()));
        }
    }
    for place in [REMOTE, LOCAL] {
        for branch in ["main", "master", "develop"] {
            if exists(repo, &format!("{place}/{branch}"))? {
                return Ok(Some(branch.to_owned()));
            }
        }
    }
    Ok(None)
}

/// An explicit `base` is used as it is. A blank one means wtm's own choice:
/// the last-fetched origin copy of the base branch, or else the local branch.
pub(super) fn place(
    repo: &Repo,
    home: &Path,
    main: &str,
    branch: &str,
    base: &str,
) -> Result<Placement> {
    let name = project_name(repo, main)?;
    let mut config = Config::load(home)?;
    let project = config.projects.remove(&name).unwrap_or_default();
    let mut branch = branch.to_owned();
    let mut base = base.to_owned();
    if base.is_empty() {
        let start = match project.base {
            Some(start) => Some(start),
            None => main_branch(repo)?,
        };
        if let Some(start) = start {
            let remote = format!("{REMOTE}/{start}");
            let local = format!("{LOCAL}/{start}");
            base = if exists(repo, &remote)? {
                remote
            } else {
                ensure!(
                    exists(repo, &local)?,
                    "Cannot find wtm's base branch {start} in this repository"
                );
                local
            };
            if project.prefix {
                branch = format!("{start}-{branch}");
            }
        } else {
            base = "HEAD".into();
        }
    }
    let root = project.root.unwrap_or(config.root);
    ensure!(
        root.is_absolute(),
        "Set wtm's worktrees root to an absolute path"
    );
    Ok(Placement {
        path: root.join(name).join(branch.replace('/', "-")),
        branch,
        base,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(root: Option<&str>, base: Option<&str>, prefix: bool) -> Project {
        Project {
            root: root.map(PathBuf::from),
            base: base.map(str::to_owned),
            prefix,
        }
    }

    #[test]
    fn both_of_wtms_config_formats_are_understood() {
        let home = Path::new("/home/someone");
        let lines = Config::from_lines(
            home,
            ":worktrees_root:/trees\n\nshop.api:worktrees_root:/big:base_branch:release\nsite:base_branch:next\nodd:worktrees_root::base_branch:\n",
        );
        assert_eq!(lines.root, Path::new("/trees"));
        assert_eq!(
            lines.projects["shop.api"],
            project(Some("/big"), Some("release"), false)
        );
        assert_eq!(lines.projects["site"], project(None, Some("next"), false));
        assert_eq!(lines.projects["odd"], Project::default());

        let toml = Config::from_toml(
            home,
            "default_worktrees_root = \"/trees\"\nproject_roots = []\n\n[repos.\"shop.api\"]\nworktrees_root = \"/big\"\nbase_branch = \"release\"\nprefix_branch = true\n",
        )
        .unwrap();
        assert_eq!(toml.root, Path::new("/trees"));
        assert_eq!(
            toml.projects["shop.api"],
            project(Some("/big"), Some("release"), true)
        );
        assert!(Config::from_toml(home, "default_worktrees_root = ").is_err());
    }

    #[test]
    fn the_newer_config_wins_and_a_missing_one_means_wtms_default() {
        let home = tempfile::tempdir().unwrap();
        let root = || Config::load(home.path()).unwrap().root;
        assert_eq!(root(), home.path().join("code/worktrees"));
        let folder = home.path().join(".config/wtm");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("config"), ":worktrees_root:/original\n").unwrap();
        assert_eq!(root(), Path::new("/original"));
        fs::write(
            folder.join("config.toml"),
            "default_worktrees_root = \"/current\"\n",
        )
        .unwrap();
        assert_eq!(root(), Path::new("/current"));
    }
}
