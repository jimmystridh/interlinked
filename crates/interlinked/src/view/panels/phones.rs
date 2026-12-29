use super::*;
use crate::remote::{Access, Phone};

/// A pairing code in groups that are easy to read out and type.
pub fn code(k: &'static Kit, code: &str) -> El {
    let groups = [&code[..4], &code[4..8], &code[8..]].join("  ");
    row().w_full().justify_center().child(
        text(groups)
            .font(
                rune::TextStyle {
                    size: 20.,
                    ..k.ty.mono
                }
                .lh(28.),
            )
            .color(k.c.text_base),
    )
}

fn permission(
    k: &'static Kit,
    phone: &Phone,
    label: &'static str,
    detail: &'static str,
    on: bool,
    change: fn(&mut Access),
) -> El {
    let id = phone.id;
    line()
        .w_full()
        .justify_between()
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .gap(1.)
                .child(title(k, label))
                .child(note(k, detail)),
        )
        .child(
            rune_kit::Switch::new(on)
                .label(label)
                .hide_label()
                .on_toggle(move |s: &mut App| s.change_phone(id, change))
                .build(k)
                .key(format!("{label}-{id}")),
        )
}

fn phone(s: &App, k: &'static Kit, phone: &Phone, online: bool) -> El {
    let id = phone.id;
    let access = phone.access;
    let seen = match phone.seen {
        _ if online => "Connected".to_owned(),
        Some(at) => format!(
            "Last seen {}",
            crate::catalog::relative_time(at, s.now_ms())
        ),
        None => "Not used yet".to_owned(),
    };
    card(k)
        .child(
            line()
                .w_full()
                .justify_between()
                .child(
                    col()
                        .gap(1.)
                        .child(title(k, &phone.name))
                        .child(note(k, seen)),
                )
                .child(
                    action(k, "Forget", move |s| s.forget_phone(id))
                        .key(format!("forget-phone-{id}")),
                ),
        )
        .child(permission(
            k,
            phone,
            "Terminal",
            "Run commands as you and watch shared browser tabs",
            access.terminal,
            |a| a.terminal ^= true,
        ))
        .child(permission(
            k,
            phone,
            "Files and Git",
            "Edit project files, commit, push and rewind",
            access.source,
            |a| a.source ^= true,
        ))
        .child(permission(
            k,
            phone,
            "Change permissions",
            "Give a session more freedom, up to full access",
            access.manage,
            |a| a.manage ^= true,
        ))
}

fn pairing(s: &App, k: &'static Kit, shown: &str) -> El {
    let mut body = card(k);
    let Some((qr, url)) = s.remote.qr.as_ref().zip(s.remote.url.as_ref()) else {
        return body.child(note(k, "Starting a private address with Tailscale…"));
    };
    body = body
        .child(note(k, "Scan with the phone’s camera. The code works once, for ten minutes."))
        .child(
            row()
                .w_full()
                .justify_center()
                .child(rune::el().size(210., 210.).pixels(qr)),
        )
        .child(code(k, shown))
        .child(note(k, format!("Or open {url} on the phone and enter the code.")))
        .child(note(
            k,
            format!(
                "If the page times out, let the phone reach TCP {} on this Mac in your Tailscale access rules.",
                crate::remote::port()
            ),
        ));
    body
}

pub fn view(s: &App, k: &'static Kit) -> El {
    let remote = &s.remote;
    let mut body = col().w_full().gap(12.).child(note(
        k,
        "Use Interlinked in a phone’s browser, or add it to the Home Screen. Phones connect privately over Tailscale. They can read sessions, send prompts and approve actions, so only pair ones you trust.",
    ));
    if s.demo.is_some() && !remote.started() {
        return body.child(note(k, "Phones are off in the demo."));
    }
    if let Some(error) = &remote.error {
        body = body.child(note(k, error).color(k.c.text_base));
    }
    if let Some(shown) = &remote.code {
        body = body
            .child(pairing(s, k, shown))
            .child(line().child(action(k, "Cancel", App::cancel_pairing).key("phone-cancel")));
    } else {
        body =
            body.child(line().child(submit(k, "Pair a phone", App::pair_phone).key("phone-pair")));
    }
    let phones = remote.phones.as_ref().map(|p| p.list()).unwrap_or_default();
    for (paired, online) in &phones {
        body = body.child(phone(s, k, paired, *online));
    }
    if !phones.is_empty() {
        body = body.child(note(
            k,
            "A phone that isn’t used for 30 days has to be paired again.",
        ));
    }
    body
}
