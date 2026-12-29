use super::*;
use crate::context::{Editor, Inspector};

pub(super) fn usage(s: &App, k: &'static Kit, key: &SessionKey, i: &Inspector) -> El {
    let harness = s.choice(key).id.harness;
    let status = context_label(s, key, harness);
    let mut body=col().w_full().gap(6.)
        .child(title(k,format!("{} · {}",harness.label(),status.detail)))
        .child(note(k,if status.estimated {"The agent has not reported its context usage."}else{"Last input reported by the provider. The visible history can cover more than one context window."}));
    let max = *i.usage.iter().max().unwrap_or(&1).max(&1);
    let mut chart = card(k)
        .gap(4.)
        .child(title(k, "Estimated tokens in visible history"));
    for (name, amount) in [
        "Your messages",
        "Replies and notices",
        "Reasoning",
        "Tool requests",
        "Tool results",
        "Saved instructions for next turn",
    ]
    .into_iter()
    .zip(i.usage)
    {
        let w = amount as f32 / max as f32;
        let mut row = line().child(note(k, name).grow(1.));
        if amount > 0 {
            row = row.child(col().w(180. * w).h(5.).radius(2.5).fill(k.c.text_muted))
        }
        chart = chart.child(row.child(title(k, compact(amount as u64)).w(60.)));
    }
    let tip = if i.usage[3] + i.usage[4] > i.usage[1] {
        "Tool traffic is substantial. Ask for shorter output or filter logs before reading."
    } else if i.usage[5] > 1000 {
        "Disable instructions that no longer apply to this project."
    } else {
        "For a shorter handoff, right-click a message and choose Summarize from here."
    };
    body = body.child(chart).child(note(k, tip)).child(
        line()
            .child(action(k, "Memory", |s| s.show_memory("")))
            .child(action(k, "MCP servers", App::show_mcp))
            .child(action(k, "Accounts and usage", App::show_providers)),
    );
    let unavailable = s.running(key) || s.work.local(key);
    let mut actions = line();
    if harness != Harness::Antigravity
        && i.from.is_none()
        && (harness == Harness::Claude || i.focus.text.is_empty())
    {
        let id = key.clone();
        let focus = i.focus.text.clone();
        actions = actions.child(
            Button::new("Compact in place")
                .variant(ButtonVariant::Outline)
                .disabled(unavailable || s.resume_blocker(key, harness).is_some())
                .on_press(move |s: &mut App| s.compact_with(&id, &focus))
                .build(k)
                .key("compact-context"),
        );
    }
    let label = if i.from.is_some() {
        "Summarize from here"
    } else {
        "Summarize in side chat"
    };
    body.child(rune_kit::TextInput::new(&i.focus).width(None).label("Focus").placeholder("What should the summary preserve?")
        .on_edit_opt(|s:&mut App|match s.panel.as_mut(){Some(Panel::Context(i))=>Some(&mut i.focus),_=>None}).build(k).key("focus"))
        .child(note(k,"A summary uses a read-only side chat and up to 48 KB of recent messages. Review it before starting a new session."))
        .child(actions.child(Button::new(label).variant(ButtonVariant::Submit).disabled(unavailable)
            .on_press(App::start_summary).build(k).key("summary")))
}

pub(super) fn memory(s: &App, k: &'static Kit, e: &Editor) -> El {
    let mut body=col().w_full().gap(10.).child(note(k,"Enabled notes go to the selected agent on each new turn, including remote sessions. Do not store secrets here."));
    let scope = if e.global {
        "All projects in this profile"
    } else {
        "This folder"
    };
    body = body.child(
        card(k)
            .child(line().child(title(k, scope).grow(1.)).child(action(
                k,
                if e.global {
                    "Use this folder"
                } else {
                    "Use all projects"
                },
                |s| {
                    if let Some(e) = s.memory_mut() {
                        e.global = !e.global
                    }
                },
            )))
            .children((!e.global).then(|| note(k, s.display_path(&e.folder))))
            .child(
                rune_kit::TextArea::new(&e.input)
                    .width(None)
                    .rows(3)
                    .return_inserts_newline(true)
                    .scroll_bar(true)
                    .label("Instructions")
                    .placeholder("What should the agent remember?")
                    .on_edit_opt(|s: &mut App| Some(&mut s.memory_mut()?.input))
                    .build(k)
                    .key("instructions"),
            )
            .child(
                line()
                    .justify_between()
                    .child(action(k, "Clear", |s| s.show_memory("")))
                    .child(submit(
                        k,
                        if e.previous.is_some() {
                            "Save changes"
                        } else {
                            "Add memory"
                        },
                        App::save_memory,
                    )),
            ),
    );
    for n in s.memory.visible(&e.folder) {
        let edit = n.clone();
        let toggle = n.clone();
        let delete = n.clone();
        body = body.child(
            card(k).key(n.id.to_string()).child(note(k, &n.text)).child(
                line()
                    .child(
                        title(
                            k,
                            if n.folder.is_some() {
                                "This folder"
                            } else {
                                "Profile"
                            },
                        )
                        .grow(1.),
                    )
                    .child(action(k, "Edit", move |s| {
                        if let Some(e) = s.memory_mut() {
                            e.previous = Some(edit.clone());
                            e.global = edit.folder.is_none();
                            e.input = TextEdit::new(&edit.text);
                        }
                    }))
                    .child(action(
                        k,
                        if n.enabled { "Disable" } else { "Enable" },
                        move |s| s.change_memory(&toggle, false),
                    ))
                    .child(action(k, "Remove", move |s| s.change_memory(&delete, true))),
            ),
        );
    }
    let mut files = line();
    for file in ["AGENTS.md", "CLAUDE.md", "GEMINI.md"] {
        files = files.child(action(k, file, move |s| s.open_rule(file)));
    }
    body.child(
        card(k)
            .child(title(k, "Project instructions"))
            .child(note(
                k,
                "Open existing files at the repository root in the project editor.",
            ))
            .child(files),
    )
}
