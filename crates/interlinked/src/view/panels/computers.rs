use super::*;

pub fn view(s: &App, k: &'static Kit) -> El {
    let machines = &s.computers;
    let browse = if machines.discovering {
        "Checking…"
    } else if machines.peers.is_some() {
        "Hide devices"
    } else {
        "Browse Tailscale"
    };
    let mut body=col().w_full().gap(12.)
        .child(note(k,"Install interlinked-host on the other computer’s PATH. Verify SSH in Terminal first, then enter a Tailscale name, IPv4 address or SSH alias."))
        .child(line()
            .child(TextInput::new(&machines.address)
                .label("SSH destination").placeholder("user@computer").width(None)
                .on_edit_opt(|s:&mut App|Some(&mut s.computers.address))
                .on_submit(|s:&mut App,_|s.connect_computer())
                .build(k).grow(1.).key("ssh-address"))
            .child(action(k,browse,App::browse_tailnet).key("ssh-browse"))
            .child(submit(k,"Connect",App::connect_computer).key("ssh-connect")));
    if let Some(peers) = &machines.peers {
        let mut choices = card(k).child(note(
            k,
            if peers.is_empty() {
                "No Windows or Linux computers found."
            } else {
                "Choose a name or IPv4 address, check the SSH username, then click Connect."
            },
        ));
        for peer in peers {
            let name = peer.name.clone();
            let ip = peer.ip.to_string();
            let status = if peer.online { "online" } else { "offline" };
            choices = choices.child(
                line()
                    .child(action(k, name.clone(), move |s| s.choose_peer(&name)))
                    .child(note(k, format!("{} · {status}", peer.system)).grow(1.))
                    .child(action(k, ip.clone(), move |s| s.choose_peer(&ip))),
            );
        }
        body = body.child(choices);
    }
    body=body.child(note(k,"Computers reconnect automatically. Sharing lets the paired phone read sessions, send prompts and approve actions through this Mac."));
    if let Some(e) = &machines.error {
        body = body.child(note(k, e));
    }
    for (name, c) in &machines.hosts {
        let status = if c.loading && !c.online() {
            "Connecting…".to_string()
        } else if c.failures > 0 && c.host.enabled {
            "Offline · retrying".into()
        } else if c.connected {
            let system = c.system_name();
            let count = c.count();
            format!(
                "{system}  ·  {count} {}",
                if count == 1 { "session" } else { "sessions" }
            )
        } else {
            "Disconnected".to_string()
        };
        let mut item = card(k).child(
            line()
                .justify_between()
                .child(title(k, name))
                .child(note(k, status)),
        );
        if let Some(e) = &c.error {
            item = item.child(note(k, e));
        }
        if c.connected {
            let tools = c
                .providers
                .iter()
                .map(|h| h.label())
                .collect::<Vec<_>>()
                .join("  ·  ");
            item = item.child(note(
                k,
                if tools.is_empty() {
                    "No supported agents found on PATH"
                } else {
                    &tools
                },
            ));
        }
        let mut controls = line();
        if c.online() {
            let target = name.clone();
            controls = controls.child(action(k, "New session", move |s| {
                s.new_on(Some(target.clone()))
            }));
        }
        if c.connected {
            let share = name.clone();
            controls = controls.child(action(
                k,
                if c.host.shared {
                    "✓ Shared with phones"
                } else {
                    "Share with phones"
                },
                move |s| s.share_computer(&share),
            ));
        }
        if !c.loading {
            let target = name.clone();
            controls = controls.child(action(
                k,
                if c.connected { "Refresh" } else { "Connect" },
                move |s| s.refresh_computer(&target),
            ));
            let target = name.clone();
            let remove = !c.connected;
            controls = controls.child(action(
                k,
                if remove { "Forget" } else { "Disconnect" },
                move |s| s.disconnect_computer(&target, remove),
            ));
        }
        if c.online() && s.demo.is_none() {
            let dest = name.clone();
            item = item
                .child(controls)
                .child(action(k, "Pair a phone with it…", move |s| {
                    s.prepare_direct(&dest)
                }));
            if let Some(card) = machines.direct.as_ref().filter(|v| v.name == *name) {
                let mut buttons = line();
                if !card.busy && card.qr.is_none() {
                    let dest = name.clone();
                    item = item.child(
                        line()
                            .child(
                                rune_kit::Switch::new(card.access.source)
                                    .label("Files and Git")
                                    .on_toggle(|s: &mut App| {
                                        if let Some(card) = s.computers.direct.as_mut() {
                                            card.access.source ^= true
                                        }
                                    })
                                    .build(k),
                            )
                            .child(
                                rune_kit::Switch::new(card.access.terminal)
                                    .label("Terminal")
                                    .on_toggle(|s: &mut App| {
                                        if let Some(card) = s.computers.direct.as_mut() {
                                            card.access.terminal ^= true
                                        }
                                    })
                                    .build(k),
                            ),
                    );
                    buttons =
                        buttons.child(action(k, "Show QR code", move |s| s.request_direct(&dest)));
                }
                buttons = buttons.child(action(k, "Close", |s| s.computers.direct = None));
                item = item.child(note(k, &card.message));
                if let Some(code) = &card.code {
                    item = item.child(super::phones::code(k, code));
                }
                if let Some(qr) = &card.qr {
                    item = item.child(
                        row()
                            .w_full()
                            .justify_center()
                            .child(rune::el().size(245., 245.).pixels(qr)),
                    );
                }
                item = item.child(buttons);
            }
            body = body.child(item);
        } else {
            body = body.child(item.child(controls));
        }
    }
    body
}

pub fn destinations(s: &App, k: &'static Kit) -> El {
    let mut list = col().w_full().gap(3.).child(title(k, "Computer"));
    list = list.child(action(
        k,
        if s.computers.new_on.is_none() {
            "✓ This Mac"
        } else {
            "This Mac"
        },
        |s| s.new_on(None),
    ));
    for (name, c) in &s.computers.hosts {
        if c.online() {
            let selected = s.computers.new_on.as_ref() == Some(name);
            let name = name.clone();
            list = list.child(action(
                k,
                if selected {
                    format!("✓ {name}")
                } else {
                    name.clone()
                },
                move |s| s.new_on(Some(name.clone())),
            ));
        }
    }
    list
}
