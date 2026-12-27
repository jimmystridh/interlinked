//! Local actions available from the unmodified T3 composer. Never put these in
//! a provider's history, queue, or draft.
use super::{bridge::Pending, tunnel, Desktop};
use crate::{
    catalog::SessionKey,
    runner::{Prompt, QuestionOption},
    state::App,
};
use agent_history_lib::{Part, Role};
use anyhow::{ensure, Context, Result};
use interlinked_host::rewind::{Preview, Request};
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

const HELP: &str = "Command help";
const READ: &str = "Continue reading";
const RESUME: &str = "Resume desktop session";
const REVIEW: &str = "Review rewind";
const DRAFT: &str = "Show shared draft";
const CLOSE: &str = "Close";
const RESTORE: &str = "Restore files";
const CANCEL: &str = "Keep current files";

#[derive(Clone)]
pub(super) struct Notice {
    pub message: String,
    pub prompt: String,
    pub reply: String,
    pub at: i64,
}

struct Review {
    id: String,
    path: String,
    turn: String,
    revision: String,
    question: String,
    created: std::time::Instant,
}

struct Action {
    notice: Notice,
    menu: Option<Pending>,
    review: Option<Review>,
    busy: bool,
}

#[derive(Default)]
pub(super) struct Controls(HashMap<String, Action>);

impl Controls {
    pub fn notice(&self, id: &str) -> Option<Notice> {
        Some(self.0.get(id)?.notice.clone())
    }

    pub fn question(&self, id: &str) -> Option<Pending> {
        let a = self.0.get(id)?;
        if let Some(menu) = &a.menu {
            return Some(menu.clone());
        }
        let r = a.review.as_ref()?;
        Some(Pending {
            id: r.id.clone(),
            title: "Rewind files".into(),
            detail: r.question.clone(),
            prompt: Prompt::Question {
                id: "rewind".into(),
                secret: false,
                options: vec![
                    QuestionOption {
                        label: CANCEL.into(),
                        description: "Cancel without making changes.".into(),
                    },
                    QuestionOption {
                        label: RESTORE.into(),
                        description: "Back up current files and restore the reviewed checkpoint."
                            .into(),
                    },
                ],
            },
        })
    }

    fn set(&mut self, id: &str, notice: Notice, busy: bool) -> Result<()> {
        if self.0.len() >= 64 && !self.0.contains_key(id) {
            let oldest = self
                .0
                .iter()
                .filter(|(_, a)| !a.busy && a.review.is_none())
                .min_by_key(|(_, a)| a.notice.at)
                .map(|(id, _)| id.clone())
                .context("Finish a pending rewind first")?;
            self.0.remove(&oldest);
        }
        self.0.insert(
            id.into(),
            Action {
                notice,
                busy,
                menu: None,
                review: None,
            },
        );
        Ok(())
    }
}

pub(super) fn forked(app: &mut App, id: &str, message: &str, text: &str) -> Result<()> {
    let notice=Notice{message:message.into(),prompt:text.into(),reply:"Fork ready. Open the new Fork conversation in Threads. The original conversation is unchanged.".into(),at:app.now_ms()};
    app.remote.controls.set(id, notice, false)
}

fn action_allowed(app: &App, key: &SessionKey) -> Result<()> {
    ensure!(
        app.remote.source,
        "Enable phone files and Git before rewinding."
    );
    ensure!(
        !app.work.local(key) && app.pairs.pair(key).is_none(),
        "Rewind needs an unlinked, saved session."
    );
    ensure!(
        !app.running(key)
            && app.blocker(key).is_none()
            && app.owner(key).is_none()
            && app.computers.transferring.is_none()
            && app
                .work
                .records
                .get(&key.row_key())
                .is_none_or(|r| r.queue.is_empty() && r.active.is_none() && r.job.is_none()),
        "Stop the turn, close other sessions and clear the queue first."
    );
    Ok(())
}

const COMMANDS: &[(&str, &str)] = &[
    ("!help", "List commands or try `!help fork` for one command."),
    ("!actions", "Open the menu of available actions."),
    ("!fork", "Branch from the latest reply. Use `!fork 2` for the previous reply, up to 100 prompts back. The original stays intact."),
    ("!fresh", "Send `!fresh your message` to start a clean agent session. Earlier messages stay visible."),
    ("!draft", "Read your shared draft. Save with `!draft your text` or remove it with `!draft clear`. Saving sends nothing to the agent."),
    ("!read", "Open this conversation at your saved position. Scroll in the reader to save your place."),
    ("!resume", "Continue the last shared conversation you read on the desktop."),
    ("!preview", "Use `!preview 3000` to open a server on the session computer. Substitute your port."),
    ("!rewind", "Review files before restoring them. Use `!rewind 2` for the previous prompt, up to 20 prompts back. Restoring requires confirmation."),
];

pub(super) fn is_control(text: &str) -> bool {
    text.split_whitespace()
        .next()
        .is_some_and(|word| COMMANDS.iter().any(|(name, _)| word == *name))
}

fn help(app: &App, topic: Option<&str>) -> String {
    let selected = topic.and_then(|word| {
        let word = word.strip_prefix('!').unwrap_or(word);
        COMMANDS
            .iter()
            .find(|(name, _)| name[1..].eq_ignore_ascii_case(word))
    });
    let mut reply = match (topic, selected) {
        (None, _) => "**Interlinked commands**".to_owned(),
        (_, Some(_)) => "**Command help**".to_owned(),
        _ => "**Unknown command**\n\nChoose one of these commands.".to_owned(),
    };
    for &(name, description) in selected.map_or(COMMANDS, std::slice::from_ref) {
        reply.push_str(&format!("\n\n`{name}` — {description}"));
        let access = match name {
            "!preview" => Some(("Phone terminal", app.remote.terminal)),
            "!rewind" => Some(("Phone files and Git", app.remote.source)),
            _ => None,
        };
        if let Some((permission, enabled)) = access {
            let status = if enabled { "on" } else { "off" };
            reply.push_str(&format!(" Requires **{permission}** ({status} here)."));
        }
    }
    reply
}

pub(super) fn dispatch(
    app: &mut App,
    key: &SessionKey,
    id: &str,
    kind: &str,
    cmd: &Value,
) -> Result<bool> {
    if kind == "runtime-request.respond"
        && cmd["requestId"]
            .as_str()
            .is_some_and(|id| id.starts_with("actions-"))
    {
        let a = app.remote.controls.0.get(id).context("Menu closed")?;
        ensure!(
            a.menu.as_ref().is_some_and(|m| m.id == cmd["requestId"]),
            "Menu expired"
        );
        let v = &cmd["answers"]["actions"];
        let selected = v
            .as_str()
            .or_else(|| v.as_array().filter(|a| a.len() == 1)?.first()?.as_str());
        let next = match selected {
            Some(HELP) => "!help".to_owned(),
            Some(READ) => "!read".to_owned(),
            Some(RESUME) => "!resume".to_owned(),
            Some(REVIEW) => "!rewind".to_owned(),
            Some(DRAFT) => "!draft".to_owned(),
            Some(CLOSE) | None => {
                app.remote.controls.0.remove(id);
                return Ok(true);
            }
            Some(port) => format!(
                "!preview {}",
                port.trim()
                    .trim_start_matches("Preview port ")
                    .parse::<u16>()
                    .context("Enter a server port number")?
            ),
        };
        let request = serde_json::json!({"messageId":a.notice.message,"text":next});
        return dispatch(app, key, id, "message.dispatch", &request);
    }
    let answer = kind == "runtime-request.respond"
        && cmd["requestId"]
            .as_str()
            .is_some_and(|s| s.starts_with("rewind-"));
    let prompt = cmd["text"].as_str().unwrap_or_default().trim();
    let mut parts = prompt.split_whitespace();
    let action = parts.next().unwrap_or_default();
    let args: Vec<_> = parts.collect();
    if kind == "message.dispatch" {
        if let Some(action) = app.remote.controls.0.get_mut(id) {
            if action
                .review
                .as_ref()
                .is_some_and(|r| r.created.elapsed().as_secs() > 300)
            {
                action.review = None;
            }
        }
    }
    if !answer && (kind != "message.dispatch" || !is_control(prompt)) {
        if kind == "message.dispatch" {
            ensure!(
                !app.remote
                    .controls
                    .0
                    .get(id)
                    .is_some_and(|a| a.busy || a.review.is_some()),
                "Finish or cancel the pending rewind first."
            );
            app.remote.controls.0.remove(id);
        }
        return Ok(false);
    }
    let previous = app.remote.controls.0.get(id);
    ensure!(
        !previous.is_some_and(|a| a.busy),
        "Wait for the current action to finish."
    );
    let mut notice = if answer {
        let old = previous.context("Review expired")?;
        ensure!(
            old.review
                .as_ref()
                .is_some_and(|r| cmd["requestId"] == r.id),
            "Review expired"
        );
        old.notice.clone()
    } else {
        ensure!(
            cmd["attachments"].as_array().is_none_or(Vec::is_empty)
                && cmd["context"].is_null()
                && prompt.len() <= if action == "!draft" { 128 * 1024 } else { 256 },
            "Use a text-only action."
        );
        ensure!(
            !previous.is_some_and(|a| a.review.is_some()),
            "Finish or cancel the pending rewind first."
        );
        Notice {
            message: cmd["messageId"]
                .as_str()
                .context("Missing message ID")?
                .into(),
            prompt: prompt.into(),
            reply: String::new(),
            at: app.now_ms(),
        }
    };
    if !answer && action == "!help" {
        notice.reply = help(app, args.first().copied());
        app.remote.controls.set(id, notice, false)?;
        return Ok(true);
    }
    if !answer && action == "!actions" {
        let mut options = vec![
            (READ, "Open this conversation at your saved position."),
            (RESUME, "Open the conversation last read on the desktop."),
            (DRAFT, "View your saved text without sending it."),
        ];
        if app.remote.terminal {
            options.push((
                "Preview port 3000",
                "Open a local server, or enter another port number.",
            ));
            options.push(("Preview port 5173", "Open a Vite development server."));
        }
        if app.remote.source {
            options.push((REVIEW, "Review the last change before restoring any files."))
        }
        options.push((HELP, "See all commands, examples and permissions."));
        options.push((CLOSE, "Return to the conversation."));
        notice.reply =
            "Choose an action or send `!help` for every command, including `!fork` and `!fresh`."
                .into();
        let menu = Pending {
            id: format!("actions-{}", Uuid::new_v4()),
            title: "Interlinked".into(),
            detail: if app.remote.terminal {
                "Choose an action or enter a preview port."
            } else {
                "Choose an action."
            }
            .into(),
            prompt: Prompt::Question {
                id: "actions".into(),
                secret: false,
                options: options
                    .into_iter()
                    .map(|(label, description)| QuestionOption {
                        label: label.into(),
                        description: description.into(),
                    })
                    .collect(),
            },
        };
        app.remote.controls.set(id, notice, false)?;
        app.remote.controls.0.get_mut(id).unwrap().menu = Some(menu);
        return Ok(true);
    }
    if !answer && action == "!draft" {
        app.ensure_composer(key);
        let c = app.composers.get_mut(key).context("Session unavailable")?;
        let text = prompt[action.len()..].trim();
        if text.is_empty() {
            notice.reply = if c.draft.text.is_empty() {
                "No shared draft. Send `!draft your text` to save one.".into()
            } else {
                format!(
                    "Shared draft\n\n    {}\n\nSend `!draft clear` to remove it.",
                    c.draft.text.replace('\n', "\n    ")
                )
            };
        } else {
            ensure!(
                c.record.draft.files.is_empty() && c.record.draft.skills.is_empty(),
                "Finish your attached draft on the desktop first"
            );
            let clear = text == "clear";
            c.draft = rune::TextEdit::new(if clear { "" } else { text });
            app.save_draft(key);
            app.live.sync_soon();
            notice.prompt = "!draft".into();
            notice.reply = if clear {
                "Shared draft cleared."
            } else {
                "Saved without sending. Use !draft to read it."
            }
            .into();
        }
        app.remote.controls.set(id, notice, false)?;
        return Ok(true);
    }
    ensure!(
        answer || !matches!(action, "!fork" | "!fresh"),
        "Send this action as plain text in an existing session."
    );
    let entry = app.catalog.live().get(key).context("Session unavailable")?;
    let path = entry.meta.path.clone().context("No session folder")?;
    if !answer && action == "!preview" {
        ensure!(
            app.remote.terminal,
            "Allow phone terminal in T3 Remote to preview local servers."
        );
        let port = args
            .first()
            .and_then(|v| v.parse::<u16>().ok())
            .context("Use !preview 3000 with your server port.")?;
        let addr = app.remote.address.context("No preview server")?;
        ensure!(
            args.len() == 1 && tunnel::allowed(port, addr.port()) && port != super::PORT,
            "Choose a development server port."
        );
        let (target, name) = if let Some(route) = app.session_route(key)? {
            (
                app.remote.previews.alias(route.host.id, port)?,
                route.host.destination,
            )
        } else {
            (port, "localhost".to_string())
        };
        notice.reply = format!("[Open {name}:{port}](http://localhost:{target}/)");
        app.remote.controls.set(id, notice, false)?;
        return Ok(true);
    }
    if !answer && matches!(action, "!resume" | "!read") {
        ensure!(
            args.is_empty(),
            "Use !read for this session or !resume for the most recent session from the desktop."
        );
        notice.reply = super::reader::link(app, key, action == "!resume")?;
        app.remote.controls.set(id, notice, false)?;
        return Ok(true);
    }
    let confirmed = if answer {
        let value = &cmd["answers"]["rewind"];
        let text = value
            .as_str()
            .or_else(|| value.as_array().filter(|a| a.len() == 1)?.first()?.as_str());
        if text == Some(CANCEL) || matches!(cmd["decision"].as_str(), Some("cancel" | "decline")) {
            notice.reply = "Kept the current files.".into();
            app.remote.controls.set(id, notice, false)?;
            return Ok(true);
        }
        ensure!(
            text == Some(RESTORE),
            "Choose Restore files or Keep current files."
        );
        let r = previous
            .and_then(|a| a.review.as_ref())
            .context("No pending review")?;
        if r.created.elapsed().as_secs() > 300 || path != r.path {
            notice.reply = "Review expired. Send !rewind again to review the current files.".into();
            app.remote.controls.set(id, notice, false)?;
            return Ok(true);
        }
        Some((r.turn.clone(), r.revision.clone()))
    } else {
        None
    };
    action_allowed(app, key)?;
    let back = if answer || args.is_empty() {
        1
    } else {
        args[0].parse::<usize>().unwrap_or(0)
    };
    ensure!(
        args.len() <= 1 && (1..=20).contains(&back),
        "Use !rewind or !rewind 2 for the previous prompt, up to 20."
    );
    let route = app.session_route(key)?;
    let (native, cwd) = match &route {
        Some(r) => (r.native_key(key)?, r.cwd.clone()),
        None => (key.clone(), path.clone()),
    };
    let meta = entry.meta.clone();
    let history = app.workers.history.clone();
    let desktop = Desktop {
        out: app.workers.outbox(),
        run: app.remote.run.context("Disconnected")?,
    };
    let id = id.to_owned();
    notice.reply = if answer {
        "Restoring reviewed files…"
    } else {
        "Checking the worktree…"
    }
    .into();
    app.remote.controls.set(&id, notice, true)?;
    std::thread::spawn(move || {
        let run = || -> Result<(Preview, String, String)> {
            let (turn, label, confirm) = if let Some((turn, revision)) = confirmed {
                (turn, String::new(), Some(revision))
            } else {
                let t = if let Some(r) = &route {
                    r.read()?
                } else {
                    std::sync::Arc::new(crate::handoff::read(&history, &meta, None)?)
                };
                let prompt = t
                    .turns
                    .iter()
                    .rev()
                    .filter(|t| t.role == Role::User)
                    .nth(back - 1)
                    .context("No such prompt")?;
                let label = prompt
                    .parts
                    .iter()
                    .find_map(|p| match p {
                        Part::Text { text, .. } => Some(crate::catalog::single_line(text, 100)),
                        _ => None,
                    })
                    .unwrap_or_default();
                (prompt.key.clone(), label, None)
            };
            let req = Request {
                key: native,
                cwd,
                turn: turn.clone(),
                confirm,
            };
            Ok((
                crate::rewind::fetch(&history, route.as_ref(), req)?,
                turn,
                label,
            ))
        };
        let result = run();
        desktop.post(move |app| {
            if let Some(action) = app.remote.controls.0.get_mut(&id) {
                finish(action, path, result);
            }
            true
        });
    });
    Ok(true)
}

fn finish(action: &mut Action, path: String, result: Result<(Preview, String, String)>) {
    action.busy = false;
    action.notice.reply = match result {
        Err(e) => format!("Rewind stopped. {e}"),
        Ok((p, turn, label)) => {
            if let Some(backup) = p.backup {
                format!(
                    "Restored {} files. Backup saved on the session computer at `{}`.",
                    p.files.len(),
                    backup.display()
                )
            } else if p.files.is_empty() {
                "No files would change.".into()
            } else if p.files.len() > 100 || p.files.iter().map(String::len).sum::<usize>() > 6000 {
                "Too many changes to review on the phone. Review on the Mac.".into()
            } else {
                let question = format!(
                    "Restore files to before “{label}”? The conversation will stay intact.\n\n{}",
                    p.files.join("\n")
                );
                action.review = Some(Review {
                    id: format!("rewind-{}", Uuid::new_v4()),
                    path,
                    turn,
                    revision: p.revision,
                    question,
                    created: std::time::Instant::now(),
                });
                "Review all changes before restoring. This review expires in five minutes.".into()
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn help_covers_every_control_and_uses_the_current_grants() {
        let mut app = crate::demo_app(false);
        let guide = help(&app, None);
        for (command, _) in COMMANDS {
            assert!(is_control(command));
            assert!(guide.contains(&format!("`{command}`")));
            assert!(help(&app, Some(command)).contains(&format!("`{command}`")));
        }
        assert!(guide.contains("**Phone terminal** (off here)"));
        assert!(guide.contains("**Phone files and Git** (off here)"));
        assert!(help(&app, Some("unknown")).contains("`!actions`"));
        app.remote.terminal = true;
        app.remote.source = true;
        let preview = help(&app, Some("preview"));
        assert!(preview.contains("**Phone terminal** (on here)"));
        assert!(!preview.contains("!rewind"));
        assert!(help(&app, Some("!rewind")).contains("**Phone files and Git** (on here)"));
    }

    #[test]
    fn only_a_current_explicit_mobile_confirmation_can_restore_files() {
        let mut app = crate::demo_app(false);
        let key = app.selected.clone().unwrap();
        let thread = super::super::bridge::thread_id(&app, &key);
        let path = app.selected_entry().unwrap().meta.path.clone().unwrap();
        let mut action = Action {
            menu: None,
            notice: Notice {
                message: "review".into(),
                prompt: "!rewind".into(),
                reply: String::new(),
                at: app.now_ms(),
            },
            review: None,
            busy: true,
        };
        finish(
            &mut action,
            path,
            Ok((
                Preview {
                    revision: "hash".into(),
                    files: vec!["Restore  example.txt".into()],
                    backup: None,
                },
                "turn".into(),
                "Example".into(),
            )),
        );
        app.remote.controls.0.insert(thread.clone(), action);
        let question = app.remote.controls.question(&thread).unwrap();
        assert!(question.detail.contains("Restore  example.txt"));
        let answer = |app: &mut App, request: &str, choice: &str| {
            dispatch(
                app,
                &key,
                &thread,
                "runtime-request.respond",
                &json!({"requestId":request,"answers":{"rewind":choice}}),
            )
        };
        assert!(answer(&mut app, "rewind-stale", RESTORE).is_err());
        assert!(answer(&mut app, &question.id, "yes").is_err());
        assert!(answer(&mut app, &question.id, RESTORE).is_err());
        assert!(answer(&mut app, &question.id, CANCEL).unwrap());
        assert!(app.remote.controls.question(&thread).is_none());
        assert!(answer(&mut app, &question.id, RESTORE).is_err());
    }
}
