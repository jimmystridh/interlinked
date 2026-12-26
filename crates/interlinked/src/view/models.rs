use rune::{col, icon, row, text, Color, Cursor, El, Key, KeyEvent, Tx};
use rune_kit::{Button, ButtonVariant, Dialog, IconButton, IconButtonVariant, Kit, TextInput};
use rune_theme_opencode::icons;

use super::{glyphs, harness_mark};
use crate::models::{Model, Tab};
use crate::state::App;

fn navigate(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(p) = &s.models.picker else {
        return false;
    };
    let rows = s.models.rows();
    let position = rows
        .iter()
        .position(|m| m.id == p.selected)
        .unwrap_or_default();
    let n = rows.len();
    let index = match &event.key {
        Key::Tab => {
            let tabs = p.tabs();
            let at = tabs.iter().position(|t| *t == p.tab).unwrap_or_default();
            let step = if event.mods.shift { tabs.len() - 1 } else { 1 };
            s.models.tab(tabs[(at + step) % tabs.len()]);
            tx.scroll_into_view("model-row-0");
            return true;
        }
        Key::Down if n > 0 => (position + 1) % n,
        Key::Up if n > 0 => (position + n - 1) % n,
        Key::Command('d') if n > 0 => {
            s.toggle_model_favorite(rows[position].id.clone());
            return true;
        }
        Key::Command(t) => {
            let Some(number) = t
                .to_digit(10)
                .map(|n| n as usize)
                .filter(|x| (1..=n.min(9)).contains(x))
            else {
                return false;
            };
            s.models.highlight(rows[number - 1].id.clone());
            s.choose_model(false);
            return true;
        }
        _ => return false,
    };
    s.models.highlight(rows[index].id.clone());
    tx.scroll_into_view(format!("model-row-{index}"));
    true
}

fn model_row(s: &App, k: &'static Kit, model: &Model, index: usize) -> El {
    let p = s.models.picker.as_ref().unwrap();
    let selected = p.selected == model.id;
    let favorite = s.models.favorite(&model.id);
    let id = model.id.clone();
    let star = id.clone();
    let delete = id.clone();
    let label = if favorite {
        "Remove from favorites"
    } else {
        "Add to favorites"
    };
    let toggle = IconButton::from_el_with(move |_| {
        if favorite {
            icon(&glyphs::STAR_FILLED, 15.).color(k.c.warning.icon)
        } else {
            icon(&glyphs::STAR, 15.).color(k.c.icon_faint)
        }
    })
    .variant(IconButtonVariant::GhostMuted)
    .label(format!("{label} · {}", model.title))
    .help(label)
    .on_press(move |s: &mut App| s.toggle_model_favorite(star.clone()))
    .build(k)
    .key("favorite");
    let remove = s.models.custom(&id).then(|| {
        IconButton::new(&icons::TRASH)
            .variant(IconButtonVariant::GhostMuted)
            .label("Forget custom model")
            .help("Forget custom model")
            .on_press(move |s: &mut App| s.remove_custom(&delete))
            .build(k)
            .key("forget")
    });
    let mut name = row().w_full().center_y().gap(6.).child(
        text(model.title.clone())
            .font(k.ty.ui_medium)
            .color(k.c.text_base)
            .truncate(),
    );
    if model.legacy {
        name = name.child(text("Legacy").font(k.ty.small).color(k.c.text_faint));
    }
    let option = row()
        .grow(1.)
        .min_w(0.)
        .h_full()
        .center_y()
        .gap(10.)
        .pl(10.)
        .role("option")
        .label(model.title.clone())
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut App| s.models.highlight(id.clone()))
        .child(harness_mark(model.id.harness, 16., k))
        .child(
            col().grow(1.).min_w(0.).gap(2.).child(name).child(
                text(if model.detail.is_empty() {
                    model.id.slug.clone()
                } else {
                    model.detail.clone()
                })
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
            ),
        )
        .children(selected.then(|| icon(&icons::CHECK_SMALL, 16.).color(k.c.text_base)));
    row()
        .key(format!("model-row-{index}"))
        .w_full()
        .h(49.)
        .center_y()
        .pr(4.)
        .gap(5.)
        .radius(k.radius.md)
        .fill(if selected {
            k.c.surface_raised_hover
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(k.c.surface_hover)
        .child(option)
        .children((index < 9).then(|| {
            text(format!("⌘{}", index + 1))
                .font(k.ty.small)
                .color(k.c.text_faint)
        }))
        .children(remove)
        .child(toggle)
}

pub fn view(s: &App, k: &'static Kit, layer: &mut Vec<El>) {
    let Some(p) = &s.models.picker else {
        return;
    };
    let rows = s.models.rows();
    let selected = rows.iter().find(|m| m.id == p.selected);
    let search = TextInput::new(&p.edit)
        .plain()
        .large()
        .leading_icon(&icons::MAGNIFYING_GLASS)
        .placeholder(if matches!(p.tab, Tab::Provider(_)) {
            "Search or enter a custom model ID"
        } else {
            "Search models"
        })
        .width(None)
        .on_edit_opt(|s: &mut App| s.models.picker.as_mut().map(|p| &mut p.edit))
        .on_change(|s: &mut App, tx: &mut Tx| {
            s.models.first();
            tx.scroll_into_view("model-row-0");
        })
        .on_key(navigate)
        .on_submit(|s: &mut App, _| s.choose_model(s.models.rows().is_empty()))
        .build(k)
        .key("model-search")
        .grow(1.);
    let remote = p.host.and_then(|id| {
        s.models.remote.get(&(
            id,
            match p.tab {
                Tab::Provider(h) => h,
                _ => p.selected.harness,
            },
        ))
    });
    let loading = if p.host.is_some() {
        remote.is_some_and(|m| m.loading)
    } else {
        !s.models.loading.is_empty()
    };
    let refresh = Button::new(if !loading { "Refresh" } else { "Loading…" })
        .variant(ButtonVariant::Outline)
        .disabled(loading || s.demo.is_some())
        .on_press(|s: &mut App| s.refresh_picker(true))
        .build(k)
        .key("model-refresh");
    let tabs = p.tabs().into_iter().map(|tab| {
        let mark = match tab {
            Tab::All => icon(&icons::DOT_GRID, 15.).color(k.c.icon_muted),
            Tab::Favorites => icon(&glyphs::STAR_FILLED, 15.).color(k.c.warning.icon),
            Tab::Provider(h) => harness_mark(h, 15., k),
        };
        row()
            .key(tab.title())
            .w_full()
            .h(34.)
            .center_y()
            .gap(8.)
            .px(10.)
            .radius(k.radius.md)
            .fill(if tab == p.tab {
                k.c.surface_raised_hover
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(k.c.surface_hover)
            .role("button")
            .label(tab.title())
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                s.models.tab(tab);
                tx.scroll_into_view("model-row-0");
            })
            .child(mark)
            .child(text(tab.title()).font(k.ty.ui_medium).color(k.c.text_base))
    });
    let mut items = col()
        .w_full()
        .gap(2.)
        .children(rows.iter().enumerate().map(|(i, m)| model_row(s, k, m, i)));
    if let Some(id) = s.models.custom_candidate() {
        items = items.child(
            row()
                .key("add-model")
                .w_full()
                .center_y()
                .h(42.)
                .gap(6.)
                .px(10.)
                .radius(k.radius.md)
                .hover_fill(k.c.surface_hover)
                .cursor(Cursor::Pointer)
                .role("button")
                .label("Use custom model")
                .on_press(|s: &mut App| s.choose_model(true))
                .child(icon(&icons::PLUS_SMALL, 16.).color(k.c.icon_muted))
                .child(
                    text(format!("Use “{}” with {}", id.slug, id.harness.label()))
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .truncate(),
                ),
        );
    } else if rows.is_empty() {
        let label = if p.tab == Tab::Favorites && p.edit.text.is_empty() {
            "Star a model to keep it here."
        } else {
            "No matching models"
        };
        items = items.child(
            row()
                .w_full()
                .justify_center()
                .py(32.)
                .child(text(label).font(k.ty.ui).color(k.c.text_muted)),
        );
    }
    let body =
        row()
            .w_full()
            .h(268.)
            .border_sides([0., 1., 0., 1.], k.c.border_weak)
            .child(
                col()
                    .w(156.)
                    .h_full()
                    .padding(8.)
                    .gap(3.)
                    .border_sides([0., 0., 1., 0.], k.c.border_weak)
                    .children(tabs)
                    .child(col().grow(1.))
                    .child(
                        Button::new(if p.legacy {
                            "Hide legacy"
                        } else {
                            "Show legacy"
                        })
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut App| {
                            if let Some(p) = &mut s.models.picker {
                                p.legacy = !p.legacy;
                            }
                            if s.models.picker.as_ref().is_some_and(|p| {
                                !s.models.rows().iter().any(|m| m.id == p.selected)
                            }) {
                                s.models.first();
                            }
                        })
                        .build(k)
                        .key("legacy"),
                    ),
            )
            .child(
                col()
                    .key("models-list")
                    .grow(1.)
                    .min_w(0.)
                    .h_full()
                    .padding(7.)
                    .scroll(Default::default())
                    .child(items),
            );
    let mut footer = col().w_full().gap(9.).px(14.).py(12.);
    if let Some(model) = selected {
        for (label, values, active, is_tier) in [
            ("Reasoning", &model.efforts, &p.effort, false),
            ("Service tier", &model.tiers, &p.tier, true),
        ] {
            if values.is_empty() {
                continue;
            }
            let current = active.as_ref().filter(|v| values.contains(v));
            let options = std::iter::once(None)
                .chain(values.iter().map(Some))
                .map(|value| {
                    let title = match value.map(String::as_str) {
                        None => "Auto",
                        Some("priority" | "fast") if is_tier => "Fast",
                        Some("xhigh") => "XHigh",
                        Some("low") => "Low",
                        Some("medium") => "Medium",
                        Some("high") => "High",
                        Some("max") => "Max",
                        Some("ultra") => "Ultra",
                        Some("persistent") => "Persistent",
                        Some(s) => s,
                    };
                    let picked = value == current;
                    let value = value.cloned();
                    Button::new(title)
                        .variant(if picked {
                            ButtonVariant::Neutral
                        } else {
                            ButtonVariant::Ghost
                        })
                        .on_press(move |s: &mut App| {
                            if let Some(p) = &mut s.models.picker {
                                if is_tier {
                                    p.tier = value.clone()
                                } else {
                                    p.effort = value.clone()
                                }
                            }
                        })
                        .build(k)
                        .key(format!("{label}-{title}"))
                });
            footer = footer.child(
                row()
                    .w_full()
                    .center_y()
                    .gap(2.)
                    .child(
                        row()
                            .w(84.)
                            .child(text(label).font(k.ty.small_medium).color(k.c.text_muted)),
                    )
                    .children(options),
            );
        }
    }
    for h in crate::models::PROVIDERS {
        let error = if p.host.is_some() {
            remote
                .filter(|_| h == p.key.harness)
                .and_then(|m| m.error.as_ref())
        } else {
            s.models.errors.get(&h)
        };
        if let Some(error) = error.filter(|_| !matches!(p.tab, Tab::Provider(other) if other != h))
        {
            footer = footer.child(
                text(format!("{} · {error}", h.label()))
                    .font(k.ty.small)
                    .color(k.c.danger.fg)
                    .truncate(),
            );
        }
    }
    let destination = selected
        .map(|m| m.id.harness)
        .or_else(|| s.models.custom_candidate().map(|id| id.harness));
    let switching =
        !s.work.local(&p.key) && destination.is_some_and(|h| h != s.pairs.active(&p.key));
    let hint = if switching {
        format!(
            "Your next send shares conversation context with {}.",
            destination.unwrap().label()
        )
    } else {
        "↑ ↓  Select     Tab  Filters     ⌘D  Favorite     ↵  Use".into()
    };
    footer = footer.child(
        row()
            .w_full()
            .justify_between()
            .center_y()
            .gap(8.)
            .child(text(hint).font(k.ty.small).color(k.c.text_muted).truncate())
            .child(
                Button::new("Use model")
                    .variant(ButtonVariant::Submit)
                    .disabled(selected.is_none() && s.models.custom_candidate().is_none())
                    .on_press(|s: &mut App| s.choose_model(s.models.rows().is_empty()))
                    .build(k)
                    .key("use-model"),
            ),
    );
    Dialog::new("models", "Choose a model")
        .header(false)
        .width(670.)
        .fit()
        .open(true)
        .body_padded(false)
        .on_close(|s: &mut App| s.models.picker = None)
        .child(
            row()
                .w_full()
                .center_y()
                .px(12.)
                .py(9.)
                .gap(10.)
                .child(search)
                .child(
                    Button::new("Manage")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut App| {
                            if let Some(p) = s.models.picker.take() {
                                s.panel = Some(crate::workspace::Panel::Manage(p.selected.harness));
                            }
                        })
                        .build(k)
                        .key("manage-models"),
                )
                .child(refresh),
        )
        .child(body)
        .child(footer)
        .build(k, layer);
}
