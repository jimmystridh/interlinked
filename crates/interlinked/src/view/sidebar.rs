//! The sidebar: search, view controls, the Session list (By Project or By
//! Date) and the Archived / Settings entries.

use std::borrow::Cow;

use agent_history_lib::SessionOperation;
use agent_history_lib::{Activity, Harness, SessionScope};
use rune::Shadow;
use rune::{col, icon, row, text, Cursor, El, PopupMenu, Tx};
use rune_kit::shell::{RowStatus, Sidebar, SidebarHeader, SidebarRow};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit};
use rune_theme_opencode::icons;
use uuid::Uuid;

use crate::catalog::{
    project_title, relative_time, Entry, RecentOrder, SessionKey, SidebarItem, SidebarMode,
};
use crate::runner::Prompt;
use crate::shortcuts::Command;
use crate::state::App;
use crate::view::{glyphs, harness_mark, labels};
use crate::workspace::Panel;

fn height(s: &App) -> f32 {
    if s.compact {
        34.
    } else {
        46.
    }
}

const COMPUTER_FILTER: &str = "computer-filter";
const PROJECT_FILTER: &str = "project-filter";

struct ProjectOption {
    name: String,
    path: String,
    count: usize,
    rank: u8,
    pinned: bool,
}

fn project_options(s: &App, query: &str) -> Vec<ProjectOption> {
    let mut counts = std::collections::HashMap::new();
    for entry in s.catalog.entries() {
        let key = entry.key();
        if matches!(s.panel, Some(Panel::New { .. })) {
            let path = entry.project_key();
            let matches = match crate::computers::split(&path) {
                Some((host, cwd)) => s.computers.new_on.as_deref() == Some(host) && !cwd.is_empty(),
                None => {
                    s.computers.new_on.is_none()
                        && std::path::Path::new(path.as_ref()).is_absolute()
                }
            };
            if matches {
                *counts.entry(path).or_insert(0usize) += 1;
            }
        } else if s.computers.matches_filter(&key)
            && s.row_for(&key) == &key
            && (s.scope == SessionScope::Archive || s.snoozes.visible(&key))
        {
            *counts.entry(entry.project_key()).or_insert(0usize) += 1;
        }
    }
    let query = query.trim().to_lowercase();
    let mut projects: Vec<_> = counts
        .into_iter()
        .filter_map(|(key, count)| {
            let name = project_title(&key);
            let folder = crate::computers::project_folder(&key).to_lowercase();
            let searchable = format!("{name} {key}").replace('\\', "/").to_lowercase();
            if !query
                .split_whitespace()
                .all(|word| searchable.contains(&word.replace('\\', "/")))
            {
                return None;
            }
            let rank = if query.is_empty() || folder == query {
                0
            } else if folder.starts_with(&query) {
                1
            } else if folder.contains(&query) {
                2
            } else {
                3
            };
            Some(ProjectOption {
                rank,
                pinned: s.pinned_projects.contains(key.as_ref()),
                name,
                path: key.into_owned(),
                count,
            })
        })
        .collect();
    projects.sort_by_cached_key(|p| (!p.pinned, p.rank, p.name.to_lowercase(), p.path.clone()));
    projects
}

pub(crate) fn open_project_menu(s: &mut App, _: &mut Tx) {
    s.blur_composer();
    let mut edit = rune::TextEdit::new("");
    edit.focused = true;
    s.project_picker = Some(crate::state::ProjectPicker { edit, selected: 0 });
}

fn choose_project(s: &mut App, key: Option<String>) {
    if let Some(Panel::New { path, .. }) = &mut s.panel {
        let Some(key) = key else { return };
        let cwd = crate::computers::split(&key).map_or(key.as_str(), |(_, path)| path);
        *path = rune::TextEdit::new(cwd);
        path.focused = true;
        s.project_picker = None;
        s.folder_changed();
    } else {
        s.filter_project(key);
    }
}

pub fn projects(s: &App, k: &'static Kit, layer: &mut Vec<El>) {
    use rune::{Key, KeyEvent};
    use rune_kit::{Dialog, TextInput};
    let Some(p) = &s.project_picker else { return };
    let options = project_options(s, &p.edit.text);
    let picking_folder = matches!(s.panel, Some(Panel::New { .. }));
    let all = !picking_folder && p.edit.text.trim().is_empty();
    let count = options.len() + usize::from(all);
    let selected = p.selected.min(count.saturating_sub(1));
    let input = TextInput::new(&p.edit)
        .placeholder("Search projects by name or path")
        .leading_icon(&icons::MAGNIFYING_GLASS)
        .large()
        .plain()
        .on_edit_opt(|s: &mut App| s.project_picker.as_mut().map(|p| &mut p.edit))
        .on_change(|s: &mut App, tx: &mut Tx| {
            if let Some(p) = &mut s.project_picker {
                p.selected = 0;
            }
            tx.scroll_to_instant("project-options", 0., 0.);
        })
        .on_key(move |s: &mut App, event: &KeyEvent, tx: &mut Tx| {
            let Some(p) = &mut s.project_picker else {
                return false;
            };
            p.selected = match event.key {
                Key::Down if count > 0 => (selected + 1) % count,
                Key::Up if count > 0 => (selected + count - 1) % count,
                _ => return false,
            };
            tx.scroll_into_view(format!("project-choice/{}", p.selected));
            true
        })
        .on_submit(move |s: &mut App, _: &mut Tx| {
            let Some(p) = &s.project_picker else { return };
            if all && selected == 0 {
                s.filter_project(None);
            } else if let Some(item) = project_options(s, &p.edit.text)
                .into_iter()
                .nth(selected - usize::from(all))
            {
                choose_project(s, Some(item.path));
            }
        })
        .build(k)
        .key("project-input");
    let mut search = row()
        .w_full()
        .center_y()
        .px(10.)
        .py(8.)
        .child(col().grow(1.).min_w(0.).child(input));
    if !p.edit.text.is_empty() {
        search = search.child(
            IconButton::new(&icons::CLOSE_SMALL)
                .variant(IconButtonVariant::GhostMuted)
                .label("Clear project search")
                .help("Clear search")
                .on_press(|s: &mut App, tx: &mut Tx| {
                    open_project_menu(s, tx);
                    tx.scroll_to_instant("project-options", 0., 0.);
                })
                .build(k)
                .key("clear-project-search"),
        );
    }
    let mut list = col()
        .w_full()
        .key("project-options")
        .scroll(Default::default())
        .max_h(364.)
        .px(8.)
        .gap(2.);
    if count == 0 {
        list = list.child(
            text("No matching projects")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .padding(14.),
        );
    }
    for (i, option) in std::iter::once(None)
        .filter(|_| all)
        .chain(options.into_iter().map(Some))
        .enumerate()
    {
        let key = option.as_ref().map(|o| o.path.clone());
        let current = match &s.panel {
            Some(Panel::New { path, .. }) => key.as_deref().is_some_and(|k| {
                crate::computers::split(k).map_or(k, |(_, cwd)| cwd) == path.text.trim()
            }),
            _ => key == s.project_filter,
        };
        let name = option.as_ref().map_or("All projects", |o| o.name.as_str());
        let mut item = row()
            .w_full()
            .center_y()
            .key(format!("project-choice/{i}"))
            .px(6.)
            .radius(k.radius.md)
            .hover_fill(k.c.surface_hover)
            .fill(if selected == i {
                k.c.surface_raised_hover
            } else {
                rune::Color::TRANSPARENT
            });
        let mut choose = row()
            .grow(1.)
            .min_w(0.)
            .center_y()
            .px(7.)
            .gap(10.)
            .h(if option.is_some() { 52. } else { 38. })
            .cursor(Cursor::Pointer)
            .role("button")
            .key(format!("choose-project/{i}"))
            .label(name.to_owned())
            .on_press(move |s: &mut App| choose_project(s, key.clone()))
            .child(
                icon(
                    if current {
                        &icons::CIRCLE_CHECK
                    } else {
                        &icons::FOLDER
                    },
                    16.,
                )
                .color(if current {
                    k.c.text_base
                } else {
                    k.c.icon_faint
                }),
            );
        let mut title = col().grow(1.).min_w(0.).gap(2.).child(
            text(name.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .truncate(),
        );
        if let Some(o) = &option {
            if o.path != "unknown" {
                title = title.child(
                    text(o.path.clone())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate(),
                );
            }
            choose = choose.help(o.path.clone());
        }
        choose = choose.child(title);
        if let Some(o) = &option {
            choose = choose.child(
                text(o.count.to_string())
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted),
            );
        }
        item = item.child(choose);
        if let Some(o) = option.filter(|o| o.path != "unknown") {
            item = item.child(project_favorite(s, k, &o.path).key(format!("pin-project/{i}")));
        }
        list = list.child(item);
    }
    Dialog::new("projects", "Projects")
        .header(false)
        .width(540.)
        .fit()
        .open(true)
        .body_padded(false)
        .on_close(|s: &mut App| s.project_picker = None)
        .child(search)
        .child(list)
        .child(
            text("↑ ↓   Navigate       ↩   Select       Esc   Close")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .px(18.)
                .py(10.),
        )
        .build(k, layer);
}

fn project_favorite(s: &App, k: &Kit, project: &str) -> El {
    let path = project.to_owned();
    let favorite = s.pinned_projects.contains(project);
    let label = if favorite {
        "Remove project from favorites"
    } else {
        "Add project to favorites"
    };
    let color = if favorite {
        k.c.warning.icon
    } else {
        k.c.icon_faint
    };
    IconButton::from_el_with(move |_| {
        icon(
            if favorite {
                &glyphs::STAR_FILLED
            } else {
                &glyphs::STAR
            },
            15.,
        )
        .color(color)
    })
    .variant(IconButtonVariant::GhostMuted)
    .label(format!("{label} · {}", project_title(project)))
    .help(label)
    .on_press(move |s: &mut App, tx: &mut Tx| {
        if !s.pinned_projects.remove(&path) {
            s.pinned_projects.insert(path.clone());
        }
        s.save_view_settings();
        let Some(p) = &s.project_picker else { return };
        let query = &p.edit.text;
        let has_all = !matches!(s.panel, Some(Panel::New { .. })) && query.trim().is_empty();
        if let Some(index) = project_options(s, query)
            .iter()
            .position(|row| row.path == path)
        {
            let index = index + usize::from(has_all);
            s.project_picker.as_mut().unwrap().selected = index;
            tx.scroll_into_view(format!("project-choice/{index}"));
        }
    })
    .build(k)
}

fn project_bar(s: &App, project: &str, items: &[SidebarItem], k: &Kit) -> El {
    let mut title = project_title(project);
    if matches!(items.first(), Some(SidebarItem::Session(_))) {
        title.push_str(&format!(" · {}", items.len()));
    }
    row()
        .w_full()
        .center_y()
        .gap(4.)
        .key("active-project")
        .radius(k.radius.md)
        .fill(k.c.surface_weak)
        .child(
            row()
                .grow(1.)
                .min_w(0.)
                .h(28.)
                .px(8.)
                .gap(6.)
                .center_y()
                .key("change-project")
                .role("button")
                .label(format!("Change project · {title}"))
                .help(project.to_owned())
                .cursor(Cursor::Pointer)
                .on_press(open_project_menu)
                .child(
                    text(title)
                        .font(k.ty.small_medium)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(icon(&icons::CHEVRON_DOWN, 12.).color(k.c.icon_faint)),
        )
        .children(
            (project != "unknown")
                .then(|| project_favorite(s, k, project).key("favorite-active-project")),
        )
        .child(
            IconButton::new(&icons::CLOSE_SMALL)
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::GhostMuted)
                .label("Clear project filter")
                .help("Show all projects")
                .on_press(|s: &mut App| s.filter_project(None))
                .build(k)
                .key("clear-project"),
        )
}

fn computer_label<'a>(s: &App, c: &'a crate::computers::Computer) -> &'a str {
    if c.os.is_empty()
        || s.computers
            .hosts
            .values()
            .any(|other| other.host.id != c.host.id && other.os == c.os)
    {
        &c.host.destination
    } else {
        c.system_name()
    }
}

fn selected_computer(s: &App) -> Option<&str> {
    let id = s.computers.filter?;
    if id.is_nil() {
        return Some("This Mac");
    }
    let c = s.computers.hosts.values().find(|c| c.host.id == id)?;
    Some(computer_label(s, c))
}

fn computer_menu(s: &App) -> PopupMenu {
    let mut active = std::collections::HashSet::new();
    for (key, owner) in &s.live.owners {
        if matches!(
            owner.activity,
            Activity::Working | Activity::Waiting | Activity::Interlinked
        ) {
            active.insert(s.pairs.root(key));
        }
    }
    for (key, c) in &s.composers {
        if c.running() {
            active.insert(s.pairs.root(key));
        }
    }
    active.retain(|key| s.computers.reachable(key));
    let mac = active
        .iter()
        .filter(|key| !key.id.starts_with("ssh-"))
        .count();
    let mut options = vec![
        (
            "all".to_owned(),
            format!("All computers · {} active", active.len()),
        ),
        (
            Uuid::nil().to_string(),
            format!("This Mac · Online · {mac} active"),
        ),
    ];
    for c in s.computers.hosts.values() {
        let label = computer_label(s, c);
        let prefix = c.host.scope("");
        let state = if c.online() {
            let count = active
                .iter()
                .filter(|key| key.id.starts_with(&prefix))
                .count();
            format!("Online · {count} active")
        } else if c.loading {
            "Connecting…".into()
        } else if c.host.enabled {
            "Offline".into()
        } else {
            "Disconnected".into()
        };
        options.push((c.host.id.to_string(), format!("{label} · {state}")));
    }
    let selected = s.computers.filter.map(|id| id.to_string());
    PopupMenu::picker(options, selected.as_deref().unwrap_or("all"))
}

fn open_computer_menu(s: &mut App, tx: &mut Tx) {
    tx.popup_menu(
        computer_menu(s),
        COMPUTER_FILTER,
        |s: &mut App, picked, _| {
            if let Some(id) = picked {
                s.filter_computer(Uuid::parse_str(id).ok());
            }
        },
    );
}

pub fn view(s: &App, k: &'static Kit) -> El {
    let items = s.items();
    let archive = s.scope == SessionScope::Archive;
    let computer = selected_computer(s);
    let search_label = match computer {
        None => "Search sessions".to_owned(),
        Some("This Mac") => "Search this Mac".to_owned(),
        Some(name) => format!("Search {name}"),
    };
    let search = SidebarRow::new(search_label).icon(&icons::MAGNIFYING_GLASS);
    let search = if s.computers.hosts.is_empty() {
        search.detail(s.shortcuts.hint(crate::shortcuts::Command::Search))
    } else {
        search
    };
    let search = search
        .height(32.0)
        .on_select(|s: &mut App, _| s.open_palette())
        .build(k)
        .key("sidebar-search")
        .help(crate::shortcuts::with_hint(
            s,
            "Search sessions",
            crate::shortcuts::Command::Search,
        ));
    let mode = mode_toggle(s.mode, k);
    let filter_label = s.filter.map(Harness::label).unwrap_or("All");
    let filter = menu_button(filter_label, "Filter by harness", k)
        .key("harness-filter")
        .on_press(open_filter_menu);
    let controls = row().w_full().gap(6.0).center_y().child(mode).child(filter);
    let label_filter = labels::filter_bar(s, k);
    let labels_section = s.show_labels.then(|| labels::section(s, k)).flatten();
    let order = (s.mode == SidebarMode::ByDate).then(|| {
        row()
            .key("recent-order-row")
            .w_full()
            .pl(8.0)
            .gap(2.0)
            .center_y()
            .child(text("Sort by").font(k.ty.small).color(k.c.text_faint))
            .child(
                menu_button(s.recent_order.label(), "Sort recent sessions by", k)
                    .key("recent-order")
                    .on_press(open_order_menu),
            )
    });
    let scope_row = if archive {
        SidebarRow::new("Back to sessions").icon(&icons::CHEVRON_LEFT)
    } else {
        SidebarRow::new("Archived").icon(&icons::ARCHIVE)
    };
    let scope_row = scope_row
        .height(32.0)
        .on_select(move |s: &mut App, _| {
            s.set_scope(if archive {
                SessionScope::Live
            } else {
                SessionScope::Archive
            })
        })
        .build(k)
        .key("sidebar-scope")
        .help(crate::shortcuts::with_hint(
            s,
            "Show or hide archived sessions",
            crate::shortcuts::Command::ToggleArchived,
        ));
    let settings = SidebarRow::new("Settings")
        .icon(&icons::SETTINGS_GEAR)
        .detail(s.shortcuts.hint(crate::shortcuts::Command::Settings))
        .height(32.0)
        .on_select(|s: &mut App, _| s.open_settings())
        .build(k)
        .key("sidebar-settings")
        .help(crate::shortcuts::with_hint(
            s,
            "Settings",
            crate::shortcuts::Command::Settings,
        ));

    let mut sidebar = Sidebar::new()
        .label(if archive {
            "Archived sessions"
        } else {
            "Sessions"
        })
        .inset(0.0)
        .header_gap(6.0)
        .header_padding(0.0, 10.0)
        .row_gap(2.0)
        .header(
            row()
                .center_y()
                .w_full()
                .gap(4.)
                .child(row().grow(1.).min_w(0.).child(search))
                .child(
                    IconButton::new(&icons::FOLDER)
                        .variant(IconButtonVariant::GhostMuted)
                        .label("Filter by project")
                        .help(crate::shortcuts::with_hint(
                            s,
                            "Filter by project",
                            crate::shortcuts::Command::Projects,
                        ))
                        .pressed(s.project_filter.is_some())
                        .on_press(open_project_menu)
                        .build(k)
                        .key(PROJECT_FILTER),
                )
                .children((!s.computers.hosts.is_empty()).then(|| {
                    IconButton::new(&icons::MONITOR)
                        .variant(IconButtonVariant::GhostMuted)
                        .label("Filter by computer")
                        .help(format!(
                            "Filter by computer · {}",
                            computer.unwrap_or("All computers")
                        ))
                        .pressed(computer.is_some())
                        .on_press(open_computer_menu)
                        .build(k)
                        .key(COMPUTER_FILTER)
                }))
                .child(
                    IconButton::new(&glyphs::COMMAND)
                        .label("Commands")
                        .help(crate::shortcuts::with_hint(
                            s,
                            "Commands",
                            crate::shortcuts::Command::Commands,
                        ))
                        .on_press(|s: &mut App| s.show_commands())
                        .build(k)
                        .key("show-commands"),
                )
                .child(
                    IconButton::new(&icons::PLUS)
                        .label("New session")
                        .help(crate::shortcuts::with_hint(
                            s,
                            "New session",
                            crate::shortcuts::Command::New,
                        ))
                        .on_press(|s: &mut App| s.open_new())
                        .build(k)
                        .key("new-session"),
                ),
        )
        .header(controls);
    if let Some(project) = s.project_filter.as_deref() {
        sidebar = sidebar.header(project_bar(s, project, items, k));
    }
    if let Some(order) = order {
        sidebar = sidebar.header(order);
    }
    if let Some(label_filter) = label_filter {
        sidebar = sidebar.header(label_filter);
    }
    if let Some(labels_section) = labels_section {
        sidebar = sidebar.footer(labels_section);
    }
    if !archive {
        if let Some(boards_sec) = super::boards::sidebar_section(s, k) {
            sidebar = sidebar.header(boards_sec);
        }
        if let Some(key) = crate::remote::reader::from_phone(s) {
            if let Some(entry) = s.catalog.get(&key) {
                sidebar = sidebar.header(
                    SidebarRow::new(format!("From phone · {}", entry.title))
                        .icon(&icons::MONITOR)
                        .height(30.)
                        .on_select(move |s: &mut App, tx: &mut Tx| {
                            crate::remote::reader::resume(s, &key, tx);
                            s.focus_prompt(&key);
                        })
                        .build(k)
                        .key("continue-phone"),
                );
            }
        }
        let showing = s.snoozes.showing;
        sidebar = sidebar.footer(
            SidebarRow::new(if showing {
                "Back to sessions"
            } else {
                "Snoozed"
            })
            .icon(if showing {
                &icons::CHEVRON_LEFT
            } else {
                &glyphs::SNOOZE
            })
            .height(32.0)
            .on_select(|s: &mut App, _| s.toggle_snoozed())
            .build(k)
            .key("sidebar-snoozed"),
        );
    }
    let count = s
        .composers
        .iter()
        .filter(|(key, c)| c.running() && s.computers.reachable(key))
        .count();
    let waiting = s.composers.keys().filter(|key| s.needs_input(key)).count();
    let mut activity = SidebarRow::new(if count == 0 {
        "Activity".into()
    } else {
        format!("Activity  ·  {count}")
    })
    .icon(&glyphs::ACTIVITY)
    .height(32.);
    if waiting > 0 {
        let label = if waiting == 1 {
            "1 needs input".to_owned()
        } else {
            format!("{waiting} need input")
        };
        activity = activity.trailing(
            row()
                .key("next-input")
                .h(22.)
                .px(8.)
                .radius(11.)
                .gap(4.)
                .center_y()
                .fill(input_accent(k).alpha(0.18))
                .hover_fill(input_accent(k).alpha(0.28))
                .role("button")
                .cursor(Cursor::Pointer)
                .label(format!("{label}. Open next session needing input"))
                .help(crate::shortcuts::with_hint(
                    s,
                    "Next session needing input",
                    Command::Attention,
                ))
                .child(text(label).font(k.ty.small_medium).color(input_ink(k)))
                .child(icon(&icons::CHEVRON_RIGHT, 12.).color(input_ink(k)))
                .on_press(|s: &mut App, tx: &mut Tx| {
                    crate::shortcuts::run(s, Command::Attention, tx);
                }),
        );
    }
    let activity = activity
        .on_select(|s: &mut App, _| s.panel = Some(crate::workspace::Panel::Activity))
        .build(k)
        .key("sidebar-activity")
        .help(crate::shortcuts::with_hint(
            s,
            "Activity",
            crate::shortcuts::Command::Activity,
        ));
    sidebar = sidebar.footer(scope_row).footer(activity).footer(settings);
    if s.snoozes.showing {
        sidebar = sidebar.header(
            text("Snoozed sessions")
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .pt(4.0)
                .key("snoozed-title"),
        );
    }
    if archive {
        sidebar = sidebar.header(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Archived sessions")
                        .font(k.ty.small_medium)
                        .color(k.c.text_faint),
                )
                .child(super::panels::action(
                    k,
                    if s.scratch.only {
                        "Show all"
                    } else {
                        "Scratch"
                    },
                    |s| {
                        s.scratch.only = !s.scratch.only;
                        s.rebuild_items();
                    },
                ))
                .key("archive-title"),
        );
    }
    let body = if items.is_empty() {
        let message = if !s.catalog.is_loaded() {
            "Loading…"
        } else if s
            .computers
            .hosts
            .values()
            .any(|c| s.computers.filter == Some(c.host.id) && !c.online())
        {
            "Computer offline"
        } else if s.label_filter.is_active() {
            "No sessions with these labels"
        } else if s.project_filter.is_some() {
            "No matching sessions in this project"
        } else if archive {
            "No archived sessions"
        } else if s.snoozes.showing {
            "No snoozed sessions"
        } else {
            "No sessions"
        };
        sidebar
            .body(
                col()
                    .pt(24.0)
                    .items_center()
                    .child(text(message).font(k.ty.ui).color(k.c.text_faint)),
            )
            .build(k)
    } else {
        let count = items.len();
        sidebar
            .row_height(height(s))
            .virtual_rows(
                count,
                |s: &App, i| Cow::Owned(s.items().get(i).map(SidebarItem::key).unwrap_or_default()),
                move |s: &App, i| item_row(s, i, k),
            )
            .build(k)
    };
    body.on_hover_change(|s: &mut App, inside, tx: &mut Tx| s.hover_sidebar(inside, tx.t()))
}

fn input_accent(k: &Kit) -> rune::Color {
    rune::oklch_mapped(if k.dark { 0.76 } else { 0.53 }, 0.17, 295.)
}

fn input_ink(k: &Kit) -> rune::Color {
    rune::oklch_mapped(if k.dark { 0.87 } else { 0.39 }, 0.12, 295.)
}

struct InputNeeded {
    label: String,
    short: &'static str,
    symbol: &'static rune::Icon,
}

impl InputNeeded {
    fn request(prompt: &Prompt, elsewhere: bool) -> Self {
        let (short, symbol) = if prompt.needs_answer() {
            ("Question", &icons::HELP_BOLD)
        } else {
            ("Approval", &icons::SHIELD)
        };
        let label = if elsewhere {
            format!("{short} on other host")
        } else {
            prompt.notice().to_string()
        };
        Self {
            label,
            short,
            symbol,
        }
    }

    fn for_session(s: &App, key: &SessionKey) -> Option<Self> {
        if s.scope != SessionScope::Live {
            return None;
        }
        if s.running(key) {
            return s.pending_input(key).map(|p| Self::request(p, false));
        }
        if s.interrupted(key) {
            return Some(Self {
                label: "Interrupted".into(),
                short: "Resume?",
                symbol: &icons::CIRCLE_EXCLAMATION,
            });
        }
        if let Some(prompt) = crate::remote::continuity::pending_prompt(s, key) {
            return Some(Self::request(prompt, true));
        }
        let (native, owner) = s.owner(key)?;
        (owner.activity == Activity::Waiting).then(|| Self {
            label: owner.label(native.harness),
            short: "Input",
            symbol: &icons::CIRCLE_EXCLAMATION,
        })
    }

    fn mark(&self, k: &Kit) -> El {
        row()
            .key("needs-input")
            .size(20., 20.)
            .radius(10.)
            .center()
            .fill(input_accent(k))
            .child(icon(self.symbol, 14.).color(if k.dark {
                rune::Color::BLACK
            } else {
                rune::Color::WHITE
            }))
            .help(self.label.clone())
    }
}

// Harness details can include multiline commands, reasoning and terminal escapes.
// Only the conversation progress view should render those details.
fn activity_label(status: &str) -> &str {
    let action = status
        .split_once(" · ")
        .map_or(status, |(action, _)| action);
    match action {
        "Running" | "Using Bash" | "Running command" => "Running command",
        "Starting…"
        | "Resuming…"
        | "Preparing handoff…"
        | "Reconnecting…"
        | "Following turn…"
        | "Stopping…"
        | "Compacting…"
        | "Compacting context…"
        | "Thinking"
        | "Responding"
        | "Searching files"
        | "Listing files"
        | "Searching the web"
        | "Coordinating agents"
        | "Agent completed"
        | "Agent failed"
        | "Agent stopped"
        | "Answer sent"
        | "Instruction sent" => action,
        "Reconnecting to the same turn…" => "Reconnecting…",
        "Waiting for project folder access…" => "Waiting for folder access",
        _ if action.starts_with("Reading ") => "Reading files",
        _ if action.starts_with("Editing ") => "Editing files",
        _ if action.starts_with("Using ") => "Using tool",
        _ => "Working",
    }
}

/// Keeps the Project in the same spot as a Session starts and stops working.
/// The harness name gives up its room, since the row's glyph already shows it.
fn project_first(project: Option<String>, activity: &str) -> String {
    match project {
        Some(project) => {
            let state = activity.rsplit(" · ").next().unwrap_or(activity);
            format!("{project} · {state}")
        }
        None => activity.to_owned(),
    }
}

fn item_row(s: &App, i: usize, k: &'static Kit) -> El {
    match s.items().get(i) {
        Some(SidebarItem::Group {
            key,
            title,
            count,
            collapsed,
        }) => {
            let group = key.clone();
            let header = SidebarHeader::new(title.clone())
                .count(*count)
                .collapsed(*collapsed)
                .on_toggle(move |s: &mut App, _| s.toggle_group(&group))
                .build(k);
            if !key.starts_with("custom/") {
                return header;
            }
            let custom = key.clone();
            row()
                .w_full()
                .center_y()
                .child(col().grow(1.).min_w(0.).child(header))
                .child(
                    text("•••")
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted)
                        .px(8.)
                        .h(22.)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .role("button")
                        .label("Group actions")
                        .help("Group actions")
                        .on_press(move |_: &mut App, tx: &mut Tx| {
                            let options = [
                                ("star", "Star group"),
                                ("unstar", "Unstar group"),
                                ("snooze", "Snooze group for an hour"),
                                ("wake", "Wake group"),
                                ("clear", "Ungroup sessions"),
                            ];
                            let menu = PopupMenu::picker(
                                options
                                    .into_iter()
                                    .map(|(id, label)| (id.to_string(), label.to_string())),
                                "",
                            );
                            let group = custom.clone();
                            tx.popup_menu(menu, "group-actions", move |s: &mut App, picked, _| {
                                if let Some(action) = picked {
                                    s.group_action(&group, action);
                                }
                            });
                        }),
                )
        }
        Some(SidebarItem::Session(key)) => {
            let Some(entry) = s.catalog.get(key) else {
                return rune::el();
            };
            let owner = s.owner(key);
            let input = InputNeeded::for_session(s, key);
            let running = s.composers.get(key).filter(|c| c.running());
            let subtitle = match s.mode {
                SidebarMode::ByProject if s.pairs.pair(key).is_some() => {
                    let active = s.pairs.active(key);
                    format!("{} · Linked", active.label())
                }
                SidebarMode::ByProject => entry
                    .meta
                    .git_branch
                    .clone()
                    .unwrap_or_else(|| entry.source_label().to_string()),
                SidebarMode::ByDate => entry.project.name(),
            };
            let project = (s.mode == SidebarMode::ByDate && s.scratch_session(key).is_none())
                .then(|| entry.project.name());
            let subtitle = if let Some(input) = &input {
                project_first(project, &input.label)
            } else if let Some(ms) = s
                .snoozes
                .until(key)
                .filter(|_| s.scope == SessionScope::Live)
            {
                crate::snooze::wake_label(ms)
            } else if let Some(c) = running {
                project_first(project, activity_label(&c.status))
            } else if let Some((native, owner)) = owner {
                project_first(project, &owner.label(native.harness))
            } else if crate::remote::reader::unseen(s, key, entry.activity_ms) {
                format!("Unread · {subtitle}")
            } else {
                subtitle
            };
            let select_key = key.clone();
            let menu_key = key.clone();
            let subtitle = if s.scratch_session(key).is_some() {
                format!("◌ Scratch · {subtitle}")
            } else {
                subtitle
            };
            let mut row = SidebarRow::new(entry.title.clone())
                .height(height(s))
                .avatar(harness_mark(s.pairs.active(key), 16.0, k))
                .trailing(row_actions(
                    s,
                    key,
                    entry,
                    k,
                    input.as_ref().filter(|_| s.compact),
                ))
                .selected(s.boards.active_board.is_none() && s.selected.as_ref() == Some(key))
                .on_select(move |s: &mut App, tx| {
                    s.touch_sidebar(tx.t());
                    s.select_and_reveal_request(&select_key);
                    s.focus_prompt(&select_key);
                });
            if !s.compact {
                row = row.subtitle(subtitle);
            }
            if let Some(input) = &input {
                row = row
                    .subtitle_style(k.ty.small_medium)
                    .subtitle_color(input_ink(k))
                    .status(RowStatus::Other(input.mark(k)));
            } else if running.is_some() {
                row = row.status(RowStatus::Busy);
            } else if let Some((_, owner)) = owner {
                row = row.status(match owner.activity {
                    Activity::Waiting => RowStatus::Attention,
                    Activity::Working | Activity::Interlinked => RowStatus::Busy,
                    Activity::Open | Activity::Idle => {
                        RowStatus::Other(icon(&icons::LOCK, 12.).color(k.c.text_muted))
                    }
                });
            }
            let hover_key = key.clone();
            let active = running.is_some()
                || owner.is_some_and(|(_, o)| {
                    matches!(
                        o.activity,
                        Activity::Working | Activity::Waiting | Activity::Interlinked
                    )
                });
            let heat = if active {
                1.
            } else if s.scope == SessionScope::Live {
                s.catalog.heat(key, s.now_ms()) * 0.68
            } else {
                0.
            };
            let mut item = row.build(k);
            if let Some(input) = input {
                let accent = input_accent(k);
                let selected = s.selected.as_ref() == Some(key);
                item = item
                    .fill(accent.alpha(if selected { 0.25 } else { 0.14 }))
                    .border_sides([0., 0., 0., 3.], accent);
                if s.compact {
                    item = item.description(input.label);
                }
            } else if heat > 0. {
                let warm = rune::oklch_mapped(if k.dark { 0.76 } else { 0.64 }, 0.16, 57.);
                item = item
                    .fill(warm.alpha(
                        heat * if s.selected.as_ref() == Some(key) {
                            0.25
                        } else {
                            0.145
                        },
                    ))
                    .border_sides([0., 0., 0., 2.], warm.alpha(heat * 0.92));
            }
            item.on_secondary_press(move |s: &mut App, press, tx: &mut Tx| {
                crate::actions::open_session_menu(s, &menu_key, press.into(), tx);
            })
            .on_hover_change(move |s: &mut App, inside, _: &mut Tx| s.hover_row(&hover_key, inside))
        }
        None => rune::el(),
    }
}

/// The timestamp or compact status gives way to row actions on hover.
/// The input icon stays visible outside this area.
fn row_actions(
    s: &App,
    key: &SessionKey,
    entry: &Entry,
    k: &'static Kit,
    input: Option<&InputNeeded>,
) -> El {
    const WIDTH: f32 = 48.0;
    let starred = s.is_starred(key);
    let session_labels = s.session_labels(key);
    let dots = labels::row_dots(&session_labels, k);
    let status_width = match (input, starred) {
        (Some(_), true) => 68.,
        (Some(_), false) => 60.,
        (None, _) => WIDTH,
    };
    let width = status_width + session_labels.len().min(labels::ROW_DOTS) as f32 * 10.;
    let time = if let Some(input) = input {
        input.short.to_owned()
    } else if s.compact && s.running(key) {
        "Running".to_owned()
    } else if let Some((_, owner)) = s.owner(key).filter(|_| s.compact) {
        match owner.activity {
            Activity::Open => "Open",
            Activity::Idle => "Idle",
            Activity::Waiting => "Input",
            Activity::Working | Activity::Interlinked => "Working",
        }
        .into()
    } else {
        relative_time(entry.time_ms(s.catalog.order_by()), s.now_ms())
    };
    let at_rest = row()
        .key("at-rest")
        .w(width)
        .h_full()
        .gap(4.0)
        .center_y()
        .justify_end()
        .children(dots)
        .children(starred.then(|| {
            icon(&glyphs::STAR_FILLED, 11.0)
                .color(k.c.warning.icon)
                .a11y_hidden()
        }))
        .child(
            text(time)
                .font(if input.is_some() {
                    k.ty.small_medium
                } else {
                    k.ty.small
                })
                .color(if input.is_some() {
                    input_ink(k)
                } else {
                    k.c.text_faint
                })
                .a11y_hidden(),
        )
        .group_opacity(1.0, 0.0);

    let drag_key = key.clone();
    let row_height = height(s);
    let star_key = key.clone();
    let star = IconButton::from_el_with(move |ink| {
        if starred {
            icon(&glyphs::STAR_FILLED, 14.0).color(k.c.warning.icon)
        } else {
            icon(&glyphs::STAR, 14.0).color(ink)
        }
    })
    .control_size(ControlSize::Small)
    .variant(IconButtonVariant::GhostMuted)
    .label(if starred { "Remove star" } else { "Star" })
    .help(crate::shortcuts::with_hint(
        s,
        if starred { "Remove star" } else { "Star" },
        crate::shortcuts::Command::Star,
    ))
    .on_press(move |s: &mut App| s.toggle_star(&star_key))
    .build(k)
    .key("star")
    .focusable(false);

    let mut hovered = row()
        .key("on-hover")
        .w(width)
        .h_full()
        .gap(2.0)
        .center_y()
        .justify_end()
        .absolute(0.0, 0.0)
        .group_opacity(0.0, 1.0)
        .child(star);
    if s.scope == SessionScope::Live && s.supports(key, SessionOperation::Continue) {
        hovered = hovered.child(
            text("⠿")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .help("Drag to move or group")
                .w(14.)
                .h(22.)
                .on_drag(move |s: &mut App, d, _| {
                    if matches!(d.phase, rune::Phase::Up) && !d.cancelled() {
                        s.drop_session(&drag_key, (d.dy / row_height).round() as isize);
                    }
                }),
        );
    }
    if let Some(box_button) = archive_button(s, key, k) {
        hovered = hovered.child(box_button);
    }
    row()
        .key("row-actions")
        .w(width)
        .h_full()
        .child(at_rest)
        .child(hovered)
}

fn archive_button(s: &App, key: &SessionKey, k: &'static Kit) -> Option<El> {
    let (operation, glyph, label) = if s.scope == SessionScope::Archive {
        (
            SessionOperation::Unarchive,
            &glyphs::RESTORE,
            "Restore from archive",
        )
    } else {
        (SessionOperation::Archive, &icons::ARCHIVE, "Archive")
    };
    if !s.supports(key, operation) {
        return None;
    }
    let button = IconButton::new(glyph)
        .control_size(ControlSize::Small)
        .variant(IconButtonVariant::GhostMuted)
        .label(label);
    let blocker = s.blocker(key);
    let help = match (blocker, operation) {
        (Some(blocker), _) => blocker.reason(&label.to_lowercase()),
        (None, _) => crate::shortcuts::with_hint(s, label, crate::shortcuts::Command::Archive),
    };
    let action_key = key.clone();
    let built = k.disabled_dim_alpha(
        button
            .help(help)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                crate::actions::press_archive_button(s, &action_key, operation, tx)
            })
            .build(k),
        blocker.is_some(),
        0.45,
    );
    Some(built.key("archive").focusable(false))
}

fn open_filter_menu(s: &mut App, tx: &mut Tx) {
    let selected = s.filter.map(Harness::badge).unwrap_or("all").to_string();
    let options = std::iter::once(("all".to_string(), "All harnesses".to_string())).chain(
        Harness::all()
            .iter()
            .map(|h| (h.badge().to_string(), h.label().to_string())),
    );
    let menu = PopupMenu::picker(options, &selected);
    tx.popup_menu(menu, "harness-filter", |s: &mut App, picked, _| {
        if let Some(picked) = picked {
            let filter = Harness::all().iter().copied().find(|h| h.badge() == picked);
            s.set_filter(filter);
        }
    });
}

fn open_order_menu(s: &mut App, tx: &mut Tx) {
    let options = RecentOrder::ALL
        .iter()
        .map(|order| (order.setting().to_string(), order.label().to_string()));
    let menu = PopupMenu::picker(options, s.recent_order.setting());
    tx.popup_menu(menu, "recent-order", |s: &mut App, picked, _| {
        if let Some(picked) = picked {
            s.set_recent_order(RecentOrder::from_setting(picked));
        }
    });
}

/// A compact label-and-chevron button that opens a picker menu.
fn menu_button(label: &str, accessible: &'static str, k: &Kit) -> El {
    row()
        .h(28.0)
        .px(8.0)
        .gap(4.0)
        .center_y()
        .radius(k.radius.md)
        .hover_fill(k.c.surface_hover)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(accessible)
        .child(
            text(label.to_string())
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
        .child(icon(&icons::CHEVRON_DOWN, 12.0).color(k.c.icon_faint))
}

/// Projects / Recent: equal segments with the chosen one raised inside an
/// inset groove, sized by the sidebar rather than a fixed width.
fn mode_toggle(current: SidebarMode, k: &Kit) -> El {
    const HEIGHT: f32 = 30.0;
    const INSET: f32 = 3.0;
    // The theme's raised surfaces are darker than its groove in dark mode, so
    // the chosen segment would read as pressed in; pick tones that lift it.
    let (groove, raised) = if k.dark {
        (k.c.surface_base, k.c.surface_weak)
    } else {
        (k.c.surface_weak, k.c.surface_raised)
    };
    let segment = |label: &'static str, mode: SidebarMode| {
        let on = current == mode;
        let segment = row()
            .key(mode.setting())
            .grow(1.0)
            .min_w(0.0)
            .h(HEIGHT - 2.0 * INSET)
            .center()
            .radius(k.radius.md - INSET / 2.0)
            .cursor(Cursor::Pointer)
            .role("radio")
            .checked(on)
            .label(label)
            .on_press(move |s: &mut App| s.set_mode(mode))
            .child(text(label).font(k.ty.small_medium).truncate().color(if on {
                k.c.text_strong
            } else {
                k.c.text_muted
            }));
        if on {
            segment.fill(raised).box_shadow(Shadow {
                spread: 0.5,
                color: k.c.border_base,
                ..Default::default()
            })
        } else {
            segment.hover_fill(k.c.surface_hover)
        }
    };
    row()
        .key("sidebar-mode")
        .role("radiogroup")
        .label("Group sessions")
        .grow(1.0)
        .min_w(0.0)
        .h(HEIGHT)
        .padding(INSET)
        .gap(2.0)
        .radius(k.radius.md + INSET / 2.0)
        .fill(groove)
        .box_shadow(Shadow {
            spread: 0.5,
            color: k.c.border_weak,
            ..Default::default()
        })
        .child(segment("Projects", SidebarMode::ByProject))
        .child(segment("Recent", SidebarMode::ByDate))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::runner::{Approval, Reply, Update};
    use tokio::sync::oneshot;

    fn click(rt: &mut rune::Runtime<App>, button: &str) {
        for _ in 0..15 {
            rt.frame(1. / 60.);
        }
        let [x, y, w, h] = rt.to_window(rt.presented(button).unwrap().0);
        rt.pointer_down(x + w / 2., y + h / 2.);
        rt.pointer_up(x + w / 2., y + h / 2.);
        rt.frame(1. / 60.);
    }

    #[test]
    fn clicking_a_session_focuses_its_prompt_and_preserves_the_caret() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let session = |title: &str| {
            rt.state
                .catalog
                .entries()
                .find(|e| e.title.starts_with(title))
                .unwrap()
                .key()
        };
        let first = session("Fix flaky webhook");
        let other = session("Retry billing client");
        let press = |rt: &mut rune::Runtime<App>, key| {
            rt.key(rune::KeyEvent {
                key,
                mods: rune::Mods::default(),
            });
            rt.frame(1. / 60.);
        };
        click(&mut rt, &first.row_key());
        press(&mut rt, rune::Key::Text("ac".into()));
        assert_eq!(rt.state.composers[&first].draft.text, "ac");
        press(&mut rt, rune::Key::Left);
        click(&mut rt, &other.row_key());
        press(&mut rt, rune::Key::Text("other".into()));
        assert_eq!(rt.state.composers[&other].draft.text, "other");
        click(&mut rt, &first.row_key());
        press(&mut rt, rune::Key::Text("b".into()));
        assert_eq!(rt.state.composers[&first].draft.text, "abc");
        press(&mut rt, rune::Key::Escape);
        assert!(!rt.state.composers[&first].draft.focused);
        click(&mut rt, &first.row_key());
        press(&mut rt, rune::Key::Text("n".into()));
        assert_eq!(rt.state.composers[&first].draft.text, "abnc");
        assert!(rt.state.dialog.is_none());
    }

    fn request(s: &mut App, key: &SessionKey, id: u64, prompt: Prompt) -> oneshot::Receiver<Reply> {
        let (answer, response) = oneshot::channel();
        assert!(s.turn_update(
            key.clone(),
            1,
            Update::Approval(Approval {
                id,
                title: prompt.notice().into(),
                prompt,
                detail: "Check".into(),
                answer,
            })
        ));
        response
    }

    fn waiting_session() -> (rune::Runtime<App>, SessionKey, oneshot::Receiver<Reply>) {
        let mut rt = rune::App::new(crate::spec(|| {
            let mut s = crate::demo_app(false);
            crate::scenes::open(&mut s, "Fix flaky webhook");
            s
        }))
        .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        let s = &mut rt.state;
        s.insert_text(&key, "Keep typing");
        let c = s.composers.get_mut(&key).unwrap();
        c.generation = 1;
        c.cancel = Some(tokio::sync::watch::channel(false).0);
        c.draft.focused = true;
        let response = request(s, &key, 41, Prompt::Command);
        assert!(s.composers[&key].folded_approval);
        (rt, key, response)
    }

    #[test]
    fn sidebar_activity_keeps_commands_and_multiline_details_out_of_rows() {
        let command =
            crate::runner::command_activity("Running", Some("printf '\\n'\n\x1b[31moutput"));
        assert_eq!(activity_label(&command), "Running command");
        assert_eq!(activity_label("Using Bash"), "Running command");
        assert_eq!(activity_label("Running command"), "Running command");
        assert_eq!(activity_label("Thinking · first\nsecond"), "Thinking");
        assert_eq!(
            activity_label("Reading main.rs · cat main.rs"),
            "Reading files"
        );
        assert_eq!(
            activity_label("Searching files · ag output"),
            "Searching files"
        );
        assert_eq!(
            activity_label("Agent completed · details"),
            "Agent completed"
        );
        assert_eq!(activity_label("Responding"), "Responding");
        assert_eq!(activity_label("arbitrary tool title\r\noutput"), "Working");
    }

    #[test]
    fn recent_rows_keep_the_project_beside_the_activity() {
        let project = || Some("acme-api".to_string());
        let owner = |activity| crate::presence::Owner {
            activity,
            attach: false,
        };
        assert_eq!(
            project_first(project(), "Responding"),
            "acme-api · Responding"
        );
        assert_eq!(
            project_first(project(), &owner(Activity::Waiting).label(Harness::Codex)),
            "acme-api · Needs input"
        );
        assert_eq!(
            project_first(None, &owner(Activity::Working).label(Harness::Codex)),
            "Codex · Working"
        );
    }

    #[test]
    fn waiting_row_reveals_folded_input_and_tracks_the_front_request_until_withdrawn() {
        let (mut rt, key, mut response) = waiting_session();
        let _question = request(
            &mut rt.state,
            &key,
            42,
            Prompt::Question {
                multi: false,
                id: "mode".into(),
                options: vec![],
                secret: false,
            },
        );
        rt.state
            .turn_update(key.clone(), 1, Update::Working("Thinking".into()));
        assert_eq!(
            InputNeeded::for_session(&rt.state, &key).unwrap().label,
            "Approval needed"
        );
        click(&mut rt, "needs-input");
        assert!(!rt.state.composers[&key].folded_approval);
        assert_eq!(rt.state.composers[&key].draft.text, "Keep typing");
        assert_eq!(
            response.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        );
        rt.update(|s, _| {
            s.composers
                .get_mut(&key)
                .unwrap()
                .answer(41, Reply::Decline)
        });
        assert_eq!(response.try_recv(), Ok(Reply::Decline));
        assert_eq!(
            InputNeeded::for_session(&rt.state, &key).unwrap().label,
            "Answer needed"
        );
        assert!(rt.find("needs-input").is_some());
        rt.update(|s, _| {
            s.turn_update(key.clone(), 1, Update::Withdraw(42));
        });
        rt.frame(1. / 60.);
        assert!(rt.state.running(&key));
        assert!(rt.find("needs-input").is_none());
        assert!(rt.find("next-input").is_none());
    }

    #[test]
    fn live_work_inspects_sends_and_stops_without_disturbing_parent_input() {
        use crate::runner::{AgentActivity, AgentMessage, AgentStop, BackgroundAgent, TurnCommand};
        let (mut rt, key, mut approval) = waiting_session();
        let (tx, mut controls) = tokio::sync::mpsc::unbounded_channel();
        let token = uuid::Uuid::new_v4();
        let stop = uuid::Uuid::new_v4();
        let child = format!("subagent/{}/{}/child", key.row_key(), key.harness.badge());
        let task = format!("task/{}/{}/build", key.row_key(), key.harness.badge());
        rt.update(|s, _| {
            let c = s.composers.get_mut(&key).unwrap();
            c.turn_commands = Some(tx);
            c.agents = Some(AgentActivity {
                waiting: true,
                running: vec![
                    BackgroundAgent {
                        id: "child".into(),
                        description: "Review".into(),
                        stop: Some(AgentStop::Ready(uuid::Uuid::new_v4())),
                        message: Some(AgentMessage::Ready(token)),
                        recent: vec!["test output".into()],
                        ..Default::default()
                    },
                    BackgroundAgent {
                        id: "build".into(),
                        description: "Build".into(),
                        stop: Some(AgentStop::Ready(stop)),
                        is_task: true,
                        ..Default::default()
                    },
                ],
            });
            s.show_live_tasks();
        });
        click(&mut rt, &child);
        assert!(rt.find("live-work-inspector").is_some());
        click(&mut rt, &format!("agent-message-{token}"));
        rt.key(rune::KeyEvent {
            key: rune::Key::Text("check tests".into()),
            mods: Default::default(),
        });
        rt.frame(1. / 60.);
        assert_eq!(rt.state.live.agent_drafts[&token].text, "check tests");
        click(&mut rt, "agent-send");
        assert_eq!(
            controls.try_recv().unwrap(),
            TurnCommand::MessageAgent(token, "check tests".into())
        );
        rt.update(|s, _| s.message_subagent(&key, token));
        assert!(controls.try_recv().is_err());
        click(&mut rt, &task);
        assert!(rt.find("agent-send").is_none());
        click(&mut rt, &format!("stop-{task}"));
        assert_eq!(controls.try_recv().unwrap(), TurnCommand::StopAgent(stop));
        let c = &rt.state.composers[&key];
        assert_eq!(c.draft.text, "Keep typing");
        assert!(!c.stopping());
        assert!(approval.try_recv().is_err());
        assert!(c.record.queue.is_empty());
    }

    #[test]
    fn individual_stop_targets_the_visible_run_without_opening_or_stopping_its_parent() {
        use crate::runner::{AgentActivity, AgentStop, BackgroundAgent, TurnCommand};
        let (mut rt, key, mut approval) = waiting_session();
        let (tx, mut controls) = tokio::sync::mpsc::unbounded_channel();
        let token = uuid::Uuid::new_v4();
        let retry = uuid::Uuid::new_v4();
        let stop = format!(
            "stop-subagent/{}/{}/child",
            key.row_key(),
            key.harness.badge()
        );
        rt.update(|s, _| {
            let c = s.composers.get_mut(&key).unwrap();
            c.turn_commands = Some(tx);
            c.agents = Some(AgentActivity {
                waiting: true,
                running: vec![BackgroundAgent {
                    id: "child".into(),
                    stop: Some(AgentStop::Ready(token)),
                    ..Default::default()
                }],
            });
            s.live.children.insert(
                key.clone(),
                [
                    ("child".into(), "Review".into()),
                    ("external".into(), "External".into()),
                ]
                .into(),
            );
            crate::scenes::open(s, "Retry billing client");
            s.agent_pane.set_open(true);
        });
        let selected = rt.state.selected.clone();
        click(&mut rt, &stop);
        assert_eq!(controls.try_recv().unwrap(), TurnCommand::StopAgent(token));
        assert!(rt.find(&stop).is_none());
        assert!(rt.find(&stop.replace("child", "external")).is_none());
        rt.update(|s, _| {
            s.stop_subagent(&key, token);
            let c = s.composers.get_mut(&key).unwrap();
            c.agents.as_mut().unwrap().running[0].stop = Some(AgentStop::Unconfirmed(retry));
            s.stop_subagent(&key, token);
        });
        assert!(controls.try_recv().is_err());
        click(&mut rt, &stop);
        assert_eq!(controls.try_recv().unwrap(), TurnCommand::StopAgent(retry));
        assert_eq!(rt.state.selected, selected);
        let c = &rt.state.composers[&key];
        assert!(!c.stopping());
        assert_eq!(c.draft.text, "Keep typing");
        assert_eq!(c.approvals.len(), 1);
        assert!(approval.try_recv().is_err());
        assert!(c.record.queue.is_empty());
        assert!(rt.state.agent_pane.is_open());
    }

    #[test]
    fn subagent_opens_its_filtered_parent_without_answering_or_sending() {
        let (mut rt, key, mut response) = waiting_session();
        let child = format!("subagent/{}/{}/child", key.row_key(), key.harness.badge());
        rt.update(|s, _| {
            s.live
                .children
                .insert(key.clone(), [("child".into(), "test_runner".into())].into());
            crate::scenes::open(s, "Retry billing client");
            s.set_filter(Some(Harness::Claude));
        });
        assert!(rt.find("subagents-section").is_none());
        click(&mut rt, "subagents-toggle");
        rt.settle_all();
        let [left, _, width, _] = rt.presented("main-pane").unwrap().0;
        let [right, _, _, _] = rt.presented("subagents-section").unwrap().0;
        assert!(right >= left + width - 1.);
        let [x, y, w, h] = rt.to_window(rt.presented("inspector-grip").unwrap().0);
        let (x, y) = (x + w / 2., y + h / 2.);
        rt.pointer_down(x, y);
        rt.pointer_move(x - 48., y);
        rt.pointer_up(x - 48., y);
        rt.frame(1. / 60.);
        rt.settle_all();
        assert!(rt.presented("subagents-section").unwrap().0[0] < right - 40.);
        click(&mut rt, "subagents-close");
        assert!(!rt.state.agent_pane.is_open());
        click(&mut rt, "subagents-toggle");
        click(&mut rt, &child);
        assert_eq!(rt.state.selected.as_ref(), Some(&key));
        assert!(rt.state.items().iter().any(|row| row.is_session(&key)));
        let composer = &rt.state.composers[&key];
        assert!(composer.show_steps && !composer.folded_approval);
        assert_eq!(composer.draft.text, "Keep typing");
        assert!(composer.record.queue.is_empty());
        assert!(response.try_recv().is_err());
        rt.update(|s, _| s.live.children.clear());
        rt.frame(1. / 60.);
        assert!(rt.find("subagents-toggle").is_none());
        assert!(rt.find("subagents-section").is_none());
        assert!(!rt.state.agent_pane.is_open());
    }

    #[test]
    fn subagents_float_without_resizing_narrow_or_split_chats() {
        for (width, split) in [(720., false), (1280., true)] {
            let mut rt = rune::App::new(crate::spec(|| {
                let mut s = crate::demo_app(false);
                crate::scenes::open(&mut s, "Fix flaky webhook");
                s
            }))
            .headless_runtime((width, 620.), rune::Env::new(true, 1.));
            let key = rt.state.selected.clone().unwrap();
            let child = format!("subagent/{}/{}/child", key.row_key(), key.harness.badge());
            rt.update(|s, _| {
                s.live
                    .children
                    .insert(key.clone(), [("child".into(), "test_runner".into())].into());
                if split {
                    s.toggle_split(false);
                }
            });
            rt.frame(1. / 60.);
            rt.settle_all();
            let before = rt.presented("main-pane").unwrap().0;
            click(&mut rt, "subagents-toggle");
            rt.settle_all();
            assert!(rt.find("subagents-section").is_some());
            assert!(rt.find("inspector-pane").is_none());
            assert_eq!(before, rt.presented("main-pane").unwrap().0);
            if !split {
                let [branch, _, width, _] = rt.presented("footer-branch").unwrap().0;
                let [model, _, _, _] = rt.presented("footer-model").unwrap().0;
                assert!(branch + width <= model);
            }
            click(&mut rt, &child);
            assert_eq!(rt.state.selected.as_ref(), Some(&key));
            assert!(!rt.state.agent_pane.is_open());
            assert_eq!(rt.state.split.other.is_some(), split);
        }
    }

    #[test]
    fn activity_count_reveals_a_filtered_session_without_opening_the_activity_panel() {
        let (mut rt, key, _response) = waiting_session();
        rt.update(|s, _| {
            s.compact = true;
            crate::scenes::open(s, "Retry billing client");
            s.set_filter(Some(Harness::Claude));
        });
        assert!(!rt.state.items().iter().any(|row| row.is_session(&key)));
        click(&mut rt, "next-input");
        assert!(rt.state.panel.is_none());
        assert_eq!(rt.state.selected.as_ref(), Some(&key));
        assert!(rt.state.items().iter().any(|row| row.is_session(&key)));
        assert!(!rt.state.composers[&key].folded_approval);
        assert!(rt.find("request/41").is_some());
        rt.update(|s, _| s.composers.get_mut(&key).unwrap().stop());
        rt.frame(1. / 60.);
        assert!(rt.find("next-input").is_none());
    }

    #[test]
    fn activity_count_cycles_sessions_and_skips_answered_forms() {
        let (mut rt, first, _approval) = waiting_session();
        crate::scenes::open(&mut rt.state, "Retry billing client");
        let second = rt.state.selected.clone().unwrap();
        let c = rt.state.composers.get_mut(&second).unwrap();
        c.cancel = Some(tokio::sync::watch::channel(false).0);
        c.generation = 1;
        let _form = request(&mut rt.state, &second, 42, Prompt::Form);
        assert_eq!(
            InputNeeded::for_session(&rt.state, &second).unwrap().label,
            "Answer needed"
        );
        for expected in [&first, &second] {
            click(&mut rt, "next-input");
            assert_eq!(rt.state.selected.as_ref(), Some(expected));
        }
        rt.update(|s, _| {
            s.composers
                .get_mut(&second)
                .unwrap()
                .answer(42, Reply::Decline)
        });
        click(&mut rt, "next-input");
        click(&mut rt, "next-input");
        assert_eq!(rt.state.selected.as_ref(), Some(&first));
    }

    #[test]
    fn external_waiting_session_is_marked_but_has_no_local_request() {
        let mut s = crate::demo_app(false);
        crate::scenes::open(&mut s, "Retry billing client");
        let key = s.selected.clone().unwrap();
        s.live.owners.insert(
            key.clone(),
            crate::presence::Owner {
                activity: Activity::Waiting,
                attach: false,
            },
        );
        assert_eq!(
            InputNeeded::for_session(&s, &key).unwrap().label,
            "Claude Code · Needs input"
        );
        assert!(s.pending_input(&key).is_none());
        s.live.owners.get_mut(&key).unwrap().activity = Activity::Idle;
        assert!(InputNeeded::for_session(&s, &key).is_none());
    }

    #[test]
    fn favorite_projects_lead_matching_results_in_both_pickers() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let favorite = "/projects/example-tools";
        rt.update(|s, _| {
            let template = s.catalog.entries().next().unwrap().clone();
            for path in ["/projects/example", favorite] {
                let mut entry = template.clone();
                entry.meta.id = path.into();
                entry.meta.path = Some(path.into());
                entry.project = agent_history_lib::Project::Directory(path.into());
                s.catalog.insert_local(entry);
            }
            s.filter_project(Some(favorite.into()));
        });
        click(&mut rt, "favorite-active-project");
        assert_eq!(project_options(&rt.state, "example")[0].path, favorite);
        assert!(project_options(&rt.state, "unrelated-query").is_empty());
        rt.update(|s, _| s.open_new());
        click(&mut rt, "new-project-picker");
        assert_eq!(project_options(&rt.state, "")[0].path, favorite);
        assert_eq!(project_options(&rt.state, "example")[0].path, favorite);
        click(&mut rt, "pin-project/0");
        assert_eq!(
            project_options(&rt.state, "example")[0].path,
            "/projects/example"
        );
        assert!(rt.state.pinned_projects.is_empty());
    }

    #[test]
    fn new_session_project_picker_fills_the_path_without_changing_the_sidebar() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        rt.update(|s, _| {
            crate::computers::demo(s);
            s.new_on(Some("dev-linux".into()));
        });
        let before = rt.state.selected.clone();
        let filter = rt.state.project_filter.clone();
        click(&mut rt, "new-project-picker");
        assert!(project_options(&rt.state, "windows").is_empty());
        let options = project_options(&rt.state, "billing");
        assert_eq!(options.len(), 1);
        let (_, expected) = crate::computers::split(&options[0].path).unwrap();
        for key in [rune::Key::Text("billing".into()), rune::Key::Enter] {
            rt.key(rune::KeyEvent {
                key,
                mods: Default::default(),
            });
            rt.frame(1. / 60.);
        }
        assert!(rt.state.project_picker.is_none());
        assert!(
            matches!(&rt.state.panel, Some(Panel::New {path,..}) if path.text == expected && path.focused)
        );
        assert_eq!(rt.state.selected, before);
        assert_eq!(rt.state.project_filter, filter);
        assert_eq!(rt.state.computers.new_on.as_deref(), Some("dev-linux"));
    }

    #[test]
    fn project_picker_scopes_both_lists_and_search_without_losing_computer_scope() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        rt.update(|s, _| crate::computers::demo(s));
        let id = rt.state.computers.hosts["dev-linux"].host.id;
        let entry = |title: &str| {
            rt.state
                .catalog
                .entries()
                .find(|e| e.title == title)
                .unwrap()
        };
        let key = entry("Linux billing server").key();
        let linux = entry("Linux billing server").project_key().into_owned();
        let windows = entry("Windows invoicing tests").project_key().into_owned();
        rt.state.collapsed.insert(linux.clone());
        click(&mut rt, PROJECT_FILTER);
        assert!(rt.state.project_picker.is_some());
        rt.state.project_picker.as_mut().unwrap().edit = rune::TextEdit::new("dev-linux");
        assert_eq!(project_options(&rt.state, "dev-linux").len(), 1);
        click(&mut rt, "pin-project/0");
        assert_eq!(project_options(&rt.state, "")[0].path, linux);
        click(&mut rt, "choose-project/0");
        assert_eq!(rt.state.selected.as_ref(), Some(&key));
        assert!(matches!(rt.state.items(), [SidebarItem::Session(_)]));
        for mode in [SidebarMode::ByProject, SidebarMode::ByDate] {
            rt.state.set_mode(mode);
            assert_eq!(
                rt.state
                    .items()
                    .iter()
                    .filter(|i| matches!(i, SidebarItem::Session(_)))
                    .count(),
                1
            );
            assert_eq!(rt.state.first_visible().as_ref(), Some(&key));
            rt.state.open_palette();
            let hits = &rt.state.palette.as_ref().unwrap().hits;
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].key, key);
            rt.state.palette = None;
        }
        click(&mut rt, "change-project");
        assert!(rt.state.project_picker.is_some());
        click(&mut rt, "pin-project/1");
        assert!(rt.state.pinned_projects.is_empty());
        click(&mut rt, "choose-project/0");
        assert!(rt.state.project_picker.is_none());
        assert!(rt.state.project_filter.is_none());
        click(&mut rt, "filter-current-project");
        click(&mut rt, "clear-project");
        assert!(rt.state.project_filter.is_none());
        assert!(rt.state.items().len() > 2);
        click(&mut rt, "filter-current-project");
        assert_eq!(rt.state.project_filter.as_deref(), Some(linux.as_str()));
        rt.state.filter_computer(Some(id));
        let saved = rt.state.settings.section(crate::state::SETTINGS_SECTION);
        assert_eq!(saved["computer_filter"], id.to_string());
        assert_eq!(saved["project_filter"], linux);
        assert!(!project_options(&rt.state, "")
            .iter()
            .any(|o| o.path == windows));
        assert_eq!(rt.state.project_filter.as_deref(), Some(linux.as_str()));
        rt.state.filter_computer(Some(Uuid::nil()));
        assert!(rt.state.project_filter.is_none());
        assert!(!rt.state.first_visible().unwrap().id.starts_with("ssh-"));
    }

    #[test]
    fn search_projects_by_computer_and_folder_and_clear_without_changing_scope() {
        use rune::{Key, KeyEvent};
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        rt.update(|s, tx| {
            crate::computers::demo(s);
            open_project_menu(s, tx);
        });
        let frames = |rt: &mut rune::Runtime<App>| {
            for _ in 0..15 {
                rt.frame(1. / 60.);
            }
        };
        let press = |rt: &mut rune::Runtime<App>, key| {
            rt.key(KeyEvent {
                key,
                mods: Default::default(),
            });
            frames(rt);
        };
        frames(&mut rt);
        let before = rt.state.project_filter.clone();
        press(&mut rt, Key::Text("missing-project-123".into()));
        press(&mut rt, Key::Enter);
        let [x, y, w, h] = rt.to_window(rt.presented("clear-project-search").unwrap().0);
        rt.pointer_down(x + w / 2., y + h / 2.);
        rt.pointer_up(x + w / 2., y + h / 2.);
        frames(&mut rt);
        assert!(rt
            .state
            .project_picker
            .as_ref()
            .unwrap()
            .edit
            .text
            .is_empty());
        assert_eq!(rt.state.project_filter, before);
        press(&mut rt, Key::Down);
        assert_eq!(rt.state.project_picker.as_ref().unwrap().selected, 1);
        let path = project_options(&rt.state, "dev-linux")[0].path.clone();
        let folder = crate::computers::project_folder(&path);
        press(&mut rt, Key::Text(format!("{folder}  DEV-linux")));
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.project_filter, Some(path));
    }

    #[test]
    fn computer_filter_preserves_the_session_list_height() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let list = |rt: &mut rune::Runtime<App>| {
            for _ in 0..15 {
                rt.frame(1. / 60.);
            }
            rt.presented("sidebar-scroll").unwrap().0
        };
        let original = list(&mut rt);
        assert!(rt.presented(COMPUTER_FILTER).is_none());
        rt.update(|s, _| crate::computers::demo(s));
        assert_eq!(list(&mut rt), original);
        assert!(rt.presented(COMPUTER_FILTER).is_some());
        rt.update(|s, _| s.filter_computer(Some(s.computers.hosts["office-pc"].host.id)));
        assert_eq!(list(&mut rt), original);
    }

    #[test]
    fn computer_picker_shows_the_scope_and_current_status_on_demand() {
        let mut s = crate::demo_app(false);
        crate::computers::demo(&mut s);
        let id = s.computers.hosts["dev-linux"].host.id;
        let menu = computer_menu(&s);
        assert!(menu.find("all").unwrap().is_checked());
        assert_eq!(
            menu.find(&id.to_string()).unwrap().title(),
            "Linux · Online · 0 active"
        );
        s.filter_computer(Some(id));
        assert_eq!(selected_computer(&s), Some("Linux"));
        s.computers.hosts.get_mut("dev-linux").unwrap().failures = 1;
        let menu = computer_menu(&s);
        let selected = menu.find(&id.to_string()).unwrap();
        assert!(selected.is_checked());
        assert_eq!(selected.title(), "Linux · Offline");
        s.computers.hosts.get_mut("office-pc").unwrap().os = "linux".into();
        assert_eq!(selected_computer(&s), Some("dev-linux"));
        s.filter_computer(Some(Uuid::nil()));
        assert_eq!(selected_computer(&s), Some("This Mac"));
        s.filter_computer(None);
        assert_eq!(selected_computer(&s), None);
    }
}
