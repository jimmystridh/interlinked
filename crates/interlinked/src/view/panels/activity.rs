use super::*;
use crate::{
    dashboard::count,
    goal::{Editor, Status},
};

fn choice(k: &'static Kit, label: &str, selected: bool, run: impl Fn(&mut App) + 'static) -> El {
    if selected {
        action(k, format!("✓ {label}"), run).fill(k.c.surface_hover)
    } else {
        action(k, label, run)
    }
}

pub fn overview(s: &App, k: &'static Kit) -> El {
    let mut body=col().w_full().gap(12.)
        .child(line()
            .child(submit(k,"Usage dashboard",App::show_dashboard))
            .child(action(k,"Session goal",|s|s.edit_goal("")))
            .child(action(k,"Voice",App::show_voice))
            .child(action(k,"Jira Cloud",|s|s.show_jira("")))
        )
        .child(card(k)
            .child(line().justify_between()
                .child(title(k,"Background service"))
                .child(action(k,if s.service.configuring {"Updating…"}else if s.service.background {"Turn off"} else {"Turn on"}, App::toggle_background)))
            .child(line().justify_between().child(title(k,"Mac notifications")).child(action(k,if s.service.requesting {"Waiting…"} else if s.service.alerts {"Disable alerts"} else {"Enable alerts"}, App::toggle_alerts)))
            .child(note(k,"Keep turns and T3 Remote available after quitting. Runs at login while this Mac is awake.")));
    let mut external = s
        .live
        .owners
        .iter()
        .filter_map(|(key, owner)| {
            let root = s.pairs.root(key);
            if s.running(root) {
                return None;
            }
            let entry = s.catalog.get(root)?;
            Some((entry, key, *owner))
        })
        .collect::<Vec<_>>();
    external.sort_by_key(|(e, _, _)| std::cmp::Reverse(e.activity_ms));
    if !external.is_empty() {
        body = body.child(title(k, "Open elsewhere"));
        for (entry, key, owner) in external {
            let source = entry
                .meta
                .path
                .as_deref()
                .and_then(crate::computers::split)
                .map_or("This Mac", |(host, _)| host);
            let root = entry.key();
            let watch = key.clone();
            let label = if s.live.watching.contains(&watch) {
                "Cancel alert"
            } else {
                "Notify when free"
            };
            body = body.child(
                card(k).child(title(k, entry.title.clone())).child(
                    line()
                        .child(note(k, format!("{} · {source}", owner.label(key.harness))))
                        .child(action(k, label, move |s| s.toggle_watch(&watch)))
                        .child(action(k, "Open", move |s| {
                            s.panel = None;
                            s.select(root.clone());
                        })),
                ),
            );
        }
    }
    let mut jobs = s
        .composers
        .iter()
        .filter(|(key, c)| {
            s.computers.reachable(key)
                && (c.running() || !c.record.queue.is_empty() || c.record.goal.is_some())
        })
        .collect::<Vec<_>>();
    jobs.sort_by_key(|(key, c)| (c.approvals.is_empty(), !c.running(), key.row_key()));
    body = body.child(title(k, "Sessions"));
    if jobs.is_empty() {
        return body.child(note(k, "No active turns, queues or goals."));
    }
    for (key, c) in jobs {
        let session = s
            .catalog
            .get(key)
            .map(|e| e.title.clone())
            .unwrap_or_else(|| key.id.clone());
        let target = key.clone();
        let mut row = line().justify_between().child(title(k, session));
        if s.catalog.get(key).is_some() {
            row = row.child(action(k, "Open", move |s| {
                s.panel = None;
                s.select(target.clone());
            }));
        }
        if c.running() {
            let key = key.clone();
            row = row.child(action(k, "Stop", move |s| {
                if let Some(c) = s.composers.get_mut(&key) {
                    c.stop();
                }
            }));
        }
        let status = if !c.approvals.is_empty() {
            "Approval needed"
        } else if c.running() {
            &c.status
        } else if c.paused {
            "Paused"
        } else {
            "Idle"
        };
        let mut session = card(k).child(row).child(note(
            k,
            format!("{status}  ·  {} queued", c.record.queue.len()),
        ));
        if let Some(goal) = &c.record.goal {
            session = session.child(note(k, format!("{}  ·  {}", goal.label(), goal.objective)));
        }
        body = body.child(session);
    }
    body
}

pub fn goal(s: &App, k: &'static Kit, edit: &Editor) -> El {
    let key = edit.key.clone();
    let mut body = col().w_full().gap(12.);
    let Some(c) = s.composers.get(&key) else {
        return body.child(note(k, "Reopen this session."));
    };
    let current = c.record.goal.as_ref();
    if let Some(goal) = current {
        let mut summary = card(k)
            .child(title(k, goal.label()))
            .child(note(k, &goal.objective));
        if goal.status == Status::Active {
            return body.child(summary.child(action(k, "Pause goal", move |s| s.pause_goal(&key))));
        }
        if c.running() {
            return body.child(summary.child(note(k, "Waiting for the current turn to finish.")));
        }
        summary = summary.child(action(k, "Clear goal", move |s| s.clear_goal(&key)));
        body = body.child(summary);
        if goal.status == Status::Complete {
            return body;
        }
    } else {
        body = body.child(
            TextInput::new(&edit.text)
                .label("Objective")
                .placeholder("Fix the failing tests and verify the build")
                .on_edit_opt(|s: &mut App| match &mut s.panel {
                    Some(Panel::Goal(g)) => Some(&mut g.text),
                    _ => None,
                })
                .build(k),
        );
    }
    if current.is_none_or(|g| g.used >= g.limit) {
        let mut controls = line().child(title(
            k,
            if current.is_some() {
                "Additional turns"
            } else {
                "Turn budget"
            },
        ));
        for n in [1, 3, 5, 10] {
            controls = controls.child(choice(k, &n.to_string(), edit.turns == n, move |s| {
                if let Some(Panel::Goal(g)) = &mut s.panel {
                    g.turns = n;
                }
            }));
        }
        body = body.child(controls);
    }
    body=body.child(note(k,"Uses this session’s model and permissions. Only an explicit continue reply starts another turn. A stop, error, queued message or restart pauses the goal."));
    if c.running() || !c.record.queue.is_empty() {
        return body.child(note(k, "Finish the current turn and queue first."));
    }
    if current.is_none() && edit.text.text.trim().is_empty() {
        return body;
    }
    body.child(
        line()
            .justify_between()
            .child(action(k, "Cancel", |s| s.panel = None))
            .child(submit(
                k,
                if current.is_some() {
                    "Resume goal"
                } else {
                    "Start goal"
                },
                App::start_goal,
            )),
    )
}

pub fn usage(s: &App, k: &'static Kit) -> El {
    let d = &s.dashboard;
    let report = d.report(s.now_ms());
    let mut range = line();
    for (n, label) in [(7, "7 days"), (30, "30 days"), (0, "All time")] {
        range = range.child(choice(k, label, d.days == n, move |s| s.dashboard.days = n));
    }
    range =
        range
            .child(rune::el().grow(1.))
            .child(action(k, "Account limits", App::show_providers));
    if !d.loading {
        range = range.child(action(k, "Refresh", App::show_dashboard))
    }
    let mut body = col().w_full().gap(12.).child(range);
    if d.loading {
        body = body.child(note(
            k,
            format!("Reading local history… {} sessions", d.samples.len()),
        ));
    }
    body = body.child(
        card(k)
            .child(
                line()
                    .justify_between()
                    .child(title(k, format!("{} tokens", compact(count(report.total)))))
                    .child(note(
                        k,
                        format!(
                            "{} sessions · {} unavailable",
                            report.measured, report.skipped
                        ),
                    )),
            )
            .child(note(k, super::super::usage_line(report.total))),
    );
    let groups = report.groups;
    body = body.child(
        line()
            .child(choice(k, "By provider", !d.by_project, |s| {
                s.dashboard.by_project = false
            }))
            .child(choice(k, "By project", d.by_project, |s| {
                s.dashboard.by_project = true
            })),
    );
    if groups.is_empty() && !d.loading {
        body = body.child(note(k, "No recorded token counts in this period."))
    }
    let bars: Vec<_> = groups
        .iter()
        .take(8)
        .map(|(name, u)| {
            let label = name
                .rsplit('/')
                .next()
                .unwrap_or(name)
                .chars()
                .take(20)
                .collect::<String>();
            (label, count(*u))
        })
        .collect();
    let chart = serde_json::json!({"title":"Recorded tokens","bars":bars});
    if let Some(chart) = crate::visual::chart(&chart.to_string(), k) {
        body = body.child(chart);
    }
    body=body.child(note(k,"Includes live and archived sessions. The date filter uses last activity and counts the entire session. Missing token counts are excluded."));
    for (name, tokens) in groups.iter().take(30) {
        body = body.child(
            line()
                .justify_between()
                .child(title(k, name))
                .child(note(k, super::super::usage_line(*tokens))),
        );
    }
    if groups.len() > 30 {
        body = body.child(note(k, "Showing the 30 largest groups."))
    }
    body
}

pub fn voice(s: &App, k: &'static Kit) -> El {
    let mut body = col().w_full().gap(12.);
    if let Some(error) = &s.voice.error {
        body = body.child(note(k, error));
    }
    if let Some(r) = &s.voice.recording {
        return body
            .child(
                card(k)
                    .child(title(k, &r.status))
                    .child(note(k, &r.partial)),
            )
            .child(
                line()
                    .justify_between()
                    .child(action(k, "Cancel", |s| s.stop_voice(true)))
                    .child(submit(k, "Finish dictation", |s| s.stop_voice(false))),
            );
    }
    body.child(card(k).child(title(k,"Dictate a draft"))
        .child(note(k,"Speak for up to one minute, then review the draft before sending. Speech recognition runs on this Mac when available. Otherwise Apple may process the audio."))
        .child(line().child(submit(k,"Dictate",App::dictate))))
        .child(card(k).child(title(k,"Latest assistant reply"))
            .child(line().child(action(k,"Read aloud",App::read_aloud))
                .child(action(k,"Stop reading",|s|s.silence()))))
}
