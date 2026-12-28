use ghostty_vt::style::RgbColor;
use rune::{col, el, icon, memo, row, text, Color, Cursor, El, Phase, TextStyle, Tx};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit};
use rune_theme_opencode::icons;

use super::{glyphs, panels::action};
use crate::{
    shortcuts::{with_hint, Command},
    state::App,
    terminal::{Span, Tab, BACKGROUND, HEIGHT, SCREEN, WIDTH},
};

pub fn toggle(s: &App, k: &'static Kit) -> El {
    IconButton::new(&glyphs::TERMINAL)
        .label("Terminal")
        .help(with_hint(s, "Toggle terminal", Command::Terminal))
        .variant(IconButtonVariant::GhostMuted)
        .on_press(|s: &mut App, tx: &mut Tx| s.toggle_terminal(tx))
        .build(k)
        .key("terminal-toggle")
}

fn color(v: RgbColor) -> Color {
    fn linear(channel: u8) -> f32 {
        let value = channel as f32 / 255.;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    }
    Color {
        r: linear(v.r),
        g: linear(v.g),
        b: linear(v.b),
        a: 1.,
    }
}

fn span(s: Span) -> El {
    let ink = s.ink;
    let font = TextStyle::new(13., if ink.bold { 650. } else { 400. })
        .mono()
        .lh(HEIGHT);
    let mut fg = color(ink.fg);
    if ink.faint {
        fg.a = 0.6;
    }
    let run = text(s.text)
        .font(if ink.italic { font.italic() } else { font })
        .color(fg)
        .selectable(true)
        .w(s.width as f32 * WIDTH)
        .h(HEIGHT)
        .fill(color(ink.bg));
    if ink.underline {
        run.border_sides([0., 0., 1., 0.], fg)
    } else {
        run
    }
}

fn screen(tab: &Tab) -> El {
    memo(
        format!("terminal-grid/{}", tab.id),
        tab.revision,
        || match tab.lines() {
            Ok(lines) => col().children(lines.into_iter().map(|line| {
                row()
                    .h(HEIGHT)
                    .children(line.into_iter().filter(|s| !s.text.is_empty()).map(span))
            })),
            Err(e) => text(format!("Terminal display failed: {e}")).color(Color::WHITE),
        },
    )
}

pub fn drawer(s: &App, k: &'static Kit) -> Option<El> {
    let tabs = &s.terminals;
    let tab = tabs.current()?;
    let height = if tabs.height > 0. { tabs.height } else { 220. };
    let height = height.min(if tabs.max_height > 0. {
        tabs.max_height
    } else {
        height
    });
    let divider = el()
        .w_full()
        .h(4.)
        .hit()
        .cursor(Cursor::ResizeRow)
        .fill(k.c.border_weak)
        .hover_fill(k.c.border_focus)
        .on_drag(move |s: &mut App, d, _| {
            if matches!(d.phase, Phase::Down) {
                d.data = height;
            }
            s.terminals.height = (d.data - d.dy).clamp(100., s.terminals.max_height.max(100.));
        });
    let cycle = (tabs.tabs.len() > 1).then(|| {
        rune_kit::Button::new(format!("Next · {}", tabs.tabs.len()))
            .variant(rune_kit::ButtonVariant::Ghost)
            .on_press(|s: &mut App, tx: &mut Tx| {
                s.terminals.cycle();
                s.focus_terminal(tx)
            })
            .build(k)
            .help("Switch terminal tab")
    });
    let new = IconButton::new(&icons::PLUS)
        .control_size(ControlSize::Small)
        .variant(IconButtonVariant::GhostMuted)
        .label("New terminal")
        .help("New shell in the selected session's folder")
        .on_press(|s: &mut App, tx: &mut Tx| match s.new_terminal() {
            Ok(()) => s.focus_terminal(tx),
            Err(e) => s.toast("Couldn't open terminal", Some(e.to_string()), true),
        })
        .build(k)
        .key("terminal-new");
    let close = IconButton::new(&icons::CLOSE_SMALL)
        .control_size(ControlSize::Small)
        .variant(IconButtonVariant::GhostMuted)
        .label("Close terminal")
        .help("Close tab and end its shell")
        .on_press(|s: &mut App| s.terminals.close())
        .build(k)
        .key("terminal-close");
    let heading = if tab.pending_paste.is_some() {
        row()
            .child(
                text("Paste control characters or multiple lines?")
                    .font(k.ty.small)
                    .color(k.c.text_base)
                    .truncate(),
            )
            .child(action(k, "Cancel", |s| {
                if let Some(t) = s.terminals.current_mut() {
                    t.pending_paste = None;
                }
            }))
            .child(action(k, "Paste", |s| {
                if let Some(t) = s.terminals.current_mut() {
                    if let Some(bytes) = t.pending_paste.take() {
                        t.write(bytes)
                    }
                }
            }))
    } else {
        row()
            .child(icon(&glyphs::TERMINAL, 14.).color(k.c.icon_base))
            .child(
                text(format!("Shell {}", tab.id))
                    .font(k.ty.small_medium)
                    .color(k.c.text_base),
            )
            .child(
                text(s.display_path(&tab.cwd))
                    .font(k.ty.small)
                    .truncate_head()
                    .shrink()
                    .color(k.c.text_muted),
            )
            .children(tab.status.as_ref().map(|v| {
                text(v.clone())
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .truncate()
                    .shrink()
            }))
            .child(el().grow(1.))
            .children(cycle)
            .child(new)
            .child(action(k, "Hide", |s| s.terminals.visible = None).help("Keep shell running"))
            .child(close)
    };
    let grid = col()
        .key(SCREEN)
        .role("terminal")
        .label("Interactive terminal")
        .grow(1.)
        .min_h(0.)
        .w_full()
        .clip_x()
        .clip_y()
        .focusable(true)
        .focus_on_press()
        .cursor(Cursor::Text)
        .on_press(|s: &mut App, tx: &mut Tx| s.focus_terminal(tx))
        .on_layout(|s: &mut App, [_, _, w, h]| {
            if let Some(t) = s.terminals.current_mut() {
                t.resize(w, h)
            }
        })
        .on_wheel(|s: &mut App, event, _| {
            if let Some(t) = s.terminals.current_mut() {
                t.scroll(event.dy)
            }
            true
        })
        .on_key(App::terminal_key)
        .child(screen(tab));
    Some(
        col()
            .key(format!("terminal/{}", tab.id))
            .w_full()
            .h(height)
            .child(divider)
            .child(heading.w_full().h(30.).center_y().px(10.).gap(6.))
            .child(
                col()
                    .w_full()
                    .grow(1.)
                    .min_h(0.)
                    .px(10.)
                    .py(5.)
                    .fill(color(BACKGROUND))
                    .child(grid),
            ),
    )
}
