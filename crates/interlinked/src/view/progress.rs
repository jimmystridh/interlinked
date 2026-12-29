use agent_history_lib::{Activity, Role, ToolCall, ToolKind, ToolStatus};
use rune::{col, icon, row, text, Cursor, El};
use rune_kit::{Kit, Spinner};
use rune_theme_opencode::icons;

use crate::conversation::{Composer, Outcome};
use crate::state::{App, OpenSession};

fn duration(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3600, seconds / 60 % 60),
    }
}

pub(crate) fn external_activity(s: &App, open: &OpenSession) -> Option<Activity> {
    let (_, owner) = s.owner(&open.key)?;
    matches!(
        owner.activity,
        Activity::Working | Activity::Waiting | Activity::Interlinked
    )
    .then_some(owner.activity)
}

fn recent_tools(open: &OpenSession) -> impl Iterator<Item = &ToolCall> {
    open.transcript
        .iter()
        .flat_map(|t| t.turns.iter().rev())
        .take_while(|t| t.role == Role::Assistant)
        .flat_map(|turn| turn.parts.iter().rev())
        .filter_map(|p| p.as_tool_call())
        .take(32)
}

fn tool_activity(call: &ToolCall) -> String {
    if let Some(cmd) = call
        .command()
        .or_else(|| (call.kind == ToolKind::Command).then(|| call.target.clone()))
    {
        let verb = if call.status == ToolStatus::Running {
            "Running"
        } else {
            "Ran"
        };
        return interlinked_host::runner::command_activity(verb, Some(&cmd));
    }
    let verb = crate::blocks::tool_verb(call);
    let target = if call.target.is_empty() {
        &call.name
    } else {
        &call.target
    };
    format!("{verb} · {target}")
}

fn current_action(c: &Composer) -> String {
    if c.disconnected {
        return "Reconnecting · Status unknown".into();
    }
    if let Some(request) = c.approvals.front().filter(|a| !a.answer.is_closed()) {
        return request.title.clone();
    }
    if c.waiting_for_agents() {
        return "Parent replied · Background work continues".into();
    }
    if c.status == "Working" {
        if let Some((_, last)) = c.steps.back() {
            if let Some((_, detail)) = last.split_once(" · ") {
                return format!("Working · Last step: {detail}");
            }
        }
    }
    c.status.clone()
}

fn agent_labels(s: &App, c: &Composer, open: &OpenSession) -> Vec<String> {
    let active = || {
        open.transcript
            .iter()
            .flat_map(|t| t.tool_calls())
            .filter(|call| {
                call.kind == ToolKind::SubAgent
                    && call.child.is_some()
                    && call.status == ToolStatus::Running
            })
    };
    let agents = s.subagents(&open.key);
    if agents.is_empty() && c.agents.is_none() && !c.disconnected {
        // A reattached worker or an external CLI may only have a live transcript.
        return active().map(|call| call.target.clone()).collect();
    }
    agents
        .into_iter()
        .map(|agent| {
            let name = if agent.name.is_empty() {
                active()
                    .find(|call| {
                        call.child
                            .as_ref()
                            .is_some_and(|child| child.id.strip_prefix("agent-") == Some(agent.id))
                    })
                    .map_or("Background agent", |call| call.target.as_str())
            } else {
                agent.name
            };
            if agent.detail.is_empty() {
                name.to_owned()
            } else {
                format!("{name} · {}", agent.detail)
            }
        })
        .collect()
}

struct Progress {
    label: String,
    elapsed: Option<String>,
    outcome: Option<Outcome>,
    waiting: bool,
    local: bool,
}

fn progress(s: &App, open: &OpenSession, c: &Composer) -> Option<Progress> {
    let native = open.transcript.as_ref().map(|t| &t.runtime);
    let work = c.record.work_time.as_ref();
    let local = c.running();
    let external = external_activity(s, open);
    if local || external.is_some() {
        let start = if local {
            work.map(|w| w.started_ms)
                .or_else(|| c.preview.as_ref().map(|p| p.started_ms))
        } else {
            native
                .filter(|n| n.duration_ms.is_none())
                .and_then(|n| n.started_ms)
        };
        let waiting = if local {
            !c.approvals.is_empty()
        } else {
            external == Some(Activity::Waiting)
        };
        let label = if let Some(request) = c.approvals.front() {
            request.prompt.notice().to_string()
        } else if waiting {
            "Waiting for input".into()
        } else if local && !c.status.is_empty() {
            current_action(c)
        } else {
            recent_tools(open)
                .find(|call| call.status == ToolStatus::Running)
                .map(tool_activity)
                .unwrap_or_else(|| "Working".into())
        };
        return Some(Progress {
            elapsed: start.map(|start| duration(s.now_ms().saturating_sub(start))),
            label,
            waiting,
            outcome: None,
            local,
        });
    }

    if !s.subagents(&open.key).is_empty() {
        return Some(Progress {
            label: "Background work continues".into(),
            elapsed: None,
            waiting: false,
            outcome: None,
            local: false,
        });
    }
    let latest = native.and_then(|n| n.started_ms);
    let saved = work
        .filter(|w| {
            latest.is_none_or(|ms| ms <= w.started_ms.saturating_add(w.finish.map_or(0, |f| f.0)))
        })
        .and_then(|w| w.finish);
    let (elapsed, outcome) = saved.or_else(|| {
        let n = native?;
        Some((
            n.duration_ms?,
            if n.stopped {
                Outcome::Stopped
            } else {
                Outcome::Completed
            },
        ))
    })?;
    let verb = match outcome {
        Outcome::Completed => "Worked for",
        Outcome::Stopped => "Stopped after",
        Outcome::Failed => "Failed after",
    };
    Some(Progress {
        label: format!("{verb} {}", duration(elapsed)),
        elapsed: None,
        outcome: Some(outcome),
        waiting: false,
        local: saved.is_some(),
    })
}

pub fn view(s: &App, open: &OpenSession, c: &Composer, k: &'static Kit) -> Option<El> {
    let state = progress(s, open, c)?;
    let agents = if state.outcome.is_none() {
        agent_labels(s, c, open)
    } else {
        Vec::new()
    };
    let indicator = match state.outcome {
        Some(Outcome::Completed) => icon(&icons::CIRCLE_CHECK, 14.).color(k.c.icon_muted),
        Some(Outcome::Stopped) => icon(&icons::CIRCLE_X, 14.).color(k.c.icon_muted),
        Some(Outcome::Failed) => icon(&icons::CIRCLE_X, 14.).color(k.c.danger.icon),
        None if state.waiting => icon(&icons::WARNING, 14.).color(k.c.warning.icon),
        None => Spinner::new().build(k).size(14., 14.),
    };
    let mut bar = row()
        .w_full()
        .center_y()
        .gap(7.)
        .h(26.)
        .px(6.)
        .radius(k.radius.md)
        .key("turn-progress")
        .child(indicator)
        .child(
            text(state.label.split_whitespace().collect::<Vec<_>>().join(" "))
                .font(k.ty.small_medium)
                .color(if state.outcome.is_some() {
                    k.c.text_muted
                } else {
                    k.c.text_base
                })
                .truncate()
                .shrink()
                .min_w(0.),
        );
    let expandable = !agents.is_empty()
        || if state.local {
            !c.steps.is_empty()
        } else {
            recent_tools(open).next().is_some()
        };
    if expandable {
        let key = open.key.clone();
        let chevron = if c.show_steps {
            &icons::CHEVRON_DOWN
        } else {
            &icons::CHEVRON_RIGHT
        };
        bar = bar
            .child(icon(chevron, 12.).color(k.c.icon_muted))
            .role("button")
            .label("Recent activity")
            .help("Show or hide recent activity")
            .cursor(Cursor::Pointer)
            .hover_fill(k.c.surface_hover)
            .on_press(move |s: &mut App| {
                if let Some(c) = s.composers.get_mut(&key) {
                    c.show_steps = !c.show_steps;
                }
            });
    }
    if state.elapsed.is_some() || !agents.is_empty() {
        bar = bar.child(rune::el().grow(1.));
        if !agents.is_empty() {
            let count = if agents.len() == 1 {
                "1 agent".into()
            } else {
                format!("{} agents", agents.len())
            };
            bar = bar.child(
                text(count)
                    .key("running-agents")
                    .font(k.ty.small_medium)
                    .color(k.c.text_base)
                    .help(agents.join("\n")),
            );
        }
        if let Some(elapsed) = state.elapsed {
            bar = bar.child(text(elapsed).font(k.ty.small_medium).color(k.c.text_muted));
        }
    }
    let mut body = col().w_full().pb(4.).child(bar);
    if expandable && c.show_steps {
        let start = if state.local {
            c.record
                .work_time
                .as_ref()
                .map(|w| w.started_ms)
                .or_else(|| c.preview.as_ref().map(|p| p.started_ms))
        } else {
            open.transcript.as_ref().and_then(|t| t.runtime.started_ms)
        };
        let mut log = col()
            .w_full()
            .max_h(205.)
            .scroll(rune::ScrollSpec::default());
        for label in agents {
            log = log.child(
                row()
                    .w_full()
                    .px(10.)
                    .py(3.)
                    .gap(7.)
                    .center_y()
                    .child(icon(&icons::TASK, 14.).color(k.c.icon_muted))
                    .child(
                        text(label)
                            .font(k.ty.small_medium)
                            .color(k.c.text_base)
                            .wrap_anywhere()
                            .shrink()
                            .min_w(0.),
                    ),
            );
        }
        let steps: Vec<_> = if state.local {
            c.steps
                .iter()
                .rev()
                .map(|(at, step)| (Some(*at), step.clone()))
                .collect()
        } else {
            recent_tools(open)
                .map(|call| (call.started_ms, tool_activity(call)))
                .collect()
        };
        for (at, step) in steps {
            let mut item = row().w_full().px(27.).py(2.).gap(8.);
            if let (Some(at), Some(start)) = (at, start) {
                item = item.child(
                    text(duration(at.saturating_sub(start)))
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                );
            }
            log = log.child(
                item.child(
                    text(step)
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap_anywhere()
                        .selectable(true)
                        .shrink()
                        .min_w(0.),
                ),
            );
        }
        body = body.child(log);
    }
    Some(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clock_uses_whole_seconds() {
        assert_eq!(duration(-500), "0s");
        assert_eq!(duration(59_999), "59s");
        assert_eq!(duration(61_000), "1m 1s");
        assert_eq!(duration(3_721_000), "1h 2m");
    }

    fn current(s: &App) -> Option<Progress> {
        let open = s.open.as_ref()?;
        progress(s, open, &s.composers[&open.key])
    }

    #[test]
    fn summary_deltas_update_one_row_and_completed_commands_keep_their_context() {
        use crate::runner::Update;
        let mut s = crate::demo_app(false);
        crate::scenes::open(&mut s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        s.insert_text(&key, "check");
        s.send_prompt(&key);
        for update in [
            "Thinking",
            "Thinking · Checking",
            "Thinking · Checking tests",
            "Running · cargo test",
            "Working",
        ] {
            s.turn_update(key.clone(), 1, Update::Working(update.into()));
        }
        let steps = &s.composers[&key].steps;
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].1, "Thinking · Checking tests");
        assert_eq!(
            current(&s).unwrap().label,
            "Working · Last step: cargo test"
        );
    }

    #[test]
    fn a_running_clock_and_its_result_follow_only_the_selected_session() {
        use crate::{runner::Update, scenes};
        let mut s = crate::demo_app(false);
        scenes::open(&mut s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        s.insert_text(&key, "check");
        s.send_prompt(&key);
        s.turn_update(key.clone(), 1, Update::Working("Reading client.rs".into()));
        s.composers
            .get_mut(&key)
            .unwrap()
            .record
            .work_time
            .as_mut()
            .unwrap()
            .started_ms -= 73_000;
        let state = current(&s).unwrap();
        assert_eq!(state.label, "Reading client.rs");
        assert_eq!(state.elapsed.as_deref(), Some("1m 13s"));
        scenes::open(&mut s, "Retry billing client");
        assert!(current(&s).is_none());
        s.turn_update(key, 1, Update::Finished(Ok(())));
        assert!(current(&s).is_none());
        scenes::open(&mut s, "Fix flaky webhook");
        assert_eq!(current(&s).unwrap().label, "Worked for 1m 13s");
    }

    #[test]
    fn resumed_codex_shows_actual_settings_and_context_without_overriding_the_cli() {
        use agent_history_lib::Harness;
        let mut s = crate::demo_app(false);
        crate::scenes::SCENES
            .iter()
            .find(|(name, _)| *name == "codex")
            .unwrap()
            .1(&mut s);
        let open = s.open.as_ref().unwrap();
        let choice = s.display_choice(open);
        assert_eq!(choice.id.slug, "gpt-6.3-astra");
        assert_eq!(choice.effort.as_deref(), Some("xhigh"));
        assert_eq!(s.choice(&open.key).model(), None);
        assert_eq!(current(&s).unwrap().label, "Worked for 6m 32s");
        let label = super::super::panels::context_label(&s, &open.key, Harness::Codex);
        assert!(!label.estimated);
        assert_eq!(label.short, "23% · 61.3k");
    }
}
