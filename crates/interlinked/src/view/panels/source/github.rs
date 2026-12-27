use super::*;
use pulls::{Action, Detail, Method, Pull, Request as Pr, Stack};

pub fn view(s: &App, w: &Window, k: &'static Kit, st: &git::Status) -> El {
    if w.repo.is_empty() {
        return note(k,"Pull requests use GitHub CLI on the checkout computer. Sign in with gh auth login there and refresh.");
    }
    let mut list = list(376.).child(title(k, &w.repo));
    if w.pulls.is_empty() {
        list = list.child(note(k, "No open pull requests."));
    }
    for pr in &w.pulls {
        let number = pr.number;
        let repo = w.repo.clone();
        let draft = if pr.is_draft { "Draft   " } else { "" };
        let mut item = col()
            .w_full()
            .gap(3.)
            .padding(6.)
            .radius(k.radius.md)
            .role("button")
            .label(format!("Open #{number}"))
            .hover_fill(k.c.surface_hover)
            .cursor(rune::Cursor::Pointer)
            .on_press(move |s: &mut App| {
                s.source_request(Request::Pulls(repo.clone(), Pr::View(number)))
            })
            .child(title(k, format!("{draft}#{number}   {}", pr.title)))
            .child(note(
                k,
                format!("{} → {}", pr.head_ref_name, pr.base_ref_name),
            ));
        if w.detail.as_ref().is_some_and(|d| d.pull.number == number) {
            item = item.fill(k.c.surface_hover);
        }
        list = list.child(item);
    }
    let left = col()
        .w_full()
        .gap(6.)
        .child(
            line()
                .child(nav(
                    k,
                    "New pull request",
                    w.writing,
                    update(|w| {
                        w.detail = None;
                        w.watch = false;
                        w.stack = false;
                        w.writing = true;
                        w.reset_patch();
                        w.set(Field::PrBase, &w.default_branch.clone());
                    }),
                ))
                .child(nav(
                    k,
                    "Stack",
                    w.stack,
                    update(|w| {
                        w.detail = None;
                        w.watch = false;
                        w.writing = false;
                        w.stack = true;
                        w.reset_patch();
                    }),
                )),
        )
        .child(list);
    let right = if w.writing {
        create(w, k, st)
    } else if w.stack {
        stack(w, k, st)
    } else if let Some(d) = w.detail.as_ref() {
        detail(s, w, k, d)
    } else {
        card(k).child(title(k, "Review a pull request")).child(note(
            k,
            "Select a pull request to see changes, checks, reviews and its position in a stack.",
        ))
    };
    split(left, right)
}

fn create(w: &Window, k: &'static Kit, st: &git::Status) -> El {
    let mut footer = line();
    for (name, draft) in [("Create draft", true), ("Open pull request", false)] {
        let base = w.value(Field::PrBase).trim();
        footer = footer.child(ask(
            k,
            name,
            format!(
                "{name} on {} from {} into {base}?\n{}",
                w.repo,
                st.branch,
                w.value(Field::Title)
            ),
            Request::Pulls(
                w.repo.clone(),
                Pr::Create {
                    branch: st.branch.clone(),
                    head: st.head.clone(),
                    base: base.into(),
                    title: w.value(Field::Title).trim().into(),
                    body: w.value(Field::Body).into(),
                    draft,
                },
            ),
        ));
    }
    card(k).child(title(k,format!("New pull request on {}",w.repo)))
        .child(note(k,"Push the current branch first. To stack changes, target the branch immediately below it."))
        .child(line().child(title(k,format!("{} →",st.branch))).child(input(w,k,Field::PrBase,"Base branch")))
        .child(line().child(input(w,k,Field::Title,"Title")))
        .child(area(w,k,Field::Body,"Description",7)).child(footer)
}

fn stack(w: &Window, k: &'static Kit, st: &git::Status) -> El {
    let op = |name: &str, question: &str, operation: Stack| {
        ask(
            k,
            name,
            format!("{} · {question}", w.repo),
            Request::Pulls(
                w.repo.clone(),
                Pr::Stack {
                    branch: st.branch.clone(),
                    head: st.head.clone(),
                    operation,
                },
            ),
        )
    };
    let names = w
        .value(Field::Stack)
        .split_whitespace()
        .map(String::from)
        .collect();
    card(k).child(title(k,"Manage a stack"))
        .child(note(k,"Use gh stack on this computer. Enter local branch names separated by spaces, lowest first."))
        .child(line().child(input(w,k,Field::Stack,"Branches in order"))
            .child(op("Initialize","Link these local branches into a stack?",Stack::Init(names))))
        .child(note(k,"Rebase updates the branches in the current stack. Resolve conflicts in Changes before continuing."))
        .child(line().child(op("Rebase","Rebase this stack and rewrite local history?",Stack::Rebase))
            .child(op("Continue","Continue the stack rebase?",Stack::Continue))
            .child(op("Abort","Abort this stack rebase and discard resolutions?",Stack::Abort)))
        .child(line().child(op("Publish stack","Push the stack and automatically create or update its pull requests?",Stack::Submit)))
}

fn related(w: &Window, k: &'static Kit, p: &Pull) -> El {
    let mut links = col().w_full().gap(3.);
    for other in &w.pulls {
        if other.number == p.number {
            continue;
        }
        let relation = if !other.is_cross_repository && other.head_ref_name == p.base_ref_name {
            "Based on"
        } else if !p.is_cross_repository && other.base_ref_name == p.head_ref_name {
            "Next"
        } else {
            continue;
        };
        links = links.child(send(
            k,
            format!("{relation}   #{}   {}", other.number, other.title),
            Request::Pulls(w.repo.clone(), Pr::View(other.number)),
        ));
    }
    links
}

fn detail(s: &App, w: &Window, k: &'static Kit, d: &Detail) -> El {
    let p = &d.pull;
    let number = p.number;
    let mut bar = line().child(
        title(k, format!("#{number}   {}", p.title))
            .grow(1.)
            .min_w(0.),
    );
    if !w.patch.is_empty() {
        bar = bar.child(action(k, "Overview", update(Window::reset_patch)));
        return col().w_full().gap(6.).child(bar).child(files::patch(w, k));
    }
    let live = if !w.value(Field::Review).is_empty() {
        "Paused"
    } else if w.watch {
        "Watching · 45s"
    } else {
        "Watch checks"
    };
    bar = bar
        .child(nav(k, live, w.watch, update(|w| w.watch = !w.watch)))
        .child(send(
            k,
            "Diff",
            Request::Pulls(
                w.repo.clone(),
                Pr::Patch {
                    number,
                    head: p.head_ref_oid.clone(),
                    base: p.base_ref_name.clone(),
                },
            ),
        ));
    let mut content = list(386.);
    if let Some(key) = w.key.clone().filter(|key| !s.work.local(key)) {
        if let Some(link) = s
            .pull_links(&key)
            .iter()
            .find(|l| l.repo == w.repo && l.number == number)
        {
            content = content.child(super::super::activity::pull_controls(k, key, link));
        } else {
            content = content.child(action(k, "Link to this session", App::link_pull));
        }
    }
    content = content
        .child(note(
            k,
            format!(
                "{} → {}   ·   {}   {}   {}",
                p.head_ref_name, p.base_ref_name, p.state, d.decision, d.merge_state
            ),
        ))
        .child(related(w, k, p))
        .child(note(k, &d.body))
        .child(title(k, "Checks"));
    if d.checks.is_empty() {
        content = content.child(note(k, "No checks reported."));
    }
    for (name, result) in &d.checks {
        let color = match result.as_str() {
            "SUCCESS" => k.c.success.fg,
            "ERROR" | "FAILURE" | "CANCELLED" => k.c.danger.fg,
            _ => k.c.text_muted,
        };
        content = content.child(
            line()
                .child(text(result.clone()).font(k.ty.small_medium).color(color))
                .child(note(k, name).min_w(0.).grow(1.)),
        );
    }
    for (name, body) in &d.comments {
        content = content.child(card(k).child(title(k, name)).child(note(k, body)));
    }
    if p.state == "OPEN" {
        let act = |name: &str, description: &str, action: Action| {
            ask(
                k,
                name,
                format!("{} #{number}   ·   {description}?", w.repo),
                Request::Pulls(
                    w.repo.clone(),
                    Pr::Act {
                        number,
                        head: p.head_ref_oid.clone(),
                        base: p.base_ref_name.clone(),
                        action,
                    },
                ),
            )
        };
        let body = w.value(Field::Review);
        content = content
            .child(area(w, k, Field::Review, "GitHub review", 3))
            .child(
                line()
                    .child(act(
                        "Comment",
                        "Post this review",
                        Action::Comment(body.into()),
                    ))
                    .child(act(
                        "Approve",
                        "Publish approval",
                        Action::Approve(body.into()),
                    ))
                    .child(act(
                        "Request changes",
                        "Submit a request for changes",
                        Action::Changes(body.into()),
                    )),
            );
        let base = w.value(Field::PrBase).trim();
        content = content.child(
            line()
                .child(input(w, k, Field::PrBase, "Target branch"))
                .child(act(
                    "Change base",
                    &format!("Change the base branch to {base}"),
                    Action::Retarget(base.into()),
                )),
        );
        if p.is_draft {
            content = content.child(line().child(act(
                "Mark ready",
                "Mark ready for review",
                Action::Ready,
            )));
        } else {
            let mut methods = line();
            for (name, method) in [
                ("Merge", Method::Merge),
                ("Squash", Method::Squash),
                ("Rebase", Method::Rebase),
            ] {
                methods = methods.child(act(
                    name,
                    &format!("{name} and merge into {}", p.base_ref_name),
                    Action::Merge(method),
                ));
            }
            content = content.child(methods);
        }
    }
    col().w_full().gap(6.).child(bar).child(content)
}
