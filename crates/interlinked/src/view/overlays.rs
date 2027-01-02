//! The search palette, dialogs, find bar and toasts.

use interlinked_host::source::trees::Layout;
use rune::{col, row, text, Cursor, El, Key, KeyEvent, Tx};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Dialog as KitDialog, Kit, Progress,
    SegmentedControl, Switch, TextInput, Toast,
};
use rune_theme_opencode::icons;

use crate::catalog::relative_time;
use crate::labeling::PaletteQuery;
use crate::semantic::{megabytes, SemanticView};
use crate::state::{App, Dialog, IndexStatus, Theme};
use crate::view::{harness_mark, labels};
use agent_history_lib::Terminal;

const PALETTE_ROWS: usize = 40;

pub fn palette(s: &App, k: &'static Kit, layer: &mut Vec<El>) {
    let Some(palette) = &s.palette else { return };
    let similar_title = palette
        .similar_to
        .as_ref()
        .and_then(|key| s.catalog.get(key))
        .map(|entry| entry.title.clone());
    let placeholder = match &similar_title {
        Some(_) => "Type to search instead".to_string(),
        None if s.semantic.is_on() => {
            "Search by words or meaning; \"quotes\" for exact words; label: narrows".to_string()
        }
        None => "Search titles, projects and transcripts; label: narrows".to_string(),
    };
    let input = TextInput::new(&palette.edit)
        .placeholder(placeholder)
        .leading_icon(&icons::MAGNIFYING_GLASS)
        .large()
        .plain()
        .on_edit_opt(|s: &mut App| s.palette.as_mut().map(|p| &mut p.edit))
        .on_change(|s: &mut App, _| s.update_palette())
        .on_key(palette_key)
        .on_submit(|s: &mut App, tx: &mut Tx| {
            if let Some(name) = s
                .palette
                .as_ref()
                .and_then(|p| p.suggestions.first().cloned())
            {
                s.complete_palette_label(&name);
                return;
            }
            let index = s.palette.as_ref().map_or(0, |p| p.selected);
            open_hit(s, index, tx);
        })
        .build(k)
        .key("palette-input");
    let suggestions: Vec<El> = palette
        .suggestions
        .iter()
        .filter_map(|name| {
            let label = s.labels.label(name)?;
            let name = name.clone();
            Some(
                row()
                    .key(format!("palette-label/{name}"))
                    .w_full()
                    .h(30.0)
                    .px(12.0)
                    .gap(10.0)
                    .center_y()
                    .radius(k.radius.md)
                    .hover_fill(k.c.surface_hover)
                    .cursor(Cursor::Pointer)
                    .role("option")
                    .label(format!("label:{name}"))
                    .on_press(move |s: &mut App| s.complete_palette_label(&name))
                    .child(labels::dot(label.color, 8.0, k))
                    .child(
                        text(format!("label:{}", label.name))
                            .font(k.ty.ui)
                            .color(k.c.text_base)
                            .grow(1.0),
                    )
                    .child(
                        text(s.label_count(&label.name).to_string())
                            .font(k.ty.small)
                            .color(k.c.text_faint),
                    ),
            )
        })
        .collect();
    let narrowing: Vec<El> = PaletteQuery::parse(&palette.edit.text)
        .labels
        .iter()
        .filter_map(|name| s.labels.label(name))
        .map(|label| labels::chip(label, None, k))
        .collect();
    let rows: Vec<El> = palette
        .hits
        .iter()
        .take(PALETTE_ROWS)
        .enumerate()
        .filter_map(|(i, hit)| {
            let entry = s.catalog.get(&hit.key)?;
            let selected = i == palette.selected;
            let mut body = col()
                .gap(2.0)
                .shrink()
                .child(
                    text(entry.title.clone())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(
                    text(format!(
                        "{} · {}",
                        entry.project.name(),
                        relative_time(entry.activity_ms, s.now_ms())
                    ))
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .truncate(),
                );
            if let Some((snippet, matches)) = &hit.snippet {
                body = body.child(highlighted(snippet, matches, k));
            }
            let similar_tag = (hit.by_meaning && palette.similar_to.is_none()).then(|| {
                Badge::new("Similar")
                    .variant(BadgeVariant::Subtle)
                    .build(k)
                    .key(format!("palette-similar/{}", hit.key.row_key()))
                    .mt(2.0)
            });
            Some(
                row()
                    .key(format!("palette-hit/{}", hit.key.row_key()))
                    .w_full()
                    .px(12.0)
                    .py(8.0)
                    .gap(10.0)
                    .radius(k.radius.md)
                    .fill(if selected {
                        k.c.surface_raised_hover
                    } else {
                        rune::Color::TRANSPARENT
                    })
                    .hover_fill(k.c.surface_hover)
                    .cursor(Cursor::Pointer)
                    .role("option")
                    .on_press(move |s: &mut App, tx: &mut Tx| open_hit(s, i, tx))
                    .child(harness_mark(s.pairs.active(&hit.key), 16.0, k).mt(2.0))
                    .child(body.grow(1.0))
                    .children(similar_tag),
            )
        })
        .collect();
    let query_len = palette.edit.text.trim().chars().count();
    let status = match &s.index {
        _ if query_len == 0 && similar_title.is_some() => format!(
            "{} sessions similar in meaning to “{}”",
            palette.hits.len(),
            similar_title.as_deref().unwrap_or_default()
        ),
        _ if query_len > 0 && query_len < 3 && !s.semantic.is_on() => {
            "Type three characters to search transcripts".to_string()
        }
        IndexStatus::Starting => "Preparing transcript search…".to_string(),
        IndexStatus::Building(progress) => format!(
            "Indexing transcripts: {} of {}",
            progress.done, progress.total
        ),
        IndexStatus::Ready => format!("{} results", palette.hits.len()),
        IndexStatus::Failed(error) => format!("Transcript search unavailable: {error}"),
    };
    let status = match &s.semantic {
        SemanticView::Embedding { done, total } if *total > 0 && query_len > 0 => {
            format!("{status} · meaning search covers {done} of {total} new sessions so far")
        }
        _ => status,
    };
    let status = match palette.scanned {
        Some((scanned, total)) if scanned < total => {
            format!("{status} · reading tool output {scanned} of {total}")
        }
        Some((_, total)) => format!("{status} · read tool output of {total} sessions"),
        None => status,
    };
    let list = if rows.is_empty() {
        col().w_full().py(24.0).items_center().child(
            text(if similar_title.is_some() && query_len == 0 {
                "No similar sessions yet"
            } else {
                "No matching sessions"
            })
            .font(k.ty.ui)
            .color(k.c.text_faint),
        )
    } else {
        col()
            .key("palette-results")
            .w_full()
            .max_h(420.0)
            .scroll(Default::default())
            .px(6.0)
            .gap(2.0)
            .children(rows)
    };
    KitDialog::new("palette", "Search sessions")
        .header(false)
        .width(640.0)
        .fit()
        .body_padded(false)
        .open(true)
        .on_close(|s: &mut App| s.palette = None)
        .child(
            col()
                .w_full()
                .child(col().w_full().px(10.0).pt(10.0).pb(6.0).child(input))
                .children((!narrowing.is_empty()).then(|| {
                    row()
                        .key("palette-labels")
                        .w_full()
                        .px(16.0)
                        .pb(6.0)
                        .gap(6.0)
                        .center_y()
                        .child(text("Labelled").font(k.ty.small).color(k.c.text_faint))
                        .children(narrowing)
                }))
                .children((!suggestions.is_empty()).then(|| {
                    col()
                        .key("palette-suggestions")
                        .w_full()
                        .px(6.0)
                        .pb(6.0)
                        .gap(1.0)
                        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_weak)
                        .children(suggestions)
                })),
        )
        .child(list)
        .child(
            row()
                .w_full()
                .px(16.0)
                .py(8.0)
                .child(text(status).font(k.ty.small).color(k.c.text_faint)),
        )
        .build(k, layer);
}

fn palette_key(s: &mut App, event: &KeyEvent, _: &mut Tx) -> bool {
    let Some(palette) = &mut s.palette else {
        return false;
    };
    let count = palette.hits.len().min(PALETTE_ROWS);
    if event.key == Key::Tab {
        if let Some(name) = palette.suggestions.first().cloned() {
            s.complete_palette_label(&name);
            return true;
        }
    }
    let Some(palette) = &mut s.palette else {
        return false;
    };
    match event.key {
        Key::Down if count > 0 => {
            palette.selected = (palette.selected + 1) % count;
            true
        }
        Key::Up if count > 0 => {
            palette.selected = (palette.selected + count - 1) % count;
            true
        }
        _ => false,
    }
}

fn open_hit(s: &mut App, index: usize, tx: &mut Tx) {
    if let Some(key) = s.pick_palette(index) {
        tx.scroll_into_view(key.row_key());
    }
}

fn highlighted(snippet: &str, matches: &[std::ops::Range<usize>], k: &Kit) -> El {
    let mut pieces = row().shrink().pt(2.0);
    let mut at = 0;
    let flat: String = snippet.replace('\n', " ");
    for range in matches.iter().filter(|r| {
        r.end <= flat.len() && flat.is_char_boundary(r.start) && flat.is_char_boundary(r.end)
    }) {
        if range.start < at {
            continue;
        }
        if range.start > at {
            pieces = pieces.child(
                text(flat[at..range.start].to_string())
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            );
        }
        pieces = pieces.child(
            text(flat[range.clone()].to_string())
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .fill(k.c.surface_raised_hover)
                .radius(2.0),
        );
        at = range.end;
    }
    if at < flat.len() {
        pieces = pieces.child(
            text(flat[at..].to_string())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        );
    }
    pieces.clip_soft(0.0)
}

pub fn dialog(s: &App, k: &'static Kit, layer: &mut Vec<El>) {
    let Some(dialog) = &s.dialog else { return };
    match dialog {
        Dialog::Group { edit, .. } => text_dialog(
            k,
            layer,
            "group",
            "Session group",
            Some("Enter a new name or join an existing group."),
            edit,
            "Group",
        ),
        Dialog::Rename { key, edit } => {
            let note = s
                .rename_waits(key)
                .then_some("Will be applied once the session settles.");
            text_dialog(k, layer, "rename", "Rename session", note, edit, "Rename")
        }
        Dialog::Repath {
            edit,
            checking,
            error,
            ..
        } => {
            let input = TextInput::new(edit)
                .label("Working directory")
                .placeholder("~/code/project")
                .width(None)
                .on_edit_opt(|s: &mut App| match &mut s.dialog {
                    Some(Dialog::Repath { edit, .. }) => Some(edit),
                    _ => None,
                })
                .on_change(|s: &mut App, _| {
                    if let Some(Dialog::Repath {
                        checking, error, ..
                    }) = &mut s.dialog
                    {
                        *checking = None;
                        *error = None;
                    }
                })
                .on_submit(|s: &mut App, _| crate::actions::submit_dialog(s))
                .build(k)
                .grow(1.)
                .key("repath-input");
            let choose = Button::new("Choose…")
                .variant(ButtonVariant::Outline)
                .disabled(s.demo.is_some() || checking.is_some())
                .on_press(|s: &mut App, tx: &mut Tx| {
                    if s.demo.is_none() {
                        choose_directory(s, tx);
                    }
                })
                .build(k)
                .key("repath-choose");
            let body = col()
                .w_full()
                .gap(8.)
                .child(row().w_full().center_y().gap(8.).child(input).child(choose))
                .children(error.as_ref().map(|message| {
                    text(message.clone())
                        .font(k.ty.small)
                        .color(k.c.danger.fg)
                        .wrap_anywhere()
                        .key("repath-error")
                }));
            let dialog = KitDialog::new("repath", "Change working directory")
                .description("This session will continue in the new folder. Project files stay where they are.")
                .width(540.);
            let action = if checking.is_some() {
                "Checking…"
            } else {
                "Change directory"
            };
            input_dialog(
                k,
                layer,
                dialog,
                body,
                action,
                checking.is_some() || edit.text.trim().is_empty(),
            );
        }
        Dialog::Settings(form) => settings_dialog(s, form, k, layer),
        Dialog::Shortcuts => shortcuts_dialog(s, k, layer),
    }
}

fn key_cap(glyph: &str, k: &'static Kit) -> El {
    text(glyph.to_string())
        .font(k.ty.small_medium)
        .color(k.c.text_base)
        .fill(k.c.surface_hover)
        .border(1.0, k.c.border_base)
        .radius(4.0)
        .px(6.0)
        .py(1.0)
}

fn shortcut_row(description: &str, keys: Vec<El>, k: &'static Kit) -> El {
    let mut caps = row().gap(4.0).center_y();
    for (index, cap) in keys.into_iter().enumerate() {
        if index > 0 {
            caps = caps.child(text("or").font(k.ty.small).color(k.c.text_faint));
        }
        caps = caps.child(cap);
    }
    row()
        .w_full()
        .h(26.0)
        .center_y()
        .justify_between()
        .child(
            text(description.to_string())
                .font(k.ty.ui)
                .color(k.c.text_muted),
        )
        .child(caps)
}

fn shortcuts_dialog(s: &App, k: &'static Kit, layer: &mut Vec<El>) {
    let heading = |title: &str| {
        text(title.to_string())
            .font(k.ty.small_medium)
            .color(k.c.text_faint)
            .pt(6.0)
    };
    let mut body = col().w_full().px(24.0).pb(20.0).gap(2.0);
    for (group, bindings) in crate::shortcuts::GROUPS {
        body = body.child(heading(group));
        for binding in *bindings {
            let cmd = binding.command;
            let recording = s.shortcuts.recording == Some(cmd);
            let caps = if recording {
                vec![key_cap("Press keys…", k)]
            } else {
                let keys = s.shortcuts.keys(cmd);
                if keys.is_empty() {
                    vec![key_cap("Set…", k)]
                } else {
                    keys.iter().map(|keys| key_cap(&keys.glyph(), k)).collect()
                }
            };
            let mut line = row().w_full().gap(8.).center_y().child(
                shortcut_row(binding.description, caps, k)
                    .grow(1.)
                    .min_w(0.)
                    .px(4.)
                    .radius(4.)
                    .hover_fill(k.c.surface_hover)
                    .cursor(Cursor::Pointer)
                    .key(format!("shortcut/{cmd:?}"))
                    .help("Click to change this shortcut")
                    .role("button")
                    .label(binding.description)
                    .on_press(move |s: &mut App| {
                        s.shortcuts.recording = Some(cmd);
                        s.shortcuts.error = None;
                    }),
            );
            if s.shortcuts.custom(cmd) {
                line = line.child(super::panels::action(k, "Reset", move |s| {
                    s.change_binding(cmd, None)
                }));
            }
            if recording {
                line = line.child(super::panels::action(k, "Cancel", |s| {
                    s.shortcuts.recording = None;
                    s.shortcuts.error = None;
                }));
            }
            body = body.child(line);
            if recording {
                if let Some(message) = &s.shortcuts.error {
                    body = body.child(text(message.clone()).font(k.ty.small).color(k.c.warning.fg));
                }
            }
        }
    }
    for (keys, description) in crate::shortcuts::NAVIGATION {
        body = body.child(shortcut_row(description, vec![key_cap(keys, k)], k));
    }
    KitDialog::new("shortcuts", "Keyboard shortcuts")
        .width(580.0)
        .fit()
        .body_scrollable(true)
        .open(true)
        .description("Click an action and press a shortcut. Delete clears it. Esc cancels. Single letters work outside text fields.")
        .on_close(|s:&mut App|{s.shortcuts.recording=None;s.shortcuts.error=None;s.dialog=None;})
        .child(body)
        .build(k, layer);
}

fn choose_directory(s: &mut App, tx: &mut Tx) {
    let Some(Dialog::Repath { key, .. }) = &s.dialog else {
        return;
    };
    let key = key.clone();
    let directory = s
        .catalog
        .get(&key)
        .and_then(|e| e.meta.path.as_deref())
        .map(Into::into);
    tx.open_folder(
        rune::FileDialogOptions {
            title: "Choose working directory".into(),
            directory,
            ..Default::default()
        },
        move |s: &mut App, result, _| {
            let Some(Dialog::Repath {
                key: target,
                edit,
                error,
                ..
            }) = &mut s.dialog
            else {
                return;
            };
            if target != &key {
                return;
            }
            match result {
                Ok(Some(dir)) => {
                    let Some(path) = dir.to_str() else {
                        *error = Some("Choose a folder with a UTF-8 path".into());
                        return;
                    };
                    *edit = rune::TextEdit::new(path);
                    edit.focused = true;
                    *error = None;
                }
                Err(e) => *error = Some(e.to_string()),
                Ok(None) => {}
            }
        },
    );
}

fn text_dialog(
    k: &'static Kit,
    layer: &mut Vec<El>,
    key: &str,
    title: &str,
    description: Option<&str>,
    edit: &rune::TextEdit,
    action: &str,
) {
    let input = TextInput::new(edit)
        .on_edit_opt(|s: &mut App| match &mut s.dialog {
            Some(Dialog::Group { edit, .. } | Dialog::Rename { edit, .. }) => Some(edit),
            _ => None,
        })
        .on_submit(|s: &mut App, _| crate::actions::submit_dialog(s))
        .build(k)
        .key(format!("{key}-input"));
    let mut dialog = KitDialog::new(key, title).width(440.0);
    if let Some(description) = description {
        dialog = dialog.description(description);
    }
    input_dialog(k, layer, dialog, input, action, false);
}

fn input_dialog(
    k: &'static Kit,
    layer: &mut Vec<El>,
    dialog: KitDialog,
    input: El,
    action: &str,
    disabled: bool,
) {
    let buttons = row()
        .w_full()
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.dialog = None)
                .build(k)
                .key("dialog-cancel"),
        )
        .child(
            Button::new(action)
                .disabled(disabled)
                .on_press(crate::actions::submit_dialog)
                .build(k)
                .key("dialog-submit"),
        );
    dialog
        .fit()
        .open(true)
        .on_close(|s: &mut App| s.dialog = None)
        .child(
            col()
                .w_full()
                .px(24.0)
                .pb(20.0)
                .gap(16.0)
                .child(input)
                .child(buttons),
        )
        .build(k, layer);
}

fn settings_dialog(
    s: &App,
    form: &crate::state::SettingsForm,
    k: &'static Kit,
    layer: &mut Vec<El>,
) {
    let section = |title: &str| {
        text(title.to_string())
            .font(k.ty.ui_medium)
            .color(k.c.text_base)
            .pt(8.0)
    };
    let commands = form.commands.iter().map(|(harness, edit)| {
        let harness = *harness;
        let input = TextInput::new(edit)
            .label(format!("{} terminal command", harness.label()))
            .on_edit_opt(move |s: &mut App| match &mut s.dialog {
                Some(Dialog::Settings(form)) => form
                    .commands
                    .iter_mut()
                    .find(|(h, _)| *h == harness)
                    .map(|(_, e)| e),
                _ => None,
            })
            .on_change(move |s: &mut App, _| s.save_harness_command(harness))
            .build(k)
            .key(format!("command/{}", harness.badge()))
            .grow(1.0);
        row()
            .w_full()
            .gap(12.0)
            .center_y()
            .child(
                text(harness.label())
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .w(100.0),
            )
            .child(input)
    });
    let installed: Vec<Terminal> = Terminal::ALL
        .into_iter()
        .filter(|t| s.demo.is_some() || t.is_installed())
        .collect();
    let labels: Vec<&str> = installed.iter().map(|t| t.label()).collect();
    let current = s.terminal();
    let terminals = SegmentedControl::new(&labels, installed.iter().position(|t| *t == current))
        .label("Terminal")
        .on_pick(move |s: &mut App, i, _| {
            if let Some(&terminal) = installed.get(i) {
                s.set_terminal(terminal);
            }
        })
        .build(k)
        .key("settings-terminal");
    let theme_labels: Vec<&str> = Theme::ALL.iter().map(|t| t.label()).collect();
    let themes =
        SegmentedControl::new(&theme_labels, Theme::ALL.iter().position(|t| *t == s.theme))
            .label("Appearance")
            .on_pick(|s: &mut App, i, _| s.set_theme(Theme::ALL[i]))
            .build(k)
            .key("settings-theme");
    let models = crate::followup::Model::ALL;
    let suggestions = SegmentedControl::new(
        &models.map(|m| m.label()),
        models.iter().position(|m| *m == s.followups.model),
    )
    .label("Suggestions and card titles")
    .width(None)
    .help(2, "Match the Session’s provider")
    .help(3, "Use Apple Intelligence on this Mac")
    .on_pick(move |s: &mut App, i, _| s.choose_follow_up(models[i]))
    .build(k)
    .key("settings-follow-ups");
    let index = match &s.index {
        IndexStatus::Starting => "Starting…".to_string(),
        IndexStatus::Building(progress) => {
            format!("Indexing {} of {} sessions", progress.done, progress.total)
        }
        IndexStatus::Ready => "Up to date".to_string(),
        IndexStatus::Failed(error) => format!("Unavailable: {error}"),
    };
    let body = col()
        .w_full()
        .px(24.0)
        .pb(24.0)
        .gap(10.0)
        .child(section("Appearance"))
        .child(themes)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section("Sidebar"))
                .child(
                    Switch::new(s.compact)
                        .label("Compact rows")
                        .on_toggle(|s: &mut App| {
                            s.compact = !s.compact;
                            s.save_view_settings()
                        })
                        .build(k)
                        .key("sidebar-compact"),
                )
                .child(
                    Switch::new(s.show_labels)
                        .label("Show labels")
                        .on_toggle(|s: &mut App| {
                            s.show_labels = !s.show_labels;
                            s.save_view_settings()
                        })
                        .build(k)
                        .key("sidebar-labels"),
                ),
        )
        .child(section("Scratch Sessions"))
        .child(
            Button::new("Manage storage and automatic archiving…")
                .on_press(App::manage_scratch)
                .build(k)
                .key("manage-scratch"),
        )
        .child(section("Git worktrees"))
        .child(
            row()
                .w_full()
                .gap(16.0)
                .center_y()
                .justify_between()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Use the wtm worktree model")
                                .font(k.ty.ui)
                                .color(k.c.text_base),
                        )
                        .child(
                            text(match s.worktree_layout {
                                Layout::Interlinked => {
                                    "New worktrees go in Interlinked's data folder, from the current commit."
                                }
                                Layout::Wtm => {
                                    "New worktrees go in wtm's folders and start from its base branch."
                                }
                            })
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .wrap(),
                        ),
                )
                .child(
                    Switch::new(s.worktree_layout == Layout::Wtm)
                        .label("Use the wtm worktree model")
                        .hide_label()
                        .on_toggle(App::toggle_wtm_worktrees)
                        .build(k)
                        .key("settings-wtm-worktrees"),
                ),
        )
        .child(section("Suggestions and card titles"))
        .child(suggestions)
        .child(
            text(s.followups.detail())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap(),
        )
        .children(
            s.followups
                .status
                .map(|status| text(status).font(k.ty.small).color(k.c.text_muted).wrap()),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section("Connections"))
                .child(
                    Button::new("MCP servers")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut App| {
                            s.commit_label_names();
                            s.dialog = None;
                            s.show_mcp()
                        })
                        .build(k)
                        .key("mcp-settings"),
                )
                .child(
                    Button::new(if s.remote.paired {
                        "Phones · On"
                    } else {
                        "Phones"
                    })
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| {
                        s.commit_label_names();
                        s.dialog = None;
                        s.panel = Some(crate::workspace::Panel::Remote);
                    })
                    .build(k)
                    .key("remote-settings"),
                )
                .child(
                    Button::new("Accounts and usage")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut App| {
                            s.commit_label_names();
                            s.show_providers();
                        })
                        .build(k)
                        .key("provider-settings"),
                ),
        )
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    text("Windows and Linux over SSH")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                )
                .child(
                    Button::new("Computers")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut App| {
                            s.commit_label_names();
                            s.show_computers()
                        })
                        .build(k)
                        .key("computer-settings"),
                ),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section("Default permissions"))
                .child(
                    Button::new(s.default_mode.label())
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut App| {
                            s.commit_label_names();
                            s.dialog = None;
                            s.panel = Some(crate::workspace::Panel::PermissionDefaults(false));
                        })
                        .build(k)
                        .key("permission-defaults"),
                ),
        );
    #[cfg(target_os = "macos")]
    let body = body.child(super::panels::disk_access::settings_row(s, k));
    let body = body
        .child(section("Keyboard"))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .justify_between()
                .child(
                    text("Customize shortcuts and restore defaults.")
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                )
                .child(
                    Button::new("Edit shortcuts…")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut App| {
                            s.commit_label_names();
                            s.dialog = Some(Dialog::Shortcuts);
                        })
                        .build(k)
                        .key("settings-shortcuts"),
                ),
        )
        .child(section("Resume in"))
        .child(terminals)
        .child(section("Terminal commands"))
        .child(
            text("For external terminals only. The message box uses the SDK executables.")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .wrap(),
        )
        .children(commands)
        .child(section("Labels"))
        .child(labels::settings_list(s, form, k))
        .child(section("Semantic search"))
        .child(semantic_settings(s, k))
        .child(section("Transcript search"))
        .child(
            row()
                .w_full()
                .gap(16.0)
                .center_y()
                .justify_between()
                .child(
                    col()
                        .gap(2.0)
                        .child(
                            text("Also search tool output")
                                .font(k.ty.ui)
                                .color(k.c.text_base),
                        )
                        .child(
                            text("Reads every session after each search, so it is slower")
                                .font(k.ty.small)
                                .color(k.c.text_faint),
                        ),
                )
                .child(
                    Switch::new(s.search_tool_output)
                        .label("Also search tool output")
                        .hide_label()
                        .on_toggle(|s: &mut App| s.toggle_tool_output_search())
                        .build(k)
                        .key("settings-search-tool-output"),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .justify_between()
                .child(text(index).font(k.ty.small).color(k.c.text_muted))
                .child(
                    Button::new("Rebuild index")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut App| s.rebuild_index())
                        .build(k)
                        .key("settings-rebuild-index"),
                ),
        );
    KitDialog::new("settings", "Settings")
        .width(520.0)
        .fit()
        .body_scrollable(true)
        .open(true)
        .on_close(|s: &mut App| {
            s.commit_label_names();
            s.dialog = None;
        })
        .child(body)
        .build(k, layer);
}

/// Settings › Semantic search: what it is, its state, and the buttons that
/// turn it on, rebuild it, or delete it.
fn semantic_settings(s: &App, k: &'static Kit) -> El {
    let about = text(format!(
        "Also finds sessions by meaning, in Swedish and English. Downloads a {} model once; \
         everything runs on this Mac and nothing is sent anywhere.",
        megabytes(agent_history_lib::SemanticSearch::download_bytes())
    ))
    .font(k.ty.small)
    .color(k.c.text_faint)
    .wrap();
    let state = match (&s.semantic, s.semantic_confirm_remove) {
        (SemanticView::Ready { .. } | SemanticView::Embedding { .. }, true) => format!(
            "Remove deletes the model and index ({}). Click Remove again to confirm.",
            megabytes(s.semantic_search.disk_bytes())
        ),
        (SemanticView::Ready { sessions }, false) if s.demo.is_none() => format!(
            "On · {sessions} sessions embedded · {}",
            megabytes(s.semantic_search.disk_bytes())
        ),
        (view, _) => view.describe(),
    };
    let button = |label: &str, variant: ButtonVariant, key: &str, act: fn(&mut App)| {
        Button::new(label)
            .variant(variant)
            .on_press(move |s: &mut App| act(s))
            .build(k)
            .key(format!("settings-semantic-{key}"))
    };
    let buttons: Vec<El> = match &s.semantic {
        SemanticView::Unavailable => Vec::new(),
        SemanticView::Off => vec![button(
            "Turn on",
            ButtonVariant::Neutral,
            "on",
            App::turn_on_semantic,
        )],
        SemanticView::Failed(_) => vec![
            button(
                "Try again",
                ButtonVariant::Neutral,
                "on",
                App::turn_on_semantic,
            ),
            button(
                "Remove",
                ButtonVariant::Ghost,
                "remove",
                App::remove_semantic,
            ),
        ],
        SemanticView::Downloading { .. } => vec![button(
            "Cancel",
            ButtonVariant::Ghost,
            "remove",
            App::remove_semantic,
        )],
        SemanticView::Embedding { .. } | SemanticView::Ready { .. } => vec![
            button(
                "Rebuild",
                ButtonVariant::Ghost,
                "rebuild",
                App::rebuild_semantic,
            ),
            button(
                "Remove",
                if s.semantic_confirm_remove {
                    ButtonVariant::Danger
                } else {
                    ButtonVariant::Ghost
                },
                "remove",
                App::remove_semantic,
            ),
        ],
    };
    col()
        .key("settings-semantic")
        .w_full()
        .gap(8.0)
        .child(about)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .justify_between()
                .child(
                    text(state)
                        .key("settings-semantic-state")
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .wrap()
                        .shrink(),
                )
                .child(row().gap(6.0).children(buttons)),
        )
        .children(s.semantic.progress().map(|fraction| {
            Progress::new(Some(fraction))
                .build(k)
                .key("settings-semantic-progress")
        }))
}

pub fn find_bar(s: &App, k: &'static Kit) -> El {
    let Some(find) = &s.find else {
        return rune::el();
    };
    let count = if find.edit.text.trim().is_empty() {
        String::new()
    } else if find.matches.is_empty() {
        "No matches".to_string()
    } else {
        format!("{} of {}", find.current + 1, find.matches.len())
    };
    let input = TextInput::new(&find.edit)
        .placeholder("Find in transcript")
        .leading_icon(&icons::MAGNIFYING_GLASS)
        .width(Some(280.0))
        .on_edit_opt(|s: &mut App| s.find.as_mut().map(|f| &mut f.edit))
        .on_change(|s: &mut App, tx: &mut Tx| {
            s.refresh_find();
            if let Some(key) = s.current_find_match().map(str::to_string) {
                tx.scroll_into_view(key);
            }
        })
        .on_key(|s: &mut App, event: &KeyEvent, _: &mut Tx| {
            if event.key == Key::Escape {
                s.find = None;
                return true;
            }
            false
        })
        .on_submit(|s: &mut App, tx: &mut Tx| {
            if let Some(key) = s.step_find(true) {
                tx.scroll_into_view(key);
            }
        })
        .build(k)
        .key("find-input");
    row()
        .key("find-bar")
        .w_full()
        .px(16.0)
        .py(6.0)
        .gap(10.0)
        .center_y()
        .justify_end()
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_weak)
        .child(input)
        .child(text(count).font(k.ty.small).color(k.c.text_faint))
        .child(
            Button::new("Done")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.find = None)
                .build(k)
                .key("find-done"),
        )
}

pub fn toasts(s: &App, k: &'static Kit, layer: &mut Vec<El>) {
    if s.toasts.is_empty() && !s.semantic_prompt {
        return;
    }
    let offer = s.semantic_prompt.then(|| {
        Toast::new("semantic-offer", "Find sessions by meaning")
            .description(format!(
                "Search in Swedish or English, even when the words differ. Download a {} model \
             to search locally on this Mac. You can also turn this on later in Settings.",
                megabytes(agent_history_lib::SemanticSearch::download_bytes())
            ))
            .icon(k, &icons::MAGNIFYING_GLASS)
            .action(k, "Turn on", true, |s: &mut App, _: &mut Tx| {
                s.turn_on_semantic()
            })
            .action(k, "Not now", false, |s: &mut App, _: &mut Tx| {
                s.dismiss_semantic_prompt()
            })
            .on_close(|s: &mut App| s.dismiss_semantic_prompt())
            .width(380.0)
            .build(k)
    });
    let toasts = s.toasts.iter().map(|toast| {
        let mut built = Toast::new(format!("toast/{}", toast.id), toast.title.clone());
        if let Some(detail) = &toast.detail {
            built = built.description(detail.clone());
        }
        if toast.undo.is_some() {
            let id = toast.id;
            built = built.action(k, "Undo", false, move |s: &mut App, _: &mut Tx| {
                crate::actions::undo(s, Some(id))
            });
        }
        let glyph = if toast.failed
            || toast.session.as_ref().is_some_and(|key| {
                s.composers
                    .get(key)
                    .is_some_and(|c| !c.approvals.is_empty() || c.record.interrupted.is_some())
            }) {
            &icons::WARNING
        } else {
            &icons::CIRCLE_CHECK
        };
        let view = built.icon(k, glyph).width(360.0).build(k);
        if let Some(key) = toast.session.clone() {
            let id = toast.id;
            view.cursor(rune::Cursor::Pointer)
                .help("Open session")
                .on_press(move |s: &mut App| {
                    s.toasts.retain(|t| t.id != id);
                    s.open_notification(key.row_key());
                })
        } else {
            view
        }
    });
    layer.push(
        col()
            .key("toasts")
            .pin(None, Some(64.0), Some(20.0), None)
            .gap(8.0)
            .items_end()
            .children(offer)
            .children(toasts),
    );
}

pub fn commands(s: &App, k: &'static Kit, layer: &mut Vec<El>) {
    let Some(palette) = &s.commands else { return };
    let bindings = s.matching_commands();
    let count = bindings.len();
    let input = TextInput::new(&palette.edit)
        .placeholder("Type a command…")
        .leading_icon(&crate::view::glyphs::COMMAND)
        .large()
        .plain()
        .on_edit_opt(|s: &mut App| s.commands.as_mut().map(|p| &mut p.edit))
        .on_change(|s: &mut App, tx: &mut Tx| {
            if let Some(p) = &mut s.commands {
                p.selected = 0;
            }
            tx.scroll_into_view("cmd/0");
        })
        .on_key(move |s: &mut App, event: &KeyEvent, tx: &mut Tx| {
            let Some(p) = s.commands.as_mut() else {
                return false;
            };
            p.selected = match event.key {
                Key::Down if count > 0 => (p.selected + 1) % count,
                Key::Up if count > 0 => (p.selected + count - 1) % count,
                _ => return false,
            };
            tx.scroll_into_view(format!("cmd/{}", p.selected));
            true
        })
        .on_submit(|s: &mut App, tx: &mut Tx| {
            if let Some(p) = &s.commands {
                if let Some(b) = s.matching_commands().get(p.selected) {
                    s.execute_command(b.command, tx);
                }
            }
        })
        .build(k)
        .key("command-input");
    let mut list = col()
        .key("command-results")
        .w_full()
        .max_h(344.)
        .scroll(Default::default())
        .px(7.)
        .gap(2.);
    if count == 0 {
        list = list.child(
            text("No matching commands")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .padding(12.),
        );
    }
    for (i, binding) in bindings.into_iter().enumerate() {
        let command = binding.command;
        list = list.child(
            row()
                .key(format!("cmd/{i}"))
                .w_full()
                .h(36.)
                .px(12.)
                .center_y()
                .justify_between()
                .radius(k.radius.md)
                .cursor(Cursor::Pointer)
                .role("option")
                .label(binding.description)
                .fill(if palette.selected == i {
                    k.c.surface_raised_hover
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover_fill(k.c.surface_hover)
                .on_press(move |s: &mut App, tx: &mut Tx| s.execute_command(command, tx))
                .child(text(binding.description).font(k.ty.ui).color(k.c.text_base))
                .children(s.shortcuts.keys(binding.command).first().map(|key| {
                    text(key.glyph())
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted)
                })),
        );
    }
    KitDialog::new("commands", "Commands")
        .header(false)
        .width(560.)
        .fit()
        .open(true)
        .body_padded(false)
        .on_close(|s: &mut App| s.commands = None)
        .child(col().w_full().px(10.).py(8.).child(input))
        .child(list)
        .child(
            text("↑ ↓   Navigate       ↩   Run       Esc   Close")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .px(18.)
                .py(10.),
        )
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    #[test]
    fn choosing_a_working_directory_waits_for_confirmation() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        rt.update(|s, tx| {
            crate::scenes::open(s, "Retry billing client");
            let key = s.selected.clone().unwrap();
            crate::actions::perform(s, &key, "repath", tx);
            super::choose_directory(s, tx);
        });
        rt.frame(1. / 60.);
        let original = rt.state.selected_entry().unwrap().meta.path.clone();
        let (kind, options) = rt.file_dialog().unwrap();
        assert_eq!(kind, rune::FileDialogKind::Folder);
        assert_eq!(options.directory, original.as_ref().map(Into::into));
        let folder = rt
            .state
            .demo
            .as_ref()
            .unwrap()
            .path()
            .join("Another folder");
        std::fs::create_dir(&folder).unwrap();
        rt.resolve_file_dialog(Some(folder.clone())).unwrap();
        rt.frame(1. / 60.);
        assert!(
            matches!(&rt.state.dialog, Some(super::Dialog::Repath {edit, checking: None, ..})
            if edit.text == folder.to_str().unwrap())
        );
        assert_eq!(rt.state.selected_entry().unwrap().meta.path, original);
    }

    #[test]
    fn settings_can_scroll_to_the_last_control_in_a_short_window() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1120., 700.), rune::Env::new(true, 1.));
        rt.update(|s, _| s.open_settings());
        for _ in 0..8 {
            rt.frame(1. / 60.);
        }
        rt.settle_all();
        rt.frame(1. / 60.);
        let last = "settings-rebuild-index";
        assert!(rt.find(last).unwrap().1 > 700.);
        rt.pointer_move(560., 350.);
        rt.wheel(560., 350., -1600.);
        for _ in 0..30 {
            rt.frame(1. / 60.);
        }
        let ([_, y, _, h], _) = rt.presented(last).unwrap();
        assert!(y > 0. && y + h < 700., "last control at {y} + {h}");
    }
}
