use super::*;

pub fn view(s: &App, k: &'static Kit) -> El {
    let access = &s.external;
    let mut body = col().w_full().gap(12.);
    if s.demo.is_some() {
        return body.child(note(k, "External access is off in the demo."));
    }
    if let Some(e) = &access.error {
        body = body.child(note(k, e));
    }
    body=body.child(card(k)
        .child(line().justify_between().child(title(k,"Local MCP access"))
            .child(action(k,if access.enabled(){"Turn off"}else{"Enable access"},|s|s.set_external(!s.external.enabled()))))
        .child(note(k,"When enabled, local clients running as your user can read live session messages and folders in this profile, including computers shared with your phones. You review each new prompt before it runs.")));
    if !access.enabled() {
        return body;
    }
    let path = std::env::current_exe().unwrap_or_default();
    body=body.child(note(k,format!("In your MCP client, choose stdio and use {} with the argument --mcp. Restart the client after changing profiles or restarting Interlinked.",path.display())));
    if access.pending.is_empty() {
        return body.child(note(k, "No pending requests."));
    }
    for pending in &access.pending {
        let id = pending.id;
        let mut buttons = line().child(action(k, "Decline", move |s| s.review_external(id, false)));
        if pending.expired() {
            buttons = buttons.child(note(k, "Expired"));
        } else {
            buttons = buttons.child(submit(k, "Approve and send", move |s| {
                s.review_external(id, true)
            }));
        }
        body = body.child(
            card(k)
                .child(note(k, &pending.target))
                .child(
                    text(pending.prompt.clone())
                        .font(k.ty.small)
                        .color(k.c.text_base)
                        .wrap_anywhere(),
                )
                .child(buttons),
        );
    }
    body
}
