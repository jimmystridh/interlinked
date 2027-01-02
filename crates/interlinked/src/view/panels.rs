mod activity;
mod computers;
mod context;
#[cfg(target_os = "macos")]
pub(crate) mod disk_access;
mod external;
mod jira;
mod phones;
mod plan;
mod questions;
mod rewind;
mod scratch;
mod source;
mod team;
mod tools;
mod transfer;
mod usage;

use agent_history_lib::{Harness, Part, Role};
use rune::{col, row, text, El, ScrollSpec, TextEdit, Tx};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, TextInput};

use super::{compact, harness_mark};
use crate::catalog::SessionKey;
use crate::models::PROVIDERS;
use crate::state::App;
use crate::workspace::{Kind, Mode, Panel};

fn line() -> El {
    row().w_full().center_y().gap(8.)
}
fn title(k: &Kit, label: impl Into<String>) -> El {
    text(label.into())
        .font(k.ty.ui_medium)
        .color(k.c.text_base)
        .truncate()
}
fn note(k: &Kit, label: impl Into<String>) -> El {
    text(label.into())
        .font(k.ty.small)
        .color(k.c.text_muted)
        .wrap_anywhere()
}
pub fn action(k: &'static Kit, label: impl Into<String>, run: impl Fn(&mut App) + 'static) -> El {
    let label = label.into();
    row()
        .h(26.)
        .px(8.)
        .radius(k.radius.md)
        .center_y()
        .role("button")
        .label(label.clone())
        .cursor(rune::Cursor::Pointer)
        .hover_fill(k.c.surface_hover)
        .on_press(run)
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(k.c.text_base)
                .truncate(),
        )
}
fn submit(k: &'static Kit, label: &str, run: impl Fn(&mut App) + 'static) -> El {
    Button::new(label.to_owned())
        .variant(ButtonVariant::Submit)
        .on_press(run)
        .build(k)
}
fn card(k: &Kit) -> El {
    col()
        .w_full()
        .padding(11.)
        .gap(6.)
        .radius(k.radius.lg)
        .border(1., k.c.border_weak)
}
fn result(s: &mut App, r: anyhow::Result<()>) {
    s.providers.error = r.err().map(|e| e.to_string());
}

pub fn view(s: &App, k: &'static Kit, layer: &mut Vec<El>) {
    let Some(panel) = &s.panel else {
        return;
    };
    if matches!(panel, Panel::Team(_)) && s.models.picker.is_some() {
        return;
    }
    let (heading, contents) = match panel {
        #[cfg(target_os = "macos")]
        Panel::DiskAccess(_) => ("Full Disk Access", disk_access::view(s, k)),
        #[cfg(target_os = "macos")]
        Panel::ProjectAccess { folder, result, .. } => (
            "Project folder access",
            disk_access::project(k, folder, result.as_ref()),
        ),
        Panel::Source(w) => return source::view(s, w, k, layer),
        Panel::Rewind(edit) => ("Edit from here", rewind::view(edit, k)),
        Panel::CheckFolder { path, dest, .. } => (
            "Preparing project folder…",
            note(
                k,
                format!("{} · {}", dest.as_deref().unwrap_or("This Mac"), path),
            ),
        ),
        Panel::CreatingLab { name, .. } => ("Creating lab…", note(k, name)),
        Panel::Scratch => ("Scratch Sessions", scratch::view(s, k)),
        Panel::PreparingScratch(_) => (
            "Scratch Session",
            note(k, "Preparing a private working directory…"),
        ),
        Panel::New { .. } if s.project_picker.is_some() => return,
        Panel::New {
            path,
            harness,
            lab: None,
            ..
        } => (
            "New session",
            new_session(s, k, path, *harness, project_folder(s, k, path)),
        ),
        Panel::New {
            path,
            harness,
            lab: Some(name),
            ..
        } => (
            "New session",
            new_session(s, k, path, *harness, lab_name(s, k, name)),
        ),
        Panel::Jira => ("Jira Cloud", jira::view(s, k)),
        Panel::Voice => ("Voice", activity::voice(s, k)),
        Panel::Computers => ("Remote computers", computers::view(s, k)),
        Panel::Transfer(edit) => (edit.heading(), transfer::view(s, k, edit)),
        Panel::Activity => ("Activity", activity::overview(s, k)),
        Panel::External => ("External agents", external::view(s, k)),
        Panel::Usage => ("Usage dashboard", usage::view(s, k)),
        Panel::Plan => ("Session plan", plan::view(s, k)),
        Panel::Question => ("Review options", questions::view(s, k)),
        Panel::Goal(edit) => ("Session goal", activity::goal(s, k, edit)),
        Panel::Mcp(m) => ("MCP servers", mcp(s, k, m)),
        Panel::Remote => ("Phones", phones::view(s, k)),
        Panel::Providers => ("Accounts and usage", providers(s, k)),
        Panel::PermissionDefaults(confirm) => {
            ("Default permissions", permissions(s, k, None, *confirm))
        }
        Panel::Manage(harness) => ("Manage models", manage(s, k, *harness)),
        Panel::Rename(id, edit) => {
            let harness = id.harness;
            (
                "Rename model",
                col()
                    .w_full()
                    .gap(12.)
                    .child(note(k, &id.slug))
                    .child(
                        TextInput::new(edit)
                            .label("Display name")
                            .placeholder("Provider name")
                            .on_edit_opt(|s: &mut App| match s.panel.as_mut() {
                                Some(Panel::Rename(_, e)) => Some(e),
                                _ => None,
                            })
                            .on_submit(|s: &mut App, _| rename(s))
                            .build(k),
                    )
                    .child(
                        line()
                            .justify_between()
                            .child(action(k, "Cancel", move |s| {
                                s.panel = Some(Panel::Manage(harness))
                            }))
                            .child(submit(k, "Save", rename)),
                    ),
            )
        }
        panel => {
            let Some(key) = &s.selected else {
                return;
            };
            if !s.composers.contains_key(key) {
                return;
            }
            match panel {
                Panel::Permissions(confirm) => (
                    "Session permissions",
                    permissions(s, k, Some(key), *confirm),
                ),
                Panel::Queue => ("Queue and saved drafts", queue(s, k, key)),
                Panel::Related => ("Related sessions", related(s, k, key)),
                Panel::Team(b) => ("Team and specialists", team::view(s, k, b)),
                Panel::Context(i) => ("Context", context::usage(s, k, key, i)),
                Panel::Memory(e) => ("Memory and project rules", context::memory(s, k, e)),
                _ => unreachable!(),
            }
        }
    };
    Dialog::new("workspace", heading)
        .width(600.)
        .fit()
        .open(true)
        .body_padded(false)
        .on_close(App::close_workspace_panel)
        .child(
            col()
                .w_full()
                .max_h(485.)
                .scroll(ScrollSpec::default())
                .px(18.)
                .pb(18.)
                .child(contents),
        )
        .build(k, layer);
}

fn new_session(s: &App, k: &'static Kit, path: &TextEdit, harness: Harness, destination: El) -> El {
    let naming_lab = matches!(s.panel, Some(Panel::New { lab: Some(_), .. }));
    let computer = new_computer(s);
    let mut buttons = line();
    for h in PROVIDERS {
        buttons = buttons.child(
            Button::new(h.label())
                .disabled(computer.is_some_and(|c| !c.providers.contains(&h)))
                .variant(if h == harness {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::Outline
                })
                .on_press(move |s: &mut App| {
                    if let Some(Panel::New { harness, .. }) = &mut s.panel {
                        *harness = h;
                    }
                })
                .build(k)
                .key(h.badge()),
        );
    }
    let remote = computer.map(|c| c.host.location(path.text.trim()));
    let cwd = match &remote {
        _ if naming_lab => "",
        Some(remote) => remote,
        None => path.text.trim(),
    };
    let choice = s
        .models
        .default_choice(s.project_folder(cwd))
        .filter(|c| c.id.harness == harness);
    let name = choice
        .map(|c| s.models.title(&c.id))
        .unwrap_or_else(|| "Provider default".to_owned());
    let mut body = col().w_full().gap(12.);
    if s.computers.hosts.values().any(|c| c.online()) || s.computers.new_on.is_some() {
        body = body.child(computers::destinations(s, k));
    }
    let mut actions = line().justify_end();
    if !naming_lab {
        actions = actions
            .child(
                action(
                    k,
                    crate::shortcuts::with_hint(s, "Scratch", crate::shortcuts::Command::Scratch),
                    App::new_scratch,
                )
                .key("new-scratch"),
            )
            .child(action(k, "Scratch here", App::project_scratch).key("project-scratch"))
            .child(action(k, "New worktree…", App::isolate_new).key("new-worktree"));
    }
    body.child(destination)
        .children(match &s.panel {
            Some(Panel::New {
                preview: crate::workspace::FolderPreview::Notice(message),
                ..
            }) => Some(note(k, message.clone()).key("new-folder-notice")),
            _ => None,
        })
        .child(buttons.child(note(k, name)))
        .child(note(
            k,
            "Choose a model and permissions in the composer. The first send creates the session.",
        ))
        .child(actions.child(submit(k, "Create", App::start_new).key("start-draft")))
}

fn new_computer(s: &App) -> Option<&crate::computers::Computer> {
    s.computers
        .new_on
        .as_ref()
        .and_then(|dest| s.computers.hosts.get(dest))
}

fn project_folder(s: &App, k: &'static Kit, path: &TextEdit) -> El {
    let computer = new_computer(s);
    let local = s.computers.new_on.is_none();
    #[cfg(target_os = "macos")]
    let denied = local && s.disk_access.denied_folder.as_deref() == Some(path.text.trim());
    #[cfg(target_os = "macos")]
    let review_access = denied.then(|| {
        line()
            .justify_between()
            .child(note(
                k,
                "Check folder permissions or choose another folder.",
            ))
            .child(
                Button::new("Review file access…")
                    .on_press(App::open_disk_access)
                    .build(k)
                    .key("review-folder-access"),
            )
    });
    #[cfg(not(target_os = "macos"))]
    let review_access: Option<El> = None;
    let folder_title = computer.map_or_else(
        || "Project folder".to_string(),
        |c| format!("Folder on {}", c.host.destination),
    );
    col()
        .w_full()
        .gap(12.)
        .children(review_access)
        .child(
            line()
                .child(title(k, folder_title).grow(1.))
                .children((local && s.lab.is_some()).then(|| {
                    Button::new("New lab project…")
                        .variant(ButtonVariant::Outline)
                        .on_press(App::name_lab)
                        .build(k)
                        .key("new-lab")
                }))
                .child(
                    Button::new("Use existing project…")
                        .variant(ButtonVariant::Outline)
                        .on_press(super::sidebar::open_project_menu)
                        .build(k)
                        .key("new-project-picker"),
                ),
        )
        .child(
            line()
                .child(
                    TextInput::new(path)
                        .label("Project folder")
                        .placeholder(if computer.is_some_and(|c| c.os == "windows") {
                            r"C:\Users\Sam\code\project"
                        } else {
                            "/path/to/project"
                        })
                        .width(None)
                        .on_edit_opt(|s: &mut App| match &mut s.panel {
                            Some(Panel::New { path, .. }) => Some(path),
                            _ => None,
                        })
                        .on_change(|s: &mut App, _| s.folder_changed())
                        .on_submit(|s: &mut App, _| s.start_new())
                        .build(k)
                        .grow(1.)
                        .key("new-folder"),
                )
                .children(local.then(|| {
                    Button::new("Choose folder…")
                        .variant(ButtonVariant::Outline)
                        .disabled(s.demo.is_some())
                        .on_press(choose_project_folder)
                        .build(k)
                        .key("new-folder-choose")
                })),
        )
}

fn lab_name(s: &App, k: &'static Kit, name: &TextEdit) -> El {
    col()
        .w_full()
        .gap(12.)
        .child(
            line().child(title(k, "New lab project").grow(1.)).child(
                Button::new("Use a folder instead")
                    .variant(ButtonVariant::Outline)
                    .on_press(App::use_folder)
                    .build(k)
                    .key("new-lab-cancel"),
            ),
        )
        .child(
            TextInput::new(name)
                .label("Lab name")
                .placeholder("Name, for example webhook-replay")
                .width(None)
                .on_edit_opt(|s: &mut App| match &mut s.panel {
                    Some(Panel::New { lab, .. }) => lab.as_deref_mut(),
                    _ => None,
                })
                .on_submit(|s: &mut App, _| s.start_new())
                .build(k)
                .key("new-lab-name"),
        )
        .children(s.lab.as_ref().map(|lab| {
            note(
                k,
                format!(
                    "Creates a dated folder in {}.",
                    s.display_path(&lab.root.to_string_lossy())
                ),
            )
        }))
}

fn choose_project_folder(s: &mut App, tx: &mut Tx) {
    let Some(Panel::New { path, .. }) = &s.panel else {
        return;
    };
    let initial = std::path::Path::new(path.text.trim());
    tx.open_folder(
        rune::FileDialogOptions {
            title: "Choose a project folder".into(),
            directory: initial.is_absolute().then(|| initial.to_owned()),
            ..Default::default()
        },
        |s: &mut App, result, _| {
            let Some(Panel::New { path, .. }) = &mut s.panel else {
                return;
            };
            if s.computers.new_on.is_some() {
                return;
            }
            match result {
                Ok(Some(dir)) => {
                    let Some(folder) = dir.to_str() else {
                        s.toast("Choose a folder with a UTF-8 path", None, true);
                        return;
                    };
                    *path = TextEdit::new(folder);
                    path.focused = true;
                    s.folder_changed();
                }
                Ok(None) => {}
                Err(e) => s.toast("Couldn’t open the folder picker", Some(e.to_string()), true),
            }
        },
    );
}

fn profile_folder(k: &'static Kit, h: Harness) -> El {
    Button::new("Choose…")
        .variant(ButtonVariant::Outline)
        .on_press(move |_: &mut App, tx: &mut Tx| {
            tx.open_folder(
                rune::FileDialogOptions {
                    title: "Choose folder".into(),
                    ..Default::default()
                },
                move |s: &mut App, result, _| match result {
                    Ok(Some(dir)) if h == Harness::Codex => s.providers.edit.codex = Some(dir),
                    Ok(Some(dir)) => s.providers.edit.claude = Some(dir),
                    Ok(None) => {}
                    Err(e) => s.providers.error = Some(e.to_string()),
                },
            );
        })
        .build(k)
}

fn providers(s: &App, k: &'static Kit) -> El {
    let p = &s.providers;
    let offline = s.demo.is_some();
    let mut body = col().w_full().gap(10.).child(
        line()
            .justify_between()
            .child(title(
                k,
                if p.active.id.is_empty() {
                    "Default profile"
                } else {
                    &p.active.name
                },
            ))
            .child(action(k, "Refresh", App::refresh_providers).key("refresh-accounts")),
    );
    if let Some(error) = &p.error {
        body = body.child(note(k, error));
    }
    if offline {
        body = body.child(note(k, "Demo · Account checks are offline."));
    }
    for h in PROVIDERS {
        let mut header = line()
            .child(harness_mark(h, 18., k))
            .child(title(k, h.label()).grow(1.));
        if !offline {
            header = header
                .child(action(k, "Sign in", move |s| s.account_command(h, false)))
                .child(action(k, "Update CLI", move |s| s.account_command(h, true)));
        }
        let mut content = card(k).key(h.badge()).child(header);
        if p.loading.contains(&h) {
            content = content.child(note(k, "Checking account…"));
        } else if let Some(check) = p.checks.get(&h) {
            match check {
                Ok(health) => {
                    let status = if health.ready {
                        "Connected"
                    } else {
                        "Disconnected"
                    };
                    content = content.child(note(
                        k,
                        format!("{status} · {}  {}", health.account, health.version),
                    ));
                    if !health.note.is_empty() {
                        content = content.child(note(k, &health.note));
                    }
                    if health.ready && health.limits.is_empty() && health.note.is_empty() {
                        content =
                            content.child(note(k, "Usage limits unavailable for this account."));
                    }
                    for limit in &health.limits {
                        let time = limit
                            .reset
                            .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
                            .map(|d| {
                                format!(
                                    " · resets {}",
                                    d.with_timezone(&chrono::Local).format("%a %H:%M")
                                )
                            })
                            .unwrap_or_default();
                        content = content.child(note(
                            k,
                            format!("{} · {:.0}% used{time}", limit.label, limit.used),
                        ));
                    }
                }
                Err(error) => content = content.child(note(k, error)),
            }
        }
        if !offline {
            content = content.child(note(
                k,
                crate::providers::home(&s.roots, h).display().to_string(),
            ));
        }
        body = body.child(content);
    }
    body = body.child(
        line()
            .justify_between()
            .child(title(k, "Models"))
            .child(action(k, "Manage models", |s| {
                s.refresh_models(false);
                s.panel = Some(Panel::Manage(Harness::Codex));
            })),
    );
    if offline {
        return body;
    }
    body=body.child(title(k,"Profiles")).child(note(k,"Each profile has its own drafts and preferences. Sign in through the CLI. An unselected folder uses your usual login."));
    for account in std::iter::once(&crate::providers::Profile::default()).chain(p.saved()) {
        let id = account.id.clone();
        let forget = id.clone();
        let mut r = line().key(format!("profile/{id}")).child(
            title(
                k,
                if id.is_empty() {
                    "Default"
                } else {
                    &account.name
                },
            )
            .grow(1.),
        );
        if id == p.active.id {
            r = r.child(note(k, "Active"));
        } else {
            if !id.is_empty() {
                r = r.child(action(k, "Forget", move |s| {
                    let r = s.providers.forget(&forget);
                    result(s, r);
                }));
            }
            r = r.child(action(k, "Switch", move |s| {
                let r = s.switch_profile(id.clone());
                result(s, r);
            }));
        }
        body = body.child(r);
    }
    let mut edit = card(k).child(
        TextInput::new(&p.name)
            .label("Profile name")
            .placeholder("New profile name")
            .on_edit(|s: &mut App| &mut s.providers.name)
            .build(k),
    );
    for h in [Harness::Codex, Harness::Claude] {
        let path = if h == Harness::Codex {
            &p.edit.codex
        } else {
            &p.edit.claude
        };
        edit = edit.child(
            line()
                .key(h.badge())
                .child(title(k, h.label()))
                .child(
                    note(
                        k,
                        path.as_ref()
                            .map(|v| v.display().to_string())
                            .unwrap_or("Default folder".into()),
                    )
                    .grow(1.),
                )
                .child(profile_folder(k, h)),
        );
    }
    body.child(
        edit.child(line().justify_end().child(submit(k, "Save profile", |s| {
            let r = s.providers.save_edit();
            result(s, r);
        }))),
    )
}

fn rename(s: &mut App) {
    if let Some(Panel::Rename(id, edit)) = s.panel.take() {
        let h = id.harness;
        s.rename_model(id, &edit.text);
        s.panel = Some(Panel::Manage(h));
    }
}

fn manage(s: &App, k: &'static Kit, harness: Harness) -> El {
    let mut bar = line();
    for h in PROVIDERS {
        bar = bar.child(
            Button::new(h.label())
                .variant(if h == harness {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::Outline
                })
                .on_press(move |s: &mut App| s.panel = Some(Panel::Manage(h)))
                .build(k)
                .key(h.badge()),
        );
    }
    let mut body =
        col()
            .w_full()
            .gap(10.)
            .child(bar.child(action(k, "Accounts", App::show_providers)));
    if let Some(key) = &s.selected {
        if let Some(cwd) = s
            .open
            .as_ref()
            .and_then(|o| o.meta.path.as_deref())
            .filter(|_| s.composers.contains_key(key))
        {
            let cwd = s.project_folder(cwd);
            let default = s.models.has_default(cwd);
            let current = s.choice(key);
            let label = if default {
                let c = s.models.default_choice(cwd).unwrap();
                format!("{} · {}", c.id.harness.label(), s.models.title(&c.id))
            } else {
                "Last used".into()
            };
            let mut r = line().child(action(
                k,
                format!("Use {} for new sessions here", s.models.title(&current.id)),
                |s| s.project_default(false),
            ));
            if default {
                r = r.child(action(k, "Reset", |s| s.project_default(true)));
            }
            body = body.child(
                card(k)
                    .child(title(k, format!("Project default · {label}")))
                    .child(note(
                        k,
                        if s.demo.is_some() {
                            "/Users/demo/code/api"
                        } else {
                            cwd
                        },
                    ))
                    .child(r),
            );
        }
    }
    body = body.child(note(
        k,
        "Favorites appear first in the picker. Hidden models stay available here.",
    ));
    for (i, model) in s.managed_models(harness).into_iter().enumerate() {
        let id = model.id;
        let up = id.clone();
        let down = id.clone();
        let rename = id.clone();
        let label = if s.models.hidden(&id) { "Show" } else { "Hide" };
        let name = model.title;
        body = body.child(
            line()
                .key(format!("model/{i}"))
                .child(
                    col()
                        .grow(1.)
                        .min_w(0.)
                        .child(title(k, &name))
                        .child(note(k, &id.slug)),
                )
                .child(action(k, "↑", move |s| s.move_model(&up, -1)).help("Move up"))
                .child(action(k, "↓", move |s| s.move_model(&down, 1)).help("Move down"))
                .child(action(k, "Rename", move |s| {
                    let mut edit = TextEdit::new(&name);
                    edit.focused = true;
                    s.panel = Some(Panel::Rename(rename.clone(), edit));
                }))
                .child(action(k, label, move |s| s.hide_model(id.clone()))),
        );
    }
    if s.selected.is_some() {
        body = body.child(action(k, "Choose model…", |s| {
            s.panel = None;
            s.open_models();
        }));
    }
    body
}

fn permissions(s: &App, k: &'static Kit, key: Option<&SessionKey>, confirm: bool) -> El {
    let c = key.map(|key| &s.composers[key]);
    let selected = c.map_or(s.default_mode, |c| c.record.mode);
    let mut body = col().w_full().gap(9.);
    if c.is_some() {
        body = body.child(
            line()
                .justify_between()
                .child(note(
                    k,
                    format!("New sessions · {}", s.default_mode.label()),
                ))
                .child(action(k, "Change default…", |s| {
                    s.panel = Some(Panel::PermissionDefaults(false))
                })),
        );
    } else {
        body = body.child(note(k, "Applies to new sessions and forks in this profile, including forks on connected computers and from a paired phone. Existing sessions keep their permissions."));
    }
    if let Some(c) = c.filter(|c| c.running()) {
        let current = c.current_mode().label();
        let help = if c.changing_permissions() {
            format!("Using {current} while Claude Code confirms the change…")
        } else if c.live_permissions() && c.current_mode() != selected {
            format!(
                "Using {current} now. The next turn will request {}.",
                selected.label()
            )
        } else if c.live_permissions() && !c.approvals.is_empty() {
            "Changes apply to new requests. Answer the pending request separately.".into()
        } else if c.live_permissions() {
            "Changes apply to this turn and future turns.".into()
        } else {
            format!("Using {current} now. Changes apply to the next turn.")
        };
        body = body.child(note(k, help));
    }
    if c.and_then(|c| c.record.relation.as_ref())
        .is_some_and(|r| r.kind == Kind::Delegate)
    {
        body = body.child(note(
            k,
            "Delegated sessions inherit a permission limit from their parent.",
        ));
    }
    for mode in Mode::ALL {
        if c.is_some_and(|c| !c.record.allows(mode)) {
            continue;
        }
        let key = key.cloned();
        let select = move |s: &mut App| {
            if mode == Mode::Full && !confirm {
                s.panel = Some(if key.is_some() {
                    Panel::Permissions(true)
                } else {
                    Panel::PermissionDefaults(true)
                });
                return;
            }
            let Some(key) = &key else {
                s.set_default_permissions(mode);
                return;
            };
            s.set_session_permissions(key, mode);
        };
        let mut r = card(k).key(mode.label());
        let mut name = line().justify_between().child(title(k, mode.label()));
        name = if let Some(c) = c.filter(|c| c.changing_permissions()) {
            if selected == mode {
                name.child(note(k, "Requesting…"))
            } else if c.current_mode() == mode {
                name.child(note(k, "Active"))
            } else {
                name
            }
        } else if selected == mode && c.is_none_or(|c| c.current_mode() == mode) {
            name.child(note(k, "Selected"))
        } else if selected == mode && c.is_some_and(|c| !c.live_permissions()) {
            name.child(note(k, "Next turn"))
        } else if confirm && mode == Mode::Full {
            name.child(submit(
                k,
                if c.is_some() {
                    "Confirm full access"
                } else {
                    "Confirm full access by default"
                },
                select,
            ))
        } else {
            name.child(
                action(k, if selected == mode { "Retry" } else { "Select" }, select)
                    .key(format!("select-{}", mode.label())),
            )
        };
        r = r.child(name).child(note(k, mode.description()));
        body = body.child(r);
    }
    body
}

fn queue(s: &App, k: &'static Kit, key: &SessionKey) -> El {
    let c = &s.composers[key];
    let paused = c.paused;
    let id = key.clone();
    let can_steer = c.running() && c.turn_commands.is_some();
    let toggle = action(
        k,
        if paused {
            "Resume queue"
        } else {
            "Pause queue"
        },
        move |s| {
            if paused {
                s.resume_queue(&id);
            } else if let Some(c) = s.composers.get_mut(&id) {
                c.paused = true;
            }
        },
    );
    let help = if can_steer {
        "Steer sends a queued message to the running turn now. Other messages keep their order."
    } else if c.record.interrupted.is_some() {
        "Resuming the queue continues the interrupted turn first. Queued messages follow in order."
    } else {
        "Queued messages use the model and permissions selected when they run. Editing a message saves any current draft below."
    };
    let mut body = col()
        .w_full()
        .gap(10.)
        .child(
            line()
                .justify_between()
                .child(title(
                    k,
                    if paused {
                        "Queue paused"
                    } else {
                        "Send in order"
                    },
                ))
                .child(toggle),
        )
        .child(note(k, help));
    if let Some(pending) = &c.record.steering {
        body = body.child(note(k, format!("Steering… {}", pending.text)).key("steering-pending"));
    } else if let Some(error) = &c.error {
        body = body.child(note(k, error).color(k.c.warning.fg));
    }
    if c.record.queue.is_empty() && c.record.steering.is_none() {
        body = body.child(note(k, "Send during a running turn to queue a follow-up."));
    }
    for stash in [false, true] {
        if stash {
            let id = key.clone();
            body = body.child(
                line()
                    .justify_between()
                    .child(title(k, "Saved drafts"))
                    .child(action(k, "Stash current draft", move |s| s.stash(&id))),
            );
        }
        let items: Vec<_> = if stash {
            c.record.stashes.iter().collect()
        } else {
            c.record.queue.iter().collect()
        };
        for (i, draft) in items.iter().enumerate() {
            let edit = key.clone();
            let remove = key.clone();
            let mut item = line().key(format!("{stash}/{i}")).child(
                text(format!("{}  {}", i + 1, draft.display().replace('\n', " ")))
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .grow(1.)
                    .min_w(0.)
                    .wrap_anywhere(),
            );
            if !stash && can_steer {
                let key = key.clone();
                let generation = c.generation;
                let message = draft.text.clone();
                let issue = c.steering_issue(draft);
                item = item.child(
                    Button::new("Steer")
                        .variant(ButtonVariant::Outline)
                        .control_size(rune_kit::ControlSize::Small)
                        .disabled(issue.is_some())
                        .help(issue.unwrap_or("Send this message to the running turn now"))
                        .on_press(move |s: &mut App| s.steer_queued(&key, generation, i, &message))
                        .build(k)
                        .key(format!("steer-queued/{i}")),
                );
            }
            body = body.child(
                item.child(action(k, "Edit", move |s| {
                    s.restore_message(&edit, i, stash, false)
                }))
                .child(action(k, "Remove", move |s| {
                    s.restore_message(&remove, i, stash, true)
                })),
            );
        }
    }
    body
}

pub fn meter(usage: &crate::workspace::ContextUsage) -> String {
    match (usage.percent(), usage.limit) {
        (Some(percent), Some(limit)) => {
            format!("{percent}% · {} / {}", compact(usage.used), compact(limit))
        }
        _ => format!("{} tokens", compact(usage.used)),
    }
}

pub(super) struct ContextLabel {
    pub short: String,
    pub detail: String,
    pub warning: bool,
    pub estimated: bool,
}

pub(super) fn context_label(s: &App, key: &SessionKey, harness: Harness) -> ContextLabel {
    let c = &s.composers[key];
    let open = s
        .open
        .as_ref()
        .filter(|o| o.key == *key && s.pairs.active(key) == harness);
    let native = open.and_then(|o| o.transcript.as_ref()).and_then(|t| {
        Some(crate::workspace::ContextUsage {
            used: t.runtime.context_tokens?,
            limit: t.runtime.context_window,
        })
    });
    let saved = c.record.usage.get(&harness);
    let measured = if c.running() {
        saved.or(native.as_ref())
    } else {
        native.as_ref().or(saved)
    };
    if let Some(usage) = measured {
        let tokens = compact(usage.used);
        let percent = usage.percent();
        return ContextLabel {
            short: percent.map_or_else(|| tokens.clone(), |p| format!("{p}% · {tokens}")),
            detail: meter(usage),
            warning: percent.is_some_and(|p| p >= 90),
            estimated: false,
        };
    }
    let tokens = compact(open.map_or(0, |o| o.visible_tokens));
    ContextLabel {
        short: format!("~{tokens}"),
        detail: format!("About {tokens} tokens in visible messages"),
        warning: false,
        estimated: true,
    }
}

fn related(s: &App, k: &'static Kit, key: &SessionKey) -> El {
    let c = &s.composers[key];
    let mut body = col().w_full().gap(10.).child(
        line()
            .child(action(k, "Team and specialists", |s| s.show_team("")))
            .child(action(k, "Live tasks", |s| {
                s.panel = None;
                s.show_live_tasks()
            }))
            .child(action(k, "Plan", App::open_plan))
            .child(action(k, "Review", App::show_code_review))
            .child(action(k, "Questions", |s| s.panel = Some(Panel::Question))),
    );
    if let Some(r) = &c.record.relation {
        let parent = r.parent.clone();
        body = body.child(
            card(k)
                .child(title(k, format!("{} · {}", r.kind.label(), r.name)))
                .child(
                    line()
                        .child(action(k, "Open parent", move |s| s.select(parent.clone())))
                        .child(action(k, "Quote reply in parent", App::add_back)),
                ),
        );
    }
    if !s.work.local(key) {
        let mut bar = line();
        for kind in [Kind::Side, Kind::Fork, Kind::Delegate] {
            bar = bar.child(
                Button::new(kind.label())
                    .variant(ButtonVariant::Outline)
                    .on_press(move |s: &mut App| s.branch(kind, None, String::new()))
                    .build(k)
                    .key(kind.label()),
            );
        }
        body=body.child(bar).child(note(k,"Each opens a draft in this project. Fork copies the current session. Side chats start read-only. Delegates run within the parent’s permission limit."));
    }
    let mut running = false;
    for entry in s.catalog.entries() {
        let child = entry.key();
        let Some(rel) = s
            .work
            .records
            .get(&child.row_key())
            .and_then(|r| r.relation.as_ref())
            .filter(|r| r.parent == *key)
        else {
            continue;
        };
        let state = if let Some(a) = s.composers.get(&child).and_then(|c| c.approvals.front()) {
            a.prompt.notice()
        } else if s.running(&child) {
            "Running"
        } else {
            "Open"
        };
        running |= rel.kind == Kind::Delegate && s.running(&child);
        body = body.child(
            line()
                .key(child.row_key())
                .child(
                    title(k, format!("{} · {}", rel.kind.label(), entry.title))
                        .grow(1.)
                        .min_w(0.),
                )
                .child(action(k, state, move |s| s.select(child.clone()))),
        );
    }
    if running {
        let id = key.clone();
        body = body.child(action(k, "Stop session and delegates", move |s| {
            s.stop_group(&id)
        }));
    }
    if !s.work.local(key) {
        body = body.child(title(k, "Replies"));
        if let Some(t) = s.open.as_ref().and_then(|o| o.transcript.as_deref()) {
            for (i, reply) in t
                .turns
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, t)| t.role == Role::Assistant)
                .filter_map(|(i, t)| {
                    let text = t
                        .parts
                        .iter()
                        .filter_map(|p| match p {
                            Part::Text { text, .. } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    (!text.is_empty()).then_some((i, text))
                })
                .take(24)
            {
                let id = key.clone();
                body = body.child(
                    line()
                        .key(format!("reply/{i}"))
                        .child(title(k, reply.replace('\n', " ")).grow(1.).min_w(0.))
                        .child(action(k, "Quote", move |s| {
                            s.panel = None;
                            s.insert_text(&id, &format!("\n> {}\n", reply.replace('\n', "\n> ")));
                        }))
                        .child(action(k, "Fork here", move |s| {
                            s.branch(Kind::Fork, Some(i), String::new())
                        })),
                );
            }
        }
    }
    body
}

fn mcp(s: &App, k: &'static Kit, m: &crate::mcp::Manager) -> El {
    use crate::mcp::{Editor, Manager, Transport};
    let mut body = col().w_full().gap(10.);
    if let Some(error) = &m.error {
        body = body.child(
            text(error.clone())
                .font(k.ty.ui)
                .color(k.c.warning.icon)
                .wrap_anywhere(),
        );
    }
    let Some(editor) = &m.edit else {
        body = body.child(tools::tabs(k, m));
        if m.page != crate::mcp::Page::Managed {
            return tools::catalog(s, k, m, body);
        }
        body=body.child(note(k,"Managed servers apply to the next turn on this Mac. Each CLI also loads its own configuration."))
            .child(line().justify_between().child(title(k,format!("Managed servers · {}",m.servers.len())))
                .child(submit(k,"Add server",|s|s.update_mcp(|m,_|{m.begin(None);Ok(())})).key("add-mcp")));
        for (i, server) in m.servers.iter().enumerate() {
            let scope = server
                .folder
                .as_deref()
                .map(|p| s.display_path(p))
                .unwrap_or_else(|| "All folders".into());
            let transport = match &server.transport {
                Transport::Http { .. } => "HTTP",
                Transport::Stdio { .. } => "stdio",
            };
            let summary = format!(
                "{} · {transport} · {scope}",
                server.harness.map_or("All harnesses", Harness::label)
            );
            let controls = if m.confirm == Some(i) {
                line()
                    .child(note(k, "Remove this server?"))
                    .child(action(k, "Cancel", |s| {
                        s.update_mcp(|m, _| {
                            m.confirm = None;
                            Ok(())
                        })
                    }))
                    .child(submit(k, "Remove", move |s| {
                        s.update_mcp(|m, settings| {
                            let mut servers = m.servers.clone();
                            servers.remove(i);
                            m.store(settings, servers)
                        })
                    }))
            } else {
                line()
                    .child(action(
                        k,
                        if server.enabled { "Disable" } else { "Enable" },
                        move |s| {
                            s.update_mcp(|m, settings| {
                                let mut servers = m.servers.clone();
                                servers[i].enabled = !servers[i].enabled;
                                m.store(settings, servers)
                            })
                        },
                    ))
                    .child(action(k, "Edit", move |s| {
                        s.update_mcp(|m, _| {
                            m.begin(Some(i));
                            Ok(())
                        })
                    }))
                    .child(action(k, "Remove…", move |s| {
                        s.update_mcp(|m, _| {
                            m.confirm = Some(i);
                            Ok(())
                        })
                    }))
            };
            body = body.child(
                card(k)
                    .child(
                        line()
                            .justify_between()
                            .child(title(k, &server.name))
                            .child(note(
                                k,
                                if server.enabled {
                                    "Enabled"
                                } else {
                                    "Disabled"
                                },
                            )),
                    )
                    .child(note(k, summary))
                    .child(if m.confirm.is_some() {
                        controls
                    } else {
                        tools::managed(k, server, controls)
                    }),
            );
        }
        return body;
    };
    let choice = |label: &'static str, selected: bool, change: Box<dyn Fn(&mut Editor)>| {
        Button::new(label)
            .variant(if selected {
                ButtonVariant::Submit
            } else {
                ButtonVariant::Outline
            })
            .on_press(move |s: &mut App| {
                if let Some(e) = s.mcp_mut().and_then(|m| m.edit.as_mut()) {
                    change(e)
                }
            })
            .build(k)
    };
    let input = |label: &'static str,
                 placeholder: &'static str,
                 field: fn(&mut Editor) -> &mut TextEdit,
                 value: &TextEdit| {
        col().gap(4.).w_full().child(title(k, label)).child(
            TextInput::new(value)
                .label(label)
                .placeholder(placeholder)
                .width(None)
                .on_edit_opt(move |s: &mut App| s.mcp_mut()?.edit.as_mut().map(field))
                .build(k)
                .w_full()
                .key(label),
        )
    };
    let mut types = line();
    for (http, label) in [(false, "Local command"), (true, "HTTP")] {
        types = types.child(choice(
            label,
            http == editor.http,
            Box::new(move |e| {
                if e.http != http {
                    e.http = http;
                    e.target = TextEdit::new("");
                    e.variables = TextEdit::new("");
                }
            }),
        ));
    }
    let mut providers = line();
    for h in [
        None,
        Some(Harness::Codex),
        Some(Harness::Claude),
        Some(Harness::Antigravity),
    ] {
        providers = providers.child(choice(
            h.map_or("All harnesses", Harness::label),
            h == editor.harness,
            Box::new(move |e| e.harness = h),
        ));
    }
    let mut scope = line().child(choice(
        "All folders",
        editor.folder.is_none(),
        Box::new(|e| e.folder = None),
    ));
    if let Some(path) = s
        .open
        .as_ref()
        .and_then(|o| o.meta.path.clone())
        .filter(|p| crate::computers::split(p).is_none())
    {
        scope = scope.child(choice(
            "Current folder",
            editor.folder.as_ref() == Some(&path),
            Box::new(move |e| e.folder = Some(path.clone())),
        ));
    }
    if let Some(path) = &editor.folder {
        scope = scope.child(
            text(s.display_path(path))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate_head()
                .shrink(),
        );
    }
    let (target, hint, vars, example) = if editor.http {
        (
            "Server URL",
            "https://example.com/mcp",
            "Bearer token variable (optional)",
            "MCP_TOKEN",
        )
    } else {
        (
            "Command and arguments",
            "/path/to/server --stdio",
            "Environment variable names (optional)",
            "API_KEY REGION",
        )
    };
    body.child(input("Name","my-server",|e|&mut e.name,&editor.name))
        .child(types)
        .child(input(target,hint,|e|&mut e.target,&editor.target))
        .child(input(vars,example,|e|&mut e.variables,&editor.variables))
        .child(providers).child(scope)
        .child(note(k,"Only add servers you trust. Commands run locally. Use variable names from the app environment for secrets. URLs and arguments are stored as plain text."))
        .child(line().justify_between().child(action(k,"Cancel",App::show_mcp))
            .child(submit(k,"Save server",|s|s.update_mcp(Manager::save)).key("save-mcp")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lab_is_named_and_opened_from_new_session_on_this_mac_only() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let settle = |rt: &mut rune::Runtime<App>| {
            for _ in 0..30 {
                rt.frame(1. / 60.);
            }
        };
        rt.update(|s, _| {
            crate::computers::demo(s);
            s.new_on(None);
            s.new_on(Some("dev-linux".into()));
        });
        settle(&mut rt);
        assert!(rt.presented("new-lab").is_none());
        rt.update(|s, _| s.new_on(None));
        settle(&mut rt);
        let [x, y, w, h] = rt.to_window(rt.presented("new-lab").unwrap().0);
        rt.pointer_down(x + w / 2., y + h / 2.);
        rt.pointer_up(x + w / 2., y + h / 2.);
        settle(&mut rt);
        assert!(matches!(
            rt.state.panel,
            Some(Panel::New { lab: Some(_), .. })
        ));
        assert!(rt.presented("new-lab-name").is_some());
        assert!(rt.presented("new-folder").is_none());
        assert!(rt.presented("new-worktree").is_none());
        for key in [rune::Key::Text("replay".into()), rune::Key::Enter] {
            rt.key(rune::KeyEvent {
                key,
                mods: Default::default(),
            });
            rt.frame(1. / 60.);
        }
        let s = &rt.state;
        assert!(s.work.local(s.selected.as_ref().unwrap()));
        assert_eq!(
            s.open.as_ref().unwrap().meta.path.as_deref(),
            s.lab.as_ref().unwrap().root.join("replay").to_str()
        );
    }

    #[test]
    fn new_session_folder_picker_only_replaces_the_path_on_selection() {
        // Headless dialogs work even when Rune's native backend is missing.
        let _native = rune::FileDialogs::native();
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let home = rt.state.demo.as_ref().unwrap().path().to_owned();
        let project = home.join("My Project");
        std::fs::create_dir(&project).unwrap();
        rt.update(|s, _| {
            s.new_on(None);
            let Some(Panel::New { path, .. }) = &mut s.panel else {
                panic!()
            };
            *path = TextEdit::new(home.to_str().unwrap());
        });
        for answer in [None, Some(project)] {
            rt.update(choose_project_folder);
            rt.frame(1. / 60.);
            let (kind, options) = rt.file_dialog().unwrap();
            assert_eq!(kind, rune::FileDialogKind::Folder);
            assert_eq!(options.directory.as_ref(), Some(&home));
            rt.resolve_file_dialog(answer.clone()).unwrap();
            rt.frame(1. / 60.);
            let Some(Panel::New { path, .. }) = &rt.state.panel else {
                panic!("choosing a folder must leave New session open")
            };
            assert_eq!(
                path.text,
                answer.as_ref().unwrap_or(&home).to_str().unwrap()
            );
            assert_eq!(path.focused, answer.is_some());
        }
    }
}
