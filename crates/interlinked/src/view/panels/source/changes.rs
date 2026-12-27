use super::*;
use git::{Action, Status};
use review::Diff;

fn apply(st: &Status, action: Action) -> Request {
    Request::Git(git::Request::Apply {
        revision: st.revision.clone(),
        action,
    })
}

pub fn view(w: &Window, k: &'static Kit, st: &Status) -> El {
    let mut bar = line().child(nav(
        k,
        "Branches",
        w.branches,
        update(|w| w.branches = !w.branches),
    ));
    if !st.upstream.is_empty() {
        bar = bar
            .child(ask(
                k,
                "Pull",
                format!("Fast-forward {} from {}?", st.branch, st.upstream),
                apply(st, Action::Pull { merge: false }),
            ))
            .child(ask(
                k,
                "Pull and merge",
                format!("Pull {} and create a merge commit if needed?", st.upstream),
                apply(st, Action::Pull { merge: true }),
            ));
    }
    for remote in &st.remotes {
        if !st.upstream.is_empty() && !st.upstream.starts_with(&format!("{remote}/")) {
            continue;
        }
        let target = if st.upstream.is_empty() {
            format!("{remote}/{}", st.branch)
        } else {
            st.upstream.clone()
        };
        bar = bar.child(ask(
            k,
            &format!("Push to {remote}"),
            format!("Push {} to {target}?", st.branch),
            apply(st, Action::Push(remote.clone())),
        ));
    }
    if st.merging {
        bar = bar.child(note(k, "Merge in progress"));
    }
    let content = if w.branches {
        let mut branches = list(338.);
        for b in &st.branches {
            branches = branches.child(if *b == st.branch {
                title(k, format!("✓   {b}"))
            } else {
                send(k, b, apply(st, Action::Switch(b.clone())))
            });
        }
        let create = card(k)
            .child(title(k, "Branch from this checkout"))
            .child(
                line()
                    .child(input(w, k, Field::Branch, "New branch name"))
                    .child(submit(k, "Create and switch", |s| {
                        if let Some(w) = s.source_window() {
                            if let Some(st) = &w.status {
                                s.source_request(apply(
                                    st,
                                    Action::Create(w.value(Field::Branch).trim().into()),
                                ));
                            }
                        }
                    })),
            )
            .child(note(
                k,
                "Switching to an existing branch requires a clean working tree.",
            ));
        split(branches, create)
    } else {
        split(change_list(w, k, st), files::patch(w, k))
    };
    col().w_full().gap(8.).child(bar).child(content)
}

fn change_list(w: &Window, k: &'static Kit, st: &Status) -> El {
    let mut files = list(251.).key("changed-files");
    if st.changes.is_empty() {
        files = files.child(note(k, "Working tree clean."));
    }
    for c in &st.changes {
        let path = &c.path;
        let mut actions = line().gap(2.);
        if c.conflict {
            for (name, theirs) in [("Ours", false), ("Theirs", true)] {
                let (label, prompt) = if c.deletes(theirs) {
                    (format!("{name} (delete)"), format!("Delete {path} and stage its removal? Local edits to this file will be lost."))
                } else {
                    (name.into(), format!("Replace {path} with the {} version and stage it? Local edits to this file will be lost.",name.to_lowercase()))
                };
                actions = actions.child(ask(
                    k,
                    &label,
                    prompt,
                    apply(
                        st,
                        Action::Resolve {
                            path: path.clone(),
                            theirs,
                        },
                    ),
                ));
            }
        }
        let has_staged = !matches!(c.staged, ' ' | '?') && !c.conflict;
        if has_staged {
            actions = actions.child(send(
                k,
                "Unstage",
                apply(st, Action::Unstage(Some(path.clone()))),
            ));
        }
        if c.unstaged != ' ' || c.conflict {
            actions = actions.child(send(
                k,
                "Stage",
                apply(st, Action::Stage(Some(path.clone()))),
            ));
        }
        if c.unstaged != 'D' && c.staged != 'D' {
            actions = actions.child(files::open(k, "Edit", path));
        }
        let diff = if c.unstaged == ' ' && has_staged {
            Diff::Staged
        } else {
            Diff::Unstaged
        };
        let label = if c.conflict {
            format!("Conflict   {path}")
        } else {
            format!("{}{}   {path}", c.staged, c.unstaged)
        };
        let mut item = col()
            .w_full()
            .radius(k.radius.md)
            .child(send(k, label, files::diff(diff, Some(path))).w_full())
            .child(actions);
        if w.path.as_ref() == Some(path) {
            item = item.fill(k.c.surface_hover);
        }
        files = files.child(item);
    }
    let staged = st
        .changes
        .iter()
        .filter(|c| !c.conflict && !matches!(c.staged, ' ' | '?'))
        .count();
    let mut head = line()
        .gap(2.)
        .child(title(k, format!("{} files", st.changes.len())))
        .child(row().grow(1.));
    if !st.changes.is_empty() && !st.changes.iter().any(|c| c.conflict) {
        head = head.child(send(k, "Stage all", apply(st, Action::Stage(None))));
        if staged > 0 {
            head = head.child(send(k, "Unstage all", apply(st, Action::Unstage(None))));
        }
    }
    col()
        .w_full()
        .gap(6.)
        .child(head)
        .child(files)
        .child(area(w, k, Field::Commit, "Commit message", 2))
        .child(
            line()
                .justify_between()
                .child(note(k, format!("{staged} staged")))
                .child(
                    submit(
                        k,
                        if st.merging {
                            "Commit merge"
                        } else {
                            "Commit staged"
                        },
                        |s| {
                            if let Some(w) = s.source_window() {
                                if let Some(st) = &w.status {
                                    let req =
                                        apply(st, Action::Commit(w.value(Field::Commit).into()));
                                    s.source_request(req);
                                }
                            }
                        },
                    )
                    .key("commit-staged"),
                ),
        )
}
