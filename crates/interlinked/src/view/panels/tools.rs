use super::*;
use crate::mcp::{Manager, Page, Server, Transport};

pub(super) fn tabs(k: &'static Kit, m: &Manager) -> El {
    let mut bar = line();
    for (page, label) in [
        (Page::Managed, "Managed"),
        (Page::Discovered, "From CLIs"),
        (Page::Computer, "Remote"),
        (Page::Skills, "Project skills"),
    ] {
        bar = bar.child(
            Button::new(label)
                .variant(if page == m.page {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::Outline
                })
                .on_press(move |s: &mut App| s.show_tools(page, None))
                .build(k)
                .key(format!("tools-{label}")),
        );
    }
    let mut body = col().w_full().gap(6.).child(bar);
    if m.loading.is_some() {
        body = body.child(note(k, "Loading…"));
    }
    if let Some(feedback) = &m.feedback {
        body = body.child(note(k, feedback));
    }
    body
}

pub(super) fn managed(k: &'static Kit, server: &Server, mut controls: El) -> El {
    if !matches!(server.transport, Transport::Http { bearer: None, .. }) || !server.enabled {
        return controls;
    }
    for (h, label) in [
        (Harness::Codex, "Codex sign-in"),
        (Harness::Claude, "Claude /mcp"),
    ] {
        if server.harness.is_some_and(|v| v != h) {
            continue;
        }
        let server = server.clone();
        controls = controls.child(action(k, label, move |s| {
            s.mcp_auth(h, server.name.clone(), Some(server.clone()), false)
        }));
    }
    controls
}

pub(super) fn catalog(s: &App, k: &'static Kit, m: &Manager, mut body: El) -> El {
    let path = s.open.as_ref().and_then(|o| o.meta.path.as_deref());
    let remote = path.is_some_and(|p| crate::computers::split(p).is_some());
    if let Some(path) = path {
        body = body.child(note(k, s.display_path(path)));
    }
    let Some(catalog) = &m.catalog else {
        return body;
    };
    if m.page == Page::Computer {
        if !remote {
            return body.child(note(k, "Open a session on another computer first."));
        }
        body=body.child(note(k,"Copy a Mac server to this folder, then enable it there. Commands run on that computer. Environment names refer to its own variables."));
        for server in &catalog.managed {
            let mut updated = server.clone();
            updated.enabled = !updated.enabled;
            let old = server.clone();
            let remove = old.clone();
            let mut controls = line().child(action(
                k,
                if server.enabled { "Disable" } else { "Enable" },
                move |s| s.update_computer_mcp(Some(old.clone()), Some(updated.clone())),
            ));
            if server.enabled && matches!(server.transport, Transport::Http { bearer: None, .. }) {
                for (h, label) in [
                    (Harness::Codex, "Codex sign-in"),
                    (Harness::Claude, "Claude /mcp"),
                ] {
                    if server.harness.is_some_and(|v| v != h) {
                        continue;
                    }
                    let copy = server.clone();
                    controls = controls.child(action(k, label, move |s| {
                        s.mcp_auth(h, copy.name.clone(), Some(copy.clone()), true)
                    }));
                }
            }
            controls = controls.child(action(k, "Remove", move |s| {
                s.update_computer_mcp(Some(remove.clone()), None)
            }));
            body = body.child(card(k).child(title(k, &server.name)).child(controls));
        }
        for server in m.servers.iter().filter(|v| {
            v.folder.is_none()
                && !catalog
                    .managed
                    .iter()
                    .any(|r| r.name == v.name && r.harness == v.harness)
        }) {
            let mut copy = server.clone();
            copy.enabled = false;
            body = body.child(
                line()
                    .justify_between()
                    .child(title(k, &server.name))
                    .child(action(k, "Copy disabled", move |s| {
                        s.update_computer_mcp(None, Some(copy.clone()))
                    })),
            );
        }
        return body;
    }
    if m.page == Page::Skills {
        if path.is_none() {
            return body.child(note(k, "Select a session to manage its project skills."));
        }
        body=body.child(note(k,"Changes apply to new turns in this folder. Hiding a name affects all installed copies in Codex and Claude Code. Antigravity can still use its own skills."));
        let mut skills = catalog.skills.clone();
        for name in &catalog.hidden {
            skills.entry(name.clone()).or_default();
        }
        if skills.is_empty() {
            return body.child(note(k, "No skills found in this project or account."));
        }
        for (name, paths) in skills {
            let hidden = catalog.hidden.contains(&name);
            let mut item = card(k).child(line().justify_between().child(title(k, &name)).child(
                action(k, if hidden { "Enable" } else { "Hide" }, move |s| {
                    s.show_tools(Page::Skills, Some((name.clone(), !hidden)))
                }),
            ));
            for path in paths {
                item = item.child(note(k, s.display_path(&path.to_string_lossy())));
            }
            body = body.child(item);
        }
        return body;
    }
    body=body.child(note(k,if remote{
        "Configuration on the selected computer. Sign in or edit these servers on that computer."
    }else{
        "Interlinked leaves CLI files untouched. Sign in through the selected CLI, which stores the credentials. Review the server address before authorizing access."
    }));
    for path in &catalog.errors {
        body = body.child(note(
            k,
            format!("Could not read {}", s.display_path(&path.to_string_lossy())),
        ));
    }
    if catalog.servers.is_empty() {
        return body.child(note(k, "No CLI servers found."));
    }
    for server in &catalog.servers {
        let mut card = card(k)
            .child(
                line()
                    .justify_between()
                    .child(title(k, &server.name))
                    .child(note(k, server.harness.label())),
            )
            .child(note(k, s.display_path(&server.source.to_string_lossy())));
        if let Some(origin) = &server.origin {
            card = card.child(note(k, origin));
        }
        if server.oauth {
            let name = server.name.clone();
            let h = server.harness;
            card = card.child(action(k, "Sign in", move |s| {
                s.mcp_auth(h, name.clone(), None, remote)
            }));
        }
        body = body.child(card);
    }
    body
}
