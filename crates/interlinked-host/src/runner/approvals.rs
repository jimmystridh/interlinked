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
    Question {
        #[serde(default)]
        multi: bool,
        secret: bool,
        #[serde(default)]
        id: String,
        #[serde(default)]
        options: Vec<QuestionOption>,
    },
    Form,
    // Older SSH helpers and job journals use this tag for a yes/no MCP request.
    #[serde(rename = "Url")]
    McpConfirmation,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

impl Prompt {
    pub fn multi(&self) -> bool {
        matches!(self, Self::Question { multi: true, .. })
    }

    pub fn needs_answer(&self) -> bool {
        matches!(self, Self::Question { .. } | Self::Form)
    }

    pub fn notice(&self) -> &'static str {
        if self.needs_answer() {
            "Answer needed"
        } else {
            "Approval needed"
        }
    }

    pub fn private(&self) -> bool {
        matches!(self, Self::Question { secret: true, .. })
    }

    pub fn question_id(&self) -> &str {
        match self {
            Self::Question { id, .. } if !id.trim().is_empty() => id.trim(),
            _ => "answer",
        }
    }

    pub fn options(&self) -> &[QuestionOption] {
        match self {
            Self::Question { options, .. } => options,
            _ => &[],
        }
    }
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

fn confirmation_only(schema: &Value) -> bool {
    let Some(fields) = schema.as_object() else {
        return false;
    };
    schema["type"] == "object"
        && schema["properties"]
            .as_object()
            .is_some_and(|p| p.is_empty())
        && fields.iter().all(|(key, value)| match key.as_str() {
            "type" | "properties" => true,
            "required" => value.as_array().is_some_and(|a| a.is_empty()),
            "additionalProperties" => value.is_boolean(),
            "$schema" => value.is_string(),
            _ => false,
        })
}

// Older workers appended the pretty-printed schema to the message and expect a JSON answer.
fn legacy_confirmation(detail: &str) -> Option<&str> {
    let start = detail.rfind("\n{")?;
    let schema = serde_json::from_str(&detail[start + 1..]).ok()?;
    confirmation_only(&schema).then_some(&detail[..start])
}

struct Withdraw<'a>(&'a Channel, u64);

impl Drop for Withdraw<'_> {
    fn drop(&mut self) {
        (self.0.emit)(Update::Withdraw(self.1));
    }
}

impl Channel {
    pub(super) async fn claude_questions(
        &self,
        mut input: Value,
    ) -> claude_agents_sdk::PermissionResult {
        use claude_agents_sdk::{PermissionResult, PermissionResultAllow};
        let invalid = || PermissionResult::deny_with_message("Invalid question in AskUserQuestion");
        let Some(questions) = input["questions"]
            .as_array()
            .filter(|qs| (1..=16).contains(&qs.len()))
        else {
            return invalid();
        };
        let mut answers = serde_json::Map::new();
        for (index, q) in questions.iter().enumerate() {
            let Some(question) = q["question"]
                .as_str()
                .filter(|s| !s.trim().is_empty() && !answers.contains_key(*s))
            else {
                return invalid();
            };
            let options = q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|o| {
                    let label = o["label"].as_str()?.trim();
                    (!label.is_empty()).then(|| QuestionOption {
                        label: label.into(),
                        description: o["description"].as_str().unwrap_or_default().into(),
                    })
                })
                .collect();
            let multi = q["multiSelect"] == true;
            let prompt = Prompt::Question {
                id: format!("question-{index}"),
                secret: false,
                options,
                multi,
            };
            let title = q["header"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Question");
            let title = if multi {
                format!("{title} · Choose one or more")
            } else {
                title.to_owned()
            };
            match self.ask(prompt, title, question.into()).await {
                Reply::Answer(answer) if !answer.trim().is_empty() => {
                    answers.insert(question.into(), Value::String(answer));
                }
                _ => {
                    return PermissionResult::deny_with_message("Question declined in Interlinked")
                }
            }
        }
        input["answers"] = Value::Object(answers);
        PermissionResult::Allow(PermissionResultAllow::with_updated_input(input))
    }

    pub async fn ask(&self, prompt: Prompt, title: String, detail: String) -> Reply {
        self.request_reply(prompt, title, detail)
            .await
            .unwrap_or_default()
    }

    /// A vanished observer has made no decision. The durable owner keeps waiting.
    pub async fn ask_observer(
        &self,
        prompt: Prompt,
        title: String,
        detail: String,
    ) -> Option<Reply> {
        if prompt == Prompt::Form {
            if let Some(message) = legacy_confirmation(&detail) {
                let reply = self
                    .request_reply(Prompt::McpConfirmation, title, message.into())
                    .await?;
                return Some(match reply {
                    Reply::Allow => Reply::Answer("{}".into()),
                    _ => Reply::Decline,
                });
            }
        }
        self.request_reply(prompt, title, detail).await
    }

    async fn request_reply(&self, prompt: Prompt, title: String, detail: String) -> Option<Reply> {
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
            _ = self.stopped() => None,
            reply = response => reply.ok(),
        }
    }

    pub(super) async fn async_questions(
        &self,
        item: String,
        questions: Vec<Value>,
    ) -> Option<String> {
        let mut replies = Vec::new();
        for (index, q) in questions.into_iter().enumerate() {
            if q["isSecret"] == true || q["is_secret"] == true {
                continue;
            }
            let Some(title) = q["title"].as_str().filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let options = q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(|s| QuestionOption {
                    label: s.into(),
                    description: String::new(),
                })
                .collect();
            let prompt = Prompt::Question {
                multi: false,
                id: index.to_string(),
                secret: false,
                options,
            };
            let Reply::Answer(answer) = self.ask(prompt, "Question".into(), title.into()).await
            else {
                continue;
            };
            let id = json!(["request_user_input_async", item, index]).to_string();
            replies.push(json!({"questionItemId":id,"question":title,"answer":answer}));
        }
        (!replies.is_empty()).then(|| {
            format!(
                "<send_user_message_question_reply>
{}
</send_user_message_question_reply>",
                Value::Array(replies)
            )
        })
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
                    let prompt = Prompt::Question {
                        multi: false,
                        secret: q.is_secret,
                        id: q.id.clone(),
                        options: q
                            .options
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|o| !o.label.trim().is_empty())
                            .map(|o| QuestionOption {
                                label: o.label,
                                description: o.description,
                            })
                            .collect(),
                    };
                    let Reply::Answer(answer) = self.ask(prompt, q.header, q.question).await else {
                        return decline;
                    };
                    answers.insert(q.id, vec![answer]);
                }
                return ApprovalResponse::UserInput(answers);
            }
            ApprovalRequest::Elicitation(req) if req.thread_id == thread => {
                let title = format!("Request from {}", req.server_name);
                let content = match req.mode.as_str() {
                    "form" if req.requested_schema.as_ref().is_some_and(confirmation_only) => {
                        if self.ask(Prompt::McpConfirmation, title, req.message).await
                            != Reply::Allow
                        {
                            return decline;
                        }
                        Some(json!({}))
                    }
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
                        if self.ask(Prompt::McpConfirmation, title, detail).await != Reply::Allow {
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

    fn mcp_form(schema: Value) -> ApprovalRequest {
        ApprovalRequest::Elicitation(serde_json::from_value(json!({
            "threadId":"t","serverName":"cua_repl","message":"Allow Computer Use to use \"Översikt\"?",
            "mode":"form","requestedSchema":schema
        })).unwrap())
    }

    #[tokio::test]
    async fn empty_mcp_form_needs_explicit_confirmation_and_returns_an_empty_object() {
        for reply in [
            Reply::Allow,
            Reply::Decline,
            Reply::Session,
            Reply::Answer("{}".into()),
        ] {
            let (events, mut rx) = mpsc::unbounded_channel();
            let (ui, _stop) = Channel::new(move |update| {
                let _ = events.send(update);
            });
            let request = mcp_form(json!({"properties":{}, "type":"object"}));
            let task = tokio::spawn(async move { ui.review("t", request).await });
            let Some(Update::Approval(a)) = rx.recv().await else {
                panic!()
            };
            assert_eq!(a.title, "Request from cua_repl");
            assert_eq!(a.detail, "Allow Computer Use to use \"Översikt\"?");
            assert_eq!(a.prompt.notice(), "Approval needed");
            assert!(!task.is_finished());
            let expected = if reply == Reply::Allow {
                ApprovalResponse::Elicitation {
                    action: ElicitationAction::Accept,
                    content: Some(json!({})),
                    meta: None,
                }
            } else {
                ApprovalResponse::Decline
            };
            a.answer.send(reply).unwrap();
            assert_eq!(task.await.unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn replayed_empty_mcp_forms_only_send_json_on_confirmation() {
        let message = "Line 1\n{example}\nAllow access?";
        let schema =
            json!({"properties":{}, "required":[], "type":"object", "additionalProperties":false});
        let detail = format!("{message}\n{}", pretty(&schema));
        for decision in [Some(Reply::Allow), Some(Reply::Decline), None] {
            let expected = match decision {
                Some(Reply::Allow) => Some(Reply::Answer("{}".into())),
                Some(_) => Some(Reply::Decline),
                None => None,
            };
            let decision = std::sync::Mutex::new(decision);
            let (ui, _stop) = Channel::new(move |update| {
                if let Update::Approval(a) = update {
                    assert_eq!(a.prompt, Prompt::McpConfirmation);
                    assert_eq!(a.detail, message);
                    if let Some(reply) = decision.lock().unwrap().take() {
                        a.answer.send(reply).unwrap();
                    }
                }
            });
            assert_eq!(
                ui.ask_observer(Prompt::Form, "MCP".into(), detail.clone())
                    .await,
                expected
            );
        }
        assert_eq!(json!(Prompt::McpConfirmation), "Url");
    }

    #[tokio::test]
    async fn mcp_forms_with_fields_or_constraints_still_need_input() {
        let (ui, _stop) = Channel::new(|update| {
            if let Update::Approval(a) = update {
                assert_eq!(a.prompt, Prompt::Form);
                assert!(a.detail.contains("properties"));
                a.answer
                    .send(Reply::Answer(r#"{"name":"Sam"}"#.into()))
                    .unwrap();
            }
        });
        for schema in [
            json!({"type":"object","properties":{"name":{"type":"string"}}}),
            json!({"type":"object","properties":{}, "required":["name"]}),
            json!({"type":"object","properties":{}, "minProperties":1}),
            json!({"type":"object","properties":{}, "additionalProperties":{"type":"string"}}),
            json!({"type":"object","properties":{}, "allOf":[]}),
        ] {
            assert_eq!(
                legacy_confirmation(&format!("Allow?\n{}", pretty(&schema))),
                None
            );
            assert_eq!(
                ui.review("t", mcp_form(schema)).await,
                ApprovalResponse::Elicitation {
                    action: ElicitationAction::Accept,
                    content: Some(json!({"name":"Sam"})),
                    meta: None,
                }
            );
        }
    }

    #[tokio::test]
    async fn questions_are_answered_by_id_and_forms_require_an_object() {
        let (ui, _stop) = Channel::new(|update| {
            if let Update::Approval(a) = update {
                if a.title == "blue" {
                    assert_eq!(a.prompt.question_id(), "a");
                    assert_eq!(a.detail, "Color?");
                    assert_eq!(a.prompt.options()[0].label, "blue");
                    assert_eq!(a.prompt.options()[0].description, "Sky");
                }
                a.answer.send(Reply::Answer(a.title)).unwrap();
            }
        });
        let input = ApprovalRequest::UserInput(serde_json::from_value(json!({
            "threadId":"t","turnId":"turn","itemId":"i",
            "questions":[{"id":"a","header":"blue","question":"Color?","options":[{"label":"blue","description":"Sky"}]},{"id":"b","header":"42","question":"Size?"}]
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
