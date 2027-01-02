use super::*;
use crate::goal::{Editor, Status};

fn choice(k: &'static Kit, label: &str, selected: bool, run: impl Fn(&mut App) + 'static) -> El {
    if selected {
        action(k, format!("✓ {label}"), run).fill(k.c.surface_hover)
    } else {
        action(k, label, run)
    }
}

pub fn pull_controls(k: &'static Kit, key: SessionKey, p: &crate::pr_watch::Link) -> El {
    let id = p.id;
    let remove = key.clone();
    let mut bar = line().child(note(k, p.status()).grow(1.));
    if !p.closed() {
        bar = bar.child(action(
            k,
            if p.remaining > 0 {
                "Stop waking"
            } else {
                "Enable 5 agent wakes"
            },
            move |s| s.configure_pull(&key, id, false),
        ));
    }
    col().gap(4.).w_full().child(bar.child(action(k,"Unlink",move|s|s.configure_pull(&remove,id,true))))
        .child(note(k,"Wake on new comments, reviews, failing checks or conflicts. Requires Supervised or Read only."))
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
            .child(note(k,"Keep turns running and phones connected after quitting. Runs at login while this Mac is awake.")));
    for entry in s.catalog.entries() {
        let key = entry.key();
        for link in s.pull_links(&key) {
            let root = key.clone();
            body = body.child(
                card(k)
                    .child(
                        line()
                            .child(
                                title(
                                    k,
                                    format!("{}  #{}  ·  {}", link.repo, link.number, entry.title),
                                )
                                .grow(1.)
                                .min_w(0.),
                            )
                            .child(action(k, "Open", move |s| {
                                s.panel = None;
                                s.select(root.clone());
                            })),
                    )
                    .child(pull_controls(k, key.clone(), link)),
            );
        }
    }
    let pending = s.external.pending.iter().filter(|r| !r.expired()).count();
    let button = if pending > 0 {
        format!("Review {pending}")
    } else {
        "Manage".into()
    };
    body = body.child(
        card(k)
            .child(
                line()
                    .justify_between()
                    .child(title(k, "External agents"))
                    .child(action(k, button, App::show_external)),
            )
            .child(note(
                k,
                if s.external.enabled() {
                    "Local MCP access is on. Review prompts here before sending."
                } else {
                    "Let local MCP clients read sessions and propose work."
                },
            )),
    );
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
                && (c.running()
                    || c.record.interrupted.is_some()
                    || !c.record.queue.is_empty()
                    || c.record.goal.is_some())
        })
        .collect::<Vec<_>>();
    jobs.sort_by_key(|(key, c)| {
        (
            c.approvals.is_empty(),
            c.record.interrupted.is_none(),
            !c.running(),
            key.row_key(),
        )
    });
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
        if c.can_resume() {
            let key = key.clone();
            row = row.child(action(k, "Resume", move |s| {
                s.resume_interrupted(&key);
            }));
        }
        let status = if let Some(a) = c.approvals.front() {
            a.prompt.notice()
        } else if c.running() {
            &c.status
        } else if c.record.interrupted.is_some() {
            "Interrupted"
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
    let field = |label: &'static str,
                 edit: fn(&mut crate::native::Voice) -> &mut TextEdit,
                 value: &TextEdit| {
        col().w_full().gap(4.).child(title(k, label)).child(
            TextInput::new(value)
                .width(None)
                .label(label)
                .on_edit_opt(move |s: &mut App| Some(edit(&mut s.voice)))
                .build(k)
                .w_full()
                .key(label),
        )
    };
    if !s.voice.configuring {
        let mode = if s.voice.model.text.trim().is_empty() {
            "Apple Speech uses on-device recognition when available. Otherwise Apple may process the audio."
        } else {
            "Whisper transcribes audio locally using the selected model."
        };
        let mut voice = card(k).child(title(k, "Dictate a draft")).child(note(
            k,
            format!("{mode} Speak for up to a minute and review the draft before sending."),
        ));
        if !s.voice.hotkey.text.is_empty() {
            voice = voice.child(note(
                k,
                format!(
                    "Hold Control + Option + {} to talk while Interlinked is active.",
                    s.voice.hotkey.text.to_uppercase()
                ),
            ));
        }
        return body
            .child(
                voice.child(
                    line()
                        .child(submit(k, "Dictate", App::dictate))
                        .child(action(k, "Voice settings…", |s| {
                            s.voice.configuring = true
                        })),
                ),
            )
            .child(
                card(k).child(title(k, "Latest assistant reply")).child(
                    line()
                        .child(action(k, "Read aloud", App::read_aloud))
                        .child(action(k, "Stop reading", |s| s.silence())),
                ),
            );
    }
    body.child(action(k,"‹ Back",|s|s.voice=crate::native::Voice::load(&s.settings)))
        .child(card(k)
            .child(field("Whisper model file · blank for Apple Speech",|v|&mut v.model,&s.voice.model))
            .child(field("Vocabulary · comma-separated",|v|&mut v.words,&s.voice.words))
            .child(field("Ollama cleanup model · blank to skip",|v|&mut v.cleanup,&s.voice.cleanup))
            .child(note(k,"Cleanup sends the transcript to your Ollama server on this Mac. Choose a local model for private dictation."))
            .child(field("Hold Control + Option + letter to talk · blank to disable",|v|&mut v.hotkey,&s.voice.hotkey))
            .child(submit(k,"Save voice settings",App::save_voice)))
}
