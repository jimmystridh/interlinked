use super::git::{self, Action};
use super::review::{self, Diff};
use super::trees::{self, Request, Response};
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
