//! The window: sidebar, the open Session (header, Transcript, footer) and
//! the overlays (search palette, dialogs, toasts).

mod boards;
mod composer;
pub(crate) mod glyphs;
pub mod labels;
mod models;
mod overlays;
mod panels;
pub(crate) mod progress;
pub mod sidebar;
mod split;
mod subagents;
mod tabs;
#[cfg(target_os = "macos")]
mod terminal;
pub mod transcript;

use agent_history_lib::{Harness, TokenUsage};
use rune::{col, icon, row, text, Cx, El, Spring, Tx};
use rune_kit::shell::{PaneMotion, SidebarToggle, SplitView, Toolbar};
use rune_kit::{Badge, ControlSize, IconButton, IconButtonVariant, Kit};
use rune_theme_opencode::{icons, provider_icons};

use crate::state::App;

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let k: &'static Kit = rune_theme_opencode::kit(s.theme.is_dark(cx.system_dark()));
    let mut layer = Vec::new();
    let window = cx.window_size();
    let main = if s.boards.active_board.is_some() {
        col()
            .key("main")
            .w_full()
            .h_full()
            .min_h(0.0)
            .child(boards::view_main(s, k, window))
    } else {
        let main = col()
            .key("main")
            .w_full()
            .h_full()
            .min_h(0.0)
            .children(tabs::view(s, k))
            .child(overlays::find_bar(s, k))
            .children(boards::session_card_bar(s, k))
            .child(split::view(s, k))
            .child(composer::view(s, k, window.1));
        #[cfg(target_os = "macos")]
        let main = main
            .on_layout(|s: &mut App, [_, _, _, h]| s.terminals.max_height = (h * 0.55).max(100.))
            .children(terminal::drawer(s, k));
        let main = main.child(footer(s, k));
        boards::dock_card_drawer(s, main, k, window)
    };
    let shell = SplitView::new(main).sidebar(
        &s.sidebar,
        |s: &mut App| &mut s.sidebar,
        sidebar::view(s, k),
    );
    let (shell, agents) = subagents::view(s, k, cx.window_size(), shell, &mut layer);
    let shell = shell
        .toolbar(toolbar(s, k, agents))
        .titlebar_inset(cx.titlebar_inset())
        .frame_inset(8.0)
        .toolbar_in_panel()
        .sidebar_padding(18.0, 10.0)
        .sidebar_toggle(
            SidebarToggle::new()
                .size(ControlSize::Large)
                .past_lights(16.0)
                .edge(18.0)
                .gap(4.0)
                .in_header(),
        )
        .pane_motion(PaneMotion::new().spring(Spring::new(0.3, 0.0)))
        .reduced_motion(cx.is_reduced_motion())
        .build(k);
    sidebar::projects(s, k, &mut layer);
    overlays::commands(s, k, &mut layer);
    overlays::palette(s, k, &mut layer);
    overlays::dialog(s, k, &mut layer);
    labels::picker(s, k, &mut layer);
    models::view(s, k, &mut layer);
    panels::view(s, k, &mut layer);
    boards::overlays(s, k, &mut layer);
    if s.models.picker.is_none() {
        overlays::toasts(s, k, &mut layer);
    }
    rune_kit::root(shell, layer).on_paste_content(|s: &mut App, data, _| {
        s.paste_card_images(data);
    })
}

fn toolbar(s: &App, k: &'static Kit, agents: Option<El>) -> Toolbar {
    if let Some(board) = s.boards.active() {
        return Toolbar::new()
            .leading(boards::toolbar_leading(board, k))
            .trailing(boards::toolbar_trailing(s, board, k, agents));
    }
    let Some(entry) = s.selected_entry() else {
        let tools = row().gap(6.).center_y().children(agents);
        #[cfg(target_os = "macos")]
        let tools = tools.children((!s.terminals.tabs.is_empty()).then(|| terminal::toggle(s, k)));
        return Toolbar::new().title("Interlinked").trailing(tools);
    };
    let project = entry.project_key().into_owned();
    let title = row()
        .key("breadcrumb")
        .gap(6.0)
        .center_y()
        .shrink()
        .children(
            s.return_board_for_toolbar()
                .map(|(board, card)| boards::back_pill(s, board, card, k)),
        )
        .child(
            text(
                entry
                    .meta
                    .path
                    .as_deref()
                    .and_then(crate::computers::project_title)
                    .unwrap_or_else(|| entry.project.name()),
            )
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .key("filter-current-project")
            .role("button")
            .label("Show only this project")
            .help("Show only this project")
            .cursor(rune::Cursor::Pointer)
            .on_press(move |s: &mut App| s.filter_project(Some(project.clone()))),
        )
        .child(text("/").font(k.ty.ui).color(k.c.text_faint))
        .child(
            text(entry.title.clone())
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .truncate(),
        );
    let key = entry.key();
    let title = if s.is_starred(&key) {
        let star_key = key.clone();
        title.child(
            IconButton::from_el_with(move |_| {
                icon(&glyphs::STAR_FILLED, 13.0).color(k.c.warning.icon)
            })
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::GhostMuted)
            .label("Remove star")
            .help(crate::shortcuts::with_hint(
                s,
                "Remove star",
                crate::shortcuts::Command::Star,
            ))
            .on_press(move |s: &mut App| s.toggle_star(&star_key))
            .build(k)
            .key("header-star"),
        )
    } else {
        title
    };
    let title = title.child(labels::header_labels(s, &key, k));
    let snooze = (s.scope == agent_history_lib::SessionScope::Live).then(|| {
        let target = key.clone();
        let label = if s.snoozes.until(&key).is_some() {
            "Wake now"
        } else {
            "Snooze"
        };
        IconButton::new(&glyphs::SNOOZE)
            .variant(IconButtonVariant::GhostMuted)
            .label(label)
            .help(crate::shortcuts::with_hint(
                s,
                label,
                crate::shortcuts::Command::Snooze,
            ))
            .on_press(move |s: &mut App, tx: &mut Tx| {
                crate::snooze::choose(s, target.clone(), "snooze".into(), tx);
            })
            .build(k)
            .key("snooze")
    });
    let menu = IconButton::new(&icons::OUTLINE_DOTS)
        .variant(IconButtonVariant::GhostMuted)
        .label("Session actions")
        .help(crate::shortcuts::with_hint(
            s,
            "Session actions",
            crate::shortcuts::Command::SessionMenu,
        ))
        .on_press(move |s: &mut App, tx: &mut Tx| {
            crate::actions::open_session_menu(s, &key, "session-actions".into(), tx)
        })
        .build(k)
        .key("session-actions");
    let harness = s.pairs.active(&entry.key());
    let badge = row().gap(6.0).center_y().child(
        Badge::new(if s.pairs.pair(&entry.key()).is_some() {
            harness.label()
        } else {
            entry.source_label()
        })
        .leading(harness_mark(harness, 12.0, k))
        .build(k),
    );
    let tools = row()
        .gap(6.)
        .center_y()
        .child(badge)
        .child(split::toggle(s, k));
    #[cfg(target_os = "macos")]
    let tools = tools.child(terminal::toggle(s, k));
    Toolbar::new()
        .leading(title)
        .trailing(tools.children(snooze).children(agents).child(menu))
}

fn footer(s: &App, k: &'static Kit) -> El {
    let Some(open) = &s.open else {
        return rune::el();
    };
    let meta = &open.meta;
    let mut left = row().gap(6.0).center_y().shrink();
    let can_move = s.supports(&open.key, agent_history_lib::SessionOperation::Repath);
    if meta.path.is_some() || can_move {
        let path = meta
            .path
            .as_deref()
            .map(|p| s.display_path(p))
            .unwrap_or_else(|| "Choose working directory…".into());
        let mut folder = row()
            .gap(6.)
            .center_y()
            .shrink()
            .child(icon(&icons::FOLDER, 12.0).color(k.c.icon_faint))
            .child(
                text(path.clone())
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .truncate_head()
                    .shrink(),
            );
        if can_move {
            let key = open.key.clone();
            let hint = crate::shortcuts::with_hint(
                s,
                "Change working directory",
                crate::shortcuts::Command::Repath,
            );
            folder = folder
                .key("footer-directory")
                .role("button")
                .label("Change working directory")
                .help(format!("{path}\n{hint}"))
                .cursor(rune::Cursor::Pointer)
                .hover_fill(k.c.surface_hover)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    crate::actions::perform(s, &key, "repath", tx)
                });
        } else {
            folder = folder.help(path);
        }
        left = left.child(folder);
    }
    if let Some(branch) = &meta.git_branch {
        left = left.child(
            row()
                .key("footer-branch")
                .shrink()
                .center_y()
                .gap(6.)
                .role("button")
                .label("Source control")
                .help(branch.clone())
                .cursor(rune::Cursor::Pointer)
                .hover_fill(k.c.surface_hover)
                .on_press(|s: &mut App| s.show_source(crate::source::Tab::Changes))
                .child(icon(&icons::BRANCH, 12.).color(k.c.icon_faint).ml(8.))
                .child(
                    text(branch.clone())
                        .font(k.ty.small)
                        .color(k.c.text_faint)
                        .shrink()
                        .truncate(),
                ),
        );
    }
    let choice = s.display_choice(open);
    let mut right = row().gap(10.0).center_y();
    if let Some(mut model) = choice.model() {
        if let Some(effort) = choice.effort {
            model.push_str(&format!(" · {effort}"));
        }
        right = right.child(
            text(model)
                .key("footer-model")
                .font(k.ty.small)
                .color(k.c.text_faint)
                .truncate()
                .shrink(),
        );
    }
    if let Some(usage) = open
        .transcript
        .as_ref()
        .and_then(|t| t.usage)
        .filter(|u| !u.is_empty())
    {
        right = right.child(
            text(usage_line(usage))
                .font(k.ty.small)
                .color(k.c.text_faint)
                .key("token-usage"),
        );
    }
    row()
        .key("footer")
        .w_full()
        .h(30.0)
        .px(16.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_weak)
        .child(left)
        .child(right)
}

pub fn usage_line(usage: TokenUsage) -> String {
    let mut parts = vec![
        format!("{} in", compact(usage.input)),
        format!("{} out", compact(usage.output)),
    ];
    if usage.cached > 0 {
        parts.push(format!("{} cached", compact(usage.cached)));
    }
    parts.join(" · ")
}

fn compact(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}k", n as f64 / 1_000.0),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

/// The Harness's mark: its provider logo, or its initial when it has none.
pub fn harness_mark(harness: Harness, size: f32, k: &Kit) -> El {
    let provider = match harness {
        Harness::Claude => Some("anthropic"),
        Harness::Codex => Some("openai"),
        Harness::Opencode => Some("opencode"),
        Harness::Antigravity => Some("google"),
        Harness::Droid => None,
    };
    match provider.and_then(provider_icons::named) {
        Some(mark) => icon(mark, size).color(k.c.icon_base),
        None => row()
            .size(size, size)
            .radius(size * 0.25)
            .center()
            .fill(k.c.icon_muted)
            .child(
                text("D")
                    .font(k.ty.text_xsmall_medium)
                    .color(k.c.text_inverse),
            ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_counts_read_compactly() {
        let usage = TokenUsage {
            input: 128_400,
            output: 12_100,
            cached: 0,
        };
        assert_eq!(usage_line(usage), "128.4k in · 12.1k out");
        assert_eq!(compact(2_500_000), "2.5M");
    }
}
