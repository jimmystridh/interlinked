use rune::{col, icon, row, text, Cursor, El};
use rune_kit::shell::SplitView;
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Popover, TextInput,
};
use rune_theme_opencode::icons;

use super::harness_mark;
use crate::catalog::{single_line, SessionKey};
use crate::presence::Subagent;
use crate::runner::{AgentMessage, AgentStop};
use crate::state::App;

const TOGGLE: &str = "subagents-toggle";

struct Group<'a> {
    parent: &'a SessionKey,
    title: &'a str,
    agents: Vec<Subagent<'a>>,
}

fn groups(s: &App) -> Vec<Group<'_>> {
    let mut parents: Vec<_> = s.subagent_parents().collect();
    parents.sort_unstable_by_key(|key| (Some(*key) != s.selected.as_ref(), key.order_key()));
    parents.dedup();
    parents
        .into_iter()
        .filter_map(|parent| {
            let title = &s.catalog.live().get(parent)?.title;
            let agents = s.live_work(parent);
            (!agents.is_empty()).then_some(Group {
                parent,
                title,
                agents,
            })
        })
        .collect()
}

pub(super) fn view(
    s: &App,
    k: &'static Kit,
    (width, height): (f32, f32),
    shell: SplitView,
    layer: &mut Vec<El>,
) -> (SplitView, Option<El>) {
    let groups = groups(s);
    let count: usize = groups.iter().map(|group| group.agents.len()).sum();
    if count == 0 {
        return (shell, None);
    }
    let mut pane = s.agent_pane;
    let available = width - s.sidebar.shown_width();
    let chat = if s.split.other.is_some() && !s.split.stacked {
        880.
    } else {
        620.
    };
    let compact = available < chat + pane.min_width();
    if !compact {
        pane.set_width(pane.width().min(available - chat));
    }
    let tasks = groups
        .iter()
        .flat_map(|group| &group.agents)
        .filter(|a| a.task)
        .count();
    let toggle = toggle(k, count, tasks, pane.is_open(), available > 730.);
    let body = || panel(s, k, groups, count, compact);
    if compact {
        if pane.is_open() {
            Popover::new("subagents-popup")
                .anchor_key(TOGGLE)
                .label("Subagents")
                .width(292.)
                .padding(0.)
                .open(true)
                .on_close(|s: &mut App| s.agent_pane.set_open(false))
                .child(body().max_h((height - 110.).min(480.)))
                .build_overlay(k, layer);
        }
        (shell, Some(toggle))
    } else {
        let contents = if pane.is_open() { body() } else { rune::el() };
        (
            shell.inspector(&pane, |s: &mut App| &mut s.agent_pane, contents),
            Some(toggle),
        )
    }
}

fn toggle(k: &'static Kit, count: usize, tasks: usize, open: bool, roomy: bool) -> El {
    let label = if tasks > 0 && count > tasks {
        format!("{count} live")
    } else if tasks > 0 {
        if tasks == 1 {
            "1 task".into()
        } else {
            format!("{tasks} tasks")
        }
    } else if count == 1 {
        "1 agent".into()
    } else {
        format!("{count} agents")
    };
    let verb = if open { "Hide" } else { "Show" };
    let help = if tasks > 0 {
        format!("{verb} live work · {} agents, {tasks} tasks", count - tasks)
    } else {
        format!("{verb} subagents · {label} running")
    };
    row()
        .key(TOGGLE)
        .h(28.)
        .px(7.)
        .gap(4.)
        .center_y()
        .role("button")
        .label(help.clone())
        .help(help)
        .cursor(Cursor::Pointer)
        .radius(k.radius.md)
        .fill(if open {
            k.c.border_focus.alpha(0.13)
        } else {
            k.c.surface_weak
        })
        .hover_fill(k.c.surface_hover)
        .on_press(|s: &mut App| s.agent_pane.toggle())
        .child(icon(&icons::FORK, 14.).color(k.c.icon_base))
        .child(
            text(if roomy { label } else { count.to_string() })
                .font(k.ty.small_medium)
                .color(k.c.text_base),
        )
}

fn panel(s: &App, k: &'static Kit, groups: Vec<Group<'_>>, count: usize, compact: bool) -> El {
    let title = if groups.iter().flat_map(|g| &g.agents).any(|a| a.task) {
        "Live work"
    } else {
        "Subagents"
    };
    let header = row()
        .w_full()
        .h(48.)
        .pl(16.)
        .pr(10.)
        .center_y()
        .gap(6.)
        .child(text(title).font(k.ty.ui_medium).color(k.c.text_base))
        .child(text(count.to_string()).font(k.ty.ui).color(k.c.text_muted))
        .child(rune::el().grow(1.))
        .child(
            IconButton::new(&icons::CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .label("Close subagents")
                .help("Close subagents")
                .on_press(|s: &mut App| s.agent_pane.set_open(false))
                .build(k)
                .key("subagents-close"),
        );
    let mut list = col()
        .w_full()
        .min_h(0.)
        .shrink()
        .gap(16.)
        .px(10.)
        .pb(12.)
        .scroll(Default::default())
        .key("subagents-list");
    for group in groups {
        let parent = group.parent.row_key();
        let mut section = col().w_full().gap(2.).child(
            row()
                .role("button")
                .cursor(Cursor::Pointer)
                .label("Open parent Session")
                .help("Open parent Session")
                .on_press(move |s: &mut App| {
                    if compact {
                        s.agent_pane.set_open(false);
                    }
                    s.open_notification(parent.clone());
                })
                .w_full()
                .center_y()
                .gap(6.)
                .px(6.)
                .py(5.)
                .child(harness_mark(s.pairs.active(group.parent), 14., k))
                .child(
                    text(group.title.to_owned())
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted)
                        .shrink()
                        .truncate()
                        .help(group.title.to_owned()),
                ),
        );
        for agent in group.agents {
            section = section.child(agent_row(s, k, group.parent, group.title, agent, compact));
        }
        list = list.child(section);
    }
    col()
        .key("subagents-section")
        .w_full()
        .min_h(0.)
        .shrink()
        .child(header)
        .child(list)
}

fn agent_row(
    s: &App,
    k: &'static Kit,
    parent: &SessionKey,
    title: &str,
    agent: Subagent<'_>,
    compact: bool,
) -> El {
    let name = if agent.task {
        format!("Task · {}", single_line(agent.name, 160))
    } else {
        match agent.name.trim() {
            "" | "Background review" | "Background agent" => {
                let suffix = agent
                    .id
                    .get(agent.id.len().saturating_sub(6)..)
                    .unwrap_or(agent.id);
                format!("Agent · {suffix}")
            }
            name => single_line(name, 180),
        }
    };
    let detail = match agent.stop {
        Some(AgentStop::Stopping(_)) => "Stopping…".into(),
        Some(AgentStop::Unconfirmed(_)) => "Stop unconfirmed".into(),
        _ => single_line(agent.detail, 120),
    };
    let mut help = format!("{name}\n{title}");
    let mut labels = col().min_w(0.).grow(1.).gap(3.).child(
        text(name.clone())
            .font(k.ty.ui_medium)
            .color(k.c.text_base)
            .truncate(),
    );
    if !detail.is_empty() {
        help.push_str(&format!("\n{detail}"));
        labels = labels.child(
            text(detail)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        );
    }
    let target = parent.row_key();
    let role = if agent.task { "task" } else { "subagent" };
    let key = format!("{role}/{target}/{}/{}", agent.harness.badge(), agent.id);
    let inspect = agent.snapshot.is_some();
    let expanded = s.live.inspecting.as_ref() == Some(&key);
    let inspected = key.clone();
    let control = agent.stop.and_then(AgentStop::token).map(|token| {
        let parent = parent.clone();
        let retry = matches!(agent.stop, Some(AgentStop::Unconfirmed(_)));
        Button::new(if retry { "Retry" } else { "Stop" })
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .help(format!("Stop only {name}"))
            .on_press(move |s: &mut App| s.stop_subagent(&parent, token))
            .build(k)
            .key(format!("stop-{key}"))
    });
    let open = row()
        .key(key.clone())
        .role("button")
        .label(format!(
            "{} {title} · {name}",
            if inspect { "Inspect" } else { "Open" }
        ))
        .help(help)
        .grow(1.)
        .min_w(0.)
        .gap(9.)
        .px(9.)
        .py(9.)
        .center_y()
        .radius(k.radius.md)
        .cursor(Cursor::Pointer)
        .hover_fill(k.c.surface_hover)
        .on_press(move |s: &mut App| {
            if inspect {
                s.live.inspecting = (!expanded).then(|| inspected.clone());
                return;
            }
            if compact {
                s.agent_pane.set_open(false);
            }
            s.open_notification(target.clone());
            if let Some(key) = s.selected.as_ref().filter(|key| key.row_key() == target) {
                if let Some(c) = s.composers.get_mut(key) {
                    c.show_steps = true;
                }
            }
        })
        .child(rune::el().size(6., 6.).radius(3.).fill(k.c.border_focus))
        .child(labels)
        .children(
            agent
                .stop
                .is_none()
                .then(|| icon(&icons::CHEVRON_RIGHT, 13.).color(k.c.icon_faint)),
        );
    let row = row()
        .key(format!("row-{key}"))
        .w_full()
        .center_y()
        .gap(4.)
        .child(open)
        .children(control);
    if expanded && inspect {
        col()
            .w_full()
            .child(row)
            .child(inspector(s, k, parent, &agent))
    } else {
        row
    }
}

fn inspector(s: &App, k: &'static Kit, parent: &SessionKey, agent: &Subagent<'_>) -> El {
    let snapshot = agent.snapshot.unwrap();
    let caption = |value: &str| {
        text(value.to_string())
            .font(k.ty.small)
            .color(k.c.text_muted)
            .selectable(true)
            .wrap_anywhere()
    };
    let mut body = col()
        .key("live-work-inspector")
        .w_full()
        .gap(7.)
        .px(10.)
        .py(9.)
        .radius(k.radius.md)
        .fill(k.c.surface_weak)
        .child(caption(&format!(
            "{} · {}",
            agent.harness.label(),
            agent.id
        )));
    let mut lines = snapshot
        .recent
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    if !snapshot.detail.is_empty() && !lines.contains(&snapshot.detail.as_str()) {
        lines.push(&snapshot.detail);
    }
    if !lines.is_empty() {
        let mut activity = col()
            .w_full()
            .gap(6.)
            .max_h(165.)
            .scroll(Default::default())
            .key("live-work-output");
        for line in lines.into_iter().rev() {
            activity = activity.child(
                text(line.to_owned())
                    .font(k.ty.small)
                    .color(k.c.text_base)
                    .selectable(true)
                    .wrap_anywhere(),
            );
        }
        body = body.child(activity);
    }
    if agent.task {
        return if agent.stop.is_none() {
            body.child(caption(
                "This tool reports progress only. It cannot be stopped independently.",
            ))
        } else {
            body
        };
    }
    let (Some(AgentStop::Ready(_)), Some(message)) = (agent.stop, snapshot.message) else {
        return body.child(caption("This run does not accept direct messages."));
    };
    let token = match message {
        AgentMessage::Sending(_) => return body.child(caption("Sending…")),
        AgentMessage::Unconfirmed(previous) => {
            if let Some(draft) = s.live.agent_drafts.get(&previous) {
                body = body.child(caption(&draft.text));
            }
            return body.child(caption(
                "Delivery unconfirmed. Check the Session before continuing.",
            ));
        }
        AgentMessage::Accepted(_, token) => {
            body = body.child(caption("Message accepted"));
            token
        }
        AgentMessage::Ready(token) => token,
    };
    if s.live.sending_to.contains(&token) {
        return body.child(caption("Sending…"));
    }
    let target = parent.clone();
    let draft = rune::TextEdit::default();
    let draft = s.live.agent_drafts.get(&token).unwrap_or(&draft);
    let field = TextInput::new(draft)
        .width(None)
        .label("Direct message")
        .placeholder("Message this agent")
        .on_edit_opt(move |s: &mut App| Some(s.live.agent_drafts.entry(token).or_default()))
        .on_submit(move |s: &mut App, _| s.message_subagent(&target, token))
        .build(k)
        .key(format!("agent-message-{token}"));
    let target = parent.clone();
    body.child(field).child(
        Button::new("Send to agent")
            .control_size(ControlSize::Small)
            .disabled(draft.text.trim().is_empty())
            .on_press(move |s: &mut App| s.message_subagent(&target, token))
            .build(k)
            .key("agent-send"),
    )
}
