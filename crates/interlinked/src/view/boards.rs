//! Sidebar Boards section, Kanban board main view, docked card drawer,
//! and board/capture/link dialogs.

mod jira;

use agent_history_lib::{Board, BoardCard, BoardColumn, CardImage, ColumnKind};
use rune::{
    col, el, icon, row, text, Cursor, El, Phase, PopupItem, PopupMenu, ScrollSpec, SurfaceFit,
    TextEdit, Tx,
};
use rune_kit::shell::SidebarHeader;
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, IconButton, IconButtonVariant, Kit, Switch,
    TextArea, TextInput,
};
use rune_theme_opencode::icons;

use crate::boards::{
    branch_slug, is_cmd_return, is_git_repo, location_for, session_key, CardInspector,
    CardLiveState, InspectorLayout, COLUMN_GAP, COLUMN_WIDTH, IMAGE_EXTENSIONS,
};
use crate::models::PROVIDERS;
use crate::shortcuts::{with_hint, Command};
use crate::state::App;
use crate::view::{glyphs, harness_mark};

fn violet_accent(k: &Kit) -> rune::Color {
    rune::oklch_mapped(if k.dark { 0.76 } else { 0.53 }, 0.17, 295.)
}

fn violet_ink(k: &Kit) -> rune::Color {
    rune::oklch_mapped(if k.dark { 0.87 } else { 0.39 }, 0.12, 295.)
}

fn amber_accent(k: &Kit) -> rune::Color {
    k.c.warning.icon
}

fn short_folder(path: &str) -> String {
    if let Some(title) = crate::computers::project_title(path) {
        return title;
    }
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
        .to_owned()
}

fn display_folder(path: &str) -> String {
    if let Some((host, cwd)) = crate::computers::split(path) {
        format!("{host} · {cwd}")
    } else {
        path.to_owned()
    }
}

fn computer_choices(s: &App, selected: Option<&str>) -> Vec<String> {
    let mut names: Vec<String> = s
        .computers
        .hosts
        .iter()
        .filter(|(_, c)| c.online() || c.host.enabled)
        .map(|(name, _)| name.clone())
        .collect();
    if let Some(cur) = selected {
        if !names.iter().any(|n| n == cur) {
            names.push(cur.to_owned());
        }
    }
    names
}

/// Pinned collapsible "Boards" section at the top of the sidebar.
pub fn sidebar_section(s: &App, k: &'static Kit) -> Option<El> {
    if !s.show_boards_in_sidebar() {
        return None;
    }
    let header = row()
        .key("sidebar-boards-header")
        .w_full()
        .center_y()
        .gap(2.)
        .child(
            col().grow(1.).min_w(0.).child(
                SidebarHeader::new("Boards")
                    .count(s.boards.list.len())
                    .collapsed(!s.boards.sidebar_open)
                    .on_toggle(|s: &mut App, _| s.boards.sidebar_open = !s.boards.sidebar_open)
                    .build(k),
            ),
        )
        .children((!s.boards.list.is_empty()).then(|| {
            IconButton::new(&glyphs::IDEA)
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::GhostMuted)
                .label("Capture idea")
                .help(with_hint(s, "Capture idea", Command::QuickCapture))
                .on_press(|s: &mut App| s.open_quick_capture(None))
                .build(k)
                .key("sidebar-capture-idea")
        }))
        .child(
            IconButton::new(&icons::PLUS)
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::GhostMuted)
                .label("New board")
                .help("New board")
                .on_press(|s: &mut App| s.open_board_editor(None))
                .build(k)
                .key("sidebar-new-board"),
        );

    let mut section = col()
        .key("sidebar-boards")
        .w_full()
        .gap(2.)
        .pb(6.)
        .border_sides([0., 0., 1., 0.], k.c.border_weak)
        .child(header);

    if s.boards.sidebar_open {
        if s.boards.list.is_empty() {
            section = section.child(
                row()
                    .key("sidebar-boards-empty")
                    .w_full()
                    .h(28.)
                    .px(10.)
                    .radius(k.radius.md)
                    .center_y()
                    .gap(8.)
                    .cursor(Cursor::Pointer)
                    .hover_fill(k.c.surface_hover)
                    .role("button")
                    .label("Create your first board")
                    .on_press(|s: &mut App| s.open_board_editor(None))
                    .child(icon(&glyphs::BOARD, 13.).color(k.c.text_faint))
                    .child(
                        text("Create your first board…")
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    ),
            );
        } else {
            for board in &s.boards.list {
                let selected = s.boards.active_board.as_deref() == Some(board.id.as_str());
                let (waiting, running, open) = s.board_counts(board);
                let id_open = board.id.clone();
                let id_menu = board.id.clone();
                let name = board.name.clone();

                let mut badges = row().center_y().gap(4.);
                if waiting > 0 {
                    badges = badges.child(
                        row()
                            .h(18.)
                            .px(6.)
                            .radius(9.)
                            .center_y()
                            .fill(violet_accent(k).alpha(0.2))
                            .child(
                                text(waiting.to_string())
                                    .font(k.ty.small_medium)
                                    .color(violet_ink(k)),
                            ),
                    );
                }
                if running > 0 {
                    badges = badges.child(
                        row()
                            .h(18.)
                            .px(6.)
                            .radius(9.)
                            .center_y()
                            .fill(amber_accent(k).alpha(0.18))
                            .child(
                                text(running.to_string())
                                    .font(k.ty.small_medium)
                                    .color(amber_accent(k)),
                            ),
                    );
                }
                if waiting == 0 && running == 0 && open > 0 {
                    badges = badges.child(
                        text(open.to_string())
                            .font(k.ty.small)
                            .color(k.c.text_faint),
                    );
                }

                section =
                    section.child(
                        row()
                            .key(format!("sidebar-board/{}", board.id))
                            .w_full()
                            .h(30.)
                            .px(8.)
                            .radius(k.radius.md)
                            .center_y()
                            .gap(8.)
                            .cursor(Cursor::Pointer)
                            .fill(if selected {
                                k.c.surface_raised_hover
                            } else {
                                rune::Color::TRANSPARENT
                            })
                            .hover_fill(if selected {
                                k.c.surface_raised_hover
                            } else {
                                k.c.surface_hover
                            })
                            .role("button")
                            .label(format!("Board: {name}"))
                            .on_press(move |s: &mut App| s.open_board(id_open.clone()))
                            .on_secondary_press(move |_: &mut App, press, tx: &mut Tx| {
                                let menu = PopupMenu::new()
                                    .item(PopupItem::new("open", "Open board"))
                                    .item(PopupItem::new("capture", "Capture idea…"))
                                    .item(PopupItem::new("edit", "Board settings…"));
                                let id = id_menu.clone();
                                tx.popup_menu(menu, press, move |s: &mut App, picked, _| {
                                    match picked {
                                        Some("open") => s.open_board(id.clone()),
                                        Some("capture") => s.open_quick_capture(Some(id.clone())),
                                        Some("edit") => s.open_board_editor(Some(&id)),
                                        _ => {}
                                    }
                                });
                            })
                            .child(icon(&glyphs::BOARD, 14.).color(if selected {
                                k.c.text_base
                            } else {
                                k.c.text_muted
                            }))
                            .child(
                                text(name)
                                    .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                                    .color(if selected {
                                        k.c.text_base
                                    } else {
                                        k.c.text_muted
                                    })
                                    .truncate()
                                    .grow(1.)
                                    .shrink(),
                            )
                            .child(badges),
                    );
            }
        }
    }

    Some(section)
}

/// Toolbar displayed when a Board is open in the main pane.
pub fn toolbar_leading(board: &Board, k: &'static Kit) -> El {
    let folder_hint = if let Some(def) = board.default_folder.as_deref() {
        let extra = board.folders.len().saturating_sub(1);
        let base = if extra > 0 {
            format!("{} (+{extra})", short_folder(def))
        } else {
            short_folder(def)
        };
        if let Some(comp) = board.default_computer.as_deref() {
            if crate::computers::split(def).map(|(h, _)| h) != Some(comp) {
                format!("{comp} · {base}")
            } else {
                base
            }
        } else {
            base
        }
    } else if !board.folders.is_empty() {
        format!("{} folders", board.folders.len())
    } else if let Some(comp) = board.default_computer.as_deref() {
        format!("{comp} · Scratch workspace")
    } else {
        "Scratch workspace".into()
    };

    row()
        .key("board-toolbar-title")
        .gap(8.)
        .center_y()
        .shrink()
        .child(icon(&glyphs::BOARD, 15.).color(k.c.text_muted))
        .child(
            text(board.name.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .truncate(),
        )
        .child(
            row()
                .h(20.)
                .px(7.)
                .radius(10.)
                .center_y()
                .fill(k.c.surface_base)
                .child(
                    text(folder_hint)
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate(),
                ),
        )
}

pub fn toolbar_trailing(_s: &App, board: &Board, k: &'static Kit, agents: Option<El>) -> El {
    let edit_id = board.id.clone();
    row()
        .gap(6.)
        .center_y()
        .children(jira::import_button(board, k))
        .child(
            Button::new("+ Idea")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut App| s.boards.quick_add.focused = true)
                .build(k)
                .key("board-toolbar-idea")
                .help("Add an idea to Backlog (n)"),
        )
        .child(
            Button::new("+ Column")
                .variant(ButtonVariant::Outline)
                .on_press(App::open_add_column)
                .build(k)
                .key("board-toolbar-column"),
        )
        .child(
            IconButton::new(&icons::SETTINGS_GEAR)
                .variant(IconButtonVariant::GhostMuted)
                .label("Board settings")
                .help("Board settings")
                .on_press(move |s: &mut App| s.open_board_editor(Some(&edit_id)))
                .build(k)
                .key("board-toolbar-settings"),
        )
        .children(agents)
}

/// Compact `← <Board>` jump-back pill shown in the Session toolbar.
pub fn back_pill(s: &App, board: &Board, card: Option<&BoardCard>, k: &'static Kit) -> El {
    let board_id = board.id.clone();
    let card_id = card.map(|c| c.id.clone());
    row()
        .key("back-to-board")
        .h(24.)
        .px(8.)
        .radius(k.radius.md)
        .gap(4.)
        .center_y()
        .fill(k.c.surface_base)
        .hover_fill(k.c.surface_hover)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(format!("Return to {} board", board.name))
        .help(with_hint(
            s,
            &format!("Return to {} board", board.name),
            Command::BackToBoard,
        ))
        .on_press(move |s: &mut App| s.open_board_at_card(board_id.clone(), card_id.clone()))
        .child(icon(&icons::CHEVRON_LEFT, 12.).color(k.c.text_muted))
        .child(
            text(board.name.clone())
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .truncate(),
        )
}

/// Compact card context strip shown above a Session's transcript when the
/// Session is linked to a board card, allowing quick inspection, column moves,
/// and jumping back to the board with this card active.
pub fn session_card_bar(s: &App, k: &'static Kit) -> Option<El> {
    let (board, card) = s.active_session_card()?;
    let column = board.columns.iter().find(|c| c.id == card.column_id);
    let col_name = column.map_or("Card", |c| c.name.as_str()).to_owned();
    let dot_color = match column.map(|c| c.kind) {
        Some(ColumnKind::Backlog) => k.c.text_faint,
        Some(ColumnKind::InProgress) => amber_accent(k),
        Some(ColumnKind::Review) => violet_accent(k),
        Some(ColumnKind::Done) => k.c.success.icon,
        _ => k.c.text_muted,
    };

    let board_id = board.id.clone();
    let board_name = board.name.clone();
    let card_id_inspect = card.id.clone();
    let card_id_board = card.id.clone();
    let card_id_col = card.id.clone();
    let cols_menu: Vec<(String, String, bool)> = board
        .columns
        .iter()
        .map(|c| (c.id.clone(), c.name.clone(), c.id == card.column_id))
        .collect();
    let other_boards_menu: Vec<(String, String)> = s
        .boards
        .list
        .iter()
        .filter(|b| b.id != board.id)
        .map(|b| (b.id.clone(), b.name.clone()))
        .collect();

    let notes_preview = card
        .notes
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned);

    let col_pill = row()
        .key("session-card-column")
        .h(22.)
        .px(8.)
        .radius(11.)
        .gap(6.)
        .center_y()
        .fill(k.c.surface_raised)
        .hover_fill(k.c.surface_hover)
        .border(1., k.c.border_weak)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(format!("Card column: {col_name}"))
        .help("Move card to another column")
        .on_press(move |_: &mut App, tx: &mut Tx| {
            let mut menu = PopupMenu::new();
            for (cid, cname, current) in &cols_menu {
                menu = menu
                    .item(PopupItem::new(format!("col:{cid}"), cname.clone()).checked(*current));
            }
            if !other_boards_menu.is_empty() {
                let mut board_menu = PopupMenu::new();
                for (bid, bname) in &other_boards_menu {
                    board_menu =
                        board_menu.item(PopupItem::new(format!("board:{bid}"), bname.clone()));
                }
                menu = menu.separator().submenu("Move to board", board_menu);
            }
            let target_card = card_id_col.clone();
            tx.popup_menu(
                menu,
                "session-card-column",
                move |s: &mut App, picked, _| match picked {
                    Some(id) if id.starts_with("col:") => {
                        s.move_card_to_column(&target_card, &id["col:".len()..], 0);
                    }
                    Some(id) if id.starts_with("board:") => {
                        s.move_card_to_board(&target_card, &id["board:".len()..]);
                    }
                    _ => {}
                },
            );
        })
        .child(el().size(6., 6.).radius(3.).fill(dot_color))
        .child(text(col_name).font(k.ty.small_medium).color(k.c.text_base));

    let card_summary = row()
        .key("session-card-open-inspector")
        .grow(1.)
        .min_w(0.)
        .h(26.)
        .px(6.)
        .radius(k.radius.md)
        .gap(8.)
        .center_y()
        .hover_fill(k.c.surface_hover)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(format!("Inspect card: {}", card.title))
        .help("Open card notes and sessions")
        .on_press(move |s: &mut App| s.toggle_session_card_inspector(&card_id_inspect))
        .child(
            text(card.title.clone())
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .truncate(),
        )
        .children(notes_preview.map(|snippet| {
            text(format!("· {snippet}"))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate()
                .shrink()
        }));

    let view_on_board = row()
        .key("session-card-to-board")
        .h(22.)
        .px(8.)
        .radius(k.radius.sm)
        .gap(4.)
        .center_y()
        .hover_fill(k.c.surface_hover)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(format!("Show card on {board_name}"))
        .help(with_hint(
            s,
            &format!("Show card on {board_name}"),
            Command::BackToBoard,
        ))
        .on_press(move |s: &mut App| {
            s.open_board_at_card(board_id.clone(), Some(card_id_board.clone()));
        })
        .child(icon(&glyphs::BOARD, 12.).color(k.c.text_muted))
        .child(
            text("Show on board")
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        );

    Some(
        row()
            .key(format!("session-card-bar/{}", card.id))
            .w_full()
            .h(36.)
            .px(14.)
            .gap(8.)
            .center_y()
            .fill(k.c.surface_base)
            .border_sides([0., 0., 1., 0.], k.c.border_weak)
            .child(col_pill)
            .child(card_summary)
            .children(s.open.as_ref().and_then(|open| {
                let key = open.key.clone();
                s.card_relocation_target(&key)?;
                Some(
                    Button::new("Folder missing · Relocate…")
                        .variant(ButtonVariant::Outline)
                        .on_press(move |s: &mut App, tx: &mut Tx| {
                            crate::actions::perform(s, &key, "repath", tx);
                        })
                        .build(k)
                        .key("relocate-card-session"),
                )
            }))
            .child(view_on_board),
    )
}

/// Main Kanban board canvas paired with the docked bottom or side card drawer.
pub fn view_main(s: &App, k: &'static Kit, window: (f32, f32)) -> El {
    let Some(board) = s.boards.active() else {
        return el();
    };
    let backlog_id = board.backlog_column().map(|c| c.id.as_str());

    let mut columns = row()
        .key(format!("board-columns/{}", board.id))
        .grow(1.)
        .min_h(0.)
        .w_full()
        .h_full()
        .gap(COLUMN_GAP)
        .px(16.)
        .py(14.)
        .scroll_x();

    for (col_idx, column) in board.columns.iter().enumerate() {
        let is_backlog = backlog_id == Some(column.id.as_str());
        columns = columns.child(column_view(
            s,
            board,
            column,
            col_idx,
            board.columns.len(),
            is_backlog,
            k,
        ));
    }

    // Trailing "+ Add column" slot.
    let add_col_slot = if let Some(edit) = &s.boards.column_add {
        col()
            .key("board-add-col-form")
            .w(240.)
            .padding(10.)
            .gap(8.)
            .radius(k.radius.lg)
            .fill(k.c.surface_base)
            .border(1., k.c.border_weak)
            .child(
                TextInput::new(edit)
                    .placeholder("Column name…")
                    .width(None)
                    .on_edit_opt(|s: &mut App| s.boards.column_add.as_mut())
                    .on_submit(|s: &mut App, _| s.submit_add_column())
                    .build(k)
                    .key("board-add-col-input"),
            )
            .child(
                row()
                    .gap(6.)
                    .justify_end()
                    .child(
                        Button::new("Cancel")
                            .variant(ButtonVariant::Outline)
                            .on_press(|s: &mut App| s.boards.column_add = None)
                            .build(k),
                    )
                    .child(
                        Button::new("Add")
                            .variant(ButtonVariant::Submit)
                            .on_press(App::submit_add_column)
                            .build(k),
                    ),
            )
    } else {
        row()
            .key("board-add-col-btn")
            .w(180.)
            .h(40.)
            .px(12.)
            .radius(k.radius.lg)
            .center_y()
            .gap(6.)
            .border(1., k.c.border_weak)
            .hover_fill(k.c.surface_hover)
            .cursor(Cursor::Pointer)
            .role("button")
            .label("Add column")
            .on_press(App::open_add_column)
            .child(icon(&icons::PLUS, 13.).color(k.c.text_muted))
            .child(
                text("Add column")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted),
            )
    };
    columns = columns.child(add_col_slot);

    let hint_bar = row()
        .key("board-footer-hints")
        .w_full()
        .h(28.)
        .px(16.)
        .center_y()
        .justify_between()
        .border_sides([1., 0., 0., 0.], k.c.border_weak)
        .child(
            text("n Add idea · ↑↓←→ Select · ⇧Arrows Move · Enter Inspect · Space Open/Start · Drag cards across columns")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate(),
        )
        .child(
            text(format!("{} cards", board.cards.len()))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );

    let board_body = col()
        .key("board-canvas")
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .w_full()
        .h_full()
        .child(columns);

    col()
        .key("board-main")
        .w_full()
        .h_full()
        .min_h(0.)
        .child(dock_card_drawer(s, board_body, k, window).grow(1.))
        .child(hint_bar)
}

/// Pairs `content` (the board or the open Session) with the card drawer, docked
/// below it or beside it.
pub fn dock_card_drawer(s: &App, content: El, k: &'static Kit, window: (f32, f32)) -> El {
    let Some(inspector) = &s.boards.inspector else {
        return content;
    };
    let layout = s.boards.inspector_layout;
    let size = s.boards.drawer_size(window);
    let Some(drawer) = card_drawer(s, inspector, layout, size, k) else {
        return content;
    };
    let handle = resize_handle(layout, size, window, k);
    let content = col()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .clip_x()
        .clip_y()
        .child(content);
    match layout {
        InspectorLayout::Bottom => col()
            .key("card-dock-bottom")
            .child(content.w_full())
            .child(handle)
            .child(drawer.w_full().h(size)),
        InspectorLayout::Side => row()
            .key("card-dock-side")
            .child(content.h_full())
            .child(handle)
            .child(drawer.h_full().w(size)),
    }
    .w_full()
    .h_full()
    .min_h(0.)
}

fn resize_handle(layout: InspectorLayout, size: f32, window: (f32, f32), k: &'static Kit) -> El {
    let handle = el()
        .key("card-drawer-resize")
        .hit()
        .fill(k.c.border_weak)
        .hover_fill(k.c.border_focus)
        .on_drag(move |s: &mut App, d, _| {
            if matches!(d.phase, Phase::Down) {
                d.data = size;
            }
            let delta = match layout {
                InspectorLayout::Bottom => d.dy,
                InspectorLayout::Side => d.dx,
            };
            s.boards.resize_drawer(d.data - delta, window);
            if matches!(d.phase, Phase::Up) {
                s.save_view_settings();
            }
        });
    match layout {
        InspectorLayout::Bottom => handle.w_full().h(4.).cursor(Cursor::ResizeRow),
        InspectorLayout::Side => handle.h_full().w(4.).cursor(Cursor::ResizeColumn),
    }
}

fn column_view(
    s: &App,
    board: &Board,
    column: &BoardColumn,
    col_idx: usize,
    total_cols: usize,
    is_backlog: bool,
    k: &'static Kit,
) -> El {
    let cards = board.cards_in_column(&column.id);
    let drag_target = s
        .boards
        .drag
        .as_ref()
        .filter(|d| d.hover_col == column.id)
        .map(|d| d.hover_index);

    let col_id_menu = column.id.clone();
    let col_name_menu = column.name.clone();
    let header_title = if let Some((renaming_id, edit)) = &s.boards.column_rename {
        if renaming_id == &column.id {
            TextInput::new(edit)
                .width(None)
                .on_edit_opt(|s: &mut App| s.boards.column_rename.as_mut().map(|(_, e)| e))
                .on_submit(|s: &mut App, _| s.submit_rename_column())
                .build(k)
                .grow(1.)
        } else {
            column_title_label(column, cards.len(), k)
        }
    } else {
        column_title_label(column, cards.len(), k)
    };

    let header = row()
        .w_full()
        .px(10.)
        .pt(10.)
        .pb(8.)
        .center_y()
        .gap(6.)
        .child(header_title)
        .child(
            IconButton::new(&icons::OUTLINE_DOTS)
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::GhostMuted)
                .label(format!("{} column actions", column.name))
                .on_press(move |_: &mut App, tx: &mut Tx| {
                    let menu = PopupMenu::new()
                        .item(PopupItem::new("rename", "Rename column"))
                        .item(PopupItem::new("left", "Move left").enabled(col_idx > 0))
                        .item(
                            PopupItem::new("right", "Move right").enabled(col_idx + 1 < total_cols),
                        )
                        .separator()
                        .item(PopupItem::new("delete", "Delete column").enabled(total_cols > 1));
                    let cid = col_id_menu.clone();
                    let cname = col_name_menu.clone();
                    tx.popup_menu(
                        menu,
                        format!("col-menu/{cid}"),
                        move |s: &mut App, picked, _| match picked {
                            Some("rename") => s.begin_rename_column(&cid, &cname),
                            Some("left") => s.move_column_by(&cid, -1),
                            Some("right") => s.move_column_by(&cid, 1),
                            Some("delete") => s.delete_column(&cid),
                            _ => {}
                        },
                    );
                })
                .build(k)
                .key(format!("col-menu/{}", column.id)),
        );

    let mut container = col()
        .key(format!("board-col/{}", column.id))
        .w(COLUMN_WIDTH)
        .h_full()
        .min_h(0.)
        .radius(k.radius.lg)
        .fill(k.c.surface_base)
        .border(
            1.,
            if drag_target.is_some() {
                k.c.border_focus.alpha(0.6)
            } else {
                k.c.border_weak
            },
        )
        .child(header);

    if is_backlog {
        container = container.child(
            row().w_full().px(8.).pb(8.).child(
                TextInput::new(&s.boards.quick_add)
                    .placeholder("+ Add idea…")
                    .width(None)
                    .on_edit_opt(|s: &mut App| Some(&mut s.boards.quick_add))
                    .on_key(|s: &mut App, event, _| {
                        let adds_another = is_cmd_return(event);
                        if adds_another {
                            s.submit_backlog_quick_add();
                        }
                        adds_another
                    })
                    .on_submit(|s: &mut App, _| s.submit_backlog_quick_add_and_open())
                    .build(k)
                    .grow(1.)
                    .key("backlog-quick-add"),
            ),
        );
    }

    let mut list = col()
        .key(format!("board-col-cards/{}", column.id))
        .grow(1.)
        .min_h(0.)
        .w_full()
        .px(8.)
        .pb(10.)
        .gap(8.)
        .scroll(ScrollSpec::default());

    if cards.is_empty() {
        if drag_target.is_some() {
            list = list.child(drop_line(k));
        } else {
            list = list.child(
                row().w_full().py(18.).center().child(
                    text(if is_backlog {
                        "Brain-dump ideas above"
                    } else {
                        "Drop a card here"
                    })
                    .font(k.ty.small)
                    .color(k.c.text_faint),
                ),
            );
        }
    } else {
        for (idx, card) in cards.iter().enumerate() {
            if drag_target == Some(idx) {
                list = list.child(drop_line(k));
            }
            list = list.child(card_view(s, board, card, k));
        }
        if drag_target.is_some_and(|i| i >= cards.len()) {
            list = list.child(drop_line(k));
        }
    }

    container.child(list)
}

fn column_title_label(column: &BoardColumn, count: usize, k: &Kit) -> El {
    let dot_color = match column.kind {
        ColumnKind::Backlog => k.c.text_faint,
        ColumnKind::InProgress => amber_accent(k),
        ColumnKind::Review => violet_accent(k),
        ColumnKind::Done => k.c.success.icon,
        ColumnKind::Custom => k.c.text_muted,
    };
    row()
        .grow(1.)
        .min_w(0.)
        .center_y()
        .gap(7.)
        .child(el().size(7., 7.).radius(3.5).fill(dot_color))
        .child(
            text(column.name.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .truncate()
                .shrink(),
        )
        .child(
            text(count.to_string())
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
}

fn drop_line(k: &Kit) -> El {
    el().w_full().h(3.).radius(1.5).fill(k.c.border_focus)
}

/// Minimal scannable card face: title, subtle notes indicator, primary session
/// live status, and quick Open / Start action.
fn card_view(s: &App, board: &Board, card: &BoardCard, k: &'static Kit) -> El {
    let selected = s.boards.selected_card.as_deref() == Some(card.id.as_str());
    let dragging = s.boards.drag.as_ref().is_some_and(|d| d.card_id == card.id);
    let live = s.primary_card_live_state(card);
    let has_notes = !card.notes.trim().is_empty();
    let primary = card.primary_session();
    let extra_sessions = card.sessions.len().saturating_sub(1);
    let has_issue = card.issue.is_some();
    let can_write_title = s.title_blocker(board, card, &card.notes).is_none();

    let card_id_drag = card.id.clone();
    let card_id_ctx = card.id.clone();
    let card_id_action = card.id.clone();
    let board_id = board.id.clone();
    let columns_for_menu: Vec<(String, String)> = board
        .columns
        .iter()
        .filter(|c| c.id != card.column_id)
        .map(|c| (c.id.clone(), c.name.clone()))
        .collect();
    let other_boards_for_menu: Vec<(String, String)> = s
        .boards
        .list
        .iter()
        .filter(|b| b.id != board.id)
        .map(|b| (b.id.clone(), b.name.clone()))
        .collect();

    let mut meta = row().w_full().center_y().justify_between().gap(6.);
    let mut left_meta = row().center_y().gap(6.).shrink().min_w(0.);

    match &live {
        CardLiveState::NeedsInput(label) => {
            left_meta = left_meta.child(
                row()
                    .h(20.)
                    .px(7.)
                    .radius(10.)
                    .gap(5.)
                    .center_y()
                    .fill(violet_accent(k).alpha(0.2))
                    .child(el().size(6., 6.).radius(3.).fill(violet_accent(k)))
                    .child(
                        text(label.clone())
                            .font(k.ty.small_medium)
                            .color(violet_ink(k)),
                    ),
            );
        }
        CardLiveState::Running(label) => {
            left_meta = left_meta.child(
                row()
                    .h(20.)
                    .px(7.)
                    .radius(10.)
                    .gap(5.)
                    .center_y()
                    .fill(amber_accent(k).alpha(0.18))
                    .child(el().size(6., 6.).radius(3.).fill(amber_accent(k)))
                    .child(
                        text(label.clone())
                            .font(k.ty.small_medium)
                            .color(amber_accent(k))
                            .truncate(),
                    ),
            );
        }
        CardLiveState::Idle => {
            if let Some(p) = primary {
                let chip_label = card
                    .worktree_branch
                    .as_deref()
                    .map(|b| b.strip_prefix("board/").unwrap_or(b))
                    .unwrap_or("Idle");
                left_meta = left_meta.child(
                    row()
                        .shrink()
                        .min_w(0.)
                        .h(20.)
                        .px(6.)
                        .radius(10.)
                        .gap(4.)
                        .center_y()
                        .fill(k.c.surface_base)
                        .child(harness_mark(p.harness, 11., k))
                        .child(
                            text(chip_label.to_owned())
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .truncate(),
                        ),
                );
            }
        }
        CardLiveState::None => {}
    }

    if extra_sessions > 0 {
        left_meta = left_meta.child(
            text(format!("+{extra_sessions}"))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    }
    if has_notes {
        left_meta = left_meta.child(
            icon(&glyphs::NOTES, 12.)
                .color(k.c.text_faint)
                .help("Has notes"),
        );
    }

    if !card.images.is_empty() {
        left_meta = left_meta.child(
            row()
                .gap(3.)
                .center_y()
                .child(icon(&glyphs::IMAGE, 12.).color(k.c.text_faint))
                .children((card.images.len() > 1).then(|| {
                    text(card.images.len().to_string())
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                }))
                .help("Has images"),
        );
    }

    let action_label = if primary.is_some() { "Open" } else { "Start" };
    let quick_btn = row()
        .key(format!("card-act/{}", card.id))
        .h(22.)
        .px(7.)
        .radius(k.radius.sm)
        .center_y()
        .fill(k.c.surface_base)
        .hover_fill(k.c.surface_hover)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(format!("{action_label} {}", card.title))
        .on_press(move |s: &mut App| s.open_or_start_card(&card_id_action))
        .child(
            text(action_label)
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        );

    meta = meta.child(left_meta).child(quick_btn);

    let face = col()
        .key(format!("board-card/{}", card.id))
        .w_full()
        .padding(10.)
        .gap(8.)
        .radius(k.radius.md)
        .fill(if dragging {
            k.c.surface_raised.alpha(0.55)
        } else {
            k.c.surface_raised
        })
        .hover_fill(k.c.surface_raised_hover)
        .border(
            1.,
            if selected || is_image_drop_target(s, &card.id) {
                k.c.border_focus
            } else {
                k.c.border_weak
            },
        )
        .cursor(Cursor::Pointer)
        .role("button")
        .label(card.title.clone())
        .on_drag(move |s: &mut App, d, _| match d.phase {
            Phase::Down => {
                d.data = 0.0;
                s.boards.selected_card = Some(card_id_drag.clone());
            }
            Phase::Move => {
                if d.dx.abs() > 6.0 || d.dy.abs() > 6.0 {
                    d.data = 1.0;
                    s.update_card_drag(&card_id_drag, d.dx, d.dy);
                }
            }
            Phase::Up => {
                if d.data > 0.5 && !d.cancelled() {
                    s.finish_card_drag();
                } else {
                    s.boards.drag = None;
                    if !d.cancelled() {
                        s.open_card_inspector(&card_id_drag, false);
                    }
                }
            }
        })
        .on_secondary_press(move |_: &mut App, press, tx: &mut Tx| {
            let mut move_menu = PopupMenu::new();
            for (cid, cname) in &columns_for_menu {
                move_menu = move_menu.item(PopupItem::new(format!("move:{cid}"), cname.clone()));
            }
            let mut menu = PopupMenu::new()
                .item(PopupItem::new("inspect", "Open inspector"))
                .item(PopupItem::new("primary", action_label));
            if has_issue {
                menu = menu.item(PopupItem::new("jira", "Open in Jira"));
            }
            let mut menu = menu
                .item(PopupItem::new("title", "Write title from notes").enabled(can_write_title))
                .submenu("Move to", move_menu);
            if !other_boards_for_menu.is_empty() {
                let mut board_menu = PopupMenu::new();
                for (bid, bname) in &other_boards_for_menu {
                    board_menu =
                        board_menu.item(PopupItem::new(format!("board:{bid}"), bname.clone()));
                }
                menu = menu.submenu("Move to board", board_menu);
            }
            let menu = menu
                .separator()
                .item(PopupItem::new("delete", "Delete card"));
            let cid = card_id_ctx.clone();
            let _ = &board_id;
            tx.popup_menu(menu, press, move |s: &mut App, picked, tx| match picked {
                Some("jira") => s.open_card_issue(&cid, tx),
                Some("inspect") => s.open_card_inspector(&cid, false),
                Some("primary") => s.open_or_start_card(&cid),
                Some("title") => s.write_card_title(&cid),
                Some("delete") => s.delete_card(&cid),
                Some(other) if other.starts_with("move:") => {
                    s.move_card_to_column(&cid, &other["move:".len()..], 0);
                }
                Some(other) if other.starts_with("board:") => {
                    s.move_card_to_board(&cid, &other["board:".len()..]);
                }
                _ => {}
            });
        })
        .child(
            text(card.title.clone())
                .font(k.ty.ui_medium)
                .color(if s.boards.titles.writing(&card.id) {
                    k.c.text_faint
                } else {
                    k.c.text_base
                })
                .wrap_anywhere(),
        )
        .child(meta);
    takes_image_drops(face, &card.id)
}

fn is_image_drop_target(s: &App, card_id: &str) -> bool {
    s.boards.drop_target.as_deref() == Some(card_id)
}

fn takes_image_drops(target: El, card_id: &str) -> El {
    let (dropped_on, hovered) = (card_id.to_owned(), card_id.to_owned());
    target
        .on_drop_files(move |s: &mut App, files, _| s.drop_card_images(&dropped_on, files))
        .accepts_extensions(IMAGE_EXTENSIONS)
        .on_drop_hover(move |s: &mut App, over, _| {
            if over {
                s.boards.drop_target = Some(hovered.clone());
            } else if is_image_drop_target(s, &hovered) {
                s.boards.drop_target = None;
            }
        })
}

const THUMBNAIL_HEIGHT: f32 = 56.;
const THUMBNAIL_WIDTHS: (f32, f32) = (64., 140.);

fn image_strip(s: &App, insp: &CardInspector, images: &[CardImage], k: &'static Kit) -> El {
    row().w_full().wrap().gap(8.).children(
        images
            .iter()
            .map(|image| image_tile(s, insp, image, k))
            .collect::<Vec<_>>(),
    )
}

fn image_tile(s: &App, insp: &CardInspector, image: &CardImage, k: &'static Kit) -> El {
    let (narrowest, widest) = THUMBNAIL_WIDTHS;
    let confirming = insp.confirm_image.as_deref() == Some(image.id.as_str());
    let thumbnail = s.boards.thumbnails.get(&image.path, &s.workers.outbox());
    let width = thumbnail.as_ref().map_or(110., |(_, ratio)| {
        (ratio * THUMBNAIL_HEIGHT).clamp(narrowest, widest)
    });
    let path = image.path.clone();
    let removed = image.id.clone();
    let tile = row()
        .key(format!("card-image/{}", image.id))
        .size(width, THUMBNAIL_HEIGHT)
        .center_y()
        .radius(k.radius.sm)
        .fill(k.c.surface_base)
        .border(1., k.c.border_weak)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(format!("Open {}", image.name))
        .help(image.name.clone())
        .on_press(move |s: &mut App, tx: &mut Tx| s.open_card_image(&path, tx));
    let tile = match &thumbnail {
        Some((pixels, _)) => tile.pixels_fit(pixels, SurfaceFit::Fit),
        None => tile.px(7.).child(
            text(image.name.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        ),
    };
    let remove = if confirming {
        Button::new("Remove")
            .variant(ButtonVariant::Submit)
            .on_press(move |s: &mut App| s.remove_card_image(&removed))
            .build(k)
            .key(format!("card-image-confirm/{}", image.id))
            .pin(Some(2.), None, Some(2.), Some(2.))
    } else {
        row()
            .size(18., 18.)
            .center()
            .radius(k.radius.sm)
            .fill(k.c.surface_raised)
            .hover_fill(k.c.surface_raised_hover)
            .border(1., k.c.border_weak)
            .cursor(Cursor::Pointer)
            .role("button")
            .label(format!("Remove {}", image.name))
            .on_press(move |s: &mut App| s.remove_card_image(&removed))
            .child(icon(&icons::CLOSE_SMALL, 12.).color(k.c.text_base))
            .key(format!("card-image-remove/{}", image.id))
            .pin(None, Some(2.), Some(2.), None)
    };
    el().size(width, THUMBNAIL_HEIGHT).child(tile).child(remove)
}

/// Board setup / Quick capture / Link session dialogs.
pub fn overlays(s: &App, k: &'static Kit, layer: &mut Vec<El>) {
    if s.jira_covers_board_dialog() {
        return;
    }
    jira::import_dialog(s, k, layer);
    board_editor_dialog(s, k, layer);
    quick_capture_dialog(s, k, layer);
    link_session_dialog(s, k, layer);
}

fn card_drawer(
    s: &App,
    insp: &CardInspector,
    layout: InspectorLayout,
    size: f32,
    k: &'static Kit,
) -> Option<El> {
    let (board, card) = s.boards.find_card(&insp.card_id)?;
    let bottom = layout == InspectorLayout::Bottom;
    let board_id = board.id.clone();
    let card_id = card.id.clone();
    let is_done = board
        .columns
        .iter()
        .find(|c| c.id == card.column_id)
        .is_some_and(|c| c.kind == ColumnKind::Done);

    // Column switcher pills
    let mut col_pills = row().wrap().gap(5.);
    for col_item in &board.columns {
        let active = col_item.id == card.column_id;
        let cid = card_id.clone();
        let target_col = col_item.id.clone();
        col_pills = col_pills.child(
            row()
                .h(24.)
                .px(8.)
                .radius(12.)
                .center_y()
                .fill(if active {
                    k.c.border_focus.alpha(0.22)
                } else {
                    k.c.surface_base
                })
                .hover_fill(k.c.surface_hover)
                .border(
                    1.,
                    if active {
                        k.c.border_focus
                    } else {
                        k.c.border_weak
                    },
                )
                .cursor(Cursor::Pointer)
                .role("button")
                .label(format!("Move to {}", col_item.name))
                .on_press(move |s: &mut App| s.move_card_to_column(&cid, &target_col, 0))
                .child(
                    text(col_item.name.clone())
                        .font(k.ty.small_medium)
                        .color(if active {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        }),
                ),
        );
    }

    // Attached sessions section
    let mut sessions_col = col().w_full().gap(6.);
    if card.sessions.is_empty() {
        sessions_col = sessions_col.child(
            text("No sessions yet. Start one or attach an existing session.")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap_anywhere(),
        );
    } else {
        for cs in &card.sessions {
            let sk = session_key(cs);
            let title = s
                .catalog
                .any(&sk)
                .map(|e| e.title.clone())
                .unwrap_or_else(|| format!("{} · {}", cs.harness.label(), cs.session_id));
            let live = s.session_live_state(&sk);
            let open_bid = board_id.clone();
            let open_cid = card_id.clone();
            let open_sk = sk.clone();
            let prim_cid = card_id.clone();
            let prim_sk = sk.clone();
            let detach_cid = card_id.clone();
            let detach_sk = sk.clone();

            let state_badge = match live {
                CardLiveState::NeedsInput(lbl) => {
                    Some(text(lbl).font(k.ty.small_medium).color(violet_ink(k)))
                }
                CardLiveState::Running(lbl) => {
                    Some(text(lbl).font(k.ty.small_medium).color(amber_accent(k)))
                }
                _ => None,
            };

            sessions_col = sessions_col.child(
                row()
                    .key(format!("card-session/{}", sk.row_key()))
                    .on_secondary_press(move |s: &mut App, press, tx: &mut Tx| {
                        crate::actions::open_session_menu(s, &sk, press.into(), tx);
                    })
                    .w_full()
                    .padding(8.)
                    .gap(8.)
                    .center_y()
                    .radius(k.radius.md)
                    .fill(k.c.surface_base)
                    .border(1., k.c.border_weak)
                    .child(harness_mark(cs.harness, 14., k))
                    .child(
                        col()
                            .grow(1.)
                            .min_w(0.)
                            .gap(2.)
                            .child(
                                text(title)
                                    .font(k.ty.small_medium)
                                    .color(k.c.text_base)
                                    .truncate(),
                            )
                            .child(
                                row()
                                    .gap(6.)
                                    .center_y()
                                    .children(cs.is_primary.then(|| {
                                        text("Primary")
                                            .font(k.ty.small_medium)
                                            .color(k.c.border_focus)
                                    }))
                                    .children(state_badge),
                            ),
                    )
                    .children((!cs.is_primary).then(|| {
                        Button::new("Primary")
                            .variant(ButtonVariant::Outline)
                            .on_press(move |s: &mut App| {
                                s.promote_card_primary_session(&prim_cid, &prim_sk);
                            })
                            .build(k)
                    }))
                    .child(
                        Button::new("Open")
                            .variant(ButtonVariant::Outline)
                            .on_press(move |s: &mut App| {
                                s.open_card_session(&open_bid, Some(&open_cid), &open_sk);
                            })
                            .build(k),
                    )
                    .child(
                        IconButton::new(&icons::CLOSE_SMALL)
                            .control_size(ControlSize::Small)
                            .variant(IconButtonVariant::GhostMuted)
                            .label("Unlink session")
                            .on_press(move |s: &mut App| {
                                s.detach_session_from_card(&detach_cid, &detach_sk);
                            })
                            .build(k),
                    ),
            );
        }
    }

    // Worktree badge if present
    let worktree_info = card.worktree_branch.as_ref().map(|branch| {
        row()
            .w_full()
            .px(9.)
            .py(6.)
            .radius(k.radius.md)
            .fill(k.c.surface_base)
            .gap(6.)
            .center_y()
            .child(
                text("Worktree")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted),
            )
            .child(
                text(branch.clone())
                    .font(k.ty.small)
                    .color(k.c.text_base)
                    .truncate(),
            )
    });

    // Start quick-launch section
    let start_section = insp.start_open.then(|| {
        let current_location =
            location_for(insp.start_computer.as_deref(), &insp.start_folder.text);
        let mut folder_chips = row().w_full().wrap().gap(5.);
        for folder in &board.folders {
            let f = folder.clone();
            let active = current_location == *folder;
            folder_chips = folder_chips.child(
                row()
                    .h(22.)
                    .px(7.)
                    .radius(11.)
                    .center_y()
                    .fill(if active {
                        k.c.border_focus.alpha(0.2)
                    } else {
                        k.c.surface_base
                    })
                    .hover_fill(k.c.surface_hover)
                    .cursor(Cursor::Pointer)
                    .role("button")
                    .label(display_folder(folder))
                    .on_press(move |s: &mut App| s.set_card_start_folder(&f))
                    .child(
                        text(short_folder(folder))
                            .font(k.ty.small)
                            .color(k.c.text_base),
                    ),
            );
        }

        let remote_host = insp
            .start_computer
            .as_deref()
            .and_then(|name| s.computers.hosts.get(name));
        let remote_offline = insp.start_computer.is_some()
            && !remote_host.is_some_and(|c| c.online());
        let target_is_remote = insp.start_computer.is_some();
        let target_can_worktree = if target_is_remote {
            !insp.start_folder.text.trim().is_empty()
        } else {
            is_git_repo(&insp.start_folder.text)
        };
        let has_existing_wt = card
            .worktree_path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());
        let existing_wt_computer = card
            .worktree_path
            .as_deref()
            .and_then(crate::computers::split)
            .map(|(host, _)| host);

        let computers = computer_choices(s, insp.start_computer.as_deref());
        let computer_row = (!computers.is_empty()).then(|| {
            let mut btns = row().gap(5.).wrap().child(
                Button::new("This Mac")
                    .variant(if insp.start_computer.is_none() {
                        ButtonVariant::Submit
                    } else {
                        ButtonVariant::Outline
                    })
                    .on_press(|s: &mut App| s.set_card_start_computer(None))
                    .build(k)
                    .key("card-start-computer-local"),
            );
            for name in computers {
                let active = insp.start_computer.as_deref() == Some(name.as_str());
                let online = s
                    .computers
                    .hosts
                    .get(&name)
                    .is_some_and(|c| c.online());
                let label = if online {
                    name.clone()
                } else {
                    format!("{name} (offline)")
                };
                let target = name.clone();
                btns = btns.child(
                    Button::new(label)
                        .variant(if active {
                            ButtonVariant::Submit
                        } else {
                            ButtonVariant::Outline
                        })
                        .on_press(move |s: &mut App| s.set_card_start_computer(Some(target.clone())))
                        .build(k)
                        .key(format!("card-start-computer/{name}")),
                );
            }
            col()
                .w_full()
                .gap(4.)
                .child(
                    text("Computer")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                )
                .child(btns)
        });

        let mut harness_row = row().gap(6.).wrap();
        for h in PROVIDERS {
            let unavailable = remote_host.is_some_and(|c| !c.providers.contains(&h));
            harness_row = harness_row.child(
                Button::new(h.label())
                    .disabled(unavailable)
                    .variant(if insp.start_harness == h {
                        ButtonVariant::Submit
                    } else {
                        ButtonVariant::Outline
                    })
                    .on_press(move |s: &mut App| {
                        if let Some(i) = s.boards.inspector.as_mut() {
                            i.start_harness = h;
                        }
                    })
                    .build(k),
            );
        }

        let busy = insp.starting.is_some();
        let folder_placeholder = if remote_host.is_some_and(|c| c.os == "windows") {
            r"C:\Users\Sam\code\project (empty = Scratch workspace)"
        } else {
            "Folder path (empty = Scratch workspace)"
        };

        col()
            .key("inspector-start-box")
            .w_full()
            .padding(10.)
            .gap(8.)
            .radius(k.radius.md)
            .fill(k.c.surface_base)
            .border(1., k.c.border_weak)
            .child(
                text(if card.sessions.is_empty() {
                    "Start session"
                } else {
                    "Start additional session"
                })
                .font(k.ty.ui_medium)
                .color(k.c.text_base),
            )
            .children(has_existing_wt.then(|| {
                let wt_label = match existing_wt_computer {
                    Some(host) => format!(
                        "Reuse card worktree on {host} ({})",
                        card.worktree_branch.as_deref().unwrap_or("worktree")
                    ),
                    None => format!(
                        "Reuse card worktree ({})",
                        card.worktree_branch.as_deref().unwrap_or("worktree")
                    ),
                };
                Switch::new(insp.start_reuse_worktree)
                    .label(wt_label)
                    .on_toggle(|s: &mut App| {
                        if let Some(i) = s.boards.inspector.as_mut() {
                            i.start_reuse_worktree = !i.start_reuse_worktree;
                        }
                    })
                    .build(k)
            }))
            .children((!has_existing_wt || !insp.start_reuse_worktree).then(|| {
                col()
                    .w_full()
                    .gap(6.)
                    .children(computer_row)
                    .children(remote_offline.then(|| {
                        text("This computer is offline. Connect to it in Settings → Computers first.")
                            .font(k.ty.small)
                            .color(k.c.danger.fg)
                    }))
                    .children((!board.folders.is_empty()).then_some(folder_chips))
                    .child(
                        row()
                            .w_full()
                            .gap(6.)
                            .center_y()
                            .child(
                                col().grow(1.).min_w(0.).child(
                                    TextInput::new(&insp.start_folder)
                                        .placeholder(folder_placeholder)
                                        .width(None)
                                        .on_edit_opt(|s: &mut App| {
                                            s.boards.inspector.as_mut().map(|i| &mut i.start_folder)
                                        })
                                        .on_change(|s: &mut App, _| {
                                            if let Some(i) = s.boards.inspector.as_mut() {
                                                i.start_use_worktree = if i.start_computer.is_some()
                                                {
                                                    !i.start_folder.text.trim().is_empty()
                                                } else {
                                                    is_git_repo(&i.start_folder.text)
                                                };
                                            }
                                        })
                                        .build(k),
                                ),
                            )
                            .children((!target_is_remote).then(|| {
                                Button::new("Choose…")
                                    .variant(ButtonVariant::Outline)
                                    .disabled(s.demo.is_some())
                                    .on_press(|s: &mut App, tx: &mut Tx| {
                                        let dir = s
                                            .boards
                                            .inspector
                                            .as_ref()
                                            .map(|i| {
                                                std::path::PathBuf::from(i.start_folder.text.trim())
                                            })
                                            .filter(|p| p.is_absolute());
                                        tx.open_folder(
                                            rune::FileDialogOptions {
                                                title: "Choose folder for session".into(),
                                                directory: dir,
                                                ..Default::default()
                                            },
                                            |s: &mut App, res, _| {
                                                if let Ok(Some(p)) = res {
                                                    if let Some(str_p) = p.to_str() {
                                                        if let Some(i) = s.boards.inspector.as_mut()
                                                        {
                                                            i.start_folder = TextEdit::new(str_p);
                                                            i.start_use_worktree =
                                                                is_git_repo(str_p);
                                                        }
                                                    }
                                                }
                                            },
                                        );
                                    })
                                    .build(k)
                            })),
                    )
                    .child(
                        col()
                            .w_full()
                            .gap(2.)
                            .child(
                                Switch::new(insp.start_use_worktree && target_can_worktree)
                                    .label("Use new Git worktree")
                                    .disabled(!target_can_worktree)
                                    .on_toggle(|s: &mut App| {
                                        if let Some(i) = s.boards.inspector.as_mut() {
                                            i.start_use_worktree = !i.start_use_worktree;
                                        }
                                    })
                                    .build(k),
                            )
                            .children((!target_can_worktree && !target_is_remote).then(|| {
                                text("Target folder is not a Git repository")
                                    .font(k.ty.small)
                                    .color(k.c.text_faint)
                            })),
                    )
                    .children((insp.start_use_worktree && target_can_worktree).then(|| {
                        TextInput::new(&insp.start_branch)
                            .label("Branch")
                            .placeholder(branch_slug(&card.title))
                            .width(None)
                            .on_edit_opt(|s: &mut App| {
                                s.boards.inspector.as_mut().map(|i| &mut i.start_branch)
                            })
                            .build(k)
                    }))
            }))
            .child(harness_row)
            .child(
                row()
                    .w_full()
                    .gap(8.)
                    .justify_end()
                    .child(
                        Button::new(if busy {
                            "Preparing…"
                        } else {
                            "Start immediately"
                        })
                        .variant(ButtonVariant::Outline)
                        .disabled(busy)
                        .on_press(|s: &mut App| s.start_card_session(true))
                        .build(k)
                        .key("card-start-immediate"),
                    )
                    .child(
                        Button::new(if busy {
                            "Preparing…"
                        } else {
                            "Create Draft & Open"
                        })
                        .variant(ButtonVariant::Submit)
                        .disabled(busy)
                        .on_press(|s: &mut App| s.start_card_session(false))
                        .build(k)
                        .key("card-start-draft"),
                    ),
            )
    });

    // Attach existing session picker
    let attach_section = insp.attach_open.then(|| {
        let q = insp.attach_query.text.trim().to_lowercase();
        let mut results = col()
            .w_full()
            .gap(4.)
            .max_h(160.)
            .scroll(ScrollSpec::default());
        let mut shown = 0usize;
        for entry in s.catalog.live().entries() {
            let ek = entry.key();
            if card
                .sessions
                .iter()
                .any(|cs| cs.harness == ek.harness && cs.session_id == ek.id)
            {
                continue;
            }
            if !q.is_empty() && !entry.title.to_lowercase().contains(&q) {
                continue;
            }
            let attach_cid = card_id.clone();
            let attach_key = ek.clone();
            results = results.child(
                row()
                    .w_full()
                    .h(28.)
                    .px(8.)
                    .radius(k.radius.sm)
                    .center_y()
                    .gap(7.)
                    .hover_fill(k.c.surface_hover)
                    .cursor(Cursor::Pointer)
                    .role("button")
                    .label(format!("Attach {}", entry.title))
                    .on_press(move |s: &mut App| {
                        s.attach_session_to_card(&attach_cid, &attach_key, false);
                    })
                    .child(harness_mark(ek.harness, 12., k))
                    .child(
                        text(entry.title.clone())
                            .font(k.ty.small)
                            .color(k.c.text_base)
                            .truncate()
                            .grow(1.)
                            .shrink(),
                    ),
            );
            shown += 1;
            if shown >= 12 {
                break;
            }
        }
        if shown == 0 {
            results = results.child(
                text("No matching live sessions")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .py(6.),
            );
        }
        col()
            .w_full()
            .padding(10.)
            .gap(6.)
            .radius(k.radius.md)
            .fill(k.c.surface_base)
            .border(1., k.c.border_weak)
            .child(
                TextInput::new(&insp.attach_query)
                    .placeholder("Filter live sessions…")
                    .width(None)
                    .on_edit_opt(|s: &mut App| {
                        s.boards.inspector.as_mut().map(|i| &mut i.attach_query)
                    })
                    .build(k),
            )
            .child(results)
    });

    let cleanup_cid = card_id.clone();
    let delete_cid = card_id.clone();
    let has_cleanup_targets = !card.sessions.is_empty() || card.worktree_id.is_some();

    let layout_toggle = IconButton::new(if bottom {
        &glyphs::SPLIT
    } else {
        &glyphs::STACK
    })
    .variant(IconButtonVariant::GhostMuted)
    .label(layout.toggle_label())
    .help(with_hint(s, layout.toggle_label(), Command::CardDrawer))
    .on_press(App::toggle_inspector_layout)
    .build(k)
    .key("card-drawer-layout");
    let close = IconButton::new(&icons::CLOSE_SMALL)
        .variant(IconButtonVariant::GhostMuted)
        .label("Close card")
        .help("Close card (⌘↩ or Esc)")
        .on_press(App::close_card_inspector)
        .build(k)
        .key("close-inspector");

    let board_pill = (s.boards.list.len() > 1).then(|| {
        let boards_menu: Vec<(String, String, bool)> = s
            .boards
            .list
            .iter()
            .map(|b| (b.id.clone(), b.name.clone(), b.id == board.id))
            .collect();
        let move_cid = card_id.clone();
        let current_board_name = board.name.clone();
        row()
            .key("card-drawer-board")
            .h(24.)
            .px(8.)
            .radius(k.radius.md)
            .gap(5.)
            .center_y()
            .shrink()
            .min_w(0.)
            .fill(k.c.surface_base)
            .hover_fill(k.c.surface_hover)
            .border(1., k.c.border_weak)
            .cursor(Cursor::Pointer)
            .role("button")
            .label(format!("Board: {current_board_name}"))
            .help("Move card to another board")
            .on_press(move |_: &mut App, tx: &mut Tx| {
                let mut menu = PopupMenu::new();
                for (bid, bname, current) in &boards_menu {
                    menu = menu.item(PopupItem::new(bid.clone(), bname.clone()).checked(*current));
                }
                let cid = move_cid.clone();
                tx.popup_menu(menu, "card-drawer-board", move |s: &mut App, picked, _| {
                    if let Some(target_board) = picked {
                        s.move_card_to_board(&cid, target_board);
                    }
                });
            })
            .child(icon(&glyphs::BOARD, 12.).color(k.c.text_muted))
            .child(
                text(current_board_name)
                    .font(k.ty.small_medium)
                    .color(k.c.text_base)
                    .truncate()
                    .shrink(),
            )
            .child(icon(&icons::CHEVRON_DOWN, 11.).color(k.c.text_muted))
    });

    let (header_pills, body_pills) = if bottom {
        (Some(col_pills), None)
    } else {
        (None, Some(col_pills))
    };
    let header = row()
        .w_full()
        .h(40.)
        .px(14.)
        .center_y()
        .gap(10.)
        .border_sides([0., 0., 1., 0.], k.c.border_weak)
        .child(
            text("Card details")
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .single_line(),
        )
        .children(jira::issue_button(card, k))
        .children(board_pill)
        .child(row().grow(1.).min_w(0.).clip_x().children(header_pills))
        .child(row().gap(2.).center_y().child(layout_toggle).child(close));

    let title_cid = card_id.clone();
    let title_blocker = s.title_blocker(board, card, &insp.notes.text);
    let write_title = IconButton::new(&glyphs::WRITE_TITLE)
        .control_size(ControlSize::Small)
        .variant(IconButtonVariant::GhostMuted)
        .label("Write title from notes")
        .help(title_blocker.unwrap_or("Write title from notes"))
        .disabled(title_blocker.is_some())
        .on_press(move |s: &mut App| s.write_card_title(&title_cid))
        .build(k)
        .key("card-write-title");
    let details = col()
        .w_full()
        .gap(10.)
        .children(body_pills)
        .child(
            TextInput::new(&insp.title)
                .label("Title")
                .width(None)
                .trailing(write_title)
                .on_edit_opt(|s: &mut App| s.boards.inspector.as_mut().map(|i| &mut i.title))
                .on_change(|s: &mut App, tx| s.card_edited(tx))
                .on_input_paste(|s: &mut App, data, _| s.paste_card_images(data))
                .on_submit(|s: &mut App, _| s.save_inspector_edits())
                .build(k)
                .key("inspector-title"),
        )
        .child(
            col()
                .w_full()
                .gap(4.)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            text("Notes (Markdown)")
                                .font(k.ty.small_medium)
                                .color(k.c.text_muted),
                        )
                        .child(
                            IconButton::new(&glyphs::IMAGE)
                                .control_size(ControlSize::Small)
                                .variant(IconButtonVariant::GhostMuted)
                                .label("Add images")
                                .help("Add images, or paste or drop them on the card")
                                .on_press(App::choose_card_images)
                                .build(k)
                                .key("card-add-images"),
                        ),
                )
                .child(
                    TextArea::new(&insp.notes)
                        .placeholder("Capture ideas, context, acceptance criteria…")
                        .rows(notes_rows(layout, size, !card.images.is_empty()))
                        .return_inserts_newline(true)
                        .on_edit_opt(|s: &mut App| {
                            s.boards.inspector.as_mut().map(|i| &mut i.notes)
                        })
                        .on_change(|s: &mut App, tx| s.card_edited(tx))
                        .on_input_paste(|s: &mut App, data, _| s.paste_card_images(data))
                        .build(k)
                        .w_full()
                        .key("inspector-notes"),
                ),
        )
        .children((!card.images.is_empty()).then(|| image_strip(s, insp, &card.images, k)));

    let session_actions = row()
        .gap(6.)
        .child(
            Button::new("Attach…")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut App| {
                    if let Some(i) = s.boards.inspector.as_mut() {
                        i.attach_open = !i.attach_open;
                        i.attach_query.focused = i.attach_open;
                    }
                })
                .build(k),
        )
        .child(
            Button::new(if card.sessions.is_empty() {
                "Start"
            } else {
                "+ Start"
            })
            .variant(ButtonVariant::Submit)
            .on_press(|s: &mut App| {
                if let Some(i) = s.boards.inspector.as_mut() {
                    i.start_open = !i.start_open;
                }
            })
            .build(k)
            .key("inspector-toggle-start"),
        );
    let work = col()
        .w_full()
        .gap(8.)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text(format!("Sessions ({})", card.sessions.len()))
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base),
                )
                .child(session_actions),
        )
        .children(start_section)
        .children(attach_section)
        .children(worktree_info)
        .child(sessions_col);

    let actions = row()
        .w_full()
        .px(14.)
        .py(8.)
        .center_y()
        .justify_between()
        .gap(8.)
        .border_sides([1., 0., 0., 0.], k.c.border_weak)
        .child(
            Button::new(if insp.confirm_delete {
                "Confirm delete"
            } else {
                "Delete card"
            })
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut App| {
                let confirmed = s
                    .boards
                    .inspector
                    .as_mut()
                    .is_some_and(|i| std::mem::replace(&mut i.confirm_delete, true));
                if confirmed {
                    s.delete_card(&delete_cid);
                }
            })
            .build(k),
        )
        .children(has_cleanup_targets.then(|| {
            Button::new(if insp.cleaning.is_some() {
                "Cleaning up…"
            } else {
                "Archive & clean worktree"
            })
            .variant(if is_done {
                ButtonVariant::Submit
            } else {
                ButtonVariant::Outline
            })
            .disabled(insp.cleaning.is_some())
            .on_press(move |s: &mut App| {
                s.cleanup_card_sessions_and_worktree(&cleanup_cid);
            })
            .build(k)
            .key("card-cleanup")
        }));

    let scroller = |key: &'static str| {
        col()
            .key(key)
            .grow(1.)
            .min_w(0.)
            .min_h(0.)
            .px(14.)
            .py(12.)
            .gap(14.)
            .scroll(ScrollSpec::default())
    };
    let drawer = col()
        .key("card-drawer")
        .on_key_preview(|s: &mut App, event, _| s.close_card_on_cmd_return(event))
        .min_h(0.)
        .fill(if is_image_drop_target(s, &card.id) {
            k.c.surface_raised_hover
        } else {
            k.c.surface_raised
        })
        .child(header);
    let drawer = if bottom {
        drawer.child(
            row()
                .w_full()
                .grow(1.)
                .min_h(0.)
                .child(
                    scroller("card-drawer-details")
                        .w_frac(0.5)
                        .h_full()
                        .child(details),
                )
                .child(
                    col()
                        .w_frac(0.5)
                        .h_full()
                        .min_w(0.)
                        .min_h(0.)
                        .border_sides([0., 0., 0., 1.], k.c.border_weak)
                        .child(scroller("card-drawer-work").w_full().child(work))
                        .child(actions),
                ),
        )
    } else {
        drawer
            .child(
                scroller("card-drawer-body")
                    .w_full()
                    .child(details)
                    .child(work),
            )
            .child(actions)
    };
    Some(takes_image_drops(drawer, &card.id))
}

/// Lets the notes field use the height of a bottom drawer.
fn notes_rows(layout: InspectorLayout, size: f32, has_images: bool) -> usize {
    const AROUND_NOTES: f32 = 138.;
    const ROW_HEIGHT: f32 = 17.7;
    match layout {
        InspectorLayout::Bottom => {
            let images = if has_images {
                THUMBNAIL_HEIGHT + 10.
            } else {
                0.
            };
            (((size - AROUND_NOTES - images) / ROW_HEIGHT) as usize).max(3)
        }
        InspectorLayout::Side => 8,
    }
}

fn board_editor_dialog(s: &App, k: &'static Kit, layer: &mut Vec<El>) {
    let Some(ed) = &s.boards.editor else {
        return;
    };
    let heading = if ed.board_id.is_some() {
        "Board settings"
    } else {
        "New board"
    };

    let mut folder_rows = col().w_full().gap(5.);
    if ed.folders.is_empty() {
        folder_rows = folder_rows.child(
            text("No folders linked yet. Cards without a folder use a Scratch workspace.")
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    } else {
        for folder in &ed.folders {
            let is_def = ed.default_folder.as_deref() == Some(folder.as_str());
            let f_def = folder.clone();
            let f_rm = folder.clone();
            folder_rows = folder_rows.child(
                row()
                    .w_full()
                    .px(8.)
                    .py(6.)
                    .gap(8.)
                    .center_y()
                    .radius(k.radius.md)
                    .fill(k.c.surface_base)
                    .child(
                        text(display_folder(folder))
                            .font(k.ty.small)
                            .color(k.c.text_base)
                            .truncate()
                            .grow(1.)
                            .shrink(),
                    )
                    .child(if is_def {
                        text("Default")
                            .font(k.ty.small_medium)
                            .color(k.c.border_focus)
                    } else {
                        Button::new("Set default")
                            .variant(ButtonVariant::Outline)
                            .on_press(move |s: &mut App| {
                                s.editor_set_default_folder(f_def.clone());
                            })
                            .build(k)
                    })
                    .child(
                        IconButton::new(&icons::CLOSE_SMALL)
                            .control_size(ControlSize::Small)
                            .variant(IconButtonVariant::GhostMuted)
                            .label("Remove folder")
                            .on_press(move |s: &mut App| s.editor_remove_folder(&f_rm))
                            .build(k),
                    ),
            );
        }
    }

    let computers = computer_choices(s, ed.default_computer.as_deref());
    let default_computer_section = (!computers.is_empty()).then(|| {
        let mut comp_row = row().gap(6.).wrap().child(
            Button::new("This Mac")
                .variant(if ed.default_computer.is_none() {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::Outline
                })
                .on_press(|s: &mut App| s.editor_set_default_computer(None))
                .build(k),
        );
        for name in &computers {
            let target = name.clone();
            comp_row = comp_row.child(
                Button::new(name.clone())
                    .variant(if ed.default_computer.as_deref() == Some(name.as_str()) {
                        ButtonVariant::Submit
                    } else {
                        ButtonVariant::Outline
                    })
                    .on_press(move |s: &mut App| {
                        s.editor_set_default_computer(Some(target.clone()));
                    })
                    .build(k),
            );
        }
        col()
            .w_full()
            .gap(6.)
            .child(
                text("Default computer")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted),
            )
            .child(comp_row)
    });

    let folder_computer_row = (!computers.is_empty()).then(|| {
        let mut row_el = row().gap(5.).wrap().child(
            Button::new("This Mac")
                .variant(if ed.new_folder_computer.is_none() {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::Outline
                })
                .on_press(|s: &mut App| {
                    if let Some(ed) = s.boards.editor.as_mut() {
                        ed.new_folder_computer = None;
                    }
                })
                .build(k),
        );
        for name in &computers {
            let target = name.clone();
            row_el = row_el.child(
                Button::new(name.clone())
                    .variant(
                        if ed.new_folder_computer.as_deref() == Some(name.as_str()) {
                            ButtonVariant::Submit
                        } else {
                            ButtonVariant::Outline
                        },
                    )
                    .on_press(move |s: &mut App| {
                        if let Some(ed) = s.boards.editor.as_mut() {
                            ed.new_folder_computer = Some(target.clone());
                        }
                    })
                    .build(k),
            );
        }
        row_el
    });
    let new_folder_placeholder = ed
        .new_folder_computer
        .as_deref()
        .and_then(|name| s.computers.hosts.get(name))
        .filter(|c| c.os == "windows")
        .map_or("/path/to/repo-or-folder", |_| r"C:\Users\Sam\code\project");

    let mut harness_row = row().gap(6.).wrap().child(
        Button::new("Auto")
            .variant(if ed.default_harness.is_none() {
                ButtonVariant::Submit
            } else {
                ButtonVariant::Outline
            })
            .on_press(|s: &mut App| {
                if let Some(ed) = s.boards.editor.as_mut() {
                    ed.default_harness = None;
                }
            })
            .build(k),
    );
    for h in PROVIDERS {
        harness_row = harness_row.child(
            Button::new(h.label())
                .variant(if ed.default_harness == Some(h) {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::Outline
                })
                .on_press(move |s: &mut App| {
                    if let Some(ed) = s.boards.editor.as_mut() {
                        ed.default_harness = Some(h);
                    }
                })
                .build(k),
        );
    }

    let content = col()
        .w_full()
        .gap(12.)
        .child(
            TextInput::new(&ed.name)
                .label("Board name")
                .placeholder("e.g. Visma administration, Interlinked, First Term")
                .width(None)
                .on_edit_opt(|s: &mut App| s.boards.editor.as_mut().map(|e| &mut e.name))
                .on_submit(|s: &mut App, _| s.save_board_editor())
                .build(k)
                .key("board-editor-name"),
        )
        .children(default_computer_section)
        .child(
            col()
                .w_full()
                .gap(6.)
                .child(
                    text("Linked folders (optional)")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                )
                .child(folder_rows)
                .children(folder_computer_row)
                .child(
                    row()
                        .w_full()
                        .gap(6.)
                        .center_y()
                        .child(
                            TextInput::new(&ed.new_folder)
                                .placeholder(new_folder_placeholder)
                                .width(None)
                                .on_edit_opt(|s: &mut App| {
                                    s.boards.editor.as_mut().map(|e| &mut e.new_folder)
                                })
                                .on_submit(|s: &mut App, _| {
                                    let p = s
                                        .boards
                                        .editor
                                        .as_ref()
                                        .map(|e| e.new_folder.text.clone())
                                        .unwrap_or_default();
                                    s.editor_add_folder(p);
                                })
                                .build(k)
                                .grow(1.),
                        )
                        .child(
                            Button::new("Add")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut App| {
                                    let p = s
                                        .boards
                                        .editor
                                        .as_ref()
                                        .map(|e| e.new_folder.text.clone())
                                        .unwrap_or_default();
                                    s.editor_add_folder(p);
                                })
                                .build(k),
                        )
                        .children(ed.new_folder_computer.is_none().then(|| {
                            Button::new("Choose…")
                                .variant(ButtonVariant::Outline)
                                .disabled(s.demo.is_some())
                                .on_press(|_: &mut App, tx: &mut Tx| {
                                    tx.open_folder(
                                        rune::FileDialogOptions {
                                            title: "Link a folder to this board".into(),
                                            ..Default::default()
                                        },
                                        |s: &mut App, res, _| {
                                            if let Ok(Some(dir)) = res {
                                                if let Some(p) = dir.to_str() {
                                                    s.editor_add_folder(p.to_owned());
                                                }
                                            }
                                        },
                                    );
                                })
                                .build(k)
                        })),
                ),
        )
        .child(
            Switch::new(ed.default_worktree)
                .label("Default to new Git worktree when starting cards")
                .on_toggle(|s: &mut App| {
                    if let Some(ed) = s.boards.editor.as_mut() {
                        ed.default_worktree = !ed.default_worktree;
                    }
                })
                .build(k),
        )
        .child(
            col()
                .w_full()
                .gap(6.)
                .child(
                    text("Default agent")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                )
                .child(harness_row),
        )
        .child(jira::project_section(s, ed, k))
        .children(
            ed.error
                .as_ref()
                .map(|err| text(err.clone()).font(k.ty.small).color(k.c.danger.fg)),
        )
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(if ed.board_id.is_some() {
                    Button::new(if ed.confirm_delete {
                        "Confirm delete board"
                    } else {
                        "Delete board"
                    })
                    .variant(ButtonVariant::Outline)
                    .on_press(App::delete_board_from_editor)
                    .build(k)
                } else {
                    el()
                })
                .child(
                    row()
                        .gap(8.)
                        .child(
                            Button::new("Cancel")
                                .variant(ButtonVariant::Outline)
                                .on_press(|s: &mut App| s.boards.editor = None)
                                .build(k),
                        )
                        .child(
                            Button::new("Save")
                                .variant(ButtonVariant::Submit)
                                .on_press(App::save_board_editor)
                                .build(k)
                                .key("board-editor-save"),
                        ),
                ),
        );

    Dialog::new("board-editor", heading)
        .width(560.)
        .fit()
        .body_padded(true)
        .open(true)
        .on_close(|s: &mut App| s.boards.editor = None)
        .child(content)
        .build(k, layer);
}

fn quick_capture_dialog(s: &App, k: &'static Kit, layer: &mut Vec<El>) {
    let Some(cap) = &s.boards.capture else {
        return;
    };
    let mut board_chips = row().w_full().wrap().gap(6.);
    for board in &s.boards.list {
        let active = cap.board_id.as_deref() == Some(board.id.as_str());
        let bid = board.id.clone();
        board_chips = board_chips.child(
            Button::new(board.name.clone())
                .variant(if active {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::Outline
                })
                .on_press(move |s: &mut App| {
                    if let Some(c) = s.boards.capture.as_mut() {
                        c.board_id = Some(bid.clone());
                    }
                })
                .build(k),
        );
    }

    let content = col()
        .w_full()
        .gap(12.)
        .child(board_chips)
        .child(
            TextArea::new(&cap.text)
                .placeholder("What’s the idea?")
                .rows(4)
                .width(None)
                .on_edit_opt(|s: &mut App| s.boards.capture.as_mut().map(|c| &mut c.text))
                .on_submit(|s: &mut App, _| s.submit_quick_capture())
                .build(k)
                .key("quick-capture-input"),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    text("Return to save, ⇧Return for a new line")
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .grow(1.),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut App| s.boards.capture = None)
                        .build(k),
                )
                .child(
                    Button::new("Save idea")
                        .variant(ButtonVariant::Submit)
                        .on_press(App::submit_quick_capture)
                        .build(k)
                        .key("quick-capture-save"),
                ),
        );

    Dialog::new("quick-capture", "Capture idea")
        .width(520.)
        .fit()
        .body_padded(true)
        .open(true)
        .on_close(|s: &mut App| s.boards.capture = None)
        .child(content)
        .build(k, layer);
}

fn link_session_dialog(s: &App, k: &'static Kit, layer: &mut Vec<El>) {
    let Some(picker) = &s.boards.link_picker else {
        return;
    };
    let sk = picker.session_key.clone();
    let mut board_chips = row().w_full().wrap().gap(6.);
    for board in &s.boards.list {
        let active = picker.selected_board.as_deref() == Some(board.id.as_str());
        let bid = board.id.clone();
        board_chips = board_chips.child(
            Button::new(board.name.clone())
                .variant(if active {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::Outline
                })
                .on_press(move |s: &mut App| {
                    if let Some(p) = s.boards.link_picker.as_mut() {
                        p.selected_board = Some(bid.clone());
                    }
                })
                .build(k),
        );
    }

    let q = picker.query.text.trim().to_lowercase();
    let mut cards_list = col()
        .w_full()
        .gap(4.)
        .max_h(260.)
        .scroll(ScrollSpec::default());
    if let Some(board) = picker
        .selected_board
        .as_deref()
        .and_then(|id| s.boards.board(id))
    {
        let new_bid = board.id.clone();
        let new_sk = sk.clone();
        cards_list = cards_list.child(
            row()
                .w_full()
                .h(32.)
                .px(8.)
                .radius(k.radius.md)
                .center_y()
                .gap(8.)
                .fill(k.c.surface_base)
                .hover_fill(k.c.surface_hover)
                .cursor(Cursor::Pointer)
                .role("button")
                .label("Create new card for this session")
                .on_press(move |s: &mut App| s.link_session_as_new_card(&new_bid, &new_sk))
                .child(icon(&icons::PLUS, 13.).color(k.c.border_focus))
                .child(
                    text(format!(
                        "Create new card in {} for this session",
                        board.name
                    ))
                    .font(k.ty.small_medium)
                    .color(k.c.text_base),
                ),
        );

        for card in &board.cards {
            if !q.is_empty() && !card.title.to_lowercase().contains(&q) {
                continue;
            }
            let cid = card.id.clone();
            let link_sk = sk.clone();
            let col_name = board
                .columns
                .iter()
                .find(|c| c.id == card.column_id)
                .map(|c| c.name.as_str())
                .unwrap_or("");
            cards_list = cards_list.child(
                row()
                    .w_full()
                    .h(32.)
                    .px(8.)
                    .radius(k.radius.md)
                    .center_y()
                    .justify_between()
                    .gap(8.)
                    .hover_fill(k.c.surface_hover)
                    .cursor(Cursor::Pointer)
                    .role("button")
                    .label(format!("Link to {}", card.title))
                    .on_press(move |s: &mut App| {
                        s.attach_session_to_card(&cid, &link_sk, false);
                        s.boards.link_picker = None;
                        s.toast("Linked session to card", None, false);
                    })
                    .child(
                        text(card.title.clone())
                            .font(k.ty.small)
                            .color(k.c.text_base)
                            .truncate()
                            .grow(1.)
                            .shrink(),
                    )
                    .child(
                        text(col_name.to_owned())
                            .font(k.ty.small)
                            .color(k.c.text_faint),
                    ),
            );
        }
    }

    let content = col()
        .w_full()
        .gap(10.)
        .child(board_chips)
        .child(
            TextInput::new(&picker.query)
                .placeholder("Filter cards…")
                .width(None)
                .on_edit_opt(|s: &mut App| s.boards.link_picker.as_mut().map(|p| &mut p.query))
                .build(k),
        )
        .child(cards_list);

    Dialog::new("link-session", "Link session to board card")
        .width(500.)
        .fit()
        .body_padded(true)
        .open(true)
        .on_close(|s: &mut App| s.boards.link_picker = None)
        .child(content)
        .build(k, layer);
}
