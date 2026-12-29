use super::*;
use crate::team::Board;

fn input(
    k: &'static Kit,
    b: &Board,
    label: &'static str,
    read: fn(&Board) -> &TextEdit,
    edit: fn(&mut Board) -> &mut TextEdit,
) -> El {
    TextInput::new(read(b))
        .width(None)
        .label(label)
        .placeholder(label)
        .on_edit_opt(move |s: &mut App| s.team_mut().map(edit))
        .build(k)
        .key(label)
}

pub(super) fn view(s: &App, k: &'static Kit, b: &Board) -> El {
    let tasks = s.team_tasks(&b.root);
    let mut bar = line().child(title(k, format!("{} tasks", tasks.len())).grow(1.));
    let parent = b.root.clone();
    if s.selected.as_ref() != Some(&parent) {
        bar = bar.child(action(k, "Open parent", move |s| {
            s.panel = None;
            s.select(parent.clone())
        }));
    } else if tasks.iter().any(|(_, t)| t.ready(&tasks)) {
        bar = bar.child(submit(k, "Run ready tasks", move |s| s.run_ready(&parent)));
    }
    let mut body = col().w_full().gap(9.).child(bar);
    let mut deps = col().w_full().gap(4.);
    for (key, t) in &tasks {
        let id = t.id;
        let c = s.composers.get(key);
        let status = t.status(s, key, &tasks);
        let open = key.clone();
        let mut actions = line()
            .child(
                title(
                    k,
                    format!("{} · {}", t.role.name, t.role.choice.id.harness.label()),
                )
                .grow(1.),
            )
            .child(note(k, status))
            .child(action(k, "Open", move |s| {
                s.panel = None;
                s.select(open.clone())
            }));
        if s.running(key) {
            let target = key.clone();
            actions = actions.child(action(k, "Stop", move |s| {
                if let Some(c) = s.composers.get_mut(&target) {
                    c.stop()
                }
            }));
        }
        let mut item = card(k)
            .key(id.to_string())
            .child(actions)
            .child(note(k, &t.title));
        let reply = c
            .filter(|c| c.running())
            .and_then(|c| c.preview.as_ref())
            .map_or(t.reply.as_str(), |p| p.reply.as_str());
        if !reply.is_empty() {
            item = item.child(note(k, reply.chars().take(240).collect::<String>()));
            let sender = t.role.name.clone();
            let text = reply.chars().take(4000).collect::<String>();
            let parent = b.root.clone();
            item = item.child(action(k, "Quote in parent", move |s| {
                s.draft_message(&parent, &sender, &text)
            }));
            for (dest, other) in tasks.iter().filter(|(k, _)| k != key) {
                let target = dest.clone();
                let sender = t.role.name.clone();
                let prefix = format!("@{} ", other.id);
                let suggested = reply.lines().find_map(|l| l.strip_prefix(&prefix));
                let text = suggested
                    .unwrap_or(reply)
                    .chars()
                    .take(4000)
                    .collect::<String>();
                let label = if suggested.is_some() {
                    "Review message to"
                } else {
                    "Forward to"
                };
                item = item.child(action(
                    k,
                    format!("{label} {} · {}", other.role.name, other.title),
                    move |s| s.draft_message(&target, &sender, &text),
                ));
            }
        }
        body = body.child(item);
        let mark = if b.after.contains(&id) { "✓ " } else { "" };
        deps = deps.child(
            action(
                k,
                format!("{mark}Wait for {} · {}", t.role.name, t.title),
                move |s| {
                    if let Some(b) = s.team_mut() {
                        if b.after.contains(&id) {
                            b.after.retain(|d| *d != id)
                        } else {
                            b.after.push(id)
                        }
                    }
                },
            )
            .key(id.to_string()),
        );
    }
    if s.selected.as_ref() != Some(&b.root) || s.work.local(&b.root) {
        return body.child(note(
            k,
            "Add tasks from the parent after its first message.",
        ));
    }
    let mut form = card(k).child(title(k, "Assign a task"));
    for role in &b.roles {
        let r = role.clone();
        let name = role.name.clone();
        form = form.child(
            line()
                .key(name.clone())
                .child(action(k, format!("Use {}", role.name), move |s| {
                    if let Some(b) = s.team_mut() {
                        b.load(&r)
                    }
                }))
                .child(note(k, role.choice.id.harness.label()).grow(1.))
                .child(action(k, "Remove", move |s| s.save_specialist(Some(&name)))),
        );
    }
    let label = format!(
        "{} · {}{}",
        b.choice.id.harness.label(),
        s.models.title(&b.choice.id),
        b.choice
            .effort
            .as_ref()
            .map(|e| format!(" · {e}"))
            .unwrap_or_default()
    );
    form = form
        .child(input(k, b, "Specialist name", |b| &b.name, |b| &mut b.name))
        .child(
            rune_kit::TextArea::new(&b.instructions)
                .rows(2)
                .width(None)
                .label("Role and instructions")
                .placeholder("Role and instructions")
                .return_inserts_newline(true)
                .scroll_bar(true)
                .on_edit_opt(|s: &mut App| Some(&mut s.team_mut()?.instructions))
                .build(k)
                .key("specialist-instructions"),
        )
        .child(
            line()
                .child(title(k, label).grow(1.))
                .child(action(k, "Choose model", |s| {
                    s.open_models();
                })),
        );
    let access = action(
        k,
        if b.read_only {
            "✓ Read only"
        } else {
            "Supervised"
        },
        |s| {
            if let Some(b) = s.team_mut() {
                b.read_only = !b.read_only;
            }
        },
    );
    let tools = action(
        k,
        if b.managed_tools {
            "✓ Managed MCP"
        } else {
            "Managed MCP off"
        },
        |s| {
            if let Some(b) = s.team_mut() {
                b.managed_tools = !b.managed_tools;
            }
        },
    );
    let options = line()
        .child(access)
        .child(tools)
        .child(action(k, "Save specialist", |s| s.save_specialist(None)));
    let hint = note(
        k,
        "Creates a draft with parent context. Native tools follow the selected permissions.",
    );
    form = form
        .child(options)
        .child(input(
            k,
            b,
            "Task for this specialist",
            |b| &b.task,
            |b| &mut b.task,
        ))
        .child(deps)
        .child(
            line()
                .child(hint.grow(1.))
                .child(submit(k, "Add task", App::add_task)),
        );
    body.child(form)
}
