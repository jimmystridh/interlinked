use rune::{row, text, Cursor, El, Phase, Tx};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit};
use rune_theme_opencode::icons;

use crate::catalog::SessionKey;
use crate::shortcuts::{with_hint, Command};
use crate::state::App;

const WIDTH: f32 = 188.;

impl App {
    pub fn keep_tab(&mut self) {
        if let Some(key) = self.selected.clone().filter(|k| !self.tabs.contains(k)) {
            self.tabs.push(key);
        }
    }

    pub fn open_tab(&mut self, key: SessionKey) {
        self.keep_tab();
        self.select(key);
        self.keep_tab();
    }

    pub fn tab_index(&self) -> Option<usize> {
        self.tabs
            .iter()
            .position(|k| Some(k) == self.selected.as_ref())
    }

    pub fn switch_tab(&mut self, index: usize, tx: &mut Tx) {
        if let Some(key) = self.tabs.get(index).cloned() {
            tx.blur();
            self.select(key.clone());
            tx.scroll_into_view(key.row_key());
        }
    }

    pub fn close_tab(&mut self, key: &SessionKey, tx: &mut Tx) {
        let Some(index) = self.tabs.iter().position(|k| k == key) else {
            return;
        };
        self.tabs.remove(index);
        if self.selected.as_ref() == Some(key) {
            self.switch_tab(index.min(self.tabs.len().saturating_sub(1)), tx);
        }
        if self.split.other.as_ref().is_some_and(|o| o.key == *key) {
            self.close_split();
        }
        if self.tabs.len() < 2 {
            self.tabs.clear();
        }
    }

    fn move_tab(&mut self, key: &SessionKey, target: usize) {
        let Some(from) = self.tabs.iter().position(|k| k == key) else {
            return;
        };
        let to = target.min(self.tabs.len() - 1);
        if from != to {
            let item = self.tabs.remove(from);
            self.tabs.insert(to, item);
        }
    }
}

pub fn view(s: &App, k: &'static Kit) -> Option<El> {
    if s.tabs.len() < 2 {
        return None;
    }
    let current = s.tab_index().unwrap_or_default();
    let capacity = ((s.tab_width - 100.) / WIDTH).floor().max(1.) as usize;
    let start = current.saturating_sub(capacity - 1);
    let mut bar = row()
        .key("session-tabs")
        .w_full()
        .h(39.)
        .px(8.)
        .center_y()
        .gap(4.)
        .on_layout(|s: &mut App, [_, _, w, _]| s.tab_width = w)
        .border_sides([0., 0., 1., 0.], k.c.border_weak);
    if s.tabs.len() > capacity {
        bar = bar.child(
            IconButton::new(&icons::CHEVRON_LEFT)
                .label("Previous tab")
                .variant(IconButtonVariant::GhostMuted)
                .on_press(|s: &mut App, tx: &mut Tx| {
                    crate::shortcuts::run(s, Command::PreviousTab, tx);
                })
                .build(k),
        );
    }
    for (index, key) in s.tabs.iter().enumerate().skip(start).take(capacity) {
        let Some(entry) = s.catalog.get(key) else {
            continue;
        };
        let selected = current == index;
        let close = key.clone();
        let drag = key.clone();
        let status = s.composers.get(key).and_then(|c| {
            if !c.approvals.is_empty() || c.record.interrupted.is_some() {
                Some("!")
            } else if c.running() {
                Some("●")
            } else if !c.draft.text.is_empty() {
                Some("•")
            } else {
                None
            }
        });
        let name = row()
            .key(format!("tab/{}", key.row_key()))
            .grow(1.)
            .min_w(0.)
            .h_full()
            .gap(7.)
            .center_y()
            .cursor(Cursor::Pointer)
            .role("button")
            .label(entry.title.clone())
            .on_drag(move |s: &mut App, d, tx: &mut Tx| {
                if matches!(d.phase, Phase::Down) {
                    d.data = index as f32;
                    s.switch_tab(index, tx);
                } else {
                    s.move_tab(
                        &drag,
                        (d.data + d.dx / (WIDTH + 4.)).round().max(0.) as usize,
                    );
                }
            })
            .child(super::harness_mark(s.pairs.active(key), 14., k))
            .child(
                text(entry.title.clone())
                    .truncate()
                    .shrink()
                    .font(k.ty.small_medium)
                    .color(if selected {
                        k.c.text_base
                    } else {
                        k.c.text_muted
                    }),
            )
            .children(
                status.map(|status| text(status).font(k.ty.small_medium).color(k.c.warning.icon)),
            );
        bar = bar.child(
            row()
                .key(format!("strip/{}", key.row_key()))
                .h(29.)
                .w(WIDTH)
                .shrink()
                .center_y()
                .pl(9.)
                .pr(3.)
                .radius(k.radius.md)
                .fill(if selected {
                    k.c.surface_raised_hover
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover_fill(k.c.surface_hover)
                .child(name)
                .child(
                    IconButton::new(&icons::CLOSE_SMALL)
                        .control_size(ControlSize::Small)
                        .variant(IconButtonVariant::GhostMuted)
                        .label("Close tab")
                        .help(with_hint(s, "Close tab", Command::CloseTab))
                        .on_press(move |s: &mut App, tx: &mut Tx| s.close_tab(&close, tx))
                        .build(k)
                        .key(format!("tab-close/{}", key.row_key())),
                ),
        );
    }
    if s.tabs.len() > capacity {
        bar = bar.child(
            IconButton::new(&icons::CHEVRON_RIGHT)
                .label("Next tab")
                .variant(IconButtonVariant::GhostMuted)
                .on_press(|s: &mut App, tx: &mut Tx| {
                    crate::shortcuts::run(s, Command::NextTab, tx);
                })
                .build(k),
        );
    }
    Some(
        bar.child(
            IconButton::new(&icons::PLUS)
                .label("Open session tab")
                .help(with_hint(s, "Open session tab", Command::Tab))
                .variant(IconButtonVariant::GhostMuted)
                .on_press(|s: &mut App| s.open_palette())
                .build(k)
                .key("new-tab"),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{scenes, spec};
    use rune::{Key, KeyEvent, Mods, Runtime};
    fn runtime() -> Runtime<App> {
        let mut rt = rune::App::new(spec(|| {
            let mut s = crate::demo_app(false);
            scenes::open(&mut s, "Retry billing client");
            s.keep_tab();
            scenes::open(&mut s, "Fix flaky webhook");
            s
        }))
        .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        frames(&mut rt);
        rt
    }
    fn frames(rt: &mut Runtime<App>) {
        for _ in 0..15 {
            rt.frame(1. / 60.);
        }
    }
    fn command(c: char) -> KeyEvent {
        KeyEvent {
            key: Key::Command(c),
            mods: Mods {
                cmd: true,
                ..Default::default()
            },
        }
    }
    fn plain(key: Key) -> KeyEvent {
        KeyEvent {
            key,
            mods: Mods::default(),
        }
    }

    #[test]
    fn dragging_switching_and_closing_a_tab_keeps_its_draft() {
        let mut rt = runtime();
        let first = rt.state.tabs[0].clone();
        let second = rt.state.tabs[1].clone();
        rt.state.composers.get_mut(&first).unwrap().draft = rune::TextEdit::new("In progress");
        let [x, y, _, h] =
            rt.to_window(rt.presented(&format!("tab/{}", first.row_key())).unwrap().0);
        rt.pointer_down(x + 10., y + h / 2.);
        rt.pointer_move(x + WIDTH + 10., y + h / 2.);
        rt.pointer_up(x + WIDTH + 10., y + h / 2.);
        frames(&mut rt);
        assert_eq!(rt.state.tabs, [second.clone(), first.clone()]);
        assert_eq!(rt.state.selected.as_ref(), Some(&first));
        rt.key(command('1'));
        frames(&mut rt);
        assert_eq!(rt.state.selected.as_ref(), Some(&second));
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                ctrl: true,
                ..Default::default()
            },
        });
        frames(&mut rt);
        assert_eq!(rt.state.selected.as_ref(), Some(&first));
        let mut close = command('w');
        close.mods.shift = true;
        rt.key(close);
        frames(&mut rt);
        assert_eq!(rt.state.selected.as_ref(), Some(&second));
        assert_eq!(rt.state.composers[&first].draft.text, "In progress");
    }

    #[test]
    fn commands_filter_and_run_by_keyboard_without_sending_a_draft() {
        let mut rt = runtime();
        rt.key(command('p'));
        frames(&mut rt);
        assert!(rt.state.commands.is_some());
        rt.key(plain(Key::Down));
        frames(&mut rt);
        assert_eq!(rt.state.commands.as_ref().unwrap().selected, 1);
        rt.key(plain(Key::Text("compact".into())));
        frames(&mut rt);
        assert_eq!(rt.state.matching_commands().len(), 1);
        rt.key(plain(Key::Enter));
        frames(&mut rt);
        assert!(rt.state.compact);
        assert!(rt.state.commands.is_none());
        assert!(!rt.state.composers.values().any(|c| c.running()));
    }
}
