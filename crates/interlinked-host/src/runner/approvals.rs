use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use codex_sdk_rs::{
    ApprovalDecision, ApprovalRequest, ApprovalResponse, ElicitationAction, PermissionGrantScope,
};
use serde_json::{json, Value};
use tokio::sync::oneshot;

use super::{Channel, Update};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Prompt {
    Once,
    Command,
    FileChange(String),
    Permissions,
    Question { secret: bool },
    Form,
    Url,
}

#[derive(Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Reply {
    #[default]
    Decline,
    Allow,
    Session,
    Answer(String),
}

pub struct Approval {
    pub id: u64,
    pub title: String,
    pub detail: String,
    pub prompt: Prompt,
    pub answer: oneshot::Sender<Reply>,
}

struct Withdraw<'a>(&'a Channel, u64);

impl Drop for Withdraw<'_> {
    fn drop(&mut self) {
        (self.0.emit)(Update::Withdraw(self.1));
    }
}

impl Channel {
    pub async fn ask(&self, prompt: Prompt, title: String, detail: String) -> Reply {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let (answer, response) = oneshot::channel();
        let _withdraw = Withdraw(self, id);
        (self.emit)(Update::Approval(Approval {
            id,
            title,
            detail,
            prompt,
            answer,
        }));
        tokio::select! {
            biased;
            _ = self.stopped() => Reply::Decline,
            reply = response => reply.unwrap_or_default(),
        }
    }

    pub(super) async fn review(&self, thread: &str, request: ApprovalRequest) -> ApprovalResponse {
        let decline = ApprovalResponse::Decline;
        let (prompt, title, detail) = match request {
            ApprovalRequest::Command(cmd) if cmd.thread_id == thread => {
                let mut lines = Vec::new();
                if let Some(command) = cmd.command {
                    lines.push(command);
                }
                if let Some(net) = cmd.network_approval_context {
                    lines.push(format!("Network access to {} ({})", net.host, net.protocol));
                }
                if lines.is_empty() {
                    return decline;
                }
                if let Some(cwd) = cmd.cwd {
                    lines.push(cwd);
                }
                if let Some(reason) = cmd.reason {
                    lines.push(reason);
                }
                (
                    Prompt::Command,
                    "Allow Codex to run this action?",
                    lines.join("\n\n"),
                )
            }
            ApprovalRequest::FileChange(change) if change.thread_id == thread => {
                let mut detail = change.reason.unwrap_or_default();
                if let Some(root) = change.grant_root {
                    detail.push_str(&format!("\n\nGrant access to {root}"));
                }
                (
                    Prompt::FileChange(change.item_id),
                    "Allow file changes?",
                    detail.trim().to_owned(),
                )
            }
            ApprovalRequest::Permissions(req) if req.thread_id == thread => {
                let detail = format!(
                    "{}\n{}\n{}",
                    req.reason.unwrap_or_default(),
                    req.cwd,
                    pretty(&json!(req.permissions))
                );
                let scope = match self
                    .ask(
                        Prompt::Permissions,
                        "Grant these permissions?".into(),
                        detail,
                    )
                    .await
                {
                    Reply::Allow => PermissionGrantScope::Turn,
                    Reply::Session => PermissionGrantScope::Session,
                    _ => return decline,
                };
                return ApprovalResponse::Permissions {
                    permissions: req.permissions,
                    scope,
                };
            }
            ApprovalRequest::UserInput(req) if req.thread_id == thread => {
                let mut answers = BTreeMap::new();
                for q in req.questions {
                    let mut detail = q.question;
                    for option in q.options.unwrap_or_default() {
                        detail.push_str(&format!("\n• {} — {}", option.label, option.description));
                    }
                    let prompt = Prompt::Question {
                        secret: q.is_secret,
                    };
                    let Reply::Answer(answer) = self.ask(prompt, q.header, detail).await else {
                        return decline;
                    };
                    answers.insert(q.id, vec![answer]);
                }
                return ApprovalResponse::UserInput(answers);
            }
            ApprovalRequest::Elicitation(req) if req.thread_id == thread => {
                let title = format!("Request from {}", req.server_name);
                let content = match req.mode.as_str() {
                    "form" => {
                        let schema = req.requested_schema.unwrap_or_default();
                        let detail = format!("{}\n{}", req.message, pretty(&schema));
                        let Reply::Answer(answer) = self.ask(Prompt::Form, title, detail).await
                        else {
                            return decline;
                        };
                        let Ok(form @ Value::Object(_)) = serde_json::from_str(&answer) else {
                            return decline;
                        };
                        Some(form)
                    }
                    "url" => {
                        let Some(url) = req.url else { return decline };
                        let detail = format!("{}\n\n{}", req.message, url);
                        if self.ask(Prompt::Url, title, detail).await != Reply::Allow {
                            return decline;
                        }
                        None
                    }
                    _ => return decline,
                };
                return ApprovalResponse::Elicitation {
                    action: ElicitationAction::Accept,
                    content,
                    meta: None,
                };
            }
            _ => return decline,
        };
        match self.ask(prompt, title.into(), detail).await {
            Reply::Allow => ApprovalResponse::Decision(ApprovalDecision::Accept),
            Reply::Session => ApprovalResponse::Decision(ApprovalDecision::AcceptForSession),
            _ => decline,
        }
    }
}

pub(super) fn describe_changes(changes: &[Value]) -> String {
    changes
        .iter()
        .map(|change| {
            let (Some(path), Some(diff)) = (change["path"].as_str(), change["diff"].as_str())
            else {
                return pretty(change);
            };
            let kind = &change["kind"];
            let operation = kind["type"]
                .as_str()
                .or_else(|| kind.as_str())
                .unwrap_or("edit");
            let moved_to = kind["movePath"]
                .as_str()
                .map(|to| format!(" → {to}"))
                .unwrap_or_default();
            format!("{operation} {path}{moved_to}\n{diff}")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(super) fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    fn request() -> ApprovalRequest {
        ApprovalRequest::Permissions(
            serde_json::from_value(json!({
                "threadId": "thread", "turnId":"turn", "itemId":"item", "cwd":"/project",
                "permissions":{"network":{"enabled":true}},
            }))
            .unwrap(),
        )
    }

    #[tokio::test]
    async fn only_the_requested_permissions_and_chosen_scope_are_granted() {
        for (reply, expected) in [
            (Reply::Allow, PermissionGrantScope::Turn),
            (Reply::Session, PermissionGrantScope::Session),
        ] {
            let (ui, _stop) = Channel::new(move |update| {
                if let Update::Approval(a) = update {
                    assert!(a.detail.contains("network"));
                    let _ = a.answer.send(if expected == PermissionGrantScope::Session {
                        Reply::Session
                    } else {
                        Reply::Allow
                    });
                }
            });
            assert_eq!(
                ui.review("another-thread", request()).await,
                ApprovalResponse::Decline
            );
            let result = ui.review("thread", request()).await;
            let ApprovalResponse::Permissions { permissions, scope } = result else {
                panic!("missing grant for {reply:?}")
            };
            assert_eq!(scope, expected);
            assert_eq!(json!(permissions), json!({"network":{"enabled":true}}));
        }
    }

    #[tokio::test]
    async fn cancelling_one_request_withdraws_only_that_prompt() {
        let (events, mut rx) = mpsc::unbounded_channel();
        let (ui, _stop) = Channel::new(move |update| {
            let _ = events.send(update);
        });
        let start = || {
            let ui = ui.clone();
            tokio::spawn(async move { ui.review("thread", request()).await })
        };
        let first = start();
        let Some(Update::Approval(a)) = rx.recv().await else {
            panic!()
        };
        let second = start();
        let Some(Update::Approval(b)) = rx.recv().await else {
            panic!()
        };
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        assert!(matches!(rx.recv().await, Some(Update::Withdraw(id)) if id == a.id));
        assert!(a.answer.send(Reply::Session).is_err());
        assert_ne!(a.id, b.id);
        b.answer.send(Reply::Decline).unwrap();
        assert_eq!(second.await.unwrap(), ApprovalResponse::Decline);
    }

    #[tokio::test]
    async fn questions_are_answered_by_id_and_forms_require_an_object() {
        let (ui, _stop) = Channel::new(|update| {
            if let Update::Approval(a) = update {
                a.answer.send(Reply::Answer(a.title)).unwrap();
            }
        });
        let input = ApprovalRequest::UserInput(serde_json::from_value(json!({
            "threadId":"t","turnId":"turn","itemId":"i",
            "questions":[{"id":"a","header":"blue","question":"Color?"},{"id":"b","header":"42","question":"Size?"}]
        })).unwrap());
        assert_eq!(
            ui.review("t", input).await,
            ApprovalResponse::UserInput(
                [
                    ("a".into(), vec!["blue".into()]),
                    ("b".into(), vec!["42".into()])
                ]
                .into()
            )
        );
        let form = ApprovalRequest::Elicitation(serde_json::from_value(json!({
            "threadId":"t","serverName":"example","message":"Name?","mode":"form","requestedSchema":{"type":"object"}
        })).unwrap());
        assert_eq!(ui.review("t", form).await, ApprovalResponse::Decline);
    }
}
