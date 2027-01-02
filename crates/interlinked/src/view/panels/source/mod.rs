mod changes;
mod code_review;
mod files;
mod github;

use super::*;
use crate::source::{Field, Tab, Window};
use interlinked_host::source::trees::Layout;
use interlinked_host::source::{git, pulls, review, trees, Request};
use rune_kit::TextArea;

fn input(w: &Window, k: &'static Kit, field: Field, label: &'static str) -> El {
    TextInput::new(w.edit(field))
        .label(label)
        .placeholder(label)
        .width(None)
        .on_edit_opt(move |s: &mut App| {
            let w = s.source_mut()?;
            if matches!(field, Field::Find) {
                w.page = 0;
            }
            Some(&mut w.fields[field as usize])
        })
        .build(k)
        .grow(1.)
        .min_w(0.)
        .key(label)
}

fn area(w: &Window, k: &'static Kit, field: Field, label: &'static str, rows: usize) -> El {
    TextArea::new(w.edit(field))
        .label(label)
        .placeholder(label)
        .rows(rows)
        .spellcheck(false)
        .return_inserts_newline(true)
        .line_home_end(true)
        .scroll_bar(true)
        .width(None)
        .on_change(move |s: &mut App, _| {
            let now = s.clock;
            if let Some(w) = s.source_mut().filter(|_| matches!(field, Field::File)) {
                w.save_after = now + 1.25;
                w.message.clear();
            }
        })
        .on_edit_opt(move |s: &mut App| Some(&mut s.source_mut()?.fields[field as usize]))
        .build(k)
        .w_full()
        .key(label)
}

fn update(f: impl Fn(&mut Window) + 'static) -> impl Fn(&mut App) {
    move |s| {
        if let Some(w) = s.source_mut() {
            f(w);
        }
    }
}

fn send(k: &'static Kit, label: impl Into<String>, request: Request) -> El {
    action(k, label, move |s| s.source_request(request.clone()))
}

fn ask(k: &'static Kit, label: &str, prompt: String, request: Request) -> El {
    action(
        k,
        label,
        update(move |w| w.confirm = Some((prompt.clone(), request.clone()))),
    )
    .border(1., k.c.border_weak)
}

fn nav(k: &'static Kit, label: &str, active: bool, run: impl Fn(&mut App) + 'static) -> El {
    let b = action(k, label, run);
    if active {
        b.fill(k.c.surface_hover).border(1., k.c.border_weak)
    } else {
        b
    }
}

fn split(left: El, right: El) -> El {
    row()
        .w_full()
        .gap(16.)
        .child(col().w(309.).gap(6.).child(left))
        .child(col().grow(1.).min_w(0.).gap(6.).child(right))
}
fn list(height: f32) -> El {
    col()
        .w_full()
        .h(height)
        .scroll(ScrollSpec::default())
        .gap(3.)
}

pub fn view(s: &App, w: &Window, k: &'static Kit, layer: &mut Vec<El>) {
    let mut body = col()
        .w_full()
        .gap(10.)
        .px(18.)
        .pb(18.)
        .max_h(565.)
        .scroll(ScrollSpec::default());
    let mut tabs = line().gap(5.);
    for (tab, name) in [
        (Tab::Changes, "Changes"),
        (Tab::Files, "Files"),
        (Tab::History, "History"),
        (Tab::Worktrees, "Worktrees"),
        (Tab::Pulls, "Pull requests"),
        (Tab::Review, "Review"),
    ] {
        if w.key.is_some() || tab == Tab::Worktrees {
            tabs = tabs.child(nav(k, name, w.tab == tab, move |s| s.source_tab(tab)));
        }
    }
    tabs = tabs.child(row().grow(1.));
    if w.pending.is_some() {
        tabs = tabs.child(note(k, "Working…"));
    } else {
        tabs = tabs.child(action(k, "Refresh", |s| {
            if let Some((repo, d)) = s
                .source_window()
                .filter(|w| w.tab == Tab::Pulls)
                .and_then(|w| Some((&w.repo, w.detail.as_ref()?)))
            {
                s.source_request(Request::Pulls(
                    repo.clone(),
                    pulls::Request::View(d.pull.number),
                ));
            } else {
                s.source_request(Request::Git(git::Request::Status));
            }
        }));
    }
    let contents = if w.discard {
        card(k)
            .child(title(k, "Discard unsaved file edits?"))
            .child(
                line()
                    .child(action(k, "Keep editing", update(|w| w.discard = false)))
                    .child(action(k, "Discard and close", |s| s.panel = None)),
            )
    } else if let Some((question, request)) = &w.confirm {
        let request = request.clone();
        card(k)
            .child(note(k, &w.cwd))
            .child(note(k, question))
            .child(
                line()
                    .child(action(k, "Cancel", update(|w| w.confirm = None)))
                    .child(submit(k, "Confirm", move |s| {
                        s.source_request(request.clone())
                    })),
            )
    } else {
        body = body.child(tabs);
        if let Some(status) = &w.status {
            let branch = if status.branch.is_empty() {
                "Detached HEAD"
            } else {
                &status.branch
            };
            let mut context = line().child(title(k, branch));
            if !status.upstream.is_empty() {
                context = context.child(note(
                    k,
                    format!(
                        "{}   ↑ {}   ↓ {}",
                        status.upstream, status.ahead, status.behind
                    ),
                ));
            }
            body = body.child(
                context.child(
                    text(w.cwd.clone())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate()
                        .grow(1.)
                        .min_w(0.),
                ),
            );
        }
        if !w.error.is_empty() {
            body = body.child(
                text(w.error.chars().take(500).collect::<String>())
                    .font(k.ty.small)
                    .color(k.c.danger.fg)
                    .wrap_anywhere(),
            );
        } else if !w.message.is_empty() {
            body = body.child(note(k, &w.message));
        }
        match &w.status {
            _ if w.pending.is_some() && !w.saving => {
                col().h(410.).child(note(k, "Waiting for the checkout…"))
            }
            None if w.tab == Tab::Review => code_review::view(s, w, k),
            None => note(
                k,
                format!("Open a Git checkout to use source control.   {}", w.cwd),
            ),
            Some(st) => match w.tab {
                Tab::Changes => changes::view(w, k, st),
                Tab::Files => files::browser(w, k),
                Tab::History => files::history(w, k),
                Tab::Worktrees => worktrees(w, k),
                Tab::Pulls => github::view(s, w, k, st),
                Tab::Review => code_review::view(s, w, k),
            },
        }
    };
    Dialog::new("source", "Source control")
        .width(980.)
        .fit()
        .open(true)
        .body_padded(false)
        .on_close(App::close_source)
        .child(body.child(contents))
        .build(k, layer);
}

fn worktrees(w: &Window, k: &'static Kit) -> El {
    let (base, place) = match w.layout {
        Layout::Interlinked => (
            "Starting revision",
            "The checkout goes in Interlinked's data folder.",
        ),
        Layout::Wtm => (
            "wtm's base branch",
            "The checkout goes in wtm's worktree folder for this repository.",
        ),
    };
    let create = card(k)
        .child(title(k, "Start an isolated session"))
        .child(note(k, "New branch"))
        .child(line().child(input(w, k, Field::Tree, "Branch name")))
        .child(note(k, "Start from a branch or commit"))
        .child(line().child(input(w, k, Field::TreeBase, base)))
        .child(note(k, place))
        .child(nav(
            k,
            if w.cleanup {
                "✓  Clean up on archive"
            } else {
                "Keep checkout on archive"
            },
            w.cleanup,
            update(|w| w.cleanup = !w.cleanup),
        ))
        .child(note(
            k,
            "Cleanup keeps the branch and skips worktrees with local files or live sessions.",
        ))
        .child(
            submit(k, "Create worktree and draft", |s| {
                if let Some(w) = s.source_window() {
                    s.source_request(Request::Trees(trees::Request::Create {
                        branch: w.value(Field::Tree).trim().into(),
                        base: w.value(Field::TreeBase).trim().into(),
                        cleanup: w.cleanup,
                        layout: w.layout,
                    }));
                }
            })
            .key("create-worktree"),
        );
    let mut trees = list(400.).child(title(k, "Session worktrees"));
    if w.trees.is_empty() {
        trees = trees.child(note(
            k,
            "New checkouts for this repository will appear here.",
        ));
    }
    for t in &w.trees {
        let mut item = card(k).child(title(k, &t.branch)).child(note(k, &t.path));
        let policy = if t.cleanup {
            "Clean up on archive"
        } else {
            "Keep on archive"
        };
        let mut controls = line().child(note(k, policy));
        if w.status.as_ref().is_some_and(|s| s.root != t.path) {
            controls = controls.child(ask(
                k,
                "Remove checkout",
                format!(
                    "Remove the clean worktree for {}? The branch will be kept.",
                    t.branch
                ),
                Request::Trees(trees::Request::Remove { id: t.id }),
            ));
        }
        item = item.child(controls);
        trees = trees.child(item);
    }
    split(create, trees)
}
