use super::*;

pub fn view(s: &App, k: &'static Kit) -> El {
    let Some(c) = s.selected.as_ref().and_then(|key| s.composers.get(key)) else {
        return note(k, "Open a session first.");
    };
    let Some(q) = &c.record.question else {
        return note(
            k,
            "Type /ask followed by a topic in the prompt to request a choice.",
        );
    };
    let mut body = col()
        .w_full()
        .selection_group(true)
        .gap(10.)
        .child(
            text(&q.question)
                .selectable(true)
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .wrap_anywhere(),
        )
        .child(note(
            k,
            if q.multiple {
                "Choose one or more options."
            } else {
                "Choose one option."
            },
        ));
    for (i, option) in q.options.iter().enumerate() {
        let selected = q.selected.contains(&i);
        body = body.child(
            card(k)
                .role("button")
                .label(option.clone())
                .cursor(rune::Cursor::Pointer)
                .hover_fill(k.c.surface_hover)
                .on_press(move |s: &mut App| s.choose_option(i))
                .child(
                    line()
                        .child(title(k, if selected { "✓" } else { "○" }))
                        .child(
                            text(option)
                                .selectable(true)
                                .font(k.ty.ui)
                                .color(k.c.text_base)
                                .wrap_anywhere()
                                .grow(1.),
                        ),
                ),
        );
    }
    if !c.record.draft.empty() || c.record.draft.plan {
        body = body.child(note(k, "Your current draft will move to saved drafts."));
    }
    let mut actions = line().child(action(k, "Dismiss", |s| s.close_question(false)));
    if !q.selected.is_empty() {
        actions = actions.child(submit(k, "Prepare reply", |s| s.close_question(true)));
    }
    body.child(actions)
}
