//! Sessions, transcripts and models as the JSON a phone reads.
use super::bridge::{Pending, Row};
use crate::conversation::Preview;
use crate::models::{Choice, Model};
use crate::runner::Prompt;
use crate::workspace::Mode;
use agent_history_lib::{
    display_markdown, Harness, Part, Role, ToolCall, ToolKind, ToolStatus, Transcript,
};
use anyhow::{ensure, Result};
use chrono::{DateTime, SecondsFormat};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;
use uuid::Uuid;

pub const DEFAULT: &str = "interlinked-default";
const PAGE: usize = 80;

pub fn date(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn host_label() -> String {
    if cfg!(target_os = "macos") {
        return "Mac".into();
    }
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| std::env::consts::OS.into())
}

pub fn config(providers: [Value; crate::models::PROVIDERS.len()]) -> Value {
    json!({"host":host_label(),"version":env!("CARGO_PKG_VERSION"),"plan":true,"providers":providers})
}

pub fn instance(h: Harness) -> &'static str {
    match h {
        Harness::Claude => "claudeAgent",
        Harness::Codex => "codex",
        Harness::Antigravity => "antigravity",
        _ => unreachable!(),
    }
}

pub fn provider(h: Harness, models: Vec<Model>, discovery_error: bool) -> Value {
    let list = models
        .iter()
        .map(|m| {
            json!({"slug":if m.id.slug.is_empty() {DEFAULT} else {&m.id.slug},"name":m.title,
                "isLegacy":m.legacy,"capabilities":super::preferences::capabilities(m)})
        })
        .collect::<Vec<_>>();
    json!({"instanceId":instance(h),"displayName":h.label(),
        "status":if discovery_error {"warning"} else {"ready"},"models":list})
}

fn selection(choice: &Choice) -> Value {
    let mut selection = json!({"instanceId":instance(choice.id.harness),"model":choice.model().as_deref().unwrap_or(DEFAULT)});
    let options: Vec<_> = [
        ("reasoningEffort", &choice.effort),
        ("serviceTier", &choice.tier),
    ]
    .into_iter()
    .filter_map(|(id, v)| v.as_ref().map(|value| json!({"id":id,"value":value})))
    .collect();
    if !options.is_empty() {
        selection["options"] = json!(options);
    }
    selection
}

pub fn mode(mode: Mode) -> &'static str {
    match mode {
        Mode::Full => "full-access",
        Mode::Edits => "auto-accept-edits",
        Mode::Auto => "auto",
        Mode::Supervised | Mode::ReadOnly => "approval-required",
    }
}

pub fn project_id(path: &str) -> String {
    Uuid::from_bytes(super::digest(path)[..16].try_into().unwrap()).to_string()
}

impl Pending {
    fn kind(&self) -> &'static str {
        match self.prompt {
            Prompt::Command | Prompt::Once => "command",
            Prompt::Permissions => "permission",
            Prompt::FileChange(_) => "file-change",
            Prompt::McpConfirmation => "mcp-elicitation",
            Prompt::Form | Prompt::Question { .. } => "user_input",
        }
    }

    fn item(&self) -> Value {
        if self.kind() == "user_input" {
            if self.prompt.private() {
                return json!({"type":"system_notice","message":"Answer the private question on the Mac.","level":"info"});
            }
            let options = self.prompt.options().iter().map(|option| {
                let label = option.label.trim();
                let description = option.description.trim();
                json!({"label":label,"description":if description.is_empty() { label } else { description }})
            }).collect::<Vec<_>>();
            return json!({"type":"user_input_request","requestId":self.id,"questions":[{"id":self.prompt.question_id(),
                "header":if self.title.trim().is_empty() {"Question"} else {self.title.trim()},
                "question":if self.detail.trim().is_empty() {"Enter an answer"} else {self.detail.trim()},
                "multiSelect":self.prompt.multi(),"options":options,"allowCustomAnswer":!self.id.starts_with("rewind-"),"required":true}]});
        }
        let accept = if self.prompt == Prompt::McpConfirmation {
            "Confirm"
        } else {
            "Allow once"
        };
        let mut options = vec![
            json!({"decision":"accept","label":accept}),
            json!({"decision":"decline","label":"Decline"}),
        ];
        if matches!(
            self.prompt,
            Prompt::Command | Prompt::FileChange(_) | Prompt::Permissions
        ) {
            options.insert(
                1,
                json!({"decision":"acceptForSession","label":"Allow for session"}),
            );
        }
        json!({"type":"approval_request","requestId":self.id,"requestKind":self.kind(),"prompt":self.detail,"reason":self.title,"options":options})
    }
}

impl Row {
    pub(super) fn status(&self) -> &'static str {
        if self.pending.is_some() {
            "waiting"
        } else if self.running {
            "running"
        } else if self.external == Some(agent_history_lib::Activity::Waiting) {
            "waiting"
        } else if matches!(
            self.external,
            Some(agent_history_lib::Activity::Working | agent_history_lib::Activity::Interlinked)
        ) {
            "running"
        } else if self.interrupted.is_some() {
            "interrupted"
        } else if self.error.is_some() {
            "failed"
        } else {
            "idle"
        }
    }
    fn base(&self) -> Value {
        let created = date(self.entry.created_ms);
        let updated = date(self.entry.activity_ms.max(self.started.unwrap_or_default()));
        let path = self.entry.meta.path.as_deref().unwrap_or_default();
        let title = self.entry.title.trim();
        json!({"id":self.id,"projectId":project_id(path),"group":self.group,"pinnedAt":self.pinned.then_some(&created),
            "title":if title.is_empty() {"Session"} else {title},"providerInstanceId":instance(self.choice.id.harness),
            "modelSelection":selection(&self.choice),"runtimeMode":mode(self.mode),"interactionMode":if self.planning {"plan"} else {"default"},
            "parentThreadId":self.parent,"createdAt":created,"updatedAt":updated,"archivedAt":self.entry.meta.archived.then_some(&updated),
            "snoozedUntil":self.snooze.map(date),"lastVisitedAt":self.visited.map(date)})
    }

    fn shell(&self) -> Value {
        let mut thread = self.base();
        thread["status"] = json!(self.status());
        thread["lastError"] = json!(self.error);
        thread["activeRunId"] = json!(self.run);
        thread
    }
}

pub(super) fn family(info: &Row, t: &Transcript, related: &[Row]) -> Value {
    let mut threads = vec![info.shell()];
    threads.extend(related.iter().map(Row::shell));
    for call in t
        .tool_calls()
        .filter(|c| c.kind == ToolKind::SubAgent && c.child.is_some())
    {
        let mut child = info.shell();
        child["id"] = json!(child_id(&info.id, &call.key));
        child["parentThreadId"] = json!(info.id);
        child["title"] = json!(if call.target.trim().is_empty() {
            "Subagent"
        } else {
            call.target.trim()
        });
        child["status"] = json!(match call.status {
            ToolStatus::Running => "running",
            ToolStatus::Succeeded => "idle",
            ToolStatus::Stopped => "interrupted",
            ToolStatus::Failed => "failed",
        });
        for key in ["lastError", "activeRunId", "snoozedUntil", "lastVisitedAt"] {
            child[key] = Value::Null;
        }
        threads.push(child);
    }
    json!({"threads":threads})
}

pub fn shell(rows: Vec<Row>) -> Value {
    let mut projects = BTreeMap::new();
    let mut threads = Vec::new();
    let mut archived = Vec::new();
    for row in rows {
        let thread = row.shell();
        let path = row.entry.meta.path.as_deref().unwrap_or_default();
        projects.entry(path.to_owned()).or_insert_with(|| {
            let title = match (&row.computer, crate::computers::split(path)) {
                (Some(group), Some((_, cwd))) => {
                    format!("{} · {}", group.name, crate::computers::project_folder(cwd))
                }
                _ => Path::new(path)
                    .file_name()
                    .and_then(|v| v.to_str())
                    .unwrap_or(path)
                    .to_owned(),
            };
            json!({"id":thread["projectId"],"title":title.trim(),"workspaceRoot":path.trim()})
        });
        if row.entry.meta.archived {
            archived.push(thread)
        } else {
            threads.push(thread)
        }
    }
    json!({"projects":projects.into_values().collect::<Vec<_>>(),"threads":threads,"archivedThreads":archived})
}

enum Content<'a> {
    Text(String),
    Answer(&'a str, &'a str),
    Tool(&'a ToolCall, usize),
    Notice(&'a str),
}

struct HistoryRow<'a> {
    id: String,
    role: Role,
    content: Content<'a>,
    at: i64,
    live: bool,
}

fn history<'a>(
    info: &'a Row,
    transcript: &'a Transcript,
    preview: Option<&Preview>,
) -> Vec<HistoryRow<'a>> {
    let mut rows = vec![];
    for turn in &transcript.turns {
        let at = turn.timestamp_ms.unwrap_or(info.entry.created_ms);
        let id = format!("{}-{}", info.id, turn.key);
        let mut segment = 0;
        for chunk in turn.parts.chunk_by(|a, b| {
            [a, b]
                .iter()
                .all(|p| !matches!(p, Part::ToolCall(_) | Part::Answer { .. }))
        }) {
            if let Part::Answer {
                key,
                question,
                answer,
            } = &chunk[0]
            {
                rows.push(HistoryRow {
                    id: tool_id(&info.id, key, 0),
                    role: Role::User,
                    content: Content::Answer(question, answer),
                    at,
                    live: false,
                });
                segment += 1;
                continue;
            }
            if let Some(call) = chunk[0].as_tool_call() {
                for file in 0..call.edits.len().max(1) {
                    rows.push(HistoryRow {
                        id: tool_id(&info.id, &call.key, file),
                        role: turn.role,
                        content: Content::Tool(call, file),
                        at,
                        live: false,
                    });
                }
                segment += 1;
                continue;
            }
            let text = chunk
                .iter()
                .filter_map(|p| match p {
                    Part::Text { text, .. } | Part::Notice { text, .. } => Some(text.as_str()),
                    Part::Answer { .. } | Part::Thinking { .. } | Part::ToolCall(_) => None,
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            if !text.trim().is_empty() {
                rows.push(HistoryRow {
                    id: if segment == 0 {
                        id.clone()
                    } else {
                        format!("part-{id}-{segment}")
                    },
                    role: turn.role,
                    content: Content::Text(text),
                    at,
                    live: false,
                });
            }
        }
    }
    if let Some(p) = preview {
        let (prompt, reply) = p.pending(transcript);
        if !prompt.is_empty() {
            rows.push(HistoryRow {
                id: p.message_id.clone(),
                role: Role::User,
                content: Content::Text(prompt.into()),
                at: p.started_ms,
                live: true,
            });
        } else if let Some(row) = rows.iter_mut().rev().find(|r| {
            r.role == Role::User
                && matches!(&r.content, Content::Text(text) if text.trim() == p.prompt.trim())
        }) {
            row.id = p.message_id.clone();
            row.live = true;
        }
        if !reply.is_empty() {
            rows.push(HistoryRow {
                id: format!("reply-{}", p.message_id),
                role: Role::Assistant,
                content: Content::Text(reply.into()),
                at: p.started_ms + 1,
                live: true,
            });
        }
    }
    for review in &info.reviews {
        rows.push(HistoryRow {
            id: format!("review-{}-{}", review.thread, review.turn),
            role: Role::Assistant,
            content: Content::Text(format!("**Background review**\n\n{}", review.text)),
            at: info.entry.activity_ms,
            live: false,
        });
    }
    if info.background > 0 && info.running {
        rows.push(HistoryRow {
            id: format!("background-{}", info.id),
            role: Role::Assistant,
            content: Content::Text(format!("Background tasks running · {}", info.background)),
            at: info.entry.activity_ms,
            live: true,
        });
    }
    if let Some(error) = &info.error {
        rows.push(HistoryRow {
            id: format!("error-{}", info.id),
            role: Role::Assistant,
            content: Content::Text(format!("**Turn failed**\n\n{error}")),
            at: info.entry.activity_ms,
            live: false,
        });
    }
    if let Some(notice) = &info.notice {
        rows.push(HistoryRow {
            id: format!("rewind-{}", info.id),
            role: Role::Assistant,
            content: Content::Notice(&notice.message),
            at: notice.at,
            live: false,
        });
    }
    rows
}

fn tool_id(thread: &str, key: &str, file: usize) -> String {
    format!("tool-{}-{file}", project_id(&format!("{thread}/{key}")))
}

pub(super) fn child_id(thread: &str, key: &str) -> String {
    format!("child.{}.{thread}", project_id(key))
}

fn tool_fields(info: &Row, call: &ToolCall, file: usize, single: bool, full: bool) -> Value {
    let deferred = call.deferred || (!full && call.output.as_ref().is_some_and(|s| s.len() > 4096));
    let target = call.target.trim();
    let mut fields = match call.kind {
        ToolKind::Command => {
            let mut fields = json!({"type":"command_execution","input":call.command().unwrap_or_else(||target.into())});
            if single && call.status == ToolStatus::Succeeded {
                fields["description"] = json!(crate::blocks::steps_summary(&[call]));
            }
            if let Some(code) = call.exit_code {
                fields["exitCode"] = json!(code)
            }
            fields
        }
        ToolKind::Search if call.command().is_none() => {
            json!({"type":"file_search","pattern":target})
        }
        ToolKind::Edit if call.edits.get(file).is_some() => {
            return super::review::file_fields(info, &call.edits[file])
        }
        ToolKind::Edit if !target.is_empty() => json!({"type":"file_change","fileName":target}),
        ToolKind::SubAgent => {
            let instance = instance(info.entry.meta.harness);
            let prompt = call
                .input
                .get("prompt")
                .or_else(|| call.input.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(target);
            let mut agent = json!({"type":"subagent","subagentId":tool_id(&info.id,&call.key,0),
                "providerInstanceId":instance,
                "childThreadId":call.child.as_ref().filter(|_|info.parent.is_none()).map(|_|child_id(&info.id,&call.key)),
                "prompt":prompt,"result":call.output.as_ref().filter(|_|!deferred)});
            if deferred {
                agent["resultOmitted"] = json!(true);
            }
            return agent;
        }
        ToolKind::Read | ToolKind::Search if call.command().is_some() => {
            let mut fields = json!({"type":"command_execution","input":call.command()});
            if let Some(code) = call.exit_code {
                fields["exitCode"] = json!(code)
            }
            fields
        }
        ToolKind::Read => {
            json!({"type":"dynamic_tool","toolName":"Read","input":{"file_path":target}})
        }
        _ => {
            let name = call.name.trim();
            json!({"type":"dynamic_tool","toolName":(!name.is_empty()).then_some(name),"input":target})
        }
    };
    if matches!(
        fields["type"].as_str(),
        Some("command_execution" | "dynamic_tool")
    ) {
        if deferred {
            fields["outputOmitted"] = json!(true)
        } else if let Some(output) = &call.output {
            fields["output"] = json!(output)
        }
    }
    fields
}

fn tool_item(
    info: &Row,
    row: &HistoryRow<'_>,
    index: usize,
    call: &ToolCall,
    file: usize,
    single: bool,
    full: bool,
) -> Value {
    let status = match call.status {
        ToolStatus::Running => "running",
        ToolStatus::Succeeded => "completed",
        ToolStatus::Stopped => "interrupted",
        ToolStatus::Failed => "failed",
    };
    let started = call.started_ms.unwrap_or(row.at);
    let mut tool = item(
        info,
        &row.id,
        index,
        &date(started),
        status,
        tool_fields(info, call, file, single, full),
    );
    if call.status != ToolStatus::Running {
        tool["completedAt"] = Value::Null;
        if let Some(end) = call.duration_ms.and_then(|ms| started.checked_add(ms)) {
            tool["completedAt"] = json!(date(end));
            tool["updatedAt"] = json!(date(end));
        }
    }
    tool
}

pub(super) fn detail(
    info: &Row,
    transcript: &Transcript,
    id: &str,
    load: impl FnOnce(&str) -> Result<interlinked_host::protocol::Detail>,
) -> Result<Value> {
    let rows = history(info, transcript, None);
    for (i, row) in rows.iter().enumerate() {
        if row.id != id {
            continue;
        }
        if let Content::Tool(call, file) = row.content {
            let mut full = call.clone();
            if full.deferred {
                load(&call.key)?.apply(&mut full);
            }
            let single = isolated(&rows, i);
            return Ok(json!({"item":tool_item(info,row,i,&full,file,single,true)}));
        }
    }
    Ok(json!({"item":null}))
}

fn isolated(rows: &[HistoryRow<'_>], i: usize) -> bool {
    (i == 0 || matches!(rows[i - 1].content, Content::Text(_)))
        && !matches!(
            rows.get(i + 1).map(|row| &row.content),
            Some(Content::Tool(..))
        )
}

/// The plan and running work shown above the message box.
fn work(info: &Row) -> Value {
    use crate::runner::StepStatus;
    let plan = &info.plan;
    let steps = plan.steps.iter().map(|step| {
        let status = match step.status {
            StepStatus::Pending => "pending",
            StepStatus::Working => "running",
            StepStatus::Done => "completed",
        };
        json!({"text":step.label,"status":status})
    });
    let tasks = info
        .work
        .iter()
        .map(|work| json!({"title":work.title,"detail":work.detail}));
    json!({"title":(!plan.empty()).then(|| plan.progress()),"summary":(!plan.empty()).then(|| plan.summary()),
        "proposal":plan.proposal,"steps":steps.collect::<Vec<_>>(),"tasks":tasks.collect::<Vec<_>>()})
}

fn item(info: &Row, id: &str, ordinal: usize, at: &str, status: &str, mut fields: Value) -> Value {
    let mut base = json!({"id":id,"threadId":info.id,"ordinal":ordinal,"status":status,"title":null,"startedAt":at,"completedAt":matches!(status,"completed" | "failed").then_some(at),"updatedAt":at});
    base.as_object_mut()
        .unwrap()
        .append(fields.as_object_mut().unwrap());
    base
}

pub fn thread(
    info: Row,
    transcript: &Transcript,
    preview: Option<&Preview>,
    cursor: Option<usize>,
) -> Result<Value> {
    let rows = history(&info, transcript, preview);
    let end = cursor.unwrap_or(rows.len());
    ensure!(end <= rows.len(), "Invalid history cursor");
    let start = end.saturating_sub(PAGE);
    let mut items: Vec<Value> = vec![];
    let at = date(info.started.unwrap_or(info.entry.activity_ms));
    for (i, m) in rows.iter().enumerate().take(end).skip(start) {
        let time = date(m.at);
        let text = match &m.content {
            Content::Tool(call, file) => {
                let single = isolated(&rows, i);
                items.push(tool_item(&info, m, i, call, *file, single, false));
                continue;
            }
            Content::Answer(question, answer) => {
                let fields = json!({"type":"user_input_request","requestId":m.id,
                    "questions":[{"id":"answer","header":"Question","question":question.trim(),"options":[]}],
                    "answers":{"answer":answer}});
                items.push(item(&info, &m.id, i, &time, "completed", fields));
                continue;
            }
            Content::Notice(message) => {
                let fields = json!({"type":"system_notice","message":message});
                items.push(item(&info, &m.id, i, &time, "completed", fields));
                continue;
            }
            Content::Text(text) => text,
        };
        let user = m.role == Role::User;
        let streaming = m.live && info.running && !user;
        let upload = user
            .then(|| {
                info.uploads
                    .iter()
                    .rev()
                    .find_map(|upload| upload.prompt(text).map(|prompt| (upload, prompt)))
            })
            .flatten();
        let (id, attachments, text) = match upload {
            Some((upload, prompt)) => (&upload.message, upload.attachments.as_slice(), prompt),
            None => (&m.id, &[][..], text.as_str()),
        };
        if upload.is_some() && m.live && items.iter().any(|item| item["messageId"] == *id) {
            continue;
        }
        let kind = if user {
            "user_message"
        } else {
            "assistant_message"
        };
        let mut fields = json!({"type":kind,"messageId":id,"text":text,"attachments":attachments,"streaming":streaming});
        if let Cow::Owned(markdown) = display_markdown(m.role, text) {
            fields["markdown"] = Value::String(markdown);
        }
        let status = if streaming { "running" } else { "completed" };
        items.push(item(
            &info,
            &format!("item-{}", m.id),
            i,
            &time,
            status,
            fields,
        ));
    }
    let next = (start > 0).then(|| start.to_string());
    if cursor.is_some() {
        return Ok(json!({"items":items,"nextCursor":next}));
    }
    let mut runs = vec![];
    if let Some(id) = &info.run {
        runs.push(
            json!({"id":id,"modelSelection":selection(&info.choice),"freshContext":info.fresh,
            "status":info.status(),"startedAt":at}),
        );
    }
    for (index, draft) in info.queue.iter().enumerate() {
        let phone = draft.phone.as_ref();
        let model = phone.map(|p| &p.choice).unwrap_or(&info.choice);
        let attachments = phone.map(|p| p.attachments.as_slice()).unwrap_or_default();
        runs.push(json!({"id":super::bridge::queued_id(draft, index),"modelSelection":selection(model),
            "freshContext":phone.is_some_and(|p| p.fresh_context),"status":"queued","queueHeld":info.held,
            "text":draft.text,"attachments":attachments}));
    }
    if let Some(p) = &info.pending {
        let id = format!("request-{}", p.id);
        let mut request = item(&info, &id, end, &at, "pending", p.item());
        if !p.prompt.private() {
            request["title"] = json!(p.title);
        }
        items.push(request);
    }
    Ok(
        json!({"historyCursor":next,"draft":info.draft,"interrupted":info.interrupted,"work":work(&info),
        "projection":{"thread":info.base(),"runs":runs,"turnItems":items}}),
    )
}
