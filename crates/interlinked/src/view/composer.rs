use agent_history_lib::{Blocker, SessionOperation, SessionScope};
use rune::{col, el, row, text, El, Key, ScrollSpec, Tx};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, TextArea, TextInput,
};

use crate::catalog::SessionKey;
use crate::runner::{Approval, Prompt, Reply};
use crate::shortcuts::Command;
use crate::state::{App, OpenSession};

use super::{
    glyphs, harness_mark,
    panels::{action, context_label},
    transcript::{self, COLUMN_WIDTH},
};
use crate::workspace::{Draft, Mode, Panel};
use rune_theme_opencode::icons;

fn centered(content: El) -> El {
    row()
        .w_full()
        .justify_center()
        .px(24.0)
        .child(col().w_full().max_w(COLUMN_WIDTH).child(content))
}

fn interrupted(k: &'static Kit, key: &SessionKey, prompt: &Draft, ready: bool) -> El {
    let resume = key.clone();
    let dismiss = key.clone();
    row()
        .key("session-interrupted")
        .w_full()
        .center_y()
        .gap(7.)
        .child(rune::icon(&icons::CIRCLE_EXCLAMATION, 16.).color(k.c.warning.icon))
        .child(
            text("Resume session?")
                .font(k.ty.small_medium)
                .color(k.c.text_base),
        )
        .child(
            text(format!(
                "Interrupted during “{}”",
                crate::catalog::single_line(&prompt.display(), crate::catalog::TITLE_CHARS)
            ))
            .font(k.ty.small)
            .color(k.c.text_muted)
            .grow(1.)
            .min_w(0.)
            .truncate(),
        )
        .child(
            action(k, "Dismiss", move |s| s.dismiss_interrupted(&dismiss))
                .key("dismiss-interrupted"),
        )
        .child(
            Button::new("Resume")
                .control_size(ControlSize::Small)
                .disabled(!ready)
                .on_press(move |s: &mut App| {
                    s.resume_interrupted(&resume);
                })
                .build(k)
                .key("resume-interrupted"),
        )
}

pub fn view(s: &App, k: &'static Kit, window_h: f32) -> El {
    let Some(open) = &s.open else { return el() };
    let key = &open.key;
    if s.scope == SessionScope::Archive {
        if !s.supports(key, SessionOperation::Unarchive) {
            return el();
        }
        if let Some(x) = s.scratch_session(key).filter(|x| x.cleaned) {
            let target = x.key.clone();
            return centered(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        text("Scratch workspace cleaned · Conversation saved")
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    )
                    .child(action(k, "Recreate workspace", move |s| {
                        s.scratch_op(&target, interlinked_host::scratch::Operation::Recover)
                    })),
            );
        }
        let restore = key.clone();
        return centered(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .py(10.0)
                .child(if s.scratch_session(key).is_some() {
                    action(k, "◌ Archived Scratch · Manage", App::manage_scratch)
                } else {
                    text("Archived session").font(k.ty.ui).color(k.c.text_muted)
                })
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
    let computer = open
        .meta
        .path
        .as_deref()
        .and_then(crate::computers::split)
        .map(|(name, _)| name);
    let choice = s.display_choice(open);
    let harness = choice.id.harness;
    let blocker = s.resume_blocker(key, harness);
    let switching = !s.work.local(key) && harness != s.pairs.active(key);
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
    if let Some(x) = &c.record.scratch {
        let target = key.clone();
        let label = if x.cleaned {
            "Recreate workspace"
        } else {
            "Keep permanently"
        };
        let cleaned = x.cleaned;
        body = body.child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(action(
                    k,
                    if x.owned.is_some() {
                        "◌ Scratch · Manage"
                    } else {
                        "◌ Scratch in project · Manage"
                    },
                    App::manage_scratch,
                ))
                .child(action(k, label, move |s| {
                    if cleaned {
                        s.scratch_op(&target, interlinked_host::scratch::Operation::Recover)
                    } else {
                        s.keep_scratch(&target)
                    }
                })),
        );
    }
    if let Some(question) = &c.record.question {
        body = body.child(
            row()
                .w_full()
                .gap(6.)
                .center_y()
                .child(action(k, "Review options", |s| {
                    s.panel = Some(Panel::Question)
                }))
                .child(
                    text(&question.question)
                        .selectable(true)
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .grow(1.)
                        .truncate(),
                ),
        );
    }
    if c.record.draft.plan || !c.record.plan.empty() {
        let plan = &c.record.plan;
        let summary = if c.record.draft.plan {
            "Read only for the next prompt"
        } else if plan.awaiting_answer {
            "Planning · read only"
        } else {
            plan.summary()
        };
        let mut banner = row()
            .w_full()
            .gap(6.)
            .center_y()
            .child(action(k, plan.progress(), App::open_plan))
            .child(
                text(summary)
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .grow(1.)
                    .truncate(),
            );
        if c.record.draft.plan {
            banner = banner.child(action(k, "Exit Plan mode", |s| s.plan_draft(false, false)));
        }
        body = body.child(banner);
    }
    if let Some(goal) = &c.record.goal {
        let mut banner = row()
            .w_full()
            .gap(6.)
            .center_y()
            .child(action(k, format!("Goal · {}", goal.label()), |s| {
                s.edit_goal("")
            }))
            .child(
                text(&goal.objective)
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .grow(1.)
                    .truncate(),
            );
        if goal.status == crate::goal::Status::Active {
            let key = key.clone();
            banner = banner.child(action(k, "Pause", move |s| s.pause_goal(&key)));
        }
        body = body.child(banner);
    }
    if let Some(prompt) = &c.record.interrupted {
        body = body.child(interrupted(
            k,
            key,
            prompt,
            c.can_resume() && blocker.is_none(),
        ));
    }
    if let Some(busy) = blocker {
        let target = s
            .pairs
            .pair(key)
            .and_then(|p| p.member(harness))
            .unwrap_or(key);
        let attach = s.live.owners.get(target).is_some_and(|o| o.attach);
        let message = match busy {
            Blocker::OpenIn(app) | Blocker::RunningIn(app) if attach => {
                format!("Open in {app}. Attach in the terminal to work there.")
            }
            Blocker::OpenIn(app) => format!("Open in {app}. Close the session there to send here."),
            Blocker::RunningIn(app) => {
                format!("Waiting for {app} to finish. You can keep drafting.")
            }
        };
        let mut notice = row()
            .key("session-busy")
            .w_full()
            .center_y()
            .gap(7.)
            .child(rune::icon(&icons::LOCK, 16.).color(k.c.warning.icon))
            .child(
                text(message)
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .grow(1.)
                    .wrap_anywhere(),
            );
        #[cfg(target_os = "macos")]
        if attach {
            let target = target.clone();
            notice = notice.child(
                Button::new("Attach")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut App, tx: &mut Tx| s.attach_runtime(&target, tx))
                    .build(k)
                    .key("attach-runtime"),
            );
        }
        let watch = target.clone();
        let supports_watch =
            computer.is_none_or(|name| s.computers.hosts.get(name).is_some_and(|c| c.presence));
        if supports_watch {
            let label = if s.live.watching.contains(&watch) {
                "Cancel alert"
            } else {
                "Notify when free"
            };
            notice =
                notice.child(action(k, label, move |s| s.toggle_watch(&watch)).key("notify-free"));
        }
        if let Some(name) = computer {
            let name = name.to_owned();
            notice = notice.child(action(k, "Refresh", move |s| s.refresh_computer(&name)));
        }
        body = body.child(notice);
    }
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
        #[cfg(target_os = "macos")]
        if s.local_project_folder().is_some() && crate::runner::is_project_access_error(error) {
            let message = error.clone();
            body = body.child(
                action(k, "Review project access…", move |s| {
                    s.review_project_access(&message)
                })
                .key("check-project-folder"),
            );
        }
    }
    if !c.running()
        && (c.record.start.as_ref().is_some_and(|s| s.bound.is_some())
            || c.record.linking.is_some()
            || c.error.as_ref().is_some_and(|e| e.contains("/recover")))
    {
        let id = key.clone();
        body = body.child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text(
                        "Check the destination before retrying. It may have received this message.",
                    )
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .wrap_anywhere()
                    .shrink(),
                )
                .child(action(k, "Enable retry", move |s| s.recover_delivery(&id))),
        );
    }
    {
        if let Some(relation) = &c.record.relation {
            let parent = relation.parent.clone();
            body = body.child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        action(
                            k,
                            format!("← {} · {}", relation.kind.label(), relation.name),
                            move |s| s.select(parent.clone()),
                        )
                        .shrink(),
                    )
                    .child(action(k, "Quote reply in parent", App::add_back)),
            );
        }
        let mut items = col().w_full().max_h(82.).scroll(ScrollSpec::default());
        let attached = &c.record.draft;
        for (i, (label, skill)) in attached
            .files
            .iter()
            .map(|p| (p.display().to_string(), false))
            .chain(
                attached
                    .skills
                    .iter()
                    .map(|(name, _)| (format!("Skill · {name}"), true)),
            )
            .enumerate()
        {
            let index = if skill { i - attached.files.len() } else { i };
            let remove = key.clone();
            items = items.child(
                row()
                    .key(format!("attached/{i}"))
                    .w_full()
                    .center_y()
                    .child(
                        text(label)
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .grow(1.)
                            .truncate(),
                    )
                    .child(action(k, "Remove", move |s| {
                        if let Some(c) = s.composers.get_mut(&remove) {
                            if skill && index < c.record.draft.skills.len() {
                                c.record.draft.skills.remove(index);
                            } else if !skill && index < c.record.draft.files.len() {
                                c.record.draft.files.remove(index);
                            }
                        }
                        s.save_draft(&remove);
                    })),
            );
        }
        if !attached.files.is_empty() || !attached.skills.is_empty() {
            body = body.child(items);
        }
        if !c.suggestions.is_empty() && c.draft.focused {
            let mut list = col().w_full().gap(1.);
            for (i, item) in c.suggestions.iter().enumerate() {
                let id = key.clone();
                let mut option = action(k, item.label(), move |s| s.pick_suggestion(&id, i))
                    .key(format!("suggestion/{i}"))
                    .w_full();
                if c.highlight == i {
                    option = option.fill(k.c.surface_hover);
                }
                list = list.child(option);
            }
            body = body.child(list);
        }
        if c.record
            .summary
            .as_ref()
            .is_some_and(|text| !text.is_empty())
            && !c.running()
        {
            body = body.child(action(
                k,
                "Start a new session with this summary",
                App::continue_summary,
            ));
        }
        if let Some((id, prompt)) = c.suggestion() {
            body = body.child(suggested_prompt(k, key, id, prompt));
        }
        let paste = key.clone();
        let change = key.clone();
        let edit = key.clone();
        let send = key.clone();
        let escape = key.clone();
        let steer = key.clone();
        body = body.child(
            TextArea::new(&c.draft)
                .label("Message")
                .placeholder(if c.disconnected {
                    "Draft a message while reconnecting…".to_owned()
                } else if c.stopping() {
                    "Draft a message while stopping…".to_owned()
                } else if c.waiting_for_agents()
                    && c.record.queue.is_empty()
                    && c.approvals.is_empty()
                {
                    "Message while background work continues…".to_owned()
                } else if !c.approvals.is_empty() && c.waiting_for_agents() {
                    "Draft a message while the reviewer waits…".to_owned()
                } else if let Some(dest) = computer {
                    if c.running() {
                        format!("Queue a follow-up on {dest}…")
                    } else {
                        format!("Message {} on {dest}…", harness.label())
                    }
                } else if c.running() {
                    "Queue a follow-up or steer this turn…".to_owned()
                } else {
                    format!("Message {}…", harness.label())
                })
                .plain()
                .width(None)
                .auto_grow(2, 6)
                .reveal_caret_on_focus(true)
                .wrap_anywhere()
                .on_edit_opt(move |s: &mut App| s.composers.get_mut(&edit).map(|c| &mut c.draft))
                .on_change(move |s: &mut App, _| s.draft_changed(&change))
                .on_input_paste(move |s: &mut App, data, _| s.paste_attachment(&paste, data))
                .on_submit(move |s: &mut App, _| {
                    if let Some(c) = s.composers.get(&send).filter(|c| !c.suggestions.is_empty()) {
                        s.pick_suggestion(&send, c.highlight);
                    } else {
                        s.send_prompt(&send);
                    }
                })
                .on_key_preview(move |s: &mut App, event, tx| {
                    if let Some(step) = crate::shortcuts::prompt_step(event) {
                        return s.step_prompt(&steer, step);
                    }
                    if let Some(accept) = crate::shortcuts::suggestion_action(event) {
                        if let Some((id, _)) = s.composers.get(&steer).and_then(|c| c.suggestion())
                        {
                            return s.use_suggestion(&steer, id, accept);
                        }
                    }
                    if !(event.mods.ctrl || event.mods.cmd) {
                        return false;
                    }
                    match s.shortcuts.command_for(event) {
                        Some(Command::Steer) => s.steer(&steer),
                        other if event.key == Key::Enter => {
                            if let Some(command) = other {
                                crate::shortcuts::run(s, command, tx);
                            }
                        }
                        _ => return false,
                    }
                    true
                })
                .on_key(move |s: &mut App, event, _| {
                    if let Some(c) = s
                        .composers
                        .get_mut(&escape)
                        .filter(|c| !c.suggestions.is_empty())
                    {
                        let selected = c.highlight;
                        match event.key {
                            Key::Escape => {
                                c.suggestions.clear();
                                c.request += 1;
                            }
                            Key::Tab | Key::Enter => s.pick_suggestion(&escape, selected),
                            _ => return false,
                        }
                        return true;
                    }
                    if event.key != Key::Escape {
                        return false;
                    }
                    if let Some(c) = s.composers.get_mut(&escape) {
                        c.draft.focused = false;
                    }
                    true
                })
                .build(k)
                .key(format!("input/{}", key.row_key()))
                .help(crate::shortcuts::with_hint(
                    s,
                    "@ files · $ skills · / commands · ⇧↩ for a new line · Save until next reply",
                    crate::shortcuts::Command::Buffer,
                )),
        );
    }
    let target = key.clone();
    let empty = c.draft.text.trim().is_empty()
        && c.record.draft.files.is_empty()
        && c.record.draft.skills.is_empty();
    let mut actions = row().center_y().gap(6.);
    if c.running() {
        let steer = key.clone();
        if !c.stopping()
            && c.turn_commands.is_some()
            && c.approvals.is_empty()
            && !c.can_follow_up(&c.record.draft)
        {
            let issue = c.steering_issue(&c.record.draft);
            actions = actions.child(
                Button::new("Steer")
                    .variant(ButtonVariant::Ghost)
                    .disabled(empty || issue.is_some())
                    .on_press(move |s: &mut App| s.steer(&steer))
                    .build(k)
                    .key("steer-turn")
                    .help(crate::shortcuts::with_hint(
                        s,
                        issue.unwrap_or("Send to the running turn"),
                        Command::Steer,
                    )),
            );
        }
        actions = actions.child(
            Button::new("Stop")
                .variant(ButtonVariant::Outline)
                .disabled(c.stopping())
                .on_press(move |s: &mut App| {
                    if let Some(c) = s.composers.get_mut(&target) {
                        c.stop();
                    }
                })
                .build(k)
                .key("stop-turn"),
        );
    }
    {
        let target = key.clone();
        actions = actions.child(
            IconButton::new(&glyphs::SEND)
                .help(if c.can_follow_up(&c.record.draft) {
                    "Send while agents work · ↩"
                } else if c.running() || !c.record.queue.is_empty() {
                    "Queue message · ↩"
                } else {
                    "Send message · ↩"
                })
                .control_size(ControlSize::Large)
                .variant(IconButtonVariant::Submit)
                .disabled(
                    empty
                        || blocker.is_some()
                        || open.transcript.is_none()
                        || c.record.start.as_ref().is_some_and(|s| s.bound.is_some())
                            && !c.running(),
                )
                .on_press(move |s: &mut App| s.send_prompt(&target))
                .build(k)
                .radius(20.)
                .key("send-turn"),
        );
    }
    let hint = if c.paused && !c.record.queue.is_empty() {
        "Queue paused".into()
    } else if let Some(hint) = crate::remote::continuity::hint(s, key) {
        hint
    } else if s.demo.is_some() {
        "Demo · offline".into()
    } else if switching {
        format!("Shares context with {}", harness.label())
    } else {
        String::new()
    };
    let title = if choice.id.slug.is_empty() {
        format!("{} · Default", harness.label())
    } else if harness == agent_history_lib::Harness::Codex && s.choice(key).id.slug.is_empty() {
        choice.id.slug.clone()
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
        .fill(k.c.surface_raised_hover)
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
                s,
                "Choose model and harness",
                crate::shortcuts::Command::Models,
            ))
            .cursor(rune::Cursor::Pointer)
            .hover_fill(k.c.surface_hover)
            .on_press(|s: &mut App| {
                s.open_models();
            })
            .child(rune::icon(&icons::CHEVRON_DOWN, 12.).color(k.c.icon_muted));
    }
    let mut controls = row().w_full().center_y().gap(4.).flex_wrap();
    if s.demo.is_none() {
        let id = key.clone();
        controls = controls.child(
            IconButton::new(&icons::PLUS)
                .variant(IconButtonVariant::GhostMuted)
                .help(if computer.is_some() {
                    "Send files to remote computer · 32 MiB total"
                } else {
                    "Attach files or folders"
                })
                .on_press(move |s: &mut App, tx: &mut Tx| s.choose_files(id.clone(), tx))
                .build(k)
                .key("attach"),
        );
    }
    controls = controls.child(model.shrink());
    {
        let mode = c.current_mode();
        let changing = c.changing_permissions();
        let permission_help = if changing {
            format!(
                "Permissions · {} · Requesting {}…",
                mode.label(),
                c.record.mode.label()
            )
        } else if c.record.mode != mode {
            format!(
                "Permissions · {} · Next turn · {}",
                mode.label(),
                c.record.mode.label()
            )
        } else {
            format!("Permissions · {}", mode.label())
        };
        let mode_icon = match mode {
            Mode::ReadOnly => &icons::EYE,
            Mode::Full => &icons::WARNING,
            _ => &icons::SHIELD,
        };
        let permissions = crate::shortcuts::with_hint(
            s,
            &permission_help,
            crate::shortcuts::Command::Permissions,
        );
        controls = controls
            .child(el().w(1.).h(14.).fill(k.c.border_weak))
            .child(
                tool(
                    k,
                    mode_icon,
                    &permissions,
                    if changing {
                        Some(format!("{}…", mode.label()))
                    } else {
                        (mode != Mode::Supervised || mode != c.record.mode)
                            .then(|| mode.label().to_owned())
                    },
                    mode == Mode::Full,
                )
                .key("mode")
                .on_press(|s: &mut App| s.panel = Some(Panel::Permissions(false))),
            );
        {
            let usage = context_label(s, key, harness);
            let help = format!("Context · {}", usage.detail);
            controls = controls.child(
                tool(k, &glyphs::CONTEXT, &help, Some(usage.short), usage.warning)
                    .key("context")
                    .on_press(|s: &mut App| s.inspect_context(None, "")),
            );
        }
        let count = c.record.queue.len() + c.record.stashes.len();
        controls = controls
            .child(
                tool(
                    k,
                    &icons::BULLET_LIST,
                    &crate::shortcuts::with_hint(
                        s,
                        "Queue and saved drafts · Stash draft",
                        crate::shortcuts::Command::Stash,
                    ),
                    (count > 0).then(|| count.to_string()),
                    false,
                )
                .key("queue")
                .on_press(|s: &mut App| s.panel = Some(Panel::Queue)),
            )
            .child({
                tool(
                    k,
                    &icons::FORK,
                    "Session tools · Team, plan, review and related sessions",
                    None,
                    false,
                )
                .key("related")
                .on_press(|s: &mut App| s.panel = Some(Panel::Related))
            });
    }
    let controls = controls.child(
        row()
            .grow(1.)
            .center_y()
            .gap(8.)
            .justify_end()
            .child(text(hint).font(k.ty.small).color(k.c.text_faint).truncate())
            .child(actions),
    );
    centered(
        col()
            .w_full()
            .children(super::progress::view(s, open, c, k))
            .children(c.approvals.front().map(|request| {
                let toggle = key.clone();
                let mut area = col()
                    .key(format!("approval/{}", request.id))
                    .selection_group(request.prompt.needs_answer())
                    .w_full()
                    .mb(6.)
                    .padding(10.)
                    .gap(6.)
                    .radius(k.radius.lg)
                    .fill(k.c.surface_raised_base)
                    .border(1., k.c.border_weak);
                let mut header = row().w_full().center_y().gap(8.);
                header = header
                    .child(
                        text(single_line(&request.title))
                            .selectable(request.prompt.needs_answer())
                            .truncate()
                            .grow(1.)
                            .min_w(0.)
                            .font(k.ty.small_medium)
                            .color(k.c.text_base),
                    )
                    .child(action(
                        k,
                        if c.folded_approval {
                            "Review…"
                        } else {
                            "Collapse"
                        },
                        move |s| {
                            if let Some(c) = s.composers.get_mut(&toggle) {
                                c.folded_approval = !c.folded_approval;
                                if c.folded_approval {
                                    c.answer_input.focused = false;
                                }
                            }
                        },
                    ));
                area = area.child(header);
                if !c.folded_approval {
                    let max_body_h = approval_body_max_height(s, request, c, window_h);
                    area = area.child(approval(s, key, request, c, max_body_h, k));
                }
                area
            }))
            .children(c.record.code_review.as_ref().map(|review| {
                let id = review.id;
                let session = key.clone();
                let mut bar = row()
                    .w_full()
                    .center_y()
                    .gap(6.)
                    .child(action(k, review.label(), App::show_code_review))
                    .child(
                        text(review.target.clone())
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .grow(1.)
                            .min_w(0.)
                            .truncate(),
                    );
                if !c.running() {
                    bar = bar.child(action(k, "Clear review", move |s| {
                        s.clear_review(&session, id)
                    }));
                }
                bar
            }))
            .children(c.record.buffers.last().map(|buffer| {
                let restore = key.clone();
                row()
                    .w_full()
                    .px(7.)
                    .center_y()
                    .gap(8.)
                    .key("saved-buffer")
                    .child(
                        text(format!(
                            "Saved · {}",
                            buffer
                                .draft
                                .text
                                .lines()
                                .next()
                                .filter(|t| !t.is_empty())
                                .unwrap_or("Attachments")
                        ))
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .grow(1.)
                        .min_w(0.)
                        .truncate(),
                    )
                    .child(
                        action(
                            k,
                            if c.record.buffers.len() == 1 {
                                "Restore".into()
                            } else {
                                format!("Restore ({})", c.record.buffers.len())
                            },
                            move |s| s.restore_buffer_now(&restore),
                        )
                        .help("Restore now. Any current message moves to saved drafts."),
                    )
            }))
            .child(body.child(controls).key("composer")),
    )
    .pb(8.0)
}

fn suggested_prompt(k: &'static Kit, key: &SessionKey, id: uuid::Uuid, prompt: &str) -> El {
    let accept = key.clone();
    let dismiss = key.clone();
    row()
        .w_full()
        .center_y()
        .gap(4.)
        .child(
            row()
                .key("accept-follow-up")
                .center_y()
                .gap(9.)
                .grow(1.)
                .min_w(0.)
                .px(8.)
                .py(6.)
                .radius(k.radius.md)
                .fill(k.c.border_focus.alpha(0.08))
                .hover_fill(k.c.border_focus.alpha(0.16))
                .cursor(rune::Cursor::Pointer)
                .help(format!("Add to draft (Tab)\n{prompt}"))
                .on_press(move |s: &mut App| {
                    s.use_suggestion(&accept, id, true);
                })
                .child(
                    text("Suggested")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                )
                .child(
                    text(prompt)
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .grow(1.)
                        .min_w(0.)
                        .truncate(),
                )
                .child(text("Tab").font(k.ty.small).color(k.c.text_muted)),
        )
        .child(
            IconButton::new(&icons::CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .label("Dismiss suggestion")
                .help("Dismiss suggestion (Esc)")
                .on_press(move |s: &mut App| {
                    s.use_suggestion(&dismiss, id, false);
                })
                .build(k)
                .key("dismiss-follow-up"),
        )
}

fn tool(k: &Kit, glyph: &'static rune::Icon, label: &str, value: Option<String>, warn: bool) -> El {
    let ink = if warn { k.c.warning.fg } else { k.c.text_muted };
    row()
        .h(28.)
        .px(6.)
        .gap(4.)
        .center_y()
        .radius(k.radius.md)
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .cursor(rune::Cursor::Pointer)
        .hover_fill(k.c.surface_hover)
        .child(rune::icon(glyph, 16.).color(ink))
        .children(value.map(|value| text(value).font(k.ty.small_medium).color(ink)))
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn approval_body_max_height(
    s: &App,
    request: &Approval,
    composer: &crate::conversation::Composer,
    window_h: f32,
) -> f32 {
    #[cfg(target_os = "macos")]
    let terminal_h = if s.terminals.current().is_some() {
        let h = if s.terminals.height > 0. {
            s.terminals.height
        } else {
            220.
        };
        if s.terminals.max_height > 0. {
            h.min(s.terminals.max_height)
        } else {
            h.min((window_h * 0.55).max(100.))
        }
    } else {
        0.
    };
    #[cfg(not(target_os = "macos"))]
    let terminal_h = 0.;

    let mut reserved = 330. + terminal_h;
    if s.tabs.len() > 1 {
        reserved += 34.;
    }
    if s.find.is_some() {
        reserved += 40.;
    }
    if composer.show_steps {
        reserved += 120.;
    }
    if request.prompt.needs_answer() {
        reserved += 44.;
    }
    ((window_h - reserved).max(0.) * 0.75).clamp(48., 240.)
}

fn approval(
    s: &App,
    key: &SessionKey,
    request: &Approval,
    composer: &crate::conversation::Composer,
    max_body_h: f32,
    k: &'static Kit,
) -> El {
    let input = &composer.answer_input;
    let id = request.id;
    let button = |label: &str, variant, disabled, shortcut: Command, reply: fn(&str) -> Reply| {
        let target = key.clone();
        let hint = s.shortcuts.hint(shortcut);
        let mut btn = Button::new(label)
            .variant(variant)
            .disabled(disabled)
            .on_press(move |s: &mut App| {
                if let Some(c) = s.composers.get_mut(&target) {
                    let text = c.answer_text();
                    c.answer(id, reply(&text));
                }
            });
        if !hint.is_empty() {
            btn = btn.shortcut(hint).show_shortcut();
        }
        btn.build(k).key(label.to_owned())
    };
    let mut body = col().w_full().gap(8.0).key(format!("request/{id}"));
    let mut scroll_items = Vec::new();
    if matches!(request.prompt, Prompt::FileChange(_)) {
        let target = key.clone();
        let show = composer.visible_diff == Some(id);
        scroll_items.push(action(
            k,
            if show { "Hide diff" } else { "Show diff" },
            move |s| {
                if let Some(c) = s
                    .composers
                    .get_mut(&target)
                    .filter(|c| c.approvals.front().is_some_and(|p| p.id == id))
                {
                    c.visible_diff = (!show).then_some(id);
                }
            },
        ));
    }
    let detail = composer.detail(request);
    if !detail.is_empty() {
        scroll_items.push(
            text(detail)
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .selectable(true)
                .wrap_anywhere(),
        );
    }
    let mut buttons = row().w_full().gap(6.0).flex_wrap().child(button(
        "Decline",
        ButtonVariant::Outline,
        false,
        Command::DeclineApproval,
        |_| Reply::Decline,
    ));
    if request.prompt.needs_answer() {
        let target = key.clone();
        let submit = key.clone();
        let options = request.prompt.options();
        if !options.is_empty() {
            let mut choices = col().w_full().gap(6.);
            for (index, option) in options.iter().enumerate() {
                let target = key.clone();
                let label = option.label.clone();
                let mut choice = col()
                    .w_full()
                    .gap(3.)
                    .px(10.)
                    .py(7.)
                    .key(format!("answer/{id}/{index}"))
                    .role("button")
                    .label(label.clone())
                    .cursor(rune::Cursor::Pointer)
                    .border(1., k.c.border_weak)
                    .radius(k.radius.md)
                    .hover_fill(k.c.surface_hover)
                    .on_press(move |s: &mut App| {
                        if let Some(c) = s.composers.get_mut(&target) {
                            c.pick(id, &label);
                        }
                    })
                    .child(
                        text(if request.prompt.multi() {
                            let mark = if composer.answer_picks.contains(&option.label) {
                                "☑"
                            } else {
                                "☐"
                            };
                            format!("{mark}  {}", option.label)
                        } else {
                            option.label.clone()
                        })
                        .selectable(true)
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .wrap_anywhere(),
                    );
                if !option.description.trim().is_empty() && option.description != option.label {
                    choice = choice.child(
                        text(option.description.clone())
                            .selectable(true)
                            .font(k.ty.ui)
                            .color(k.c.text_muted)
                            .wrap_anywhere(),
                    );
                }
                choices = choices.child(choice);
            }
            scroll_items.push(choices);
        }
        if !scroll_items.is_empty() {
            body = body.child(
                col()
                    .w_full()
                    .max_h(max_body_h)
                    .scroll(ScrollSpec::default())
                    .gap(8.0)
                    .children(scroll_items),
            );
        }
        let form = request.prompt == Prompt::Form;
        let invalid = composer.form_answer_invalid(&request.prompt);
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
            })
            .on_submit(move |s: &mut App, _| {
                if let Some(c) = s.composers.get_mut(&submit) {
                    c.submit_answer(id);
                }
            });
        let field = if request.prompt.private() {
            field.secure()
        } else {
            field
        };
        body = body.child(field.build(k).key("answer"));
        buttons = buttons.child(button(
            "Submit",
            ButtonVariant::Contrast,
            !composer.can_submit_answer(&request.prompt),
            Command::Approve,
            |text| Reply::Answer(text.into()),
        ));
    } else {
        if !scroll_items.is_empty() {
            body = body.child(
                col()
                    .w_full()
                    .max_h(max_body_h)
                    .scroll(ScrollSpec::default())
                    .gap(8.0)
                    .children(scroll_items),
            );
        }
        let label = match request.prompt {
            Prompt::McpConfirmation => "Confirm",
            Prompt::Permissions => "Allow for turn",
            _ => "Allow once",
        };
        buttons = buttons.child(button(
            label,
            ButtonVariant::Contrast,
            false,
            Command::Approve,
            |_| Reply::Allow,
        ));
        if crate::conversation::Composer::supports_session_approval(&request.prompt) {
            buttons = buttons.child(button(
                "Allow for session",
                ButtonVariant::Outline,
                false,
                Command::ApproveSession,
                |_| Reply::Session,
            ));
        }
    }
    body.child(buttons)
}

pub fn pending<'a>(s: &'a App, open: &OpenSession) -> Option<(&'a str, &'a str, &'a str)> {
    let preview = s.composers.get(&open.key)?.preview.as_ref()?;
    let (prompt, reply) = preview.pending(open.transcript.as_ref()?);
    (!prompt.is_empty() || !reply.is_empty()).then_some((&preview.message_id, prompt, reply))
}

pub fn preview(s: &App, open: &OpenSession, k: &'static Kit) -> El {
    let Some((id, prompt, reply)) = pending(s, open) else {
        return el();
    };
    let mut parts = col().w_full();
    if !prompt.is_empty() {
        let body = text(prompt.to_owned())
            .font(k.ty.body)
            .color(k.c.text_base)
            .wrap_anywhere()
            .selectable(true);
        parts = parts.child(transcript::user_message(
            s,
            open,
            &format!("preview/{id}/prompt"),
            prompt.to_owned(),
            body,
            k,
        ));
    }
    if !reply.is_empty() {
        parts = parts.child(transcript::reply_message(
            s,
            open,
            &format!("preview/{id}/reply"),
            reply,
            k,
        ));
    }
    centered(parts).key("turn-preview")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copying_question_text_does_not_choose_an_answer() {
        let mut rt = rune::App::new(crate::spec(|| {
            let mut s = crate::demo_app(false);
            let (_, show) = crate::scenes::SCENES
                .iter()
                .find(|(name, _)| *name == "question")
                .unwrap();
            show(&mut s);
            s
        }))
        .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        let key = rt.state.selected.clone().unwrap();
        let (answer, mut response) = tokio::sync::oneshot::channel();
        let c = rt.state.composers.get_mut(&key).unwrap();
        c.approvals.front_mut().unwrap().answer = answer;
        c.answer_input = rune::TextEdit::new("My answer");
        c.answer_input.focused = true;
        for _ in 0..15 {
            rt.frame(1. / 60.);
        }

        let command = |rt: &mut rune::Runtime<App>, ch| {
            rt.key(rune::KeyEvent {
                key: Key::Command(ch),
                mods: rune::Mods {
                    cmd: true,
                    ..Default::default()
                },
            });
            rt.frame(1. / 60.);
        };
        let elements = rt.elements();
        let text_start = |text: &str| {
            let [x, y, _, h] = elements
                .iter()
                .find(|e| e.text.as_deref() == Some(text))
                .unwrap()
                .rect;
            (x + 1., y + h / 2.)
        };
        let question = "Which tests should I run before submitting the fix?";
        for text in [question, "Webhook tests"] {
            let (x, y) = text_start(text);
            rt.pointer_down(x, y);
            rt.pointer_move(x + 30., y);
            rt.pointer_up(x + 30., y);
            rt.frame(1. / 60.);
            command(&mut rt, 'c');
            let copied = clipboard.text().expect("copied part of the text");
            assert!((1..text.len()).contains(&copied.len()));
            assert!(text.starts_with(copied.as_str()));
        }
        command(&mut rt, 'a');
        command(&mut rt, 'c');
        assert_eq!(
            clipboard.text().unwrap().as_str(),
            format!(
                "Test coverage\n{question}\nWebhook tests\nCheck signatures and event delivery.\n\
                     Full suite\nInclude the integration tests."
            )
        );
        assert_eq!(rt.state.composers[&key].answer_input.text, "My answer");
        assert_eq!(
            response.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );

        let (x, y) = text_start("Webhook tests");
        let x = x + 50.;
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1. / 60.);
        assert_eq!(
            response.try_recv(),
            Ok(Reply::Answer("Webhook tests".into()))
        );
    }

    #[test]
    fn mcp_confirmation_is_clickable_without_editing_the_draft() {
        let mut rt = rune::App::new(crate::spec(|| {
            let mut s = crate::demo_app(false);
            crate::scenes::open(&mut s, "Fix flaky webhook");
            s
        }))
        .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        rt.state.insert_text(&key, "Keep this draft");
        let (answer, mut response) = tokio::sync::oneshot::channel();
        let c = rt.state.composers.get_mut(&key).unwrap();
        c.cancel = Some(tokio::sync::watch::channel(false).0);
        c.approvals.push_back(Approval {
            id: 8,
            title: "Request from cua_repl".into(),
            detail: "Allow Computer Use to use \"Översikt\"?".into(),
            prompt: Prompt::McpConfirmation,
            answer,
        });
        for _ in 0..15 {
            rt.frame(1. / 60.);
        }
        for key in ["answer", "Submit", "Allow for session"] {
            assert!(rt.presented(key).is_none());
        }
        assert!(rt.presented("Decline").is_some());
        assert_eq!(
            response.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        let [x, y, w, h] = rt.to_window(rt.presented("Confirm").unwrap().0);
        rt.pointer_down(x + w / 2., y + h / 2.);
        rt.pointer_up(x + w / 2., y + h / 2.);
        rt.frame(1. / 60.);
        assert_eq!(response.try_recv(), Ok(Reply::Allow));
        assert_eq!(rt.state.composers[&key].draft.text, "Keep this draft");
    }

    #[test]
    fn multiline_approval_title_and_long_detail_keep_buttons_clickable_in_short_viewport() {
        let title = (0..80)
            .map(|i| format!("echo line-{i} && ditto \"target/release/bundle/Interlinked.app\""))
            .collect::<Vec<_>>()
            .join("\n");
        let detail = (0..200)
            .map(|i| format!("detail row {i}: payload line for long approval body"))
            .collect::<Vec<_>>()
            .join("\n");
        for (w, h) in [(1280., 820.), (720., 480.)] {
            let mut rt = rune::App::new(crate::spec(|| {
                let mut s = crate::demo_app(false);
                crate::scenes::open(&mut s, "Fix flaky webhook");
                s
            }))
            .headless_runtime((w, h), rune::Env::new(true, 1.));
            let key = rt.state.selected.clone().unwrap();
            let (answer, mut response) = tokio::sync::oneshot::channel();
            let c = rt.state.composers.get_mut(&key).unwrap();
            c.cancel = Some(tokio::sync::watch::channel(false).0);
            c.approvals.push_back(Approval {
                id: 9,
                title: title.clone(),
                detail: detail.clone(),
                prompt: Prompt::Command,
                answer,
            });
            for _ in 0..15 {
                rt.frame(1. / 60.);
            }
            let [_, card_y, _, card_h] = rt.to_window(rt.presented("approval/9").unwrap().0);
            assert!(
                card_y >= 0. && card_y + card_h <= h,
                "approval card [{card_y}, {}] overflowed {w}x{h} viewport",
                card_y + card_h
            );
            for button in ["Decline", "Allow once", "Allow for session"] {
                let [_, by, _, bh] = rt.to_window(rt.presented(button).unwrap().0);
                assert!(
                    by >= 0. && by + bh <= h,
                    "{button} [{by}, {}] overflowed {w}x{h} viewport",
                    by + bh
                );
            }
            let [bx, by, bw, bh] = rt.to_window(rt.presented("Allow once").unwrap().0);
            rt.pointer_down(bx + bw / 2., by + bh / 2.);
            rt.pointer_up(bx + bw / 2., by + bh / 2.);
            rt.frame(1. / 60.);
            assert_eq!(response.try_recv(), Ok(Reply::Allow));
        }
    }

    #[test]
    fn long_question_keeps_answer_input_and_buttons_pinned_and_submits_on_return() {
        let mut rt = rune::App::new(crate::spec(|| {
            let mut s = crate::demo_app(false);
            crate::scenes::open(&mut s, "Fix flaky webhook");
            s
        }))
        .headless_runtime((720., 480.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        let (answer, mut response) = tokio::sync::oneshot::channel();
        let c = rt.state.composers.get_mut(&key).unwrap();
        c.cancel = Some(tokio::sync::watch::channel(false).0);
        c.approvals.push_back(Approval {
            id: 10,
            title: "Choose deployment target\nwith extra line".into(),
            detail: (0..25)
                .map(|i| format!("Context paragraph {i} explaining the deployment trade-offs."))
                .collect::<Vec<_>>()
                .join("\n"),
            prompt: Prompt::Question {
                multi: false,
                secret: false,
                id: "deploy".into(),
                options: (0..12)
                    .map(|i| crate::runner::QuestionOption {
                        label: format!("Environment {i}"),
                        description: format!("Deploy target option {i} description."),
                    })
                    .collect(),
            },
            answer,
        });
        for _ in 0..15 {
            rt.frame(1. / 60.);
        }
        for id in ["answer", "Decline", "Submit"] {
            let [_, y, _, bh] = rt.to_window(rt.presented(id).unwrap().0);
            assert!(
                y >= 0. && y + bh <= 480.,
                "{id} [{y}, {}] overflowed 720x480 viewport",
                y + bh
            );
        }
        rt.update(|s, _| {
            let c = s.composers.get_mut(&key).unwrap();
            c.answer_input = rune::TextEdit::new("staging");
            c.answer_input.focused = true;
        });
        rt.frame(1. / 60.);
        rt.key(rune::KeyEvent {
            key: Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(1. / 60.);
        assert_eq!(response.try_recv(), Ok(Reply::Answer("staging".into())));
    }

    #[test]
    fn approval_hotkeys_act_only_on_unfolded_visible_requests() {
        let mut rt = rune::App::new(crate::spec(|| {
            let mut s = crate::demo_app(false);
            crate::scenes::open(&mut s, "Fix flaky webhook");
            s
        }))
        .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        let cmd = |ch, shift| rune::KeyEvent {
            key: Key::Command(ch),
            mods: rune::Mods {
                cmd: true,
                shift,
                ..Default::default()
            },
        };
        let push = |rt: &mut rune::Runtime<App>, id, prompt, folded| {
            let (answer, response) = tokio::sync::oneshot::channel();
            rt.update(|s, _| {
                let c = s.composers.get_mut(&key).unwrap();
                c.cancel = Some(tokio::sync::watch::channel(false).0);
                c.folded_approval = folded;
                c.draft.focused = true;
                c.approvals.push_back(Approval {
                    id,
                    title: "Run check".into(),
                    detail: "cargo test".into(),
                    prompt,
                    answer,
                });
            });
            for _ in 0..5 {
                rt.frame(1. / 60.);
            }
            response
        };

        // Folded approvals are never answered blindly by hotkeys.
        let mut rx = push(&mut rt, 1, Prompt::Command, true);
        rt.key(cmd('y', false));
        rt.key(cmd('y', true));
        rt.key(cmd('d', true));
        rt.frame(1. / 60.);
        assert!(rx.try_recv().is_err());

        // Unfolding allows Cmd+Y even while the draft box is focused.
        rt.update(|s, _| s.composers.get_mut(&key).unwrap().folded_approval = false);
        rt.frame(1. / 60.);
        rt.key(cmd('y', false));
        rt.frame(1. / 60.);
        assert_eq!(rx.try_recv(), Ok(Reply::Allow));

        // Shift+Cmd+Y grants for session on Command, but is ignored for Prompt::Once.
        let mut rx = push(&mut rt, 2, Prompt::Command, false);
        rt.key(cmd('y', true));
        rt.frame(1. / 60.);
        assert_eq!(rx.try_recv(), Ok(Reply::Session));

        let mut rx = push(&mut rt, 3, Prompt::Once, false);
        rt.key(cmd('y', true));
        rt.frame(1. / 60.);
        assert!(rx.try_recv().is_err());
        rt.key(cmd('d', true));
        rt.frame(1. / 60.);
        assert_eq!(rx.try_recv(), Ok(Reply::Decline));

        // An open modal dialog suppresses approval hotkeys.
        let mut rx = push(&mut rt, 4, Prompt::Command, false);
        rt.update(|s, _| s.dialog = Some(crate::state::Dialog::Shortcuts));
        rt.frame(1. / 60.);
        rt.key(cmd('y', false));
        rt.key(cmd('d', true));
        rt.frame(1. / 60.);
        assert!(rx.try_recv().is_err());

        // Closing the dialog lets Cmd+Y submit multi-select question picks.
        rt.update(|s, _| {
            s.dialog = None;
            let c = s.composers.get_mut(&key).unwrap();
            c.approvals.clear();
        });
        let mut rx = push(
            &mut rt,
            5,
            Prompt::Question {
                multi: true,
                secret: false,
                id: "q".into(),
                options: vec![crate::runner::QuestionOption {
                    label: "Option A".into(),
                    description: String::new(),
                }],
            },
            false,
        );
        rt.key(cmd('y', false));
        rt.frame(1. / 60.);
        assert!(rx.try_recv().is_err(), "empty question cannot submit");
        rt.update(|s, _| s.composers.get_mut(&key).unwrap().pick(5, "Option A"));
        rt.frame(1. / 60.);
        rt.key(cmd('y', false));
        rt.frame(1. / 60.);
        assert_eq!(rx.try_recv(), Ok(Reply::Answer("Option A".into())));
    }
}
