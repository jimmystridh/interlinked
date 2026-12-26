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
        return body;
    }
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
                .child(note(k, "Up to 20 results")),
        );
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
    body
}
