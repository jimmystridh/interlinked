use agent_history_lib::{SessionOperation, SessionScope};
use rune::{col, el, row, text, El, Key, ScrollSpec, Tx};
use rune_kit::{Button, ButtonVariant, Kit, Markdown, TextArea, TextInput};

use crate::catalog::SessionKey;
use crate::runner::{Approval, Prompt, Reply};
use crate::state::{App, OpenSession};

use super::{glyphs, harness_mark, transcript::COLUMN_WIDTH};

fn centered(content: El) -> El {
    row()
        .w_full()
        .justify_center()
        .px(24.0)
        .child(col().w_full().max_w(COLUMN_WIDTH).child(content))
}

pub fn view(s: &App, k: &'static Kit) -> El {
    let Some(open) = &s.open else { return el() };
    let key = &open.key;
    if s.scope == SessionScope::Archive {
        if !s.supports(key, SessionOperation::Unarchive) {
            return el();
        }
        let restore = key.clone();
        return centered(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .py(10.0)
                .child(text("Archived session").font(k.ty.ui).color(k.c.text_muted))
                .child(
                    Button::new("Restore session")
                        .on_press(move |s: &mut App, tx: &mut Tx| {
                            crate::actions::press_archive_button(
                                s,
                                &restore,
                                SessionOperation::Unarchive,
                                tx,
                            );
                        })
                        .build(k)
                        .key("restore-session"),
                ),
        );
    }
    let Some(c) = s.composers.get(key) else {
        return el();
    };
    if let Some(ms) = s.snoozes.until(key) {
        let wake = key.clone();
        return centered(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .py(10.0)
                .child(
                    text(format!("Snoozed until {}", crate::snooze::wake_label(ms)))
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                )
                .child(
                    Button::new("Wake now")
                        .on_press(move |s: &mut App| s.set_snooze(&wake, None))
                        .build(k)
                        .key("wake-session"),
                ),
        );
    }
    let choice = s.choice(key);
    let harness = choice.id.harness;
    let switching = harness != s.pairs.active(key);
    let mut body = col()
        .w_full()
        .gap(8.0)
        .padding(10.0)
        .radius(k.radius.lg)
        .fill(k.c.surface_raised_base)
        .border(
            1.0,
            if c.draft.focused {
                k.c.border_focus
            } else {
                k.c.border_weak
            },
        );
    if let Some(error) = &c.error {
        body = body.child(
            col()
                .w_full()
                .max_h(72.0)
                .scroll(ScrollSpec::default())
                .child(
                    text(error.clone())
                        .wrap_anywhere()
                        .selectable(true)
                        .font(k.ty.small)
                        .color(k.c.danger.fg),
                ),
        );
    }
    if let Some(request) = c.approvals.front() {
        body = body.child(approval(key, request, c, k));
    } else if !c.running() {
        let edit = key.clone();
        let send = key.clone();
        let escape = key.clone();
        body = body.child(
            TextArea::new(&c.draft)
                .label("Message")
                .placeholder(format!("Continue with {}…", harness.label()))
                .plain()
                .width(None)
                .auto_grow(2, 6)
                .wrap_anywhere()
                .on_edit_opt(move |s: &mut App| s.composers.get_mut(&edit).map(|c| &mut c.draft))
                .on_submit(move |s: &mut App, _| s.send_prompt(&send))
                .on_key(move |s: &mut App, event, _| {
                    if event.key != Key::Escape {
                        return false;
                    }
                    if let Some(c) = s.composers.get_mut(&escape) {
                        c.draft.focused = false;
                    }
                    true
                })
                .build(k)
                .key(format!("input/{}", key.row_key())),
        );
    }
    let target = key.clone();
    let action = if c.running() {
        Button::new("Stop")
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut App| {
                if let Some(c) = s.composers.get_mut(&target) {
                    c.stop();
                }
            })
            .build(k)
            .key("stop-turn")
    } else {
        Button::new("Send")
            .icon(&glyphs::SEND)
            .variant(ButtonVariant::Submit)
            .disabled(c.draft.text.trim().is_empty() || open.transcript.is_none())
            .on_press(move |s: &mut App| s.send_prompt(&target))
            .build(k)
            .key("send-turn")
    };
    let hint = if !c.status.is_empty() {
        c.status.clone()
    } else if s.demo.is_some() {
        "Demo · offline".into()
    } else if switching {
        format!("Shares context with {}", harness.label())
    } else if let Some(blocker) = s.blocker(key) {
        blocker.reason("continue here")
    } else {
        "⇧↩ for a new line".into()
    };
    let title = if choice.id.slug.is_empty() {
        format!("{} · Default", harness.label())
    } else {
        s.models.title(&choice.id)
    };
    let title = match &choice.effort {
        Some(effort) => format!("{title} · {effort}"),
        None => title,
    };
    let title = match choice.tier.as_deref() {
        Some("priority" | "fast") => format!("{title} · Fast"),
        Some(tier) => format!("{title} · {tier}"),
        None => title,
    };
    let mut model = row()
        .key("model-picker")
        .center_y()
        .gap(6.)
        .max_w(260.)
        .px(7.)
        .h(26.)
        .radius(k.radius.md)
        .fill(k.c.surface_hover)
        .child(harness_mark(harness, 14., k))
        .child(
            text(title)
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .truncate(),
        );
    if !c.running() {
        model = model
            .role("button")
            .label("Choose model and harness")
            .help(crate::shortcuts::with_hint(
                "Choose model and harness",
                crate::shortcuts::Command::Models,
            ))
            .cursor(rune::Cursor::Pointer)
            .hover_fill(k.c.surface_raised_hover)
            .on_press(|s: &mut App| {
                s.open_models();
            })
            .child(
                rune::icon(&rune_theme_opencode::icons::CHEVRON_DOWN, 12.).color(k.c.icon_muted),
            );
    }
    let controls = row()
        .w_full()
        .center_y()
        .justify_between()
        .gap(10.0)
        .child(
            row()
                .center_y()
                .shrink()
                .gap(7.0)
                .child(model)
                .child(text(hint).font(k.ty.small).color(k.c.text_faint).truncate()),
        )
        .child(action);
    centered(body.child(controls).key("composer")).pb(8.0)
}

fn approval(
    key: &SessionKey,
    request: &Approval,
    composer: &crate::conversation::Composer,
    k: &'static Kit,
) -> El {
    let input = &composer.answer_input;
    let id = request.id;
    let button = |label: &str, variant, disabled, reply: fn(&str) -> Reply| {
        let target = key.clone();
        Button::new(label)
            .variant(variant)
            .disabled(disabled)
            .on_press(move |s: &mut App| {
                if let Some(c) = s.composers.get_mut(&target) {
                    c.answer(id, reply(&c.answer_input.text));
                }
            })
            .build(k)
            .key(label.to_owned())
    };
    let mut body = col()
        .w_full()
        .gap(8.0)
        .key(format!("request/{id}"))
        .child(
            text(request.title.clone())
                .truncate()
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
        )
        .child(
            col()
                .w_full()
                .max_h(125.0)
                .scroll(ScrollSpec::default())
                .child(
                    text(composer.detail(request))
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .selectable(true)
                        .wrap_anywhere(),
                ),
        );
    let mut buttons =
        row()
            .gap(6.0)
            .child(button("Decline", ButtonVariant::Outline, false, |_| {
                Reply::Decline
            }));
    if matches!(request.prompt, Prompt::Question { .. } | Prompt::Form) {
        let target = key.clone();
        let form = request.prompt == Prompt::Form;
        let invalid = form
            && !input.text.is_empty()
            && !matches!(
                serde_json::from_str::<serde_json::Value>(&input.text),
                Ok(serde_json::Value::Object(_))
            );
        let field = TextInput::new(input)
            .width(None)
            .placeholder(if form {
                "Enter a JSON object"
            } else {
                "Type an answer"
            })
            .label("Answer")
            .invalid(invalid)
            .on_edit_opt(move |s: &mut App| {
                s.composers
                    .get_mut(&target)
                    .filter(|c| c.approvals.front().is_some_and(|p| p.id == id))
                    .map(|c| &mut c.answer_input)
            });
        let field = if request.prompt == (Prompt::Question { secret: true }) {
            field.secure()
        } else {
            field
        };
        body = body.child(field.build(k).key("answer"));
        buttons = buttons.child(button(
            "Submit",
            ButtonVariant::Contrast,
            invalid || input.text.trim().is_empty(),
            |text| Reply::Answer(text.into()),
        ));
    } else {
        let label = match request.prompt {
            Prompt::Url => "Confirm",
            Prompt::Permissions => "Allow for turn",
            _ => "Allow once",
        };
        buttons = buttons.child(button(label, ButtonVariant::Contrast, false, |_| {
            Reply::Allow
        }));
        if matches!(
            request.prompt,
            Prompt::Command | Prompt::FileChange(_) | Prompt::Permissions
        ) {
            buttons = buttons.child(button(
                "Allow for session",
                ButtonVariant::Outline,
                false,
                |_| Reply::Session,
            ));
        }
    }
    body.child(buttons)
}

pub fn pending<'a>(s: &'a App, open: &OpenSession) -> Option<(&'a str, &'a str)> {
    let preview = s.composers.get(&open.key)?.preview.as_ref()?;
    let (prompt, reply) = preview.pending(open.transcript.as_ref()?);
    (!prompt.is_empty() || !reply.is_empty()).then_some((prompt, reply))
}

pub fn preview(s: &App, open: &OpenSession, k: &'static Kit) -> El {
    let Some((prompt, reply)) = pending(s, open) else {
        return el();
    };
    let mut parts = col().w_full().gap(14.0);
    if !prompt.is_empty() {
        parts = parts.child(
            row().w_full().justify_end().child(
                col()
                    .max_w(COLUMN_WIDTH * 0.8)
                    .shrink()
                    .px(14.0)
                    .py(10.0)
                    .radius(k.radius.lg)
                    .fill(k.c.surface_raised_base)
                    .border(1.0, k.c.border_weak)
                    .child(
                        text(prompt.to_owned())
                            .font(k.ty.body)
                            .color(k.c.text_base)
                            .wrap_anywhere()
                            .selectable(true),
                    ),
            ),
        );
    }
    if !reply.is_empty() {
        parts = parts.child(
            Markdown::new(reply.to_owned())
                .wrap_anywhere(true)
                .selectable(true)
                .build(k)
                .w_full(),
        );
    }
    centered(parts).key("turn-preview")
}
