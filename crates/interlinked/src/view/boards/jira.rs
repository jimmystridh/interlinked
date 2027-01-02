//! A Board's Jira project: linking it, and importing its issues as Cards.

use agent_history_lib::{Board, BoardCard};
use rune::{col, row, text, Cursor, El, ScrollSpec, Tx};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, Dialog, IconButton, IconButtonVariant, Kit,
    Switch, TextInput,
};
use rune_theme_opencode::icons;

use crate::boards::BoardEditor;
use crate::jira::board::{ImportDialog, ProjectPicker};
use crate::jira::Issue;
use crate::state::App;

/// Keeps the text after a project or issue key in one column.
const KEY_WIDTH: f32 = 58.;

fn note(k: &Kit, value: impl Into<String>) -> El {
    text(value.into())
        .font(k.ty.small)
        .color(k.c.text_muted)
        .wrap_anywhere()
}

fn problem(k: &Kit, error: &str) -> El {
    text(error.to_owned())
        .font(k.ty.small)
        .color(k.c.danger.fg)
        .wrap_anywhere()
}

fn outline(k: &'static Kit, label: &str, run: impl Fn(&mut App) + 'static) -> El {
    Button::new(label.to_owned())
        .variant(ButtonVariant::Outline)
        .on_press(run)
        .build(k)
}

pub fn import_button(board: &Board, k: &'static Kit) -> Option<El> {
    let project = board.jira.as_ref()?;
    let board_id = board.id.clone();
    Some(
        Button::new("Import from Jira")
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut App| s.open_jira_import(&board_id))
            .build(k)
            .key("board-toolbar-jira")
            .help(format!("Import issues from {}", project.name)),
    )
}

pub fn issue_button(card: &BoardCard, k: &'static Kit) -> Option<El> {
    let issue = card.issue.as_ref()?;
    let card_id = card.id.clone();
    Some(
        Button::new(issue.key.clone())
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut App, tx: &mut Tx| s.open_card_issue(&card_id, tx))
            .build(k)
            .key("card-jira-issue")
            .help("Open in Jira"),
    )
}

pub fn project_section(s: &App, editor: &BoardEditor, k: &'static Kit) -> El {
    let section = col().w_full().gap(6.).child(
        text("Jira project (optional)")
            .font(k.ty.small_medium)
            .color(k.c.text_muted),
    );
    if let Some(project) = &editor.jira {
        return section.child(
            row()
                .w_full()
                .px(8.)
                .py(6.)
                .gap(8.)
                .center_y()
                .radius(k.radius.md)
                .fill(k.c.surface_base)
                .child(
                    text(format!("{} · {}", project.key, project.name))
                        .font(k.ty.small)
                        .color(k.c.text_base)
                        .truncate()
                        .grow(1.)
                        .shrink(),
                )
                .child(note(k, project.site.clone()).single_line())
                .child(
                    IconButton::new(&icons::CLOSE_SMALL)
                        .control_size(ControlSize::Small)
                        .variant(IconButtonVariant::GhostMuted)
                        .label("Unlink Jira project")
                        .help("Unlink. Imported cards stay.")
                        .on_press(|s: &mut App| {
                            if let Some(editor) = s.boards.editor.as_mut() {
                                editor.jira = None;
                            }
                        })
                        .build(k),
                ),
        );
    }
    if let Some(picker) = &editor.project_picker {
        return section.child(project_picker(s, picker, k));
    }
    let button = if s.jira.account().is_some() {
        outline(k, "Link a Jira project…", App::open_project_picker)
    } else {
        outline(k, "Connect Jira Cloud…", App::connect_board_jira)
    };
    section
        .child(note(k, "Import its issues as cards on this board."))
        .child(row().child(button.key("board-editor-jira")))
}

fn project_picker(s: &App, picker: &ProjectPicker, k: &'static Kit) -> El {
    let mut projects = col()
        .w_full()
        .gap(2.)
        .max_h(150.)
        .scroll(ScrollSpec::default());
    for project in &picker.found {
        let chosen = project.clone();
        projects = projects.child(
            row()
                .w_full()
                .h(28.)
                .px(8.)
                .gap(8.)
                .radius(k.radius.sm)
                .center_y()
                .hover_fill(k.c.surface_hover)
                .cursor(Cursor::Pointer)
                .role("button")
                .label(format!("Link {}", project.name))
                .on_press(move |s: &mut App| s.link_project(chosen.clone()))
                .child(
                    text(project.key.clone())
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted)
                        .single_line()
                        .min_w(KEY_WIDTH),
                )
                .child(
                    text(project.name.clone())
                        .font(k.ty.small)
                        .color(k.c.text_base)
                        .truncate()
                        .grow(1.)
                        .shrink(),
                ),
        );
    }
    if picker.found.is_empty() && picker.error.is_none() {
        projects = projects.child(note(
            k,
            if picker.loading {
                "Asking Jira for projects…"
            } else {
                "No matching projects"
            },
        ));
    }
    let account = s.jira.account().map_or_else(String::new, |account| {
        format!("{} · {}", account.host, account.email)
    });
    col()
        .w_full()
        .padding(10.)
        .gap(8.)
        .radius(k.radius.md)
        .fill(k.c.surface_base)
        .border(1., k.c.border_weak)
        .child(
            TextInput::new(&picker.query)
                .placeholder("Project name or key, then Return")
                .width(None)
                .on_edit_opt(|s: &mut App| {
                    let picker = s.boards.editor.as_mut()?.project_picker.as_mut()?;
                    Some(&mut picker.query)
                })
                .on_submit(|s: &mut App, _| s.search_projects())
                .build(k)
                .key("board-jira-project-search"),
        )
        .children(picker.error.as_deref().map(|error| problem(k, error)))
        .child(projects)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(6.)
                .child(note(k, account).single_line().grow(1.).shrink())
                .child(outline(k, "Account…", App::connect_board_jira))
                .child(outline(k, "Cancel", |s| {
                    if let Some(editor) = s.boards.editor.as_mut() {
                        editor.project_picker = None;
                    }
                })),
        )
}

pub fn import_dialog(s: &App, k: &'static Kit, layer: &mut Vec<El>) {
    let Some(dialog) = &s.boards.import else {
        return;
    };
    let Some(board) = s.boards.board(&dialog.board_id) else {
        return;
    };
    let importing = dialog.importing.is_some();
    let busy = importing || dialog.loading;
    let mut issues = col()
        .key("jira-import-issues")
        .w_full()
        .gap(2.)
        .max_h(340.)
        .scroll(ScrollSpec::default());
    for issue in &dialog.issues {
        let on_board = board.card_for_issue(&issue.url).is_some();
        issues = issues.child(issue_row(dialog, issue, on_board, k));
    }
    if dialog.issues.is_empty() && dialog.error.is_none() {
        issues = issues.child(note(
            k,
            if dialog.loading {
                "Asking Jira for issues…"
            } else {
                "No matching issues"
            },
        ));
    }
    if dialog.has_more {
        issues = issues.child(row().py(6.).child(outline(
            k,
            if dialog.loading {
                "Loading…"
            } else {
                "More issues"
            },
            |s| {
                if s.boards.import.as_ref().is_some_and(|d| !d.loading) {
                    s.load_import_page();
                }
            },
        )));
    }

    let importable = s.importable_issues();
    let picked = importable
        .iter()
        .filter(|key| dialog.picked.contains(*key))
        .count();
    let filters = row()
        .w_full()
        .center_y()
        .justify_between()
        .child(
            Checkbox::new(picked > 0 && picked == importable.len())
                .indeterminate(picked > 0 && picked < importable.len())
                .label("Select all shown")
                .on_toggle(App::pick_every_issue)
                .build(k)
                .key("jira-import-all"),
        )
        .child(
            Switch::new(dialog.include_done)
                .label("Include done")
                .on_toggle(|s: &mut App| {
                    if let Some(dialog) = s.boards.import.as_mut().filter(|d| d.importing.is_none())
                    {
                        dialog.include_done = !dialog.include_done;
                    }
                    s.search_import();
                })
                .build(k),
        );
    let import_label = match (dialog.importing, picked) {
        (Some((done, of)), _) => format!("Importing {} of {of}…", (done + 1).min(of)),
        (None, 0) => "Import".into(),
        (None, 1) => "Import 1 issue".into(),
        (None, n) => format!("Import {n} issues"),
    };
    let destination = board.backlog_column().map_or("", |column| &column.name);
    let footer = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(
            note(k, format!("Adds cards to the top of {destination}"))
                .grow(1.)
                .shrink(),
        )
        .child(outline(
            k,
            if importing { "Close" } else { "Cancel" },
            |s| s.boards.import = None,
        ))
        .child(
            Button::new(import_label)
                .variant(ButtonVariant::Submit)
                .disabled(busy || picked == 0)
                .on_press(App::import_picked_issues)
                .build(k)
                .key("jira-import-submit"),
        );
    let problems = dialog.error.as_deref().map(|error| {
        row()
            .w_full()
            .center_y()
            .gap(8.)
            .child(problem(k, error).grow(1.).shrink())
            .child(outline(k, "Account…", App::connect_board_jira))
    });

    let content = col()
        .w_full()
        .gap(12.)
        .child(
            TextInput::new(&dialog.search)
                .placeholder("Text, issue key, number or link, then Return")
                .width(None)
                .on_edit_opt(|s: &mut App| s.boards.import.as_mut().map(|d| &mut d.search))
                .on_submit(|s: &mut App, _| s.search_import())
                .build(k)
                .key("jira-import-search"),
        )
        .child(filters)
        .children(problems)
        .child(issues)
        .child(footer);

    Dialog::new(
        "jira-import",
        format!(
            "Import from {} ({})",
            dialog.project.name, dialog.project.key
        ),
    )
    .width(640.)
    .fit()
    .body_padded(true)
    .open(true)
    .on_close(|s: &mut App| s.boards.import = None)
    .child(content)
    .build(k, layer);
}

fn issue_row(dialog: &ImportDialog, issue: &Issue, on_board: bool, k: &'static Kit) -> El {
    let picked = dialog.picked.contains(&issue.key);
    let fixed = on_board || dialog.importing.is_some();
    let toggle = {
        let key = issue.key.clone();
        move |s: &mut App| {
            if let Some(dialog) = s.boards.import.as_mut() {
                dialog.toggle(&key);
            }
        }
    };
    let face = row()
        .key(format!("jira-import/{}", issue.key))
        .w_full()
        .h(32.)
        .px(8.)
        .gap(9.)
        .radius(k.radius.sm)
        .center_y()
        .child(
            Checkbox::new(picked || on_board)
                .label(format!("{} {}", issue.key, issue.summary))
                .hide_label()
                .disabled(fixed)
                .on_toggle(toggle.clone())
                .build(k),
        )
        .child(
            text(issue.key.clone())
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .single_line()
                .min_w(KEY_WIDTH),
        )
        .child(
            text(issue.summary.clone())
                .font(k.ty.small)
                .color(if on_board {
                    k.c.text_faint
                } else {
                    k.c.text_base
                })
                .truncate()
                .grow(1.)
                .shrink(),
        )
        .child(
            text(if on_board {
                "On this board".to_owned()
            } else {
                issue.status.clone()
            })
            .font(k.ty.small)
            .color(k.c.text_faint)
            .single_line(),
        );
    if fixed {
        return face;
    }
    face.hover_fill(k.c.surface_hover)
        .cursor(Cursor::Pointer)
        .on_press(toggle)
}
