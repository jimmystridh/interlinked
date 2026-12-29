//! Restoring files to before an earlier prompt. A phone sees every change first and confirms it.
use super::{bridge::Pending, Desktop};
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
const REVIEW_SECONDS: u64 = 300;

#[derive(Clone)]
pub(super) struct Notice {
    pub message: String,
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

impl Review {
    fn expired(&self) -> bool {
        self.created.elapsed().as_secs() > REVIEW_SECONDS
    }
}

struct Action {
    notice: Notice,
    review: Option<Review>,
    busy: bool,
}

#[derive(Default)]
pub(super) struct Rewinds(HashMap<String, Action>);

impl Rewinds {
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
                multi: false,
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

    /// Clears a finished rewind's notice. An unanswered one must be settled first.
    pub fn dismiss(&mut self, id: &str) -> Result<()> {
        ensure!(
            !self
                .0
                .get(id)
                .is_some_and(|a| a.busy || a.review.as_ref().is_some_and(|r| !r.expired())),
            "Finish or cancel the pending rewind first."
        );
        self.0.remove(id);
        Ok(())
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
        "Allow Files and Git for this phone in Settings → Phones on the host."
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

pub(super) fn is_answer(cmd: &Value) -> bool {
    cmd["requestId"]
        .as_str()
        .is_some_and(|id| id.starts_with("rewind-"))
}

/// Starts a review of what a rewind would change.
pub(super) fn review(app: &mut App, key: &SessionKey, id: &str, cmd: &Value) -> Result<()> {
    app.remote.rewinds.dismiss(id)?;
    let back = cmd["back"].as_u64().unwrap_or(1) as usize;
    ensure!(
        (1..=20).contains(&back),
        "Rewind to one of the last 20 prompts."
    );
    start(app, key, id, back, None)
}

/// Restores the reviewed files, or keeps the current ones.
pub(super) fn answer(app: &mut App, key: &SessionKey, id: &str, cmd: &Value) -> Result<()> {
    let actions = app.remote.rewinds.0.get(id);
    let review = actions
        .and_then(|a| a.review.as_ref())
        .filter(|r| cmd["requestId"] == r.id)
        .context("Review expired")?;
    let expired = review.expired();
    let path = review.path.clone();
    let confirmed = (review.turn.clone(), review.revision.clone());
    let value = &cmd["answers"]["rewind"];
    let text = value
        .as_str()
        .or_else(|| value.as_array().filter(|a| a.len() == 1)?.first()?.as_str());
    let settle = |app: &mut App, message: &str| {
        let notice = Notice {
            message: message.into(),
            at: app.now_ms(),
        };
        app.remote.rewinds.set(id, notice, false)
    };
    if text == Some(CANCEL) || matches!(cmd["decision"].as_str(), Some("cancel" | "decline")) {
        return settle(app, "Kept the current files.");
    }
    ensure!(
        text == Some(RESTORE),
        "Choose Restore files or Keep current files."
    );
    let entry = app.catalog.live().get(key).context("Session unavailable")?;
    if expired || entry.meta.path.as_ref() != Some(&path) {
        return settle(
            app,
            "Review expired. Rewind again to review the current files.",
        );
    }
    start(app, key, id, 1, Some(confirmed))
}

fn start(
    app: &mut App,
    key: &SessionKey,
    id: &str,
    back: usize,
    confirmed: Option<(String, String)>,
) -> Result<()> {
    action_allowed(app, key)?;
    let entry = app.catalog.live().get(key).context("Session unavailable")?;
    let path = entry.meta.path.clone().context("No session folder")?;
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
        access: None,
    };
    let id = id.to_owned();
    let notice = Notice {
        message: if confirmed.is_some() {
            "Restoring reviewed files…"
        } else {
            "Checking the worktree…"
        }
        .into(),
        at: app.now_ms(),
    };
    app.remote.rewinds.set(&id, notice, true)?;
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
            if let Some(action) = app.remote.rewinds.0.get_mut(&id) {
                finish(action, path, result);
            }
            app.remote.notify(false);
            true
        });
    });
    Ok(())
}

fn finish(action: &mut Action, path: String, result: Result<(Preview, String, String)>) {
    action.busy = false;
    action.notice.message = match result {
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
                "Too many changes to review on a phone. Review them on the host.".into()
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
    fn only_a_current_explicit_phone_confirmation_can_restore_files() {
        let mut app = crate::demo_app(false);
        let key = app.selected.clone().unwrap();
        let thread = super::super::bridge::thread_id(&app, &key);
        let path = app.selected_entry().unwrap().meta.path.clone().unwrap();
        let mut action = Action {
            notice: Notice {
                message: String::new(),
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
        app.remote.rewinds.0.insert(thread.clone(), action);
        let question = app.remote.rewinds.question(&thread).unwrap();
        assert!(question.detail.contains("Restore  example.txt"));
        let answer = |app: &mut App, request: &str, choice: &str| {
            let reply = json!({"requestId":request,"answers":{"rewind":choice}});
            super::answer(app, &key, &thread, &reply)
        };
        assert!(answer(&mut app, "rewind-stale", RESTORE).is_err());
        assert!(answer(&mut app, &question.id, "yes").is_err());
        assert!(answer(&mut app, &question.id, RESTORE).is_err());
        assert!(app.remote.rewinds.dismiss(&thread).is_err());
        answer(&mut app, &question.id, CANCEL).unwrap();
        assert!(app.remote.rewinds.question(&thread).is_none());
        assert!(answer(&mut app, &question.id, RESTORE).is_err());
    }
}
