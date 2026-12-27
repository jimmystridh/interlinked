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
        let r = self.0.get(id)?.review.as_ref()?;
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
                review: None,
            },
        );
        Ok(())
    }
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

pub(super) fn is_control(text: &str) -> bool {
    matches!(
        text.split_whitespace().next(),
        Some("!rewind" | "!preview" | "!read" | "!resume")
    )
}

pub(super) fn dispatch(
    app: &mut App,
    key: &SessionKey,
    id: &str,
    kind: &str,
    cmd: &Value,
) -> Result<bool> {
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
                && prompt.len() <= 256,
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
    fn only_a_current_explicit_mobile_confirmation_can_restore_files() {
        let mut app = crate::demo_app(false);
        let key = app.selected.clone().unwrap();
        let thread = super::super::bridge::thread_id(&app, &key);
        let path = app.selected_entry().unwrap().meta.path.clone().unwrap();
        let mut action = Action {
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
