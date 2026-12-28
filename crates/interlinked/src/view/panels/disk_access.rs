use rune::{col, el, icon, text, Cursor, El, Pixels};
use rune_kit::{Button, ButtonVariant, Kit};
use rune_theme_opencode::icons;
use std::sync::LazyLock;

use super::{card, line, note, title};
use crate::disk_access::Status;
use crate::state::App;
use crate::workspace::Panel;

static APP_ICON: LazyLock<Pixels> = LazyLock::new(|| {
    let image = image::load_from_memory(include_bytes!("../../../../../docs/images/icon.png"))
        .expect("bundled Interlinked icon")
        .into_rgba8();
    Pixels::from_rgba(image.width(), image.height(), image.into_raw())
});

pub fn settings_row(s: &App, k: &'static Kit) -> El {
    line()
        .child(title(k, "Full Disk Access"))
        .child(el().grow(1.))
        .children(s.local_project_folder().map(|_| {
            Button::new("Check project folder…")
                .variant(ButtonVariant::Ghost)
                .help("Check the open session’s folder without sending a message")
                .on_press(App::open_project_access)
                .build(k)
                .key("settings-project-access")
        }))
        .children(
            s.disk_access
                .report
                .as_ref()
                .map(|report| note(k, format!("Last check · {}", report.status.label()))),
        )
        .child(
            Button::new("Check access…")
                .variant(ButtonVariant::Outline)
                .help("Check this Mac’s file access and review permissions")
                .on_press(App::open_disk_access)
                .build(k)
                .key("settings-disk-access"),
        )
}

pub fn project(k: &'static Kit, folder: &str, result: Option<&Result<(), String>>) -> El {
    let status = match result {
        None => "Opening folder…",
        Some(Ok(())) => "Interlinked opened the folder. You can try sending again.",
        Some(Err(message)) => message.as_str(),
    };
    let mut body = col()
        .w_full()
        .gap(12.)
        .child(note(k, folder).selectable(true))
        .child(
            text(status.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .wrap_anywhere()
                .selectable(true),
        );
    if matches!(result, Some(Err(_))) {
        body = body
            .child(note(k, "Choose this folder in the Mac file picker to allow access. If it’s unavailable, check Privacy & Security or reconnect its drive."))
            .child(line()
                .child(Button::new("Choose folder…").variant(ButtonVariant::Submit)
                    .on_press(|s: &mut App| s.choose_project_access()).build(k).key("choose-project-folder"))
                .child(Button::new("Review file access…").variant(ButtonVariant::Ghost)
                    .on_press(App::open_disk_access).build(k).key("project-disk-access")));
    }
    body.child(note(
        k,
        "This check leaves the session and draft unchanged.",
    ))
    .child(
        line()
            .justify_end()
            .child(
                Button::new("Check again")
                    .disabled(result.is_none())
                    .variant(ButtonVariant::Ghost)
                    .on_press(App::recheck_project_access)
                    .build(k)
                    .key("recheck-project"),
            )
            .child(
                Button::new("Done")
                    .on_press(App::close_workspace_panel)
                    .build(k)
                    .key("project-access-done"),
            ),
    )
}

fn step(k: &Kit, number: &str, description: &str) -> El {
    line()
        .child(
            el().size(22., 22.)
                .center()
                .radius(11.)
                .fill(k.c.surface_hover)
                .child(
                    text(number.to_owned())
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                ),
        )
        .child(
            text(description.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .grow(1.)
                .min_w(0.)
                .wrap(),
        )
}

pub fn view(s: &App, k: &'static Kit) -> El {
    let report = s.disk_access.report.as_ref();
    let status = report.map(|r| r.status);
    let bundled = report.is_some_and(|r| r.bundle.is_some());
    let modern = report.is_none_or(|r| r.folder_choice);
    let busy = s.disk_access.pending.is_some();
    let demo = s.demo.is_some();
    let heading = if busy {
        "Checking…"
    } else if demo {
        "Demo · check disabled"
    } else {
        status.map_or("Not checked", Status::label)
    };
    let intro = match status {
        Some(Status::Likely) => {
            "Interlinked could open a protected file. Confirm access in Privacy & Security if you still have trouble opening a folder."
        }
        Some(Status::Limited) => {
            "macOS blocked the protected file check. Most sessions work with limited access. Choose just the folder you need."
        }
        Some(Status::Unknown) => {
            "The protected file check was inconclusive. Confirm the setting for Interlinked in System Settings."
        }
        Some(Status::Unbundled) => {
            "Check access from Interlinked.app. A command-line launch can inherit the terminal’s permissions."
        }
        None => {
            "Most sessions work without Full Disk Access. Grant access only to the folders you need whenever possible."
        }
    };
    let mut body = col()
        .w_full()
        .gap(12.)
        .child(
            line()
                .child(
                    icon(
                        if status == Some(Status::Likely) {
                            &icons::CIRCLE_CHECK
                        } else {
                            &icons::SHIELD
                        },
                        17.,
                    )
                    .color(k.c.text_muted),
                )
                .child(title(k, heading))
                .child(el().grow(1.))
                .child(
                    Button::new("Check again")
                        .variant(ButtonVariant::Ghost)
                        .disabled(demo || busy)
                        .on_press(App::check_disk_access)
                        .build(k)
                        .key("check-disk-access"),
                ),
        )
        .child(text(intro).font(k.ty.ui).color(k.c.text_muted).wrap());
    if let Some(report) = report.filter(|r| !r.blocked.is_empty()) {
        let mut denied = card(k).child(title(k, "Session folders Interlinked couldn’t open"));
        for path in &report.blocked {
            denied = denied.child(note(k, path.display().to_string()).selectable(true));
        }
        body = body.child(denied);
    }
    if !matches!(status, Some(Status::Unbundled | Status::Likely)) {
        let add_app = if modern {
            "Turn on Interlinked. If it’s missing, click +, drag the app below into the file chooser, then click Open."
        } else {
            "Turn on Interlinked. If it’s missing, drag the app below into the list or click + to add it."
        };
        body = body
            .child(step(
                k,
                "1",
                "In System Settings, open Privacy & Security → Full Disk Access.",
            ))
            .child(step(k, "2", add_app));
        let label = report
            .and_then(|r| r.bundle.as_deref())
            .and_then(|path| path.file_name())
            .and_then(|name| name.to_str())
            .unwrap_or("Interlinked.app");
        let mut source = line()
            .grow(1.)
            .min_w(0.)
            .child(el().size(38., 38.).pixels(&APP_ICON))
            .child(
                col()
                    .grow(1.)
                    .min_w(0.)
                    .gap(2.)
                    .child(title(k, label))
                    .child(note(
                        k,
                        if modern {
                            "Drag into the file chooser"
                        } else {
                            "Drag into Full Disk Access"
                        },
                    )),
            )
            .key("disk-access-app");
        if bundled && !demo {
            source = source.cursor(Cursor::Grab).drag_out(App::drag_bundle);
        }
        let confirm = if modern {
            "Use “Choose Folder” when possible. For full access, review “Bypass System Protections”. Reopen Interlinked if asked."
        } else {
            "Confirm the change and reopen Interlinked if macOS asks."
        };
        body = body
            .child(
                line()
                    .padding(10.)
                    .border(1., k.c.border_weak)
                    .radius(k.radius.lg)
                    .child(source)
                    .child(
                        Button::new("Show in Finder")
                            .variant(ButtonVariant::Ghost)
                            .disabled(!bundled || demo)
                            .on_press(App::show_bundle)
                            .build(k)
                            .key("reveal-disk-app"),
                    ),
            )
            .child(step(k, "3", confirm));
    }
    let previous = matches!(s.panel, Some(Panel::DiskAccess(Some(_))));
    let privacy = "Full Disk Access includes private data like Mail and Messages. Agent permissions are separate.";
    body.child(note(k, privacy)).child(
        line()
            .justify_end()
            .child(
                Button::new(if previous { "Back to folder" } else { "Done" })
                    .variant(ButtonVariant::Ghost)
                    .on_press(App::close_workspace_panel)
                    .build(k)
                    .key("disk-access-done"),
            )
            .child(
                Button::new("Open Privacy & Security")
                    .variant(ButtonVariant::Submit)
                    .disabled(demo || status == Some(Status::Unbundled))
                    .on_press(App::open_privacy)
                    .build(k)
                    .key("open-privacy-settings"),
            ),
    )
}
