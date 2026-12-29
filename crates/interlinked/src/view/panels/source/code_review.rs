use super::*;
use crate::code_review::{Finding, Outcome, Review, Severity};
use review::Diff;

pub fn view(s: &App, w: &Window, k: &'static Kit) -> El {
    let saved = w
        .key
        .as_ref()
        .and_then(|key| s.composers.get(key)?.record.code_review.as_ref());
    if !w.new_review && w.patch.is_empty() {
        if let Some(review) = saved {
            return report(w, k, review);
        }
    }
    let mut left = col().w_full().gap(6.);
    if saved.is_some() {
        left = left.child(action(
            k,
            "Back to findings",
            update(|w| {
                w.new_review = false;
                w.error.clear();
                w.detail = None;
                w.reset_patch();
            }),
        ));
    }
    left = left
        .child(title(k, "Review a snapshot"))
        .child(send(
            k,
            "Uncommitted changes",
            files::diff(Diff::Uncommitted, None),
        ))
        .child(
            line()
                .child(send(k, "Staged", files::diff(Diff::Staged, None)))
                .child(send(k, "Unstaged", files::diff(Diff::Unstaged, None))),
        )
        .child(note(
            k,
            "Tracked files only. Select an untracked file in Changes to review it separately.",
        ))
        .child(
            line()
                .child(input(w, k, Field::Base, "Base branch"))
                .child(action(k, "Compare", |s| {
                    if let Some(w) = s.source_window() {
                        let name = w.value(Field::Base).trim();
                        s.source_request(files::diff(Diff::Branch(name.to_owned()), None));
                    }
                })),
        )
        .child(action(k, "Choose a pull request…", |s| {
            s.source_tab(Tab::Pulls)
        }))
        .child(title(k, "Recent commits"));
    let mut commits = list(168.);
    for (id, subject) in &w.commits {
        commits = commits.child(
            send(
                k,
                format!("{}   {subject}", id.get(..7).unwrap_or(id)),
                files::diff(Diff::Commit(id.clone()), None),
            )
            .w_full(),
        );
    }
    if w.commits.is_empty() {
        commits = commits.child(action(k, "Load commits", |s| {
            s.source_request(Request::Review(review::Request::History))
        }));
    }
    left = left.child(commits);
    let Some(target) = w.review_target() else {
        return split(left,card(k)
            .child(title(k,"Choose what to review"))
            .child(note(k,"Preview the diff before sending it to the selected agent. The review runs in this Session with Read only permissions."))
            .child(note(k,"For a pull request, select Diff, then Review with agent. Nothing is posted to GitHub.")));
    };
    let mut right = col().w_full().gap(6.).child(title(k, target));
    if let Some(warning) = w.review_warning() {
        right = right.child(note(k, warning));
    } else {
        let harness = w.choice.id.harness.label();
        right = right.child(
            line()
                .child(
                    note(
                        k,
                        format!(
                            "{harness} · Read only · {} bytes\nCheck for secrets before sending.",
                            w.patch.len()
                        ),
                    )
                    .grow(1.),
                )
                .child(submit(
                    k,
                    if saved.is_some() {
                        "Replace review"
                    } else {
                        "Start review"
                    },
                    App::start_review,
                )),
        );
    }
    if !w.patch.is_empty() {
        right = right.child(files::lines(w, k, &w.patch, None));
    }
    split(left, right)
}

fn report(w: &Window, k: &'static Kit, review: &Review) -> El {
    let id = review.id;
    let mut head = line()
        .child(title(k, review.label()))
        .child(note(k, review.target.clone()).min_w(0.).grow(1.));
    if review.remaining() > 1 {
        head = head.child(submit(k, "Draft all fixes", move |s| {
            s.draft_fixes(id, None)
        }));
    }
    if !matches!(review.result, Outcome::Pending) {
        head = head.child(action(k, "New review", |s| {
            s.show_source(Tab::Review);
            if let Some(w) = s.source_mut() {
                w.new_review = true;
            }
        }));
    }
    let mut body = col().w_full().gap(12.).child(head);
    match &review.result {
        Outcome::Pending => body.child(note(
            k,
            "Follow progress and approvals in the conversation.",
        )),
        Outcome::Failed(error) => body.child(note(k, error)),
        Outcome::Report { summary, findings } => {
            body = body.child(note(k, summary));
            let Some(current) = findings.get(w.finding) else {
                return body;
            };
            let mut left = list(340.);
            for (index, finding) in findings.iter().enumerate() {
                let issue = &finding.issue;
                let label = if finding.dismissed {
                    "Dismissed".into()
                } else {
                    format!("{:?}", issue.severity)
                };
                let color = if finding.dismissed {
                    k.c.text_faint
                } else if issue.severity <= Severity::High {
                    k.c.danger.fg
                } else {
                    k.c.text_muted
                };
                let mut item = col()
                    .key(format!("review-finding-{index}"))
                    .w_full()
                    .gap(3.)
                    .padding(10.)
                    .radius(k.radius.md)
                    .role("button")
                    .label(format!("Show finding {}", index + 1))
                    .cursor(rune::Cursor::Pointer)
                    .hover_fill(k.c.surface_hover)
                    .on_press(update(move |w| w.finding = index))
                    .child(
                        line()
                            .child(text(label).font(k.ty.small_medium).color(color))
                            .child(
                                text(finding.location.clone())
                                    .font(k.ty.small)
                                    .color(k.c.text_muted)
                                    .grow(1.)
                                    .min_w(0.)
                                    .truncate(),
                            ),
                    )
                    .child(title(k, issue.title.clone()).w_full());
                if index == w.finding {
                    item = item.fill(k.c.surface_hover);
                }
                left = left.child(item);
            }
            body.child(split(left, detail(k, id, w.finding, current)))
        }
    }
}

fn detail(k: &'static Kit, id: uuid::Uuid, index: usize, finding: &Finding) -> El {
    let mut code = card(k).child(title(k, &finding.location));
    for (anchor, snippet) in &finding.excerpt {
        let color = match snippet.as_bytes().first() {
            Some(b'+') => k.c.success.fg,
            Some(b'-') => k.c.danger.fg,
            _ => k.c.text_muted,
        };
        let mut row = line()
            .py(2.)
            .child(
                text(if *anchor { "›" } else { "" })
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .w(12.),
            )
            .child(
                text(snippet.clone())
                    .font(k.ty.mono)
                    .color(color)
                    .wrap_anywhere()
                    .grow(1.)
                    .min_w(0.),
            );
        if *anchor {
            row = row.fill(k.c.surface_hover);
        }
        code = code.child(row);
    }
    let mut actions = line().child(action(
        k,
        if finding.dismissed {
            "Reopen"
        } else {
            "Dismiss"
        },
        move |s| s.toggle_finding(id, index),
    ));
    if !finding.dismissed {
        actions = actions.child(
            submit(k, "Draft fix", move |s| s.draft_fixes(id, Some(index))).key("draft-review-fix"),
        );
    }
    list(370.)
        .gap(8.)
        .key(format!("review-{}-{index}", id))
        .child(
            text(finding.issue.title.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .wrap_anywhere(),
        )
        .child(note(k, &finding.issue.detail))
        .child(code)
        .child(actions)
}
