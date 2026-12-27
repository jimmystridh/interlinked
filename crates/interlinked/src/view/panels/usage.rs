use super::*;
use crate::dashboard::{count, Group, Page};

fn choice(k: &'static Kit, label: &str, selected: bool, run: impl Fn(&mut App) + 'static) -> El {
    if selected {
        action(k, format!("✓ {label}"), run).border(1., k.c.border_weak)
    } else {
        action(k, label, run)
    }
}

pub fn view(s: &App, k: &'static Kit) -> El {
    let d = &s.dashboard;
    let mut body = col().w_full().gap(12.).child(
        line()
            .child(choice(k, "Overview", d.page == Page::Overview, |s| {
                s.dashboard.page = Page::Overview
            }))
            .child(choice(
                k,
                "Limits",
                d.page == Page::Limits,
                App::check_limits,
            ))
            .child(choice(k, "Model prices", d.page == Page::Rates, |s| {
                s.dashboard.page = Page::Rates
            }))
            .child(rune::el().grow(1.))
            .child(action(k, "Accounts", App::show_providers)),
    );
    match d.page {
        Page::Overview => body = body.child(overview(s, k)),
        Page::Rates => body = body.child(rates(s, k)),
        Page::Limits => {
            body=body.child(note(k,"Matching accounts across connected computers count once. Each window shows the highest reported usage."));
            if d.checking != 0 {
                body = body.child(note(k, format!("Checking {} computers…", d.checking)));
            } else if s.demo.is_none() {
                body = body.child(line().child(action(k, "Refresh limits", App::check_limits)));
            } else {
                body = body.child(note(k, "Account checks are off in the demo."));
            }
            for (name, pool) in d.pools() {
                let mut row = card(k)
                    .child(title(k, name))
                    .child(note(k, pool.hosts.join(" · ")));
                for limit in pool.limits.values() {
                    let time = limit
                        .reset
                        .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
                        .map(|d| {
                            format!(
                                " · resets {}",
                                d.with_timezone(&chrono::Local).format("%a %H:%M")
                            )
                        })
                        .unwrap_or_default();
                    row = row.child(
                        line()
                            .justify_between()
                            .child(title(k, &limit.label))
                            .child(note(k, format!("{:.0}% used{time}", limit.used))),
                    );
                }
                body = body.child(row)
            }
            for error in &d.limit_errors {
                body = body.child(note(k, error));
            }
        }
    }
    body
}

fn rates(s: &App, k: &'static Kit) -> El {
    let d = &s.dashboard;
    let mut body = col().gap(12.).w_full();
    let mut table=card(k).child(title(k,"Reference prices")).child(note(k,"Download the public LiteLLM model table from GitHub. No session data is sent. The last download stays in this profile."));
    if let Some(date) = &d.updated {
        table = table.child(note(k, format!("Updated {date}")));
    }
    if s.demo.is_none() {
        table = table.child(line().child(action(
            k,
            if d.downloading {
                "Updating…"
            } else {
                "Update reference prices"
            },
            App::download_rates,
        )));
    }
    body = body.child(table);
    let mut edit = card(k)
        .child(title(k, "Custom prices · USD per million tokens"))
        .child(note(
            k,
            "Overrides the reference price for an exact model ID.",
        ))
        .child(
            TextInput::new(&d.model)
                .label("Model ID")
                .placeholder("Model ID")
                .on_edit(|s: &mut App| &mut s.dashboard.model)
                .build(k),
        );
    let mut fields = line();
    for (i, label) in ["Input", "Output", "Cached"].into_iter().enumerate() {
        fields = fields.child(
            col().grow(1.).child(
                TextInput::new(&d.rates[i])
                    .label(label)
                    .placeholder("0.00")
                    .on_edit(move |s: &mut App| &mut s.dashboard.rates[i])
                    .build(k),
            ),
        );
    }
    let mut controls = line().child(submit(k, "Save", |s| s.save_rate(false)));
    if d.custom.contains_key(d.model.text.trim()) {
        controls = controls.child(action(k, "Remove override", |s| s.save_rate(true)));
    }
    if let Some(message) = &d.error {
        edit = edit.child(note(k, message));
    }
    body = body.child(edit.child(fields).child(controls));
    let models = d
        .samples
        .values()
        .flatten()
        .filter_map(|s| s.model.as_deref())
        .chain(d.custom.keys().map(String::as_str))
        .collect::<std::collections::BTreeSet<_>>();
    for model in models {
        let name = model.to_owned();
        let kind = if d.custom.contains_key(model) {
            "Custom"
        } else {
            "Reference"
        };
        let price = d
            .price(model)
            .map(|p| {
                format!(
                    "{kind}  ·  ${:.3} / ${:.3} / ${:.3}",
                    p.input, p.output, p.cached
                )
            })
            .unwrap_or_else(|| "Unpriced".into());
        body = body.child(
            line()
                .child(col().grow(1.).child(title(k, model)).child(note(k, price)))
                .child(action(k, "Edit", move |s| s.dashboard.edit(name.clone()))),
        );
    }
    body
}

fn overview(s: &App, k: &'static Kit) -> El {
    let d = &s.dashboard;
    let report = d.report(s.now_ms());
    let mut range = line();
    for (n, label) in [(7, "7 days"), (30, "30 days"), (0, "All time")] {
        range = range.child(choice(k, label, d.days == n, move |s| s.dashboard.days = n));
    }
    range = range.child(rune::el().grow(1.));
    if d.loading == 0 {
        range = range.child(action(k, "Refresh", App::show_dashboard));
    }
    let mut body = col().w_full().gap(7.).child(range);
    if d.loading > 0 {
        body = body.child(note(
            k,
            format!("Reading history · {} remaining", d.loading),
        ));
    }
    for error in &d.errors {
        body = body.child(note(k, error));
    }
    if d.samples.len() > 1 {
        let mut scope = line().child(choice(k, "All computers", d.host.is_none(), |s| {
            s.dashboard.host = None
        }));
        for host in d.samples.keys() {
            let name = host.clone();
            scope = scope.child(choice(k, host, d.host.as_ref() == Some(host), move |s| {
                s.dashboard.host = Some(name.clone())
            }));
        }
        body = body.child(scope);
    }
    let total = &report.total;
    let heading = if total.estimated > 0 {
        format!(
            "≈ ${:.2}  ·  {} of {} sessions priced",
            total.cost, total.estimated, total.measured
        )
    } else {
        "No priced sessions".into()
    };
    body = body.child(
        card(k)
            .child(
                line()
                    .justify_between()
                    .child(title(k, format!("{} tokens", compact(count(total.tokens)))))
                    .child(note(
                        k,
                        format!(
                            "{} sessions · {} unavailable",
                            total.measured, report.skipped
                        ),
                    )),
            )
            .child(note(k, super::super::usage_line(total.tokens)))
            .child(
                line()
                    .justify_between()
                    .child(title(k, heading))
                    .child(action(k, "Edit prices", |s| s.dashboard.page = Page::Rates)),
            ),
    );
    let mut by = line();
    for (group, label) in [
        (Group::Harness, "Harness"),
        (Group::Model, "Model"),
        (Group::Project, "Project"),
        (Group::Computer, "Computer"),
        (Group::Day, "Day"),
    ] {
        by = by.child(choice(k, label, d.grouping == group, move |s| {
            s.dashboard.grouping = group
        }));
    }
    body = body.child(by);
    if report.groups.is_empty() && d.loading == 0 {
        body = body.child(note(k, "No recorded token counts in this period."));
    }
    let mut bars: Vec<_> = report
        .groups
        .iter()
        .take(8)
        .map(|(name, u)| {
            (
                name.rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(name)
                    .chars()
                    .take(20)
                    .collect::<String>(),
                count(u.tokens),
            )
        })
        .collect();
    if d.grouping == Group::Day {
        bars.reverse();
    }
    let chart = serde_json::json!({"title":"Recorded tokens","bars":bars});
    if let Some(chart) = crate::visual::chart(&chart.to_string(), k) {
        body = body.child(chart);
    }
    for (name, group) in report.groups.iter().take(50) {
        let cost = if group.estimated == 0 {
            "—".into()
        } else {
            format!("≈ ${:.2}", group.cost)
        };
        body = body.child(
            line()
                .justify_between()
                .child(
                    col()
                        .grow(1.)
                        .child(title(k, name))
                        .child(note(k, super::super::usage_line(group.tokens))),
                )
                .child(note(k, cost)),
        );
    }
    if report.groups.len() > 50 {
        body = body.child(note(k, "Showing the first 50 groups."));
    }
    body.child(note(
        k,
        "Whole sessions by last activity · Estimated at standard token rates",
    ))
}
