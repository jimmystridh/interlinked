use agent_history_lib::{Activity, Role, ToolStatus};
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

fn external_step(open: &OpenSession) -> Option<String> {
    let last = open.transcript.as_ref()?.turns.last()?;
    if last.role != Role::Assistant {
        return None;
    }
    let call = last
        .parts
        .iter()
        .rev()
        .filter_map(|p| p.as_tool_call())
        .find(|c| c.status == ToolStatus::Running)?;
    Some(format!("Using {}", call.name))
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
            c.status.clone()
        } else {
            external_step(open).unwrap_or_else(|| "Working".into())
        };
        return Some(Progress {
            elapsed: start.map(|start| duration(s.now_ms().saturating_sub(start))),
            label,
            waiting,
            outcome: None,
            local,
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
            text(state.label)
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
    let expandable = state.local && !c.steps.is_empty();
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
    if let Some(elapsed) = state.elapsed {
        bar = bar
            .child(rune::el().grow(1.))
            .child(text(elapsed).font(k.ty.small_medium).color(k.c.text_muted));
    }
    let mut body = col().w_full().pb(4.).child(bar);
    if expandable && c.show_steps {
        let start = c
            .record
            .work_time
            .as_ref()
            .map(|w| w.started_ms)
            .or_else(|| c.preview.as_ref().map(|p| p.started_ms));
        for (at, step) in c.steps.iter().rev().take(5) {
            let mut item = row().w_full().px(27.).py(2.).gap(8.);
            if let Some(start) = start {
                item = item.child(
                    text(duration(at.saturating_sub(start)))
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                );
            }
            body = body.child(
                item.child(
                    text(step.clone())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate()
                        .shrink(),
                ),
            );
        }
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
