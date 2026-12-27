use super::*;
use crate::computers::transfer::Editor;
use rune::{icon, PopupMenu};
use rune_theme_opencode::icons;

fn editor(s: &mut App) -> Option<&mut Editor> {
    match &mut s.panel {
        Some(Panel::Transfer(edit)) => Some(edit),
        _ => None,
    }
}

fn choose_computer(s: &mut App, tx: &mut Tx) {
    let Some(edit) = editor(s) else { return };
    let names = edit
        .targets
        .iter()
        .enumerate()
        .map(|(i, c)| (i.to_string(), c.name().to_owned()));
    tx.popup_menu(
        PopupMenu::picker(names, &edit.index.to_string()),
        "transfer-target",
        |s: &mut App, picked, _| {
            if let Some(i) = picked.and_then(|id| id.parse().ok()) {
                s.choose_destination(i)
            }
        },
    );
}

fn browse(s: &mut App) {
    let Some(edit) = editor(s) else { return };
    let path = edit.path.text.trim().to_owned();
    s.browse_destination((!path.is_empty()).then_some(path));
}

fn folders(k: &'static Kit, edit: &Editor) -> El {
    const SIZE: usize = 4;
    let mut list = card(k);
    if let Some(f) = &edit.folders {
        let start = edit.page * SIZE;
        let mut controls = line();
        if let Some(up) = f.parent.clone() {
            controls = controls.child(action(k, "Up one level", move |s| {
                s.browse_destination(Some(up.clone()))
            }));
        }
        controls = controls.child(note(k, format!("{} folders", f.children.len())).grow(1.));
        if start > 0 {
            controls = controls.child(action(k, "Previous", |s| {
                if let Some(e) = editor(s) {
                    e.page = e.page.saturating_sub(1)
                }
            }));
        }
        if start + SIZE < f.children.len() {
            controls = controls.child(action(k, "Next", |s| {
                if let Some(e) = editor(s) {
                    e.page += 1
                }
            }));
        }
        list = list.child(controls);
        for child in f.children.iter().skip(start).take(SIZE) {
            let path = child.clone();
            list = list.child(
                action(
                    k,
                    format!("›  {}", crate::computers::project_folder(child)),
                    move |s| s.browse_destination(Some(path.clone())),
                )
                .key(child.clone()),
            );
        }
    } else {
        list = list.child(note(k, "Recent folders"));
        for cwd in edit
            .recent
            .iter()
            .filter(|cwd| **cwd != edit.path.text)
            .take(3)
        {
            let path = cwd.clone();
            list = list.child(
                action(k, cwd.clone(), move |s| {
                    if let Some(e) = editor(s) {
                        e.set_path(&path)
                    }
                })
                .key(cwd.clone()),
            );
        }
    }
    list
}

pub fn view(s: &App, k: &'static Kit, edit: &Editor) -> El {
    let target = edit.target().name();
    let mut body = col().w_full().gap(12.);
    if let Some(entry) = s.catalog.get(&edit.key) {
        let from = entry
            .meta
            .path
            .as_deref()
            .and_then(crate::computers::split)
            .map_or("This Mac", |(name, _)| name);
        body = body.child(title(k, &entry.title)).child(note(
            k,
            format!(
                "From {from} · {}",
                if s.pairs.pair(&edit.key).is_some() {
                    "Codex and Claude Code"
                } else {
                    edit.key.harness.label()
                }
            ),
        ));
    }
    if s.computers.transferring.is_some() {
        return body.child(note(
            k,
            format!("Copying history to {target} and verifying the new session…"),
        ));
    }
    let picker = row()
        .center_y()
        .gap(6.)
        .px(8.)
        .h(28.)
        .radius(k.radius.md)
        .hover_fill(k.c.surface_hover)
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .label("Choose destination computer")
        .key("transfer-target")
        .on_press(choose_computer)
        .child(title(k, target))
        .child(icon(&icons::CHEVRON_DOWN, 12.).color(k.c.icon_faint));
    body = body
        .child(line().child(note(k, "To")).child(picker))
        .child(
            line()
                .child(title(k, "Working directory"))
                .child(action(k, "Home", |s| s.browse_destination(None))),
        )
        .child(
            line()
                .child(
                    TextInput::new(&edit.path)
                        .label("Working directory")
                        .placeholder("Choose a folder or enter an absolute path")
                        .width(None)
                        .on_edit_opt(|s: &mut App| editor(s).map(|e| &mut e.path))
                        .on_change(|s: &mut App, _| {
                            if let Some(e) = editor(s) {
                                e.error = None;
                                e.folders = None;
                                e.loading = None
                            }
                        })
                        .on_submit(|s: &mut App, _| browse(s))
                        .build(k)
                        .grow(1.)
                        .key("transfer-path"),
                )
                .child(
                    Button::new(if edit.loading.is_some() {
                        "Opening…"
                    } else {
                        "Browse…"
                    })
                    .disabled(edit.loading.is_some())
                    .on_press(browse)
                    .build(k)
                    .key("transfer-browse"),
                ),
        );
    if let Some(error) = &edit.error {
        body = body.child(note(k, error).color(k.c.text_base));
    }
    if edit.folders.is_some() || edit.recent.iter().any(|cwd| *cwd != edit.path.text) {
        body = body.child(folders(k, edit));
    }
    body = body.child(
        line().child(
            rune_kit::Switch::new(edit.code)
                .label("Include Git commits and local changes")
                .on_toggle(|s: &mut App| {
                    if let Some(e) = editor(s) {
                        e.code = !e.code;
                        e.error = None;
                    }
                })
                .build(k)
                .key("transfer-code"),
        ),
    );
    let help = if edit.code {
        if edit.moving {
            "A new worktree in the destination repository receives your commits, edits and non-ignored files. Check for secrets first. Only the original conversation will be archived."
        } else {
            "Copy commits, edits and non-ignored files to a new worktree in the destination repository. Check for secrets first."
        }
    } else if edit.moving {
        "Interlinked will verify the copy, then archive the original. Project files and child sessions stay on the source computer."
    } else {
        "Only the conversation history is copied. The original, project files and child sessions stay on the source computer."
    };
    body = body.child(note(k, help)).child(
        line()
            .justify_between()
            .child(action(k, "Cancel", |s| s.panel = None))
            .child(
                Button::new(if edit.moving {
                    "Move session"
                } else {
                    "Copy session"
                })
                .variant(ButtonVariant::Submit)
                .disabled(edit.path.text.trim().is_empty() || edit.loading.is_some())
                .on_press(App::submit_transfer)
                .build(k)
                .key("transfer-submit"),
            ),
    );
    body
}
