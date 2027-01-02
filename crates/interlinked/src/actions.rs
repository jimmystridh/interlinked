//! The Session actions menu and what each item does. Items appear only when
//! the Session's Harness supports the operation.

use agent_history_lib::{
    copy_session, export_html, open_in_claude_desktop, Destination, SessionOperation, SessionScope,
    Terminal, TransferRoots,
};
use rune::{PopupAnchor, PopupItem, PopupMenu, TextEdit, Tx};
use std::path::Path;

use crate::catalog::SessionKey;
use crate::shortcuts::{menu_hint, Command};
use crate::state::{App, Dialog, Undo};
use crate::workers::{ActionOutcome, Selection};

pub fn open_session_menu(s: &mut App, key: &SessionKey, anchor: PopupAnchor, tx: &mut Tx) {
    let Some(menu) = session_menu(s, key) else {
        return;
    };
    let key = key.clone();
    tx.popup_menu(menu, anchor, move |s: &mut App, picked, tx| {
        if let Some(picked) = picked {
            perform(s, &key, picked, tx);
        }
    });
}

/// The actions the Session supports. While another app has it open or its
/// agent is still running, the ones that change it are greyed out under a
/// line saying why.
fn session_menu(s: &App, key: &SessionKey) -> Option<PopupMenu> {
    if s.work.local(key) {
        let waiting = s
            .work
            .records
            .get(&key.row_key())
            .and_then(|r| r.start.as_ref()?.bound.as_ref())
            .is_some();
        let mut menu = PopupMenu::new()
            .item(PopupItem::new("source", "Source control…"))
            .item(PopupItem::new("link-card", "Link to board card…"));
        if s.supports(key, SessionOperation::Rename) {
            menu = menu.item(hinted(
                s,
                PopupItem::new("rename", "Rename…"),
                Command::Rename,
            ));
        }
        return Some(
            menu.item(
                PopupItem::new(
                    "discard",
                    if waiting {
                        "Remove local draft only"
                    } else {
                        "Discard unsent session"
                    },
                )
                .enabled(!s.running(key)),
            ),
        );
    }
    let meta = s.catalog.get(key)?.meta.clone();
    let supports = |operation| s.supports(key, operation);
    let blocker = s.blocker(key);
    let change = |id: &str, label: &str| PopupItem::new(id, label).enabled(blocker.is_none());
    let preferred = s.terminal();
    let mut menu = PopupMenu::new().item(PopupItem::new("tab", "Open in tab"));
    if !meta.archived {
        menu = menu.item(PopupItem::new("link-card", "Link to board card…"));
    }
    if !meta.archived && meta.path.is_some() {
        menu = menu.item(PopupItem::new("source", "Source control…"));
    }
    if let Some(blocker) = blocker {
        menu = menu
            .item(PopupItem::new("open-elsewhere", blocker.reason("change it")).enabled(false))
            .separator();
    }
    let star = if s.is_starred(key) {
        "Remove star"
    } else {
        "Star"
    };
    let labels = s
        .labels
        .labels()
        .iter()
        .map(|label| {
            PopupItem::new(format!("label:{}", label.name), label.name.clone())
                .checked(s.labels.has(key.harness, &key.id, &label.name))
        })
        .collect::<Vec<_>>();
    let mut label_menu = PopupMenu::new().items(labels);
    if !s.labels.labels().is_empty() {
        label_menu = label_menu.separator();
    }
    label_menu = label_menu.item(PopupItem::new("labels", "New label…"));
    menu = menu
        .item(hinted(s, PopupItem::new("star", star), Command::Star))
        .submenu("Labels", label_menu)
        .separator();
    if !meta.archived && supports(SessionOperation::Continue) {
        let mut group = PopupMenu::new().item(PopupItem::new("new-group", "New group…"));
        for (name, id) in s.groups() {
            group = group.item(PopupItem::new(format!("group/{id}"), name));
        }
        if s.work
            .records
            .get(&key.row_key())
            .and_then(|r| r.group.as_ref())
            .is_some()
        {
            group = group
                .separator()
                .item(PopupItem::new("ungroup", "Remove from group"));
        }
        menu = menu.submenu("Session group", group);
    }
    if supports(SessionOperation::Resume) {
        let terminals = Terminal::ALL
            .into_iter()
            .filter(|terminal| terminal.is_installed())
            .map(|terminal| {
                let item = PopupItem::new(
                    format!("resume:{}", terminal.setting()),
                    format!("Open in {}", terminal.label()),
                )
                .enabled(!s.running(key) && s.resume_blocker(key, s.pairs.active(key)).is_none());
                if terminal == preferred {
                    hinted(s, item, Command::Resume)
                } else {
                    item
                }
            });
        let resume = PopupMenu::new().items(terminals).separator().item(hinted(
            s,
            PopupItem::new("copy-resume", "Copy resume command"),
            Command::CopyResume,
        ));
        menu = menu.submenu("Resume", resume);
        menu = menu.separator();
    }
    if supports(SessionOperation::Rename) {
        let item = PopupItem::new("rename", "Rename…").enabled(s.rename_blocker(key).is_none());
        menu = menu.item(hinted(s, item, Command::Rename));
    }
    if supports(SessionOperation::Duplicate) {
        menu = menu.item(change("duplicate", "Duplicate"));
    }
    if supports(SessionOperation::Repath) {
        menu = menu.item(hinted(
            s,
            change("repath", "Move to directory…"),
            Command::Repath,
        ));
    }
    if supports(SessionOperation::Transfer) {
        menu = menu.submenu("Copy to", copy_to_menu(&meta));
    }
    if crate::computers::transfer::available(s, key) {
        let ready = blocker.is_none() && s.computers.transferring.is_none();
        menu = menu
            .item(PopupItem::new("copy-computer", "Copy to computer…").enabled(ready))
            .item(PopupItem::new("move-computer", "Move to computer…").enabled(ready));
    }
    if s.scope == SessionScope::Live {
        menu = if s.snoozes.until(key).is_some() {
            menu.item(hinted(
                s,
                PopupItem::new("wake", "Wake now"),
                Command::Snooze,
            ))
        } else {
            menu.submenu("Snooze", crate::snooze::menu(s.now_ms()))
        };
    }
    if supports(SessionOperation::Archive) {
        menu = menu
            .separator()
            .item(hinted(s, change("archive", "Archive"), Command::Archive));
    }
    if supports(SessionOperation::Unarchive) {
        menu = menu.separator().item(hinted(
            s,
            change("unarchive", "Restore from archive"),
            Command::Archive,
        ));
    }
    if s.semantic.is_on() {
        menu = menu
            .separator()
            .item(PopupItem::new("similar", "Find similar sessions"));
    }
    menu = menu
        .separator()
        .item(hinted(
            s,
            PopupItem::new("export", "Export as HTML"),
            Command::Export,
        ))
        .item(hinted(
            s,
            PopupItem::new("reveal", "Show in Finder"),
            Command::Reveal,
        ))
        .item(PopupItem::new("copy-id", "Copy session ID"));
    Some(menu)
}

fn hinted(s: &App, item: PopupItem, command: Command) -> PopupItem {
    match menu_hint(s, command) {
        Some(shortcut) => item.key_equivalent(shortcut),
        None => item,
    }
}

fn copy_to_menu(meta: &agent_history_lib::ConversationMeta) -> PopupMenu {
    let targets = Destination::offered_for(meta)
        .into_iter()
        .map(|destination| {
            PopupItem::new(
                format!("transfer:{}", destination.setting()),
                destination.label(),
            )
        });
    PopupMenu::new().items(targets)
}

/// The Copy to choices on their own, as `T` opens them beside the row.
pub fn open_copy_to_menu(s: &mut App, key: &SessionKey, anchor: PopupAnchor, tx: &mut Tx) {
    if !s.supports(key, SessionOperation::Transfer) {
        return;
    }
    let Some(entry) = s.catalog.get(key) else {
        return;
    };
    let menu = copy_to_menu(&entry.meta);
    let key = key.clone();
    tx.popup_menu(menu, anchor, move |s: &mut App, picked, tx| {
        if let Some(picked) = picked {
            perform(s, &key, picked, tx);
        }
    });
}

#[cfg(test)]
pub fn session_menu_for_tests(s: &App, key: &SessionKey) -> PopupMenu {
    session_menu(s, key).expect("a menu for a listed session")
}

pub fn perform(s: &mut App, key: &SessionKey, action: &str, tx: &mut Tx) {
    if action == "source" {
        if s.selected.as_ref() != Some(key) {
            s.select(key.clone());
        }
        s.show_source(crate::source::Tab::Changes);
        return;
    }
    if action == "link-card" {
        s.open_link_session_picker(key.clone());
        return;
    }
    if action == "tab" {
        s.open_tab(key.clone());
        return;
    }
    let Some(entry) = s.catalog.get(key) else {
        return;
    };
    if s.work.local(key) {
        match action {
            "discard" => s.discard_local(key),
            "rename" if s.supports(key, SessionOperation::Rename) => open_rename_dialog(s, key),
            _ => {}
        }
        return;
    }
    let pair = s.pairs.pair(key).cloned();
    if pair.is_some() && matches!(action, "duplicate" | "repath") {
        return;
    }
    let meta = if matches!(action, "copy-resume" | "copy-id" | "reveal") {
        let Some(active) = s.catalog.get(s.pairs.active_key(key)) else {
            s.toast("Linked session unavailable", None, true);
            return;
        };
        active.meta.clone()
    } else {
        entry.meta.clone()
    };
    let title = entry.title.clone();
    if s.running(key) && matches!(action, "archive" | "repath" | "duplicate") {
        s.toast("Wait for the current turn to finish", None, true);
        return;
    }
    if s.is_ssh(key) && matches!(action, "archive" | "unarchive") {
        s.move_remote(key.clone(), title, action == "archive", true);
        return;
    }
    match action {
        "copy-computer" | "move-computer" => s.open_transfer(key, action == "move-computer"),
        "wake" => s.set_snooze(key, None),
        _ if action.starts_with("snooze:") => {
            if let Ok(ms) = action["snooze:".len()..].parse() {
                s.set_snooze(key, Some(ms));
            }
        }
        "copy-resume" => match s.terminal_command(&meta) {
            Ok(resume) => {
                tx.copy(resume.shell_line());
                s.toast("Resume command copied", Some(resume.shell_line()), false);
            }
            Err(error) => s.toast("Can't resume this session", Some(error.to_string()), true),
        },
        "copy-id" => {
            tx.copy(meta.id.clone());
            s.toast("Session ID copied", Some(meta.id.clone()), false);
        }
        "reveal" => {
            if let Err(error) = tx.reveal_path(&meta.file) {
                s.toast("Couldn't show the file", Some(error.to_string()), true);
            }
        }
        "new-group" => {
            let mut edit = TextEdit::new("");
            edit.focused = true;
            s.dialog = Some(Dialog::Group {
                key: key.clone(),
                edit,
            });
        }
        "ungroup" => {
            if let Err(e) = s.set_group(key, None) {
                s.toast("Could not leave group", Some(e.to_string()), true);
            }
        }
        _ if action.starts_with("group/") => {
            if let Some((name, _)) = s.groups().into_iter().find(|(_, id)| id == &action[6..]) {
                s.name_group(key, &name);
            }
        }
        "rename" => open_rename_dialog(s, key),
        "repath" if s.supports(key, SessionOperation::Repath) => {
            if let Some(blocker) = s.blocker(key) {
                s.toast(
                    "Can't change directory",
                    Some(blocker.reason("change directory")),
                    true,
                );
                return;
            }
            let mut edit = TextEdit::new(
                s.card_relocation_target(key)
                    .or(meta.path.as_deref())
                    .map(|p| s.display_path(p))
                    .unwrap_or_default(),
            );
            edit.anchor = 0;
            edit.focused = true;
            s.dialog = Some(Dialog::Repath {
                key: key.clone(),
                edit,
                checking: None,
                error: None,
            });
        }
        "star" => s.toggle_star(key),
        "similar" => s.find_similar(key),
        "labels" => s.open_label_picker(key),
        _ if action.starts_with("label:") => s.toggle_label(key, &action["label:".len()..]),
        "archive" | "unarchive" => {
            let archive = action == "archive";
            let key = key.clone();
            run(s, move |history| {
                let result = move_group(history, &meta, pair.as_ref(), archive)
                    .map_err(|error| error.to_string());
                archive_outcome(key, title, archive, result)
            })
        }
        "duplicate" => run(s, move |history| {
            let outcome = history.duplicate(&meta).map(|done| {
                Some(Selection::Session(SessionKey {
                    harness: meta.harness,
                    id: done.id,
                }))
            });
            outcome_of(
                outcome,
                &format!("Duplicated “{title}”"),
                "Couldn't duplicate",
            )
        }),
        "export" => {
            let dir = s.exports_dir();
            let opened = run_export(s, &dir, &title, &meta, tx);
            if let Err(error) = opened {
                s.toast("Couldn't export", Some(error), true);
            }
        }
        _ => {
            if let Some(setting) = action.strip_prefix("resume:") {
                if let Some(terminal) = Terminal::from_setting(setting) {
                    resume_in(s, key, terminal);
                }
            } else if let Some(setting) = action.strip_prefix("transfer:") {
                if let Some(target) = Destination::from_setting(setting) {
                    let roots = TransferRoots::from(&s.roots);
                    let hands_to_desktop_app = s.demo.is_none();
                    let peer = s.paired_locator(key);
                    run(s, move |history| {
                        let result = crate::handoff::read(history, &meta, peer.as_ref()).and_then(
                            |transcript| copy_session(&meta, &transcript, target, &roots),
                        );
                        let done = match result {
                            Ok(done) => done,
                            Err(error) => return failure("Couldn't copy", error.to_string()),
                        };
                        let handed = done
                            .desktop_link
                            .as_deref()
                            .filter(|_| hands_to_desktop_app)
                            .map(open_in_claude_desktop);
                        match handed {
                            Some(Err(error)) => ActionOutcome {
                                message: "Copied, but the Claude desktop app didn't open it".into(),
                                detail: Some(format!(
                                    "{error}. It shows there after the app restarts."
                                )),
                                failed: true,
                                select: None,
                                refresh: true,
                                undo: None,
                            },
                            Some(Ok(())) => ActionOutcome {
                                message: format!("Copied to {}", target.label()),
                                detail: Some("Opening it in the Claude desktop app".into()),
                                failed: false,
                                select: None,
                                refresh: true,
                                undo: None,
                            },
                            None => ActionOutcome {
                                message: format!("Copied to {}", target.label()),
                                detail: Some(format!("New session {}", done.new_id)),
                                failed: false,
                                select: None,
                                refresh: true,
                                undo: None,
                            },
                        }
                    });
                }
            }
        }
    }
}

pub fn resume_in(s: &mut App, key: &SessionKey, terminal: Terminal) {
    let Some(entry) = s.catalog.get(s.pairs.active_key(key)) else {
        s.toast("Linked session unavailable", None, true);
        return;
    };
    if s.running(key) {
        s.toast("Wait for this turn to finish", None, false);
        return;
    }
    let meta = entry.meta.clone();
    let resume = match s.terminal_command(&meta) {
        Ok(resume) => resume,
        Err(error) => {
            s.toast("Can't resume this session", Some(error.to_string()), true);
            return;
        }
    };
    s.run_action(move |history| {
        if let Err(e) = history.release_worker(&meta) {
            return failure("Session in use", e.to_string());
        }
        if let Some(blocker) = history.blocker(&meta) {
            return failure("Session in use", blocker.reason("resume in a terminal"));
        }
        match terminal.launch(&resume) {
            Ok(()) => ActionOutcome {
                message: format!("Opened in {}", terminal.label()),
                detail: None,
                failed: false,
                select: None,
                refresh: false,
                undo: None,
            },
            Err(error) => failure(
                &format!("Couldn't open {}", terminal.label()),
                error.to_string(),
            ),
        }
    });
}

/// Resumes the selected Session in the preferred terminal.
pub fn resume_selected(s: &mut App) {
    let Some(key) = s.selected.clone() else {
        return;
    };
    if s.supports(&key, SessionOperation::Resume) {
        let terminal = s.terminal();
        resume_in(s, &key, terminal);
    }
}

/// Stars or unstars the selected Session.
pub fn star_selected(s: &mut App) {
    if let Some(key) = s.selected.clone() {
        s.toggle_star(&key);
    }
}

pub fn label_selected(s: &mut App) {
    if let Some(key) = s.selected.clone() {
        s.open_label_picker(&key);
    }
}

pub(crate) fn move_group(
    history: &agent_history_lib::AgentHistory,
    root: &agent_history_lib::ConversationMeta,
    pair: Option<&crate::handoff::Pair>,
    archive: bool,
) -> agent_history_lib::Result<()> {
    use agent_history_lib::HistoryError;
    let Some(pair) = pair else {
        return interlinked_host::transfer::move_group(history, vec![root.clone()], archive);
    };
    let scope = if archive {
        SessionScope::Live
    } else {
        SessionScope::Archive
    };
    let mut group = Vec::new();
    for peer in pair.peers() {
        group.push(
            history
                .list_sessions_in_scope(scope, Some(peer.harness))
                .into_iter()
                .find(|meta| meta.id == peer.id)
                .ok_or_else(|| {
                    HistoryError::Unsupported("The linked session is unavailable".into())
                })?,
        );
    }
    group.push(root.clone());
    interlinked_host::transfer::move_group(history, group, archive)
}

/// Reverses the archive or restore toast `id` (or the newest one) offers to
/// undo: the Session goes back where it was, and opens again if it was
/// archived.
pub fn undo(s: &mut App, toast: Option<u64>) {
    let Some(undo) = s.take_undo(toast) else {
        return;
    };
    if s.running(&undo.key) {
        s.toast("Wait for the current turn to finish", None, true);
        return;
    }
    if undo.key.id.starts_with("ssh-") {
        s.move_remote(undo.key, undo.title, undo.from == SessionScope::Live, false);
        return;
    }
    let pair = s.pairs.pair(&undo.key).cloned();
    s.run_action(move |history| {
        let found = history
            .list_sessions_in_scope(undo.from, Some(undo.key.harness))
            .into_iter()
            .find(|meta| meta.id == undo.key.id);
        let Some(meta) = found else {
            return failure(
                "Couldn't undo",
                format!("“{}” is no longer where it was moved to", undo.title),
            );
        };
        match undo.from {
            SessionScope::Archive => outcome_of(
                move_group(history, &meta, pair.as_ref(), false)
                    .map(|_| Some(Selection::Restored(undo.key.clone()))),
                &format!("Restored “{}”", undo.title),
                "Couldn't undo",
            ),
            SessionScope::Live => outcome_of(
                move_group(history, &meta, pair.as_ref(), true).map(|_| None),
                &format!("Archived “{}” again", undo.title),
                "Couldn't undo",
            ),
        }
    });
}

/// The archive (or restore) button on a sidebar row. When the Session can't
/// be changed right now, says why instead of doing nothing.
pub fn press_archive_button(
    s: &mut App,
    key: &SessionKey,
    operation: SessionOperation,
    tx: &mut Tx,
) {
    let (verb, action) = if operation == SessionOperation::Archive {
        ("archive", "archive")
    } else {
        ("restore", "unarchive")
    };
    if let Some(blocker) = s.blocker(key) {
        s.toast(
            &format!("Can't {verb} this session"),
            Some(blocker.reason(verb)),
            true,
        );
        return;
    }
    if operation == SessionOperation::Archive && s.selected.as_ref() == Some(key) {
        s.select_neighbour(true);
    }
    perform(s, key, action, tx);
}

/// Archives the selected Session, or restores it while the archive is
/// showing.
pub fn archive_selected(s: &mut App, tx: &mut Tx) {
    let Some(key) = s.selected.clone() else {
        return;
    };
    let operation = if s.scope == SessionScope::Archive {
        SessionOperation::Unarchive
    } else {
        SessionOperation::Archive
    };
    if s.supports(&key, operation) {
        press_archive_button(s, &key, operation, tx);
    }
}

pub fn submit_dialog(s: &mut App) {
    if let Some(Dialog::Repath {
        edit,
        checking,
        error,
        ..
    }) = &mut s.dialog
    {
        if checking.is_some() {
            return;
        }
        let id = crate::native::id();
        *checking = Some(id);
        *error = None;
        let input = edit.text.clone();
        let demo = s.demo.as_ref().map(|home| home.path().to_owned());
        s.workers.check_repath(id, input, demo);
        return;
    }
    let Some(dialog) = s.dialog.take() else {
        return;
    };
    match dialog {
        Dialog::Group { key, edit } => s.name_group(&key, &edit.text),
        Dialog::Rename { key, edit } => s.request_rename(&key, &edit.text),
        Dialog::Repath { .. } | Dialog::Settings(_) | Dialog::Shortcuts => {}
    }
}

pub fn working_directory(input: &str, demo: Option<&Path>) -> anyhow::Result<String> {
    let path = Path::new(input.trim());
    let path = if let Ok(rest) = path.strip_prefix("~") {
        demo.map(Path::to_owned)
            .or_else(dirs::home_dir)
            .ok_or_else(|| anyhow::anyhow!("Enter the full path to the folder"))?
            .join(rest)
    } else {
        path.to_owned()
    };
    if let Some(home) = demo {
        let canonical_home = home.canonicalize()?;
        anyhow::ensure!(
            path.starts_with(home)
                && !path
                    .components()
                    .any(|c| c == std::path::Component::ParentDir)
                && path
                    .canonicalize()
                    .is_ok_and(|p| p.starts_with(canonical_home)),
            "Choose an existing folder inside the demo"
        );
    }
    anyhow::ensure!(
        interlinked_host::workspace::project_folder(&path, false)?,
        "Choose an existing folder"
    );
    let path = if demo.is_some() {
        path
    } else {
        path.canonicalize()?
    };
    path.into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("Choose a folder with a UTF-8 path"))
}

pub fn finish_repath_check(s: &mut App, id: u64, result: anyhow::Result<String>) {
    let Some(Dialog::Repath {
        key,
        checking,
        error,
        ..
    }) = &mut s.dialog
    else {
        return;
    };
    if *checking != Some(id) {
        return;
    }
    *checking = None;
    let directory = match result {
        Ok(path) => path,
        Err(e) => {
            *error = Some(e.to_string());
            return;
        }
    };
    let key = key.clone();
    s.dialog = None;
    if !s.supports(&key, SessionOperation::Repath) {
        s.toast("This session can no longer change directory", None, true);
        return;
    }
    if let Some(blocker) = s.blocker(&key) {
        s.toast(
            "Can't change directory",
            Some(blocker.reason("change directory")),
            true,
        );
        return;
    }
    let Some(entry) = s.catalog.get(&key) else {
        return;
    };
    if entry.meta.path.as_deref() == Some(&directory) {
        return;
    }
    let meta = entry.meta.clone();
    let display = s.display_path(&directory);
    run(s, move |history| {
        let outcome = history
            .repath(&meta, &directory)
            .map(|_| Some(Selection::Repathed(key, directory)));
        outcome_of(
            outcome,
            &format!("Working directory changed to {display}"),
            "Couldn't change directory",
        )
    });
}

fn open_rename_dialog(s: &mut App, key: &SessionKey) {
    let Some(entry) = s.catalog.get(key) else {
        return;
    };
    let initial = s
        .pending_rename(key)
        .or_else(|| {
            if s.work.local(key) {
                s.work
                    .records
                    .get(&key.row_key())
                    .and_then(|r| r.relation.as_ref())
                    .map(|_| entry.title.as_str())
            } else {
                entry.meta.title()
            }
        })
        .unwrap_or_default();
    let mut edit = TextEdit::new(initial);
    edit.anchor = 0;
    edit.focused = true;
    s.dialog = Some(Dialog::Rename {
        key: key.clone(),
        edit,
    });
}

fn run_export(
    s: &mut App,
    dir: &std::path::Path,
    title: &str,
    meta: &agent_history_lib::ConversationMeta,
    tx: &mut Tx,
) -> Result<(), String> {
    let peer = s.paired_locator(&SessionKey::of(meta));
    let transcript =
        crate::handoff::read(s.history(), meta, peer.as_ref()).map_err(|e| e.to_string())?;
    let file = export_html(
        dir,
        title,
        meta.path.as_deref().unwrap_or_default(),
        &transcript,
    )
    .map_err(|e| e.to_string())?;
    tx.open_path(&file).map_err(|e| e.to_string())?;
    s.toast("Exported", Some(file.display().to_string()), false);
    Ok(())
}

fn run(
    s: &App,
    work: impl FnOnce(&agent_history_lib::AgentHistory) -> ActionOutcome + Send + 'static,
) {
    s.run_action(work);
}

fn outcome_of(
    result: agent_history_lib::Result<Option<Selection>>,
    success: &str,
    failure_title: &str,
) -> ActionOutcome {
    match result {
        Ok(select) => ActionOutcome {
            message: success.to_string(),
            detail: None,
            failed: false,
            select,
            refresh: true,
            undo: None,
        },
        Err(error) => failure(failure_title, error.to_string()),
    }
}

pub(crate) fn archive_outcome(
    key: SessionKey,
    title: String,
    archive: bool,
    result: Result<(), String>,
) -> ActionOutcome {
    if let Err(detail) = result {
        return failure(
            if archive {
                "Couldn't archive"
            } else {
                "Couldn't restore"
            },
            detail,
        );
    }
    let from = if archive {
        SessionScope::Archive
    } else {
        SessionScope::Live
    };
    let verb = if archive { "Archived" } else { "Restored" };
    ActionOutcome {
        message: format!("{verb} “{title}”"),
        detail: None,
        failed: false,
        select: (!archive).then(|| Selection::Restored(key.clone())),
        refresh: true,
        undo: Some(Undo { key, title, from }),
    }
}

fn failure(title: &str, detail: String) -> ActionOutcome {
    ActionOutcome {
        message: title.to_string(),
        detail: Some(detail),
        failed: true,
        select: None,
        refresh: false,
        undo: None,
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use agent_history_lib::{AgentHistory, ConversationMeta, Harness};
    use rune::{Runtime, TextEdit};

    use super::*;
    use crate::state::{Dialog, Toast};

    fn demo() -> Runtime<App> {
        rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280.0, 820.0), rune::Env::new(true, 1.0))
    }

    fn key_titled(rt: &Runtime<App>, title: &str) -> SessionKey {
        rt.state
            .catalog
            .entries()
            .find(|entry| entry.title.contains(title))
            .map(|entry| entry.key())
            .unwrap_or_else(|| panic!("no demo session titled {title:?}"))
    }

    fn act(rt: &mut Runtime<App>, key: &SessionKey, action: &str) {
        let (key, action) = (key.clone(), action.to_string());
        rt.update(move |s, tx| perform(s, &key, &action, tx));
    }

    fn answer_dialog(rt: &mut Runtime<App>, text: &str) {
        let text = text.to_string();
        rt.update(move |s, _| {
            match &mut s.dialog {
                Some(
                    Dialog::Group { edit, .. }
                    | Dialog::Rename { edit, .. }
                    | Dialog::Repath { edit, .. },
                ) => *edit = TextEdit::new(text),
                other => panic!("expected a text dialog, got {}", other.is_some()),
            }
            submit_dialog(s);
        });
    }

    /// The toast the action ends with, once its worker reports back.
    fn outcome(rt: &mut Runtime<App>) -> Toast {
        let deadline = Instant::now() + Duration::from_secs(10);
        let shown = rt.state.toasts.last().map(|toast| toast.id);
        loop {
            rt.update(|s, _| {
                s.drain();
            });
            if let Some(Dialog::Repath {
                error: Some(message),
                ..
            }) = &rt.state.dialog
            {
                panic!("directory check failed: {message}");
            }
            if let Some(toast) = rt.state.toasts.last().filter(|t| Some(t.id) != shown) {
                let toast = toast.clone();
                assert!(!toast.failed, "{}: {:?}", toast.title, toast.detail);
                return toast;
            }
            assert!(Instant::now() < deadline, "the action never reported back");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn fresh(rt: &Runtime<App>) -> AgentHistory {
        AgentHistory::with_roots(rt.state.roots.clone())
    }

    fn live(rt: &Runtime<App>, harness: Harness) -> Vec<ConversationMeta> {
        fresh(rt).list_sessions(Some(harness))
    }

    #[test]
    fn claude_rename_survives_catalog_refresh() {
        let mut rt = demo();
        let key = key_titled(&rt, "Retry billing client on 503");
        assert_eq!(key.harness, Harness::Claude);

        act(&mut rt, &key, "rename");
        answer_dialog(&mut rt, "Billing retry policy");
        outcome(&mut rt);
        assert_eq!(
            rt.state.catalog.get(&key).unwrap().title,
            "Billing retry policy"
        );

        rt.update(|s, _| s.reload_catalog_now());
        let entry = rt.state.catalog.get(&key).unwrap();
        assert_eq!(entry.title, "Billing retry policy");
        assert_eq!(entry.meta.title(), Some("Billing retry policy"));
    }

    #[test]
    fn code_tab_session_survives_archive_and_restore_with_the_same_path() {
        let mut rt = demo();
        let key = key_titled(&rt, "Retry billing client on 503");
        let file = rt.state.catalog.get(&key).unwrap().meta.file.clone();
        let dir = fresh(&rt).claude_desktop().code_dir().join("account/org");
        std::fs::create_dir_all(&dir).unwrap();
        let record = dir.join("local_gui.json");
        let data = serde_json::json!({
            "sessionId": "local_gui", "cliSessionId": key.id, "isArchived": false
        });
        std::fs::write(&record, data.to_string()).unwrap();
        rt.update(|s, _| s.reload_catalog_now());

        act(&mut rt, &key, "archive");
        outcome(&mut rt);
        rt.update(|s, _| s.reload_catalog_now());
        assert!(rt.state.catalog.get(&key).is_none());
        rt.update(|s, _| {
            s.set_scope(SessionScope::Archive);
            s.reload_catalog_now();
        });
        let archived = &rt.state.catalog.get(&key).unwrap().meta;
        assert!(archived.archived);
        assert_eq!(archived.file, file);
        assert!(rt
            .state
            .history()
            .supports(archived, SessionOperation::Unarchive));

        act(&mut rt, &key, "unarchive");
        outcome(&mut rt);
        rt.update(|s, _| s.reload_catalog_now());
        assert_eq!(rt.state.scope, SessionScope::Live);
        let restored = &rt.state.catalog.get(&key).unwrap().meta;
        assert_eq!(restored.file, file);
        assert!(!restored.archived);
    }

    #[test]
    fn codex_sessions_rename_duplicate_and_archive() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        assert_eq!(key.harness, Harness::Codex);
        let before = live(&rt, Harness::Codex).len();

        act(&mut rt, &key, "rename");
        answer_dialog(&mut rt, "Webhook clock fix");
        outcome(&mut rt);
        let renamed = live(&rt, Harness::Codex)
            .into_iter()
            .find(|m| m.id == key.id)
            .unwrap();
        assert_eq!(renamed.title(), Some("Webhook clock fix"));

        act(&mut rt, &key, "duplicate");
        outcome(&mut rt);
        assert_eq!(
            live(&rt, Harness::Codex).len(),
            before + 1,
            "a copy is listed"
        );

        act(&mut rt, &key, "archive");
        outcome(&mut rt);
        assert!(
            live(&rt, Harness::Codex).iter().all(|m| m.id != key.id),
            "archived sessions leave the list"
        );
        let archived = fresh(&rt).list_archived_sessions(Some(Harness::Codex));
        assert!(
            archived.iter().any(|m| m.id == key.id),
            "and show up in the archive"
        );
    }

    #[test]
    fn three_harnesses_share_one_row_and_archive_together() {
        let mut rt = demo();
        let root = key_titled(&rt, "Fix flaky webhook");
        let claude = key_titled(&rt, "Retry billing client");
        let s = &mut rt.state;
        let agy = s
            .catalog
            .entries()
            .find(|e| e.meta.harness == Harness::Antigravity)
            .unwrap()
            .key();
        crate::scenes::open(s, "Fix flaky webhook");
        for key in [&claude, &agy, &root, &agy] {
            assert!(s.can_link(&root, key.harness));
            s.pairs.activate(&s.settings, &root, key.clone()).unwrap();
            assert_eq!(s.pairs.active_key(&root), key);
        }
        let peer = s.paired_locator(&root).unwrap();
        let t =
            crate::handoff::read(s.history(), &s.open.as_ref().unwrap().meta, Some(&peer)).unwrap();
        for key in [&root, &claude, &agy] {
            assert!(t
                .turns
                .iter()
                .any(|t| t.key.starts_with(key.harness.badge())));
        }
        act(&mut rt, &root, "archive");
        outcome(&mut rt);
        let archived = fresh(&rt).list_archived_sessions(None);
        for key in [&root, &claude, &agy] {
            assert!(archived.iter().any(|m| SessionKey::of(m) == *key));
        }
        rt.update(|s, _| undo(s, None));
        outcome(&mut rt);
        let live = fresh(&rt).list_sessions(None);
        for key in [&root, &claude, &agy] {
            assert!(live.iter().any(|m| SessionKey::of(m) == *key));
        }
    }

    #[test]
    fn switching_joins_rows_only_on_send_and_archive_undo_move_both_sessions() {
        use crate::runner::Update;
        let mut rt = demo();
        let root = key_titled(&rt, "Fix flaky webhook");
        let peer = key_titled(&rt, "Retry billing client");
        let s = &mut rt.state;
        crate::scenes::open(s, "Fix flaky webhook");
        assert!(s.open_models());
        s.models.tab(crate::models::Tab::Provider(peer.harness));
        s.choose_model(false);
        assert!(s.pairs.pair(&root).is_none());
        s.composers.get_mut(&root).unwrap().draft = TextEdit::new("next");
        s.send_prompt(&root);
        s.turn_update(root.clone(), 1, Update::Bound("auth-failed".into()));
        s.turn_update(
            root.clone(),
            1,
            Update::Finished(Err("login failed".into())),
        );
        assert!(s.pairs.pair(&root).is_none());
        assert_eq!(s.composers[&root].draft.text, "next");
        s.send_prompt(&root);
        s.turn_update(root.clone(), 2, Update::Bound(peer.id.clone()));
        s.turn_update(root.clone(), 2, Update::Finished(Ok(())));
        s.pairs = crate::handoff::Pairs::load(&s.settings);
        assert_eq!(s.pairs.active_key(&root), &peer);
        assert_eq!(s.pairs.root(&peer), &root);
        assert!(s.items().iter().any(|item| item.is_session(&root)));
        assert!(!s.items().iter().any(|item| item.is_session(&peer)));
        s.read_selected_now();
        let transcript = s.open.as_ref().unwrap().transcript.as_ref().unwrap();
        for key in [&root, &peer] {
            assert!(transcript
                .turns
                .iter()
                .any(|t| t.key.starts_with(key.harness.badge())));
        }
        s.open_palette();
        let query = "both native results";
        s.palette.as_mut().unwrap().edit = TextEdit::new(query);
        s.update_palette();
        let hits = [&root, &peer].map(|key| agent_history_lib::SearchHit {
            harness: key.harness,
            id: key.id.clone(),
            snippet: query.into(),
            matches: vec![],
            found_by: Default::default(),
        });
        s.apply_search_results(query.into(), hits.into());
        let palette = s.palette.take().unwrap();
        assert_eq!(palette.hits.len(), 1);
        assert_eq!(palette.hits[0].key, root);
        act(&mut rt, &root, "archive");
        outcome(&mut rt);
        let archived = fresh(&rt).list_archived_sessions(None);
        for key in [&root, &peer] {
            assert!(archived.iter().any(|m| SessionKey::of(m) == *key));
        }
        rt.update(|s, _| undo(s, None));
        outcome(&mut rt);
        let live = fresh(&rt).list_sessions(None);
        for key in [&root, &peer] {
            assert!(live.iter().any(|m| SessionKey::of(m) == *key));
        }
    }

    #[test]
    fn archiving_a_snoozed_session_clears_its_deadline_and_undo_reopens_it() {
        let mut rt = demo();
        let key = key_titled(&rt, "Retry billing client on 503");
        let wake = rt.state.now_ms() + 60_000;
        act(&mut rt, &key, &format!("snooze:{wake}"));
        rt.update(|s, _| s.toggle_snoozed());
        assert_eq!(rt.state.selected.as_ref(), Some(&key));
        act(&mut rt, &key, "archive");
        outcome(&mut rt);
        rt.update(|s, _| s.reload_catalog_now());
        assert_eq!(rt.state.snoozes.until(&key), None);
        assert!(rt.state.items().is_empty());
        rt.update(|s, _| undo(s, None));
        outcome(&mut rt);
        rt.update(|s, _| s.reload_catalog_now());
        assert!(!rt.state.snoozes.showing);
        assert_eq!(rt.state.selected.as_ref(), Some(&key));
        assert!(rt.state.supports(&key, SessionOperation::Continue));
    }

    #[test]
    fn archiving_the_open_session_opens_its_neighbour() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        let chosen = key.clone();
        rt.update(move |s, _| s.select(chosen));

        act(&mut rt, &key, "archive");
        outcome(&mut rt);
        rt.update(|s, _| s.reload_catalog_now());

        let open = rt.state.open.as_ref().map(|open| open.key.clone());
        assert!(open.is_some(), "another session opens in its place");
        assert_ne!(open, Some(key), "the archived session is no longer shown");
        assert_eq!(rt.state.selected, open, "and is the one selected");
    }

    #[test]
    fn sessions_open_in_codex_offer_no_changes() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        let enabled = |rt: &Runtime<App>, id: &str| {
            session_menu(&rt.state, &key)
                .expect("menu")
                .find(id)
                .map(|item| item.is_enabled())
        };
        assert_eq!(enabled(&rt, "archive"), Some(true));
        assert_eq!(enabled(&rt, "open-elsewhere"), None);

        let lock = rt
            .state
            .roots
            .codex_home
            .join("thread-writer-locks")
            .join(format!("{}.lock", key.id));
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let held = std::fs::File::create(&lock).unwrap();
        fs2::FileExt::lock_exclusive(&held).unwrap();
        let hovered = key.clone();
        rt.update(move |s, _| s.hover_row(&hovered, true));

        for change in ["rename", "duplicate", "repath", "archive"] {
            assert_eq!(enabled(&rt, change), Some(false), "{change} while open");
        }
        assert_eq!(enabled(&rt, "open-elsewhere"), Some(false), "says why");
        assert_eq!(enabled(&rt, "export"), Some(true), "reading still works");
    }

    #[test]
    fn archive_button_on_a_session_open_in_codex_says_why() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        let lock = rt
            .state
            .roots
            .codex_home
            .join("thread-writer-locks")
            .join(format!("{}.lock", key.id));
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let held = std::fs::File::create(&lock).unwrap();
        fs2::FileExt::lock_exclusive(&held).unwrap();
        let pressed = key.clone();
        rt.update(move |s, tx| {
            s.hover_row(&pressed, true);
            press_archive_button(s, &pressed, SessionOperation::Archive, tx);
        });

        let toast = rt
            .state
            .toasts
            .last()
            .expect("a toast explains the refusal");
        assert!(toast.failed);
        assert_eq!(toast.title, "Can't archive this session");
        assert_eq!(
            toast.detail.as_deref(),
            Some("Open in Codex: close it there to archive")
        );
        assert!(
            live(&rt, Harness::Codex).iter().any(|m| m.id == key.id),
            "the session stays where it is"
        );
    }

    fn starred_keys(rt: &Runtime<App>) -> Vec<SessionKey> {
        let items = rt.state.items();
        let starred_header = items.iter().position(
            |item| matches!(item, crate::catalog::SidebarItem::Group { title, .. } if title == "Starred"),
        );
        let Some(start) = starred_header else {
            return Vec::new();
        };
        items[start + 1..]
            .iter()
            .map_while(|item| match item {
                crate::catalog::SidebarItem::Session(key) => Some(key.clone()),
                crate::catalog::SidebarItem::Group { .. } => None,
            })
            .collect()
    }

    #[test]
    fn stars_lead_the_list_survive_archiving_and_persist() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        assert!(starred_keys(&rt).is_empty(), "no Starred section yet");

        let chosen = key.clone();
        rt.update(move |s, _| s.toggle_star(&chosen));
        assert_eq!(starred_keys(&rt), std::slice::from_ref(&key));
        assert!(
            fresh(&rt).stars().is_starred(key.harness, &key.id),
            "kept for other frontends"
        );
        assert_eq!(
            rt.state
                .items()
                .iter()
                .filter(|item| item.key() == key.row_key())
                .count(),
            1,
            "shown once, in the Starred section only"
        );

        act(&mut rt, &key, "archive");
        outcome(&mut rt);
        rt.update(|s, _| s.reload_catalog_now());
        assert!(
            starred_keys(&rt).is_empty(),
            "Starred shows live sessions only"
        );
        assert!(rt.state.is_starred(&key), "but the star is kept");

        rt.update(|s, _| crate::actions::undo(s, None));
        let restored = outcome(&mut rt);
        assert!(restored.title.starts_with("Restored"), "{}", restored.title);
        rt.update(|s, _| s.reload_catalog_now());
        assert_eq!(
            starred_keys(&rt),
            std::slice::from_ref(&key),
            "back in Starred"
        );
        assert_eq!(rt.state.selected.as_ref(), Some(&key), "and open again");

        let chosen = key.clone();
        rt.update(move |s, _| s.toggle_star(&chosen));
        assert!(starred_keys(&rt).is_empty());
        assert!(!fresh(&rt).stars().is_starred(key.harness, &key.id));
    }

    #[test]
    fn archiving_offers_undo_once() {
        let mut rt = demo();
        let key = key_titled(&rt, "Retry billing client on 503");
        act(&mut rt, &key, "archive");
        let deadline = Instant::now() + Duration::from_secs(10);
        while rt.state.toasts.is_empty() {
            rt.update(|s, _| {
                s.drain();
            });
            assert!(Instant::now() < deadline, "the archive never reported back");
            std::thread::sleep(Duration::from_millis(20));
        }
        let toast = rt.state.toasts.last().unwrap().clone();
        assert_eq!(
            toast.undo.as_ref().map(|undo| &undo.key),
            Some(&key),
            "the toast can undo it"
        );
        let first = rt.state.take_undo(None);
        assert!(first.is_some());
        assert!(rt.state.take_undo(None).is_none(), "an Undo is used once");
    }

    #[test]
    fn antigravity_conversations_rename() {
        let mut rt = demo();
        let key = rt
            .state
            .catalog
            .entries()
            .find(|entry| entry.meta.harness == Harness::Antigravity)
            .map(|entry| entry.key())
            .expect("an Antigravity conversation");
        assert!(rt.state.supports(&key, SessionOperation::Rename));
        assert!(!rt.state.supports(&key, SessionOperation::Duplicate));

        act(&mut rt, &key, "rename");
        answer_dialog(&mut rt, "Retry policy review");
        let done = outcome(&mut rt);
        assert!(done.title.starts_with("Renamed"), "{}", done.title);
        assert_eq!(
            live(&rt, Harness::Antigravity)[0].title(),
            Some("Retry policy review")
        );
    }

    #[test]
    fn antigravity_conversations_archive_with_their_sub_agents_and_undo() {
        use agent_history_lib::fixtures::antigravity::CHILD_ID;
        let mut rt = demo();
        let key = rt
            .state
            .catalog
            .entries()
            .find(|entry| entry.meta.harness == Harness::Antigravity)
            .map(|entry| entry.key())
            .expect("an Antigravity conversation");
        assert!(rt.state.supports(&key, SessionOperation::Archive));
        let menu = session_menu(&rt.state, &key).expect("menu");
        assert!(
            menu.find("open-elsewhere").is_none(),
            "an idle conversation"
        );

        act(&mut rt, &key, "archive");
        assert!(outcome(&mut rt).undo.is_some(), "the toast can undo it");
        assert!(live(&rt, Harness::Antigravity).is_empty());
        let archived = fresh(&rt).list_archived_sessions(Some(Harness::Antigravity));
        assert_eq!(archived.len(), 1, "{archived:?}");
        assert_eq!(archived[0].id, key.id);
        let child = rt
            .state
            .roots
            .gemini_home
            .join("antigravity-cli/annotations")
            .join(format!("{CHILD_ID}.pbtxt"));
        assert!(
            std::fs::read_to_string(child).is_ok_and(|text| text.starts_with("archived:true")),
            "its sub-agent conversation goes along"
        );

        rt.update(|s, _| crate::actions::undo(s, None));
        let restored = outcome(&mut rt);
        assert!(restored.title.starts_with("Restored"), "{}", restored.title);
        assert_eq!(live(&rt, Harness::Antigravity)[0].id, key.id);
    }

    #[test]
    fn menus_offer_star_and_remove_star() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        let title = |rt: &Runtime<App>| {
            session_menu(&rt.state, &key)
                .expect("menu")
                .find("star")
                .map(|item| item.title().to_string())
        };
        assert_eq!(title(&rt).as_deref(), Some("Star"));
        let chosen = key.clone();
        rt.update(move |s, tx| perform(s, &chosen, "star", tx));
        assert_eq!(title(&rt).as_deref(), Some("Remove star"));
    }

    fn press(rt: &mut Runtime<App>, key: rune::Key, mods: rune::Mods) {
        rt.key(rune::KeyEvent { key, mods });
        rt.frame(1.0 / 60.0);
    }

    fn typed(rt: &mut Runtime<App>, text: &str) {
        press(rt, rune::Key::Text(text.into()), rune::Mods::default());
    }

    fn cmd_backspace(rt: &mut Runtime<App>) {
        let mods = rune::Mods {
            cmd: true,
            logo: true,
            ..rune::Mods::default()
        };
        press(rt, rune::Key::Backspace, mods);
    }

    fn select(rt: &mut Runtime<App>, key: &SessionKey) {
        let chosen = key.clone();
        rt.update(move |s, _| s.select(chosen));
    }

    #[test]
    fn a_archives_the_selected_session_and_u_brings_it_back() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        select(&mut rt, &key);

        typed(&mut rt, "a");
        let archived = outcome(&mut rt);
        assert!(archived.undo.is_some(), "archiving by key offers Undo too");
        assert!(live(&rt, Harness::Codex).iter().all(|m| m.id != key.id));

        typed(&mut rt, "u");
        outcome(&mut rt);
        assert!(
            live(&rt, Harness::Codex).iter().any(|m| m.id == key.id),
            "U undoes the archive"
        );
    }

    #[test]
    fn cmd_backspace_follows_the_restored_session_and_focuses_its_draft() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        select(&mut rt, &key);
        cmd_backspace(&mut rt);
        outcome(&mut rt);

        rt.update(|s, _| s.reload_catalog_now());
        rt.update(|s, _| s.set_scope(SessionScope::Archive));
        rt.update(|s, _| s.reload_catalog_now());
        select(&mut rt, &key);
        cmd_backspace(&mut rt);
        assert_eq!(rt.state.selected.as_ref(), Some(&key));
        let restored = outcome(&mut rt);
        assert!(restored.title.starts_with("Restored"), "{}", restored.title);
        assert!(live(&rt, Harness::Codex).iter().any(|m| m.id == key.id));
        assert_eq!(rt.state.scope, SessionScope::Live);
        rt.update(|s, _| s.reload_catalog_now());
        assert_eq!(rt.state.selected.as_ref(), Some(&key));
        assert!(rt.state.selected_position().is_some());
        let open = rt.state.open.as_ref().unwrap();
        assert_eq!(open.key, key);
        assert!(!open.meta.archived);
        assert_eq!(rt.state.reveal_row, Some(key.row_key()));
        rt.frame(1.0 / 60.0);
        assert!(rt.presented(&key.row_key()).is_some());
        typed(&mut rt, "next");
        assert_eq!(rt.state.composers[&key].draft.text, "next");
    }

    #[test]
    fn restoring_a_different_row_reveals_it_in_a_collapsed_starred_group() {
        let mut rt = demo();
        let key = key_titled(&rt, "Retry billing client on 503");
        act(&mut rt, &key, "star");
        act(&mut rt, &key, "archive");
        outcome(&mut rt);
        let other = key_titled(&rt, "Fix flaky webhook signature test");
        act(&mut rt, &other, "archive");
        outcome(&mut rt);
        rt.update(|s, _| {
            s.collapsed.insert("starred".into());
            s.set_scope(SessionScope::Archive);
            s.reload_catalog_now();
        });
        select(&mut rt, &other);
        act(&mut rt, &key, "unarchive");
        let toast = outcome(&mut rt);
        assert_eq!(rt.state.scope, SessionScope::Live);
        rt.update(|s, _| s.reload_catalog_now());
        assert_eq!(rt.state.selected.as_ref(), Some(&key));
        assert_eq!(starred_keys(&rt), std::slice::from_ref(&key));
        assert_eq!(rt.state.reveal_row, Some(key.row_key()));

        rt.update(move |s, _| undo(s, Some(toast.id)));
        outcome(&mut rt);
        rt.update(|s, _| s.reload_catalog_now());
        assert_eq!(rt.state.scope, SessionScope::Live);
        assert!(rt.state.catalog.get(&key).is_none());
        assert_ne!(rt.state.selected.as_ref(), Some(&key));
    }

    #[test]
    fn session_keys_leave_text_fields_alone() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        select(&mut rt, &key);
        typed(&mut rt, "n");
        assert!(
            matches!(rt.state.dialog, Some(Dialog::Rename { .. })),
            "N opens Rename"
        );

        cmd_backspace(&mut rt);
        typed(&mut rt, "a");
        std::thread::sleep(Duration::from_millis(200));
        rt.update(|s, _| {
            s.drain();
        });
        assert!(rt.state.toasts.is_empty(), "nothing was archived");
        assert!(matches!(rt.state.dialog, Some(Dialog::Rename { .. })));
        assert!(live(&rt, Harness::Codex).iter().any(|m| m.id == key.id));
    }

    #[test]
    fn question_mark_opens_the_shortcut_sheet() {
        let mut rt = demo();
        typed(&mut rt, "?");
        assert!(matches!(rt.state.dialog, Some(Dialog::Shortcuts)));
    }

    #[test]
    fn menu_items_show_their_shortcuts() {
        let rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        let menu = session_menu(&rt.state, &key).expect("menu");
        let hint = |id: &str| {
            menu.find(id)
                .and_then(|item| item.key_equivalent_shortcut())
                .map(|shortcut| shortcut.to_string())
        };
        assert_eq!(hint("archive").as_deref(), Some("shift+super+a"));
        assert_eq!(hint("star").as_deref(), Some("alt+super+p"));
        assert_eq!(hint("rename").as_deref(), Some("alt+super+r"));
        assert_eq!(hint("copy-resume").as_deref(), Some("shift+super+c"));
    }

    #[test]
    fn clicking_the_directory_changes_where_the_same_codex_session_resumes() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        select(&mut rt, &key);
        rt.frame(1. / 60.);
        rt.settle_all();
        rt.frame(1. / 60.);
        let (x, y) = rt.find("footer-directory").unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1. / 60.);
        assert!(
            matches!(&rt.state.dialog, Some(Dialog::Repath { key: target, edit, .. })
            if target == &key && edit.text == "~/code/acme-api")
        );
        typed(&mut rt, "~/code/acme-api/services/billing");
        press(&mut rt, rune::Key::Enter, rune::Mods::default());
        outcome(&mut rt);
        rt.update(|s, _| s.reload_catalog_now());
        let open = rt.state.open.as_ref().unwrap();
        assert_eq!(open.key, key);
        let resume = rt.state.terminal_command(&open.meta).unwrap();
        assert!(resume.argv.contains(&key.id));
        assert_eq!(
            resume.working_directory,
            Some(
                rt.state
                    .demo
                    .as_ref()
                    .unwrap()
                    .path()
                    .join("code/acme-api/services/billing")
            )
        );
    }

    #[test]
    fn invalid_or_cancelled_directory_changes_leave_the_session_alone() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        let original = rt.state.catalog.get(&key).unwrap().meta.clone();
        let before = std::fs::read(&original.file).unwrap();
        act(&mut rt, &key, "repath");
        answer_dialog(&mut rt, "~/missing");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(rt.state.dialog, Some(Dialog::Repath { error: Some(_), .. })) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
            rt.update(|s, _| {
                s.drain();
            });
        }
        assert!(
            matches!(&rt.state.dialog, Some(Dialog::Repath { edit, .. }) if edit.text == "~/missing")
        );
        answer_dialog(&mut rt, "~/code/design-system");
        let Some(Dialog::Repath {
            checking: Some(id), ..
        }) = rt.state.dialog
        else {
            panic!()
        };
        rt.update(move |s, _| {
            s.dialog = None;
            finish_repath_check(s, id, Ok("/cancelled".into()));
            s.drain();
        });
        assert!(!rt
            .state
            .demo
            .as_ref()
            .unwrap()
            .path()
            .join("missing")
            .exists());
        assert_eq!(std::fs::read(&original.file).unwrap(), before);
    }

    #[test]
    fn claude_sessions_move_and_copy_to_codex() {
        let mut rt = demo();
        let key = key_titled(&rt, "Retry billing client on 503");
        assert_eq!(key.harness, Harness::Claude);
        let codex_before = live(&rt, Harness::Codex).len();
        let elsewhere = rt
            .state
            .demo
            .as_ref()
            .unwrap()
            .path()
            .join("code/design-system");
        let elsewhere = elsewhere.display().to_string();
        select(&mut rt, &key);
        let generation = rt.state.open.as_ref().unwrap().generation;
        let old = rt.state.catalog.get(&key).unwrap();
        let original = std::fs::read(&old.meta.file).unwrap();
        let project = old.project_key().into_owned();
        rt.update(move |s, _| s.filter_project(Some(project)));

        act(&mut rt, &key, "repath");
        answer_dialog(&mut rt, &elsewhere);
        outcome(&mut rt);
        rt.update(|s, _| s.reload_catalog_now());
        let open = rt.state.open.as_ref().unwrap();
        assert_eq!(open.key, key);
        assert!(rt.state.project_filter.is_none());
        assert!(rt.state.items().iter().any(|row| row.is_session(&key)));
        let backup_dir = rt
            .state
            .history()
            .data_dir()
            .join("backups/claude")
            .join(&key.id);
        let backup = std::fs::read_dir(backup_dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(std::fs::read(backup.path()).unwrap(), original);
        assert_eq!(open.meta.path.as_deref(), Some(elsewhere.as_str()));
        assert_ne!(
            open.generation, generation,
            "follow the relocated transcript"
        );
        assert!(open
            .meta
            .file
            .with_extension("")
            .join("subagents/agent-a91f.jsonl")
            .exists());
        act(
            &mut rt,
            &key,
            &format!("transfer:{}", Destination::Codex.setting()),
        );
        let copied = outcome(&mut rt);
        assert!(copied.title.contains("Codex"), "{}", copied.title);
        assert_eq!(live(&rt, Harness::Codex).len(), codex_before + 1);
    }

    #[test]
    fn copies_can_go_to_either_claude_history() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        let menu = session_menu_for_tests(&rt.state, &key);
        let offered: Vec<&str> = Destination::ALL
            .iter()
            .map(|d| d.setting())
            .filter(|setting| menu.find(&format!("transfer:{setting}")).is_some())
            .collect();
        assert_eq!(offered, ["claude", "claude-desktop", "droid"]);

        let folder = tempfile::tempdir().unwrap();
        let moved = folder.path().display().to_string();
        rt.update(move |s, _| {
            let entry = s.catalog.get_mut_for_tests(&key).unwrap();
            entry.meta.path = Some(moved);
        });
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        act(&mut rt, &key, "transfer:claude-desktop");
        let copied = outcome(&mut rt);
        assert_eq!(copied.title, "Copied to Claude Code (desktop app)");
        let new_id = copied
            .detail
            .as_deref()
            .and_then(|detail| detail.strip_prefix("New session "))
            .expect("demo copies are not handed to the real app")
            .to_string();
        rt.update(|s, _| s.load_now());
        assert!(
            rt.state
                .catalog
                .entries()
                .any(|entry| entry.meta.id == new_id && entry.meta.harness == Harness::Claude),
            "the copy is in Claude Code's history, where the app takes it from"
        );
    }

    #[test]
    fn exports_write_an_html_file() {
        let mut rt = demo();
        let key = key_titled(&rt, "Retry billing client on 503");

        act(&mut rt, &key, "export");

        let toast = rt
            .state
            .toasts
            .last()
            .cloned()
            .expect("export reports at once");
        assert!(!toast.failed, "{:?}", toast.detail);
        let file = std::path::PathBuf::from(toast.detail.expect("the exported file"));
        let html = std::fs::read_to_string(&file).unwrap();
        assert!(
            html.contains("Retry billing client"),
            "the export carries the title"
        );
    }

    #[test]
    fn renaming_an_in_progress_session_queues_until_turns_settle() {
        use crate::runner::Update;

        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        let original = live(&rt, Harness::Codex)
            .into_iter()
            .find(|m| m.id == key.id)
            .unwrap()
            .title()
            .unwrap()
            .to_string();
        select(&mut rt, &key);
        rt.update({
            let key = key.clone();
            move |s, _| {
                let c = s.composers.get_mut(&key).unwrap();
                c.generation = 1;
                c.cancel = Some(tokio::sync::watch::channel(false).0);
                c.record.queue.push_back(crate::workspace::Draft {
                    text: "second turn".into(),
                    ..Default::default()
                });
            }
        });

        let menu = session_menu_for_tests(&rt.state, &key);
        assert_eq!(menu.find("rename").map(|i| i.is_enabled()), Some(true));
        for blocked in ["archive", "duplicate", "repath"] {
            assert_eq!(menu.find(blocked).map(|i| i.is_enabled()), Some(false));
        }

        press(
            &mut rt,
            rune::Key::Command('r'),
            rune::Mods {
                cmd: true,
                alt: true,
                ..Default::default()
            },
        );
        assert!(matches!(rt.state.dialog, Some(Dialog::Rename { .. })));
        assert!(rt.state.rename_waits(&key));

        answer_dialog(&mut rt, "Queued during turn");
        assert_eq!(
            rt.state.toasts.last().map(|t| t.title.as_str()),
            Some("Rename queued")
        );
        assert_eq!(rt.state.pending_rename(&key), Some("Queued during turn"));
        assert_eq!(
            rt.state.catalog.get(&key).map(|e| e.title.as_str()),
            Some("Queued during turn")
        );
        assert_eq!(
            live(&rt, Harness::Codex)
                .into_iter()
                .find(|m| m.id == key.id)
                .unwrap()
                .title(),
            Some(original.as_str()),
            "disk stays untouched while the turn is running"
        );

        act(&mut rt, &key, "rename");
        let prefill = match &rt.state.dialog {
            Some(Dialog::Rename { edit, .. }) => edit.text.clone(),
            _ => panic!("expected rename dialog"),
        };
        assert_eq!(prefill, "Queued during turn");
        answer_dialog(&mut rt, "Settled webhook title");
        assert_eq!(rt.state.pending_rename(&key), Some("Settled webhook title"));

        rt.update({
            let key = key.clone();
            move |s, _| {
                assert!(s.turn_update(key.clone(), 1, Update::Finished(Ok(()))));
                assert!(s.running(&key), "queued turn started right away");
                assert_eq!(s.pending_rename(&key), Some("Settled webhook title"));
                let gen2 = s.composers[&key].generation;
                assert!(s.turn_update(key, gen2, Update::Finished(Ok(()))));
            }
        });

        let done = outcome(&mut rt);
        assert_eq!(done.title, "Renamed to “Settled webhook title”");
        assert_eq!(rt.state.pending_rename(&key), None);
        let renamed = live(&rt, Harness::Codex)
            .into_iter()
            .find(|m| m.id == key.id)
            .unwrap();
        assert_eq!(renamed.title(), Some("Settled webhook title"));
    }

    #[test]
    fn renaming_a_newly_created_session_persists_and_applies_on_promotion() {
        use crate::runner::Update;

        let mut rt = demo();
        let target = key_titled(&rt, "Fix flaky webhook signature test");
        select(&mut rt, &target);

        rt.update(|s, _| {
            s.open_new();
            s.start_new();
        });
        let local = rt.state.selected.clone().unwrap();
        assert!(rt.state.work.local(&local));
        assert!(rt.state.supports(&local, SessionOperation::Rename));
        assert_eq!(
            session_menu_for_tests(&rt.state, &local)
                .find("rename")
                .map(|i| i.is_enabled()),
            Some(true)
        );

        act(&mut rt, &local, "rename");
        match &rt.state.dialog {
            Some(Dialog::Rename { edit, .. }) => assert_eq!(edit.text, ""),
            _ => panic!("expected rename dialog for new session"),
        }
        answer_dialog(&mut rt, "Draft feature work");
        assert_eq!(rt.state.pending_rename(&local), Some("Draft feature work"));
        assert_eq!(
            rt.state.catalog.get(&local).map(|e| e.title.as_str()),
            Some("Draft feature work")
        );
        rt.state.work.flush().unwrap();
        let restored =
            crate::workspace::Workspace::load(&rt.state.roots.data_dir, rt.state.workers.outbox());
        assert_eq!(
            restored.records[&local.row_key()].pending_rename.as_deref(),
            Some("Draft feature work")
        );

        rt.update({
            let local = local.clone();
            let target = target.clone();
            move |s, _| {
                let c = s.composers.get_mut(&local).unwrap();
                c.generation = 1;
                c.cancel = Some(tokio::sync::watch::channel(false).0);
                assert!(s.turn_update(local.clone(), 1, Update::Bound(target.id.clone())));
                assert!(s.turn_update(local, 1, Update::Finished(Ok(()))));
            }
        });
        // Dialog opened on the local draft follows promotion to the native key.
        act(&mut rt, &local, "rename");
        rt.update(|s, _| s.reload_catalog_now());
        assert!(!rt.state.work.local(&local));
        assert!(matches!(
            &rt.state.dialog,
            Some(Dialog::Rename { key, .. }) if key == &target
        ));
        assert_eq!(
            rt.state.catalog.get(&target).map(|e| e.title.as_str()),
            Some("Draft feature work")
        );

        let done = outcome(&mut rt);
        assert_eq!(done.title, "Renamed to “Draft feature work”");
        assert_eq!(rt.state.pending_rename(&target), None);
        let renamed = live(&rt, Harness::Codex)
            .into_iter()
            .find(|m| m.id == target.id)
            .unwrap();
        assert_eq!(renamed.title(), Some("Draft feature work"));
    }

    #[test]
    fn queued_rename_retries_after_external_run_and_transient_lock() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        select(&mut rt, &key);

        let lock = rt
            .state
            .roots
            .codex_home
            .join("thread-writer-locks")
            .join(format!("{}.lock", key.id));
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let held = std::fs::File::create(&lock).unwrap();
        fs2::FileExt::lock_exclusive(&held).unwrap();

        rt.update({
            let key = key.clone();
            move |s, _| {
                s.blockers
                    .insert(key, Some(agent_history_lib::Blocker::RunningIn("Codex")));
            }
        });
        assert_eq!(
            session_menu_for_tests(&rt.state, &key)
                .find("rename")
                .map(|i| i.is_enabled()),
            Some(true)
        );
        act(&mut rt, &key, "rename");
        answer_dialog(&mut rt, "After external run");
        assert_eq!(rt.state.pending_rename(&key), Some("After external run"));

        // Clear the cached blocker while the OS lock is still held: the worker
        // hits a retryable lock error and keeps the rename queued without failing.
        rt.update({
            let key = key.clone();
            move |s, _| {
                s.blockers.insert(key, None);
                s.drain_pending_renames();
            }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while rt.state.renaming.contains_key(&key) {
            rt.update(|s, _| {
                s.drain();
            });
            assert!(Instant::now() < deadline, "rename worker never finished");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(rt.state.pending_rename(&key), Some("After external run"));
        assert!(rt.state.toasts.iter().all(|t| !t.failed));

        // Releasing the OS lock and advancing past the retry delay completes it.
        drop(held);
        rt.update({
            let key = key.clone();
            move |s, _| {
                s.blockers.insert(key, None);
                s.tick(s.clock + 3.0);
            }
        });
        let done = outcome(&mut rt);
        assert_eq!(done.title, "Renamed to “After external run”");
        assert_eq!(rt.state.pending_rename(&key), None);
        let renamed = live(&rt, Harness::Codex)
            .into_iter()
            .find(|m| m.id == key.id)
            .unwrap();
        assert_eq!(renamed.title(), Some("After external run"));
    }

    #[test]
    fn renaming_again_while_a_rename_is_in_flight_applies_the_latest_name() {
        let mut rt = demo();
        let key = key_titled(&rt, "Fix flaky webhook signature test");
        select(&mut rt, &key);

        rt.update({
            let key = key.clone();
            move |s, _| {
                s.renaming.insert(key.clone(), "First name".into());
                s.request_rename(&key, "Final name");
                assert_eq!(s.pending_rename(&key), Some("Final name"));
                assert_eq!(
                    s.catalog.get(&key).map(|e| e.title.as_str()),
                    Some("Final name")
                );
                let _ = s
                    .workers
                    .outbox()
                    .send(crate::workers::Message::RenameDone {
                        key,
                        name: "First name".into(),
                        queued: true,
                        silent: false,
                        result: Ok(()),
                    });
                s.drain();
            }
        });
        assert!(
            rt.state
                .toasts
                .iter()
                .all(|t| !t.title.contains("First name")),
            "stale completion should not announce the superseded name"
        );

        let done = outcome(&mut rt);
        assert_eq!(done.title, "Renamed to “Final name”");
        assert_eq!(rt.state.pending_rename(&key), None);
        let renamed = live(&rt, Harness::Codex)
            .into_iter()
            .find(|m| m.id == key.id)
            .unwrap();
        assert_eq!(renamed.title(), Some("Final name"));
    }
}
