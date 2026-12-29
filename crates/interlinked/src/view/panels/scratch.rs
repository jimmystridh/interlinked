use super::*;
use crate::scratch::Preferences;
use interlinked_host::scratch::Operation;

fn cycle<const N: usize>(current: i64, choices: [i64; N]) -> i64 {
    choices[(choices
        .iter()
        .position(|v| *v == current)
        .unwrap_or_default()
        + 1)
        % N]
}
pub(super) fn view(s: &App, k: &'static Kit) -> El {
    let p = s.scratch.prefs;
    let label = |n: i64, unit: &str| {
        if n == 0 {
            "Never".to_string()
        } else {
            format!("{n} {unit}")
        }
    };
    let mut body=col().w_full().gap(10.)
        .child(line().justify_between().child(title(k,"Archive after idle")).child(action(k,label(p.idle,"minutes"),move|s|s.scratch_settings(Preferences{idle:cycle(p.idle,[15,30,60,240,0]),..p}))))
        .child(line().justify_between().child(title(k,"Clean archived workspaces after")).child(action(k,label(p.days,"days"),move|s|s.scratch_settings(Preferences{days:cycle(p.days,[7,30,90,0]),..p}))))
        .child(line().justify_between().child(title(k,"Clean recognized bytecode caches")).child(action(k,if p.caches{"On"}else{"Off"},move|s|s.scratch_settings(Preferences{caches:!p.caches,..p}))))
        .child(note(k,"Project folders are never cleaned. Files and repositories stay until you review them. Scratch Sessions still appear in Harness history."))
        .child(line().justify_between().child(action(k,"Show archived Scratch",|s|{
            s.panel=None;s.set_scope(agent_history_lib::SessionScope::Archive);s.scratch.only=true;s.rebuild_items();
        })).child(action(k,"Refresh sizes",App::manage_scratch)));
    let mut sessions: Vec<_> = s
        .work
        .records
        .values()
        .filter_map(|r| r.scratch.as_ref())
        .collect();
    let size =
        |x: &crate::scratch::Session| x.owned.and_then(|id| s.scratch.sizes.get(&id).copied());
    sessions.sort_by_key(|x| std::cmp::Reverse((size(x), x.last)));
    let total = sessions.iter().filter_map(|x| size(x)).sum::<u64>();
    body = body.child(title(
        k,
        format!(
            "{} Sessions · {:.2} MB measured",
            sessions.len(),
            total as f64 / 1e6
        ),
    ));
    for x in sessions {
        let key = &x.key;
        let entry = s.catalog.get(key).or_else(|| s.catalog.live().get(key));
        let name = entry
            .map(|e| e.title.clone())
            .unwrap_or_else(|| format!("{} · {}", key.harness.label(), key.id));
        let status = if x.cleaned {
            "Cleaned"
        } else if x.owned.is_none() {
            "Existing project"
        } else if x.retained {
            "Files retained"
        } else if x.archived.is_some() {
            "Archived"
        } else {
            "Active"
        };
        let size_label = size(x).map(|n| format!(" · {n} bytes")).unwrap_or_default();
        let age = crate::catalog::relative_time(
            entry.map_or(x.last, |e| e.activity_ms.max(x.last)),
            s.now_ms(),
        );
        let mut buttons = line();
        if let Some(id) = x.owned {
            let path = x.cwd.clone();
            if s.scratch.busy.contains(&id) {
                buttons = buttons.child(note(k, "Checking workspace…"));
            } else if x.cleaned {
                let target = key.clone();
                buttons = buttons.child(action(k, "Recreate workspace", move |s| {
                    s.scratch_op(&target, Operation::Recover)
                }));
            } else if crate::computers::split(&path).is_none() && s.demo.is_none() {
                let target = key.clone();
                buttons = buttons
                    .child(
                        Button::new("Show in Finder")
                            .on_press(move |s: &mut App, tx: &mut Tx| {
                                if let Err(e) = tx.reveal_path(std::path::Path::new(&path)) {
                                    s.toast(
                                        "Could not reveal workspace",
                                        Some(e.to_string()),
                                        true,
                                    );
                                }
                            })
                            .build(k),
                    )
                    .child(
                        Button::new("Save files…")
                            .on_press(move |_: &mut App, tx: &mut Tx| {
                                let target = target.clone();
                                tx.open_folder(
                                    rune::FileDialogOptions {
                                        title: "Save a copy of Scratch files".into(),
                                        ..Default::default()
                                    },
                                    move |s: &mut App, result, _| {
                                        if let Ok(Some(folder)) = result {
                                            s.scratch_op(
                                                &target,
                                                Operation::Export(folder.display().to_string()),
                                            );
                                        }
                                    },
                                );
                            })
                            .build(k),
                    );
            }
        }
        let mut more = line();
        if let Some(id) = x.owned.filter(|id| {
            !s.scratch.busy.contains(id)
                && crate::computers::split(&x.cwd).is_none()
                && s.demo.is_none()
                && !s.running(key)
                && s.pairs.pair(key).is_none()
        }) {
            if x.archived.is_some() && !x.cleaned {
                if s.scratch.confirm == Some(id) {
                    let target = key.clone();
                    more = more
                        .child(note(k, "Move all workspace files to Trash?"))
                        .child(action(k, "Cancel", |s| s.scratch.confirm = None))
                        .child(action(k, "Confirm", move |s| {
                            s.scratch.confirm = None;
                            s.scratch_op(&target, Operation::Trash(target.clone()));
                        }));
                } else {
                    more = more.child(action(k, "Move files to Trash…", move |s| {
                        s.scratch.confirm = Some(id)
                    }));
                }
            } else if s.supports(key, agent_history_lib::SessionOperation::Repath)
                && !s.work.local(key)
            {
                let target = key.clone();
                more = more.child(
                    Button::new(if x.cleaned {
                        "Choose directory…"
                    } else {
                        "Move to project…"
                    })
                    .on_press(move |_: &mut App, tx: &mut Tx| {
                        let target = target.clone();
                        tx.open_folder(
                            rune::FileDialogOptions {
                                title: "Choose a project folder".into(),
                                ..Default::default()
                            },
                            move |s: &mut App, result, _| {
                                if let Ok(Some(folder)) = result {
                                    s.scratch_op(
                                        &target,
                                        Operation::Move {
                                            key: target.clone(),
                                            parent: folder.display().to_string(),
                                        },
                                    );
                                }
                            },
                        );
                    })
                    .build(k),
                );
            }
        }
        if !x.cleaned {
            let target = key.clone();
            buttons = buttons.child(action(k, "Keep permanently", move |s| {
                s.keep_scratch(&target)
            }));
        }
        body = body.child(
            card(k)
                .key(format!("scratch-{}", key.row_key()))
                .child(title(k, name))
                .child(note(k, format!("{status} · {age}{size_label}")))
                .child(note(k, x.cwd.clone()))
                .child(buttons)
                .child(more),
        );
    }
    body
}
