use super::*;
use crate::jira::{Action, Change, Jira};

fn input(
    k: &'static Kit,
    search: bool,
    label: &'static str,
    placeholder: &'static str,
    field: fn(&mut Jira) -> &mut TextEdit,
    value: &TextEdit,
) -> El {
    let mut entry = TextInput::new(value)
        .label(label)
        .placeholder(placeholder)
        .width(None)
        .on_edit_opt(move |s: &mut App| Some(field(&mut s.jira)));
    if search {
        entry = entry.on_submit(|s: &mut App, _| s.search_jira());
    }
    col()
        .w_full()
        .gap(4.)
        .child(title(k, label))
        .child(entry.build(k).w_full().key(label))
}

pub fn view(s: &App, k: &'static Kit) -> El {
    let j = &s.jira;
    let mut body = col().w_full().gap(12.);
    if let Some(message) = &j.message {
        body = body.child(note(k, message));
    }
    if j.loading {
        return body.child(note(k, "Waiting for Jira or Keychain…"));
    }
    if j.forgetting {
        if let Some(account) = j.account() {
            return body
                .child(note(
                    k,
                    format!(
                        "Remove the saved Keychain token for {} at {} from this profile?",
                        account.email, account.host
                    ),
                ))
                .child(
                    line()
                        .justify_between()
                        .child(action(k, "Cancel", |s| s.jira.forgetting = false))
                        .child(submit(k, "Remove token", |s| {
                            s.jira.forgetting = false;
                            s.request_jira(Action::Forget);
                        })),
                );
        }
    }
    if j.editing {
        for a in &j.accounts {
            if j.account() != Some(a) {
                let account = a.clone();
                body = body.child(action(
                    k,
                    format!("Use {} · {}", a.host, a.email),
                    move |s| s.use_jira_account(account.clone()),
                ));
            }
        }
        body=body.child(input(k,false,"Site","team.atlassian.net",|j|&mut j.site,&j.site))
            .child(input(k,false,"Account email","you@example.com",|j|&mut j.email,&j.email))
            .child(note(k,"Use an unscoped Atlassian API token. The next step saves it in Keychain and searches Jira. Only the site and email are saved in app settings."));
        let mut controls = line().child(submit(k, "Set token…", App::save_jira_token));
        if j.account().is_some() {
            controls = controls
                .child(action(k, "Cancel", |s| s.jira.editing = false))
                .child(action(k, "Forget saved account", |s| {
                    s.jira.forgetting = true
                }));
        }
        return body.child(controls);
    }
    if let Some(account) = j.account() {
        body = body.child(
            line()
                .justify_between()
                .child(note(k, format!("{}  ·  {}", account.host, account.email)))
                .child(action(k, "Account", |s| {
                    if let Some(a) = s.jira.account().cloned() {
                        s.jira.site = TextEdit::new(a.host);
                        s.jira.email = TextEdit::new(a.email);
                    }
                    s.jira.select(None);
                    s.jira.editing = true;
                })),
        );
    }
    if j.creating {
        if let Some(Change::Create {
            project,
            kind,
            summary,
            description,
        }) = &j.pending
        {
            let change = j.pending.clone().unwrap();
            return body
                .child(
                    card(k)
                        .child(title(k, format!("Create {kind} in {project}?")))
                        .child(note(k, summary))
                        .child(note(k, description)),
                )
                .child(
                    line()
                        .child(action(k, "Back", |s| s.jira.pending = None))
                        .child(submit(k, "Create in Jira", move |s| {
                            s.request_jira(Action::Write(String::new(), change.clone()))
                        })),
                );
        }
        return body
            .child(title(k, "New Jira issue"))
            .child(input(
                k,
                false,
                "Project key",
                "API",
                |j| &mut j.project,
                &j.project,
            ))
            .child(input(
                k,
                false,
                "Issue type",
                "Task",
                |j| &mut j.kind,
                &j.kind,
            ))
            .child(input(
                k,
                false,
                "Summary",
                "What needs doing?",
                |j| &mut j.summary,
                &j.summary,
            ))
            .child(input(
                k,
                false,
                "Description",
                "Optional details",
                |j| &mut j.description,
                &j.description,
            ))
            .child(
                line()
                    .child(action(k, "Cancel", |s| s.jira.select(None)))
                    .child(submit(k, "Review issue…", |s| {
                        let j = &mut s.jira;
                        j.pending = Some(Change::Create {
                            project: j.project.text.trim().to_ascii_uppercase(),
                            kind: j.kind.text.trim().to_owned(),
                            summary: j.summary.text.trim().to_owned(),
                            description: j.description.text.clone(),
                        });
                    })),
            );
    }
    if let Some((index, issue)) = j.selected.and_then(|i| Some((i, j.issues.get(i)?))) {
        let key = issue.key.clone();
        let url = issue.url.clone();
        body = body
            .child(
                line()
                    .child(action(k, "‹ Issues", |s| s.jira.select(None)))
                    .child(title(k, &issue.key))
                    .child(note(k, format!("{}  ·  {}", issue.status, issue.assignee))),
            )
            .child(title(k, &issue.summary));
        if let Some(change) = &j.pending {
            let description = match change {
                Change::Create { .. } => return body,
                Change::Rename(text) => format!("Update summary of {key} to “{text}”?"),
                Change::Assign(None) => format!("Unassign {key}?"),
                Change::Assign(Some(id)) => format!(
                    "Assign {key} to {} ({id})?",
                    j.people
                        .iter()
                        .find(|(i, _)| i == id)
                        .map_or("selected user", |(_, n)| n.as_str())
                ),
                Change::Comment(text) => format!("Post this comment to {key}?\n\n{text}"),
                Change::Transition(_, name) => format!("Apply “{name}” to {key}?"),
            };
            let change = change.clone();
            return body.child(
                card(k).child(note(k, description)).child(
                    line()
                        .justify_between()
                        .child(action(k, "Cancel", |s| s.jira.pending = None))
                        .child(submit(k, "Confirm Jira update", move |s| {
                            s.request_jira(Action::Write(key.clone(), change.clone()))
                        })),
                ),
            );
        }
        if !issue.description.is_empty() {
            body = body.child(
                col()
                    .w_full()
                    .max_h(108.)
                    .scroll(ScrollSpec::default())
                    .child(note(k, &issue.description).selectable(true)),
            );
        }
        let link = url.clone();
        let linked = s.jira_links().contains(&link);
        let id = key.clone();
        let person = key.clone();
        body = body.child(
            line()
                .child(action(
                    k,
                    if linked {
                        "Unlink from session"
                    } else {
                        "Link to session"
                    },
                    move |s| s.toggle_jira_link(link.clone()),
                ))
                .child(action(k, "Recent comments", move |s| {
                    s.request_jira(Action::Comments(id.clone()))
                })),
        );
        body = body.child(
            line()
                .child(submit(k, "Add to draft", move |s| s.attach_jira(index)))
                .child(
                    Button::new("Open in Jira")
                        .variant(ButtonVariant::Outline)
                        .disabled(s.demo.is_some())
                        .on_press(move |s: &mut App, tx: &mut Tx| {
                            if s.demo.is_none() {
                                let _ = tx.open_url(&url);
                            }
                        })
                        .build(k),
                )
                .child(action(k, "Change status…", move |s| {
                    s.request_jira(Action::Transitions(key.clone()))
                })),
        );
        for (id, name) in &j.transitions {
            let change = Change::Transition(id.clone(), name.clone());
            body = body.child(action(k, name, move |s| {
                s.jira.pending = Some(change.clone())
            }));
        }
        body = body.child(input(
            k,
            false,
            "Comment",
            "Write a Jira comment",
            |j| &mut j.comment,
            &j.comment,
        ));
        if !j.comment.text.trim().is_empty() {
            body = body.child(action(k, "Review comment…", |s| {
                s.jira.pending = Some(Change::Comment(s.jira.comment.text.clone()))
            }));
        }
        if !j.comments.is_empty() {
            let mut list = col()
                .w_full()
                .gap(9.)
                .max_h(165.)
                .scroll(ScrollSpec::default());
            for text in &j.comments {
                list = list.child(note(k, text).selectable(true));
            }
            body = body.child(list);
        }
        body = body.child(input(
            k,
            false,
            "Summary",
            "Issue summary",
            |j| &mut j.summary,
            &j.summary,
        ));
        if j.summary.text != issue.summary && !j.summary.text.trim().is_empty() {
            body = body.child(action(k, "Review summary…", |s| {
                s.jira.pending = Some(Change::Rename(s.jira.summary.text.clone()))
            }));
        }
        body = body
            .child(input(
                k,
                false,
                "Assign to",
                "Search by name",
                |j| &mut j.assignee,
                &j.assignee,
            ))
            .child(
                line()
                    .child(action(k, "Find assignees", move |s| {
                        s.request_jira(Action::People(person.clone(), s.jira.assignee.text.clone()))
                    }))
                    .child(action(k, "Unassign…", |s| {
                        s.jira.pending = Some(Change::Assign(None))
                    })),
            );
        for (id, name) in &j.people {
            let id = id.clone();
            body = body.child(action(k, format!("Assign to {name}…"), move |s| {
                s.jira.pending = Some(Change::Assign(Some(id.clone())))
            }));
        }
        return body;
    }
    if let Some(a) = j.account() {
        let prefix = format!("https://{}/browse/", a.host);
        for link in s.jira_links() {
            if let Some(key) = link.strip_prefix(&prefix) {
                let key = key.to_owned();
                body = body.child(
                    line()
                        .child(action(k, format!("Linked · {key}"), move |s| {
                            s.show_jira(&key)
                        }))
                        .child(action(k, "Unlink", move |s| {
                            s.toggle_jira_link(link.clone())
                        })),
                );
            }
        }
    }
    let views = s.jira_views();
    body = body
        .child(input(
            k,
            true,
            "Search issues",
            "Issue key, text, or jql: project = API",
            |j| &mut j.search,
            &j.search,
        ))
        .child(
            line()
                .child(submit(k, "Search", App::search_jira))
                .child(action(k, "Assigned to me", |s| {
                    s.jira.search = TextEdit::default();
                    s.search_jira();
                }))
                .child(action(k, "New issue…", |s| {
                    s.jira.select(None);
                    s.jira.creating = true;
                    s.jira.description = TextEdit::default();
                })),
        );
    if !j.search.text.trim().is_empty() && !views.contains(&j.search.text) {
        body = body.child(action(k, "Save search", |s| {
            s.toggle_jira_view(s.jira.search.text.clone())
        }));
    }
    for q in views {
        let query = q.clone();
        body = body.child(
            line()
                .child(action(
                    k,
                    format!("Saved · {}", q.chars().take(42).collect::<String>()),
                    move |s| s.show_jira(&q),
                ))
                .child(action(k, "Remove", move |s| {
                    s.toggle_jira_view(query.clone())
                })),
        );
    }
    for (i, issue) in j.issues.iter().enumerate() {
        body = body.child(
            card(k)
                .child(
                    line()
                        .child(title(k, &issue.key))
                        .child(note(k, format!("{}  ·  {}", issue.status, issue.assignee)))
                        .child(rune::el().grow(1.))
                        .child(action(k, "View", move |s| s.jira.select(Some(i)))),
                )
                .child(note(k, &issue.summary)),
        );
    }
    if let Some(next) = j.next.clone() {
        body = body.child(action(k, "More issues", move |s| {
            s.request_jira(Action::Next(s.jira.searched.clone(), next.clone()))
        }));
    }
    body
}
