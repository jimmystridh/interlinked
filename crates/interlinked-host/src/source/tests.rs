use super::git::{self, Action};
use super::review::{self, Diff};
use super::trees::{self, Layout, Request, Response};
use super::{checked, Repo};
use agent_history_lib::{AgentHistory, HistoryRoots};
use std::fs;
use std::path::Path;
use std::process::Command;

pub(super) fn project() -> (tempfile::TempDir, Repo, AgentHistory) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo with spaces");
    checked(
        Command::new("git")
            .args(["init", "--initial-branch=trunk"])
            .arg(&path)
            .output()
            .unwrap(),
    )
    .unwrap();
    let repo = Repo::open(&path).unwrap();
    for (name, value) in [
        ("user.email", "fixture@example.invalid"),
        ("user.name", "Example"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
        ("core.hooksPath", "disabled-hooks"),
    ] {
        repo.git(&["config", name, value]).unwrap();
    }
    let history = AgentHistory::with_roots(HistoryRoots::under_home(dir.path()));
    fs::write(path.join("a [1].txt"), "first\n").unwrap();
    apply(&repo, Action::Stage(None));
    apply(&repo, Action::Commit("initial".into()));
    (dir, repo, history)
}

fn apply(repo: &Repo, action: Action) -> git::Status {
    let revision = git::status(repo).unwrap().revision;
    git::execute(repo, git::Request::Apply { revision, action })
        .unwrap()
        .status
}

#[test]
fn literal_paths_index_changes_and_atomic_edits_are_checked() {
    let (_dir, r, _) = project();
    let name = "a [1].txt";
    let p = r.root.join(name);
    let review::Response::Document(doc) =
        review::execute(&r, review::Request::Read(name.into())).unwrap()
    else {
        panic!()
    };
    let save = review::Request::Save {
        path: doc.path,
        revision: doc.revision,
        text: "second\n".into(),
    };
    review::execute(&r, save.clone()).unwrap();
    assert!(review::execute(&r, save).is_err());
    assert_eq!(fs::read_to_string(&p).unwrap(), "second\n");
    for path in ["../other", ".git/config", ".env", "/etc/passwd"] {
        assert!(review::execute(&r, review::Request::Read(path.into())).is_err());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&p, r.root.join("link")).unwrap();
        assert!(review::execute(&r, review::Request::Read("link".into())).is_err());
    }
    let s = apply(&r, Action::Stage(Some(name.into())));
    let review::Response::Patch { text, .. } = review::execute(
        &r,
        review::Request::Diff {
            source: Diff::Staged,
            path: Some(name.into()),
        },
    )
    .unwrap() else {
        panic!()
    };
    assert!(text.contains("+second"));
    fs::write(&p, "third\n").unwrap();
    let review::Response::Patch { text, .. } = review::execute(
        &r,
        review::Request::Diff {
            source: Diff::Uncommitted,
            path: None,
        },
    )
    .unwrap() else {
        panic!()
    };
    assert!(text.contains("-first") && text.contains("+third") && !text.contains("second"));
    apply(&r, Action::Stage(Some(name.into())));
    assert!(git::execute(
        &r,
        git::Request::Apply {
            revision: s.revision,
            action: Action::Commit("unexpected".into())
        }
    )
    .is_err());
    apply(&r, Action::Unstage(Some(name.into())));
    assert_eq!(fs::read_to_string(p).unwrap(), "third\n");
}

#[test]
fn local_remote_push_pull_and_conflict_resolution() {
    let (dir, r, _) = project();
    let remote = dir.path().join("central.git");
    r.git(&["init", "--bare", remote.to_str().unwrap()])
        .unwrap();
    r.git(&["remote", "add", "origin", remote.to_str().unwrap()])
        .unwrap();
    assert_eq!(
        apply(&r, Action::Push("origin".into())).upstream,
        "origin/trunk"
    );
    apply(&r, Action::Pull { merge: false });
    apply(&r, Action::Create("topic".into()));
    let name = "a [1].txt";
    fs::write(r.root.join(name), "other\n").unwrap();
    apply(&r, Action::Stage(None));
    let topic = apply(&r, Action::Commit("topic".into()));
    for source in [Diff::Branch("trunk".into()), Diff::Commit(topic.head)] {
        let review::Response::Patch { text, .. } =
            review::execute(&r, review::Request::Diff { source, path: None }).unwrap()
        else {
            panic!()
        };
        assert!(text.contains("+other"));
    }
    apply(&r, Action::Switch("trunk".into()));
    fs::write(r.root.join(name), "ours\n").unwrap();
    apply(&r, Action::Stage(None));
    apply(&r, Action::Commit("ours".into()));
    assert!(r.git(&["merge", "topic"]).is_err());
    let conflicted = git::status(&r).unwrap();
    assert!(conflicted.changes[0].conflict);
    fs::write(r.root.join(name), "manual resolution\n").unwrap();
    assert!(git::execute(
        &r,
        git::Request::Apply {
            revision: conflicted.revision,
            action: Action::Resolve {
                path: name.into(),
                theirs: true
            }
        }
    )
    .is_err());
    assert_eq!(
        fs::read_to_string(r.root.join(name)).unwrap(),
        "manual resolution\n"
    );
    apply(
        &r,
        Action::Resolve {
            path: name.into(),
            theirs: true,
        },
    );
    assert!(!apply(&r, Action::Commit("resolve".into())).merging);
    assert_eq!(fs::read_to_string(r.root.join(name)).unwrap(), "other\n");
}

#[test]
fn resolving_a_modify_delete_conflict_can_choose_deletion() {
    let (_dir, r, _) = project();
    let name = "a [1].txt";
    apply(&r, Action::Create("delete".into()));
    r.git(&["rm", "--", name]).unwrap();
    apply(&r, Action::Commit("delete".into()));
    apply(&r, Action::Switch("trunk".into()));
    fs::write(r.root.join(name), "changed\n").unwrap();
    apply(&r, Action::Stage(None));
    apply(&r, Action::Commit("change".into()));
    assert!(r.git(&["merge", "delete"]).is_err());
    let changed = git::status(&r).unwrap().changes;
    assert!(changed[0].deletes(true));
    assert!(!changed[0].deletes(false));
    let state = apply(
        &r,
        Action::Resolve {
            path: name.into(),
            theirs: true,
        },
    );
    assert!(state.changes.iter().all(|c| !c.conflict));
    assert!(!r.root.join(name).exists());
}

#[test]
fn switching_and_pulling_do_not_overwrite_ignored_files() {
    let (dir, r, _) = project();
    let remote = dir.path().join("central.git");
    r.git(&["init", "--bare", remote.to_str().unwrap()])
        .unwrap();
    r.git(&["remote", "add", "origin", remote.to_str().unwrap()])
        .unwrap();
    fs::write(r.root.join(".gitignore"), "/settings.local\n").unwrap();
    apply(&r, Action::Stage(None));
    apply(&r, Action::Commit("ignore settings".into()));
    apply(&r, Action::Push("origin".into()));
    apply(&r, Action::Create("upstream-change".into()));
    let path = r.root.join("settings.local");
    fs::write(&path, "from upstream\n").unwrap();
    r.git(&["add", "-f", "--", "settings.local"]).unwrap();
    apply(&r, Action::Commit("track settings".into()));
    r.git(&["push", "origin", "HEAD:refs/heads/trunk"]).unwrap();
    apply(&r, Action::Switch("trunk".into()));
    fs::write(&path, "local only\n").unwrap();
    for action in [
        Action::Switch("upstream-change".into()),
        Action::Pull { merge: false },
    ] {
        let revision = git::status(&r).unwrap().revision;
        assert!(git::execute(&r, git::Request::Apply { revision, action }).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "local only\n");
    }
    fs::remove_file(&path).unwrap();
    apply(&r, Action::Pull { merge: false });
    assert_eq!(fs::read_to_string(path).unwrap(), "from upstream\n");
}

#[test]
fn cleanup_only_removes_clean_managed_checkouts_and_restores_the_branch() {
    let (_dir, r, history) = project();
    let Response::Created(t) = trees::execute(
        &r,
        &history,
        Request::Create {
            branch: "work/task".into(),
            base: "HEAD".into(),
            cleanup: true,
            layout: Layout::default(),
        },
    )
    .unwrap() else {
        panic!()
    };
    let root = Path::new(&t.path);
    let scratch = root.join("local");
    fs::write(&scratch, b"local edit").unwrap();
    trees::archived(&history, &t.path);
    assert!(scratch.exists());
    fs::remove_file(scratch).unwrap();
    let tree = Repo::open(root).unwrap();
    assert_eq!(
        Path::new(&trees::conventional_checkout(&tree).unwrap()),
        Path::new(&t.main)
    );
    let name = "a [1].txt";
    for flag in ["assume-unchanged", "skip-worktree"] {
        tree.git(&["update-index", &format!("--{flag}"), "--", name])
            .unwrap();
        fs::write(root.join(name), "hidden local edit\n").unwrap();
        trees::archived(&history, &t.path);
        assert_eq!(
            fs::read_to_string(root.join(name)).unwrap(),
            "hidden local edit\n"
        );
        tree.git(&["update-index", &format!("--no-{flag}"), "--", name])
            .unwrap();
        tree.git(&["restore", "--", name]).unwrap();
    }
    trees::archived(&history, &t.path);
    assert!(!root.exists());
    assert!(r.root.is_dir());
    trees::restoring(&history, &t.path).unwrap();
    assert!(root.join("a [1].txt").exists());
    assert_eq!(
        git::status(&Repo::open(root).unwrap()).unwrap().branch,
        t.branch
    );
}

#[test]
fn a_card_can_discard_its_worktree_before_or_after_archiving_removed_it() {
    let (_dir, repo, history) = project();
    let create = |branch: &str| {
        let request = Request::Create {
            branch: branch.into(),
            base: String::new(),
            cleanup: true,
            layout: Layout::default(),
        };
        match trees::execute(&repo, &history, request).unwrap() {
            Response::Created(tree) => tree,
            other => panic!("{other:?}"),
        }
    };

    let archived = create("card/archived");
    trees::archived(&history, &archived.path);
    assert!(!Path::new(&archived.path).exists());
    trees::discard(&history, archived.id).unwrap();

    let drafted = create("card/drafted");
    let path = Path::new(&drafted.path);
    let inside = Repo::open(path).unwrap();
    assert!(trees::execute(&inside, &history, Request::Remove { id: drafted.id }).is_err());
    fs::write(path.join("unsaved.txt"), "keep me").unwrap();
    assert!(trees::discard(&history, drafted.id).is_err());
    assert!(path.join("unsaved.txt").exists());
    fs::remove_file(path.join("unsaved.txt")).unwrap();
    trees::discard(&history, drafted.id).unwrap();
    assert!(!path.exists());
    repo.git(&["rev-parse", "--verify", "card/drafted"])
        .unwrap();
}

fn wtm_project() -> (tempfile::TempDir, Repo, AgentHistory) {
    let (home, repo, history) = project();
    repo.git(&["update-ref", "refs/remotes/origin/next", "HEAD"])
        .unwrap();
    repo.git(&[
        "remote",
        "add",
        "origin",
        "https://example.invalid/team/shop.api.git",
    ])
    .unwrap();
    fs::write(repo.root.join("later.txt"), "only on trunk\n").unwrap();
    apply(&repo, Action::Stage(None));
    apply(&repo, Action::Commit("later".into()));
    let config = home.path().join(".config/wtm");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config"),
        format!(
            ":worktrees_root:{}\nshop.api:base_branch:next\n",
            home.path().join("trees").display()
        ),
    )
    .unwrap();
    (home, repo, history)
}

fn create_like_wtm(
    home: &Path,
    repo: &Repo,
    history: &AgentHistory,
    branch: &str,
    base: &str,
) -> anyhow::Result<trees::Tree> {
    let request = Request::Create {
        branch: branch.into(),
        base: base.into(),
        cleanup: true,
        layout: Layout::Wtm,
    };
    match trees::execute_for(home, repo, history, request)? {
        Response::Created(tree) => Ok(tree),
        other => panic!("{other:?}"),
    }
}

fn listed(repo: &Repo, history: &AgentHistory) -> Vec<String> {
    let Response::List(trees) = trees::execute(repo, history, Request::List).unwrap() else {
        panic!()
    };
    trees.into_iter().map(|tree| tree.path).collect()
}

#[test]
fn wtm_layout_uses_its_folder_and_base_branch() {
    let (home, repo, history) = wtm_project();
    let tree = create_like_wtm(home.path(), &repo, &history, "board/new-idea", "").unwrap();
    let path = home.path().join("trees/shop.api/board-new-idea");
    assert_eq!(Path::new(&tree.path), path);
    assert_eq!(tree.branch, "board/new-idea");
    assert!(path.join("a [1].txt").exists());
    assert!(!path.join("later.txt").exists(), "starts from origin/next");
    assert_eq!(listed(&repo, &history), std::slice::from_ref(&tree.path));

    let exact = create_like_wtm(home.path(), &repo, &history, "from-here", "HEAD").unwrap();
    assert!(Path::new(&exact.path).join("later.txt").exists());

    trees::archived(&history, &tree.path);
    assert!(!path.exists());
    trees::restoring(&history, &tree.path).unwrap();
    assert!(path.join("a [1].txt").exists());
    trees::archived(&history, &tree.path);
    assert!(!path.exists(), "a restored checkout is still ours");
}

#[test]
fn wtm_layout_never_takes_over_an_existing_branch_or_folder() {
    let (home, repo, history) = wtm_project();
    repo.git(&["branch", "precious"]).unwrap();
    let before = repo.git(&["rev-parse", "precious"]).unwrap();
    assert!(create_like_wtm(home.path(), &repo, &history, "precious", "").is_err());
    assert_eq!(repo.git(&["rev-parse", "precious"]).unwrap(), before);

    let path = home.path().join("trees/shop.api/by-hand");
    let by_hand = |branch: &str| {
        repo.git(&["worktree", "add", "-b", branch, path.to_str().unwrap()])
            .unwrap();
    };
    by_hand("first");
    assert!(create_like_wtm(home.path(), &repo, &history, "by-hand", "").is_err());
    trees::archived(&history, path.to_str().unwrap());
    assert!(path.exists() && listed(&repo, &history).is_empty());

    repo.git(&["worktree", "remove", path.to_str().unwrap()])
        .unwrap();
    let ours = create_like_wtm(home.path(), &repo, &history, "by-hand", "").unwrap();
    repo.git(&["worktree", "remove", &ours.path]).unwrap();
    repo.git(&["worktree", "add", &ours.path, &ours.branch])
        .unwrap();
    trees::archived(&history, &ours.path);
    assert!(path.exists(), "recreated by someone else");
    assert!(listed(&repo, &history).is_empty());
}

#[test]
fn wtm_layout_finds_the_main_branch_and_prefixes_new_ones() {
    let (home, repo, history) = wtm_project();
    fs::write(
        home.path().join(".config/wtm/config.toml"),
        format!(
            "default_worktrees_root = {:?}\n[repos.\"shop.api\"]\nprefix_branch = true\n",
            home.path().join("trees")
        ),
    )
    .unwrap();
    let plain = create_like_wtm(home.path(), &repo, &history, "no-main", "").unwrap();
    assert_eq!(plain.branch, "no-main");
    assert!(Path::new(&plain.path).join("later.txt").exists());

    repo.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/next",
    ])
    .unwrap();
    let prefixed = create_like_wtm(home.path(), &repo, &history, "fix/login", "").unwrap();
    assert_eq!(prefixed.branch, "next-fix/login");
    assert!(prefixed.path.ends_with("next-fix-login"));
    assert!(!Path::new(&prefixed.path).join("later.txt").exists());
}
