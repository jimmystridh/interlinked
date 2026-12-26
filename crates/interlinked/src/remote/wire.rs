//! T3 orchestration protocol 2, using the uncompressed snapshot shapes.
use super::bridge::{Pending, Row};
use crate::conversation::Preview;
use crate::models::{Choice, Model};
use crate::runner::Prompt;
use crate::workspace::Mode;
use agent_history_lib::{Harness, Part, Role, Transcript};
use anyhow::{ensure, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};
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

pub fn descriptor(id: Uuid) -> Value {
    json!({"environmentId":id.to_string(),"label":"Interlinked","serverVersion":env!("CARGO_PKG_VERSION"),
        "orchestrationProtocolVersion":2,"platform":{"os":"darwin","arch":if cfg!(target_arch="aarch64") {"arm64"} else {"x64"}},
        "capabilities":{"repositoryIdentity":false,"threadStop":true,"threadSnooze":true,"inlineMessageContext":true}})
}

pub fn auth() -> Value {
    json!({"policy":"remote-reachable","bootstrapMethods":["one-time-token"],
        "sessionMethods":["bearer-access-token"],"sessionCookieName":"unused",
        "serverUpdateScope":"environment:maintain"})
}

pub fn config(env: Uuid, providers: [Value; crate::models::PROVIDERS.len()]) -> Value {
    json!({"environment":descriptor(env),"auth":auth(),"cwd":"/","keybindingsConfigPath":"/",
        "keybindings":[],"issues":[],"providers":providers,"availableEditors":[],
        "observability":{"logsDirectoryPath":"/","localTracingEnabled":false,"otlpTracesEnabled":false,"otlpMetricsEnabled":false},
        "settings":{"defaultRuntimeMode":"approval-required"},"shellResumeCompletionMarker":true,
        "threadResumeCompletionMarker":true,"threadSnapshotPagination":true})
}

pub fn lifecycle(env: Uuid) -> Value {
    json!([{"version":1,"sequence":1,"type":"welcome","payload":{"environment":descriptor(env),
        "cwd":"/","projectName":"Interlinked","bootstrapStatus":"complete"}},
        {"version":1,"sequence":2,"type":"ready","payload":{"environment":descriptor(env),"at":date(Utc::now().timestamp_millis())}}])
}

pub fn instance(h: Harness) -> &'static str {
    match h {
        Harness::Claude => "claudeAgent",
        Harness::Codex => "codex",
        Harness::Antigravity => "antigravity",
        _ => unreachable!(),
    }
}

pub fn provider(h: Harness, models: Vec<Model>, checked: i64, discovery_error: bool) -> Value {
    let list = models.iter().map(|m|json!({
        "slug":if m.id.slug.is_empty(){DEFAULT}else{&m.id.slug},"name":m.title,
        "isDefault":m.id.slug.is_empty(),"isCustom":false,"isLegacy":m.legacy,"capabilities":null
    })).collect::<Vec<_>>();
    json!({"instanceId":instance(h),"driver":instance(h),"displayName":h.label(),"enabled":true,
        "installed":true,"version":null,"status":if discovery_error {"warning"} else {"ready"},"auth":{"status":"unknown"},
        "checkedAt":date(checked),"models":list,"slashCommands":[],"skills":[],
        "supportedRuntimeModes":["approval-required"],"showInteractionModeToggle":false})
}

fn selection(choice: &Choice) -> Value {
    json!({"instanceId":instance(choice.id.harness),"model":choice.model().as_deref().unwrap_or(DEFAULT)})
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
            Prompt::Url => "mcp-elicitation",
            Prompt::Form | Prompt::Question { .. } => "user_input",
        }
    }

    fn item(&self) -> Value {
        if self.kind() == "user_input" {
            if self.prompt == (Prompt::Question { secret: true }) {
                return json!({"type":"system_notice","message":"Answer the private question on the Mac.","level":"info"});
            }
            return json!({"type":"user_input_request","requestId":self.id,"questions":[{"id":"answer",
                "header":if self.title.trim().is_empty() {"Question"} else {self.title.trim()},
                "question":if self.detail.trim().is_empty() {"Enter an answer"} else {self.detail.trim()},
                "options":[],"allowCustomAnswer":true,"required":true}]});
        }
        let mut options = vec![
            json!({"decision":"accept","label":"Allow once"}),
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
    fn status(&self) -> &'static str {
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
        json!({"id":self.id,"createdBy":"user","creationSource":"server","projectId":project_id(path),
            "group":self.group,
            "title":if title.is_empty() {"Session"} else {title},"providerInstanceId":instance(self.choice.id.harness),
            "modelSelection":selection(&self.choice),"runtimeMode":mode(self.mode),"interactionMode":"default",
            "branch":null,"worktreePath":null,"activeProviderThreadId":null,"forkedFrom":null,
            "lineage":{"rootThreadId":self.id,"parentThreadId":null,"relationshipToParent":null},
            "createdAt":created,"updatedAt":updated,"archivedAt":null,"deletedAt":null,"settledAt":null,
            "settledOverride":null,"snoozedUntil":self.snooze.map(date),"lastVisitedAt":self.visited.map(date)})
    }

    fn shell(&self) -> Value {
        let mut thread = self.base();
        let at = thread["updatedAt"].clone();
        let pending = self
            .pending
            .as_ref()
            .map(|p| json!({"id":p.id,"kind":p.kind(),"createdAt":at}));
        let count = usize::from(
            self.entry.meta.id.starts_with("ssh-")
                || !self.entry.meta.file.as_os_str().is_empty()
                || self.started.is_some(),
        );
        thread.as_object_mut().unwrap().extend(json!({
            "status":self.status(),"lastError":self.error,"pendingRuntimeRequest":pending,
            "latestRunId":self.run,"latestRunStartedAt":self.started.map(date),"activeRunId":self.run,
            "latestVisibleMessage":null,"latestUserMessageAt":at,"hasActionableProposedPlan":false,
            "itemCount":count,"visibleItemCount":count
        }).as_object().unwrap().clone());
        thread
    }
}

pub fn shell(run: Uuid, rows: Vec<Row>) -> Value {
    let mut projects = BTreeMap::new();
    let mut threads = Vec::new();
    for row in rows {
        let thread = row.shell();
        let path = row.entry.meta.path.as_deref().unwrap_or_default();
        projects.entry(path.to_owned()).or_insert_with(|| {
            let title = match (&row.group, crate::computers::split(path)) {
                (Some(group), Some((_, cwd))) => {
                    format!("{} · {}", group.name, crate::computers::project_folder(cwd))
                }
                _ => Path::new(path).file_name().and_then(|v| v.to_str()).unwrap_or(path).to_owned(),
            };
            json!({"id":thread["projectId"],"title":title.trim(),"workspaceRoot":path.trim(),
                "defaultModelSelection":null,"scripts":[],"createdAt":thread["createdAt"],"updatedAt":thread["updatedAt"]})
        });
        threads.push(thread);
    }
    json!({"eventLogId":run.to_string(),"schemaVersion":1,"snapshotSequence":sequence(),
        "projects":projects.into_values().collect::<Vec<_>>(),"threads":threads,"archivedThreads":[]})
}

pub fn sequence() -> i64 {
    use std::sync::atomic::{AtomicI64, Ordering};
    static NEXT: AtomicI64 = AtomicI64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

struct Message {
    id: String,
    role: Role,
    text: String,
    at: i64,
    live: bool,
}

fn messages(info: &Row, transcript: &Transcript, preview: Option<&Preview>) -> Vec<Message> {
    let mut rows = vec![];
    for turn in &transcript.turns {
        let text = turn
            .parts
            .iter()
            .filter_map(|p| match p {
                Part::Text { text, .. } | Part::Notice { text, .. } => Some(text.clone()),
                Part::ToolCall(call) => Some(format!("**{}** {}", call.name, call.target)),
                Part::Thinking { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        if !text.trim().is_empty() {
            rows.push(Message {
                id: format!("{}-{}", info.id, turn.key),
                role: turn.role,
                text,
                at: turn.timestamp_ms.unwrap_or(info.entry.created_ms),
                live: false,
            });
        }
    }
    if let Some(p) = preview {
        let (prompt, reply) = p.pending(transcript);
        if !prompt.is_empty() {
            rows.push(Message {
                id: p.message_id.clone(),
                role: Role::User,
                text: prompt.into(),
                at: p.started_ms,
                live: true,
            });
        } else if let Some(row) = rows
            .iter_mut()
            .rev()
            .find(|r| r.role == Role::User && r.text.trim() == p.prompt.trim())
        {
            row.id = p.message_id.clone();
            row.live = true;
        }
        if !reply.is_empty() {
            rows.push(Message {
                id: format!("reply-{}", p.message_id),
                role: Role::Assistant,
                text: reply.into(),
                at: p.started_ms + 1,
                live: true,
            });
        }
    }
    if let Some(error) = &info.error {
        rows.push(Message {
            id: format!("error-{}", info.id),
            role: Role::Assistant,
            text: format!("**Turn failed**\n\n{error}"),
            at: info.entry.activity_ms,
            live: false,
        });
    }
    rows
}

fn item(info: &Row, id: &str, ordinal: usize, at: &str, status: &str, mut fields: Value) -> Value {
    let mut base = json!({"id":id,"threadId":info.id,"runId":null,"nodeId":null,"providerThreadId":null,
        "providerTurnId":null,"nativeItemRef":null,"parentItemId":null,"ordinal":ordinal,"status":status,
        "title":null,"startedAt":at,"completedAt":(status=="completed").then_some(at),"updatedAt":at});
    base.as_object_mut()
        .unwrap()
        .append(fields.as_object_mut().unwrap());
    base
}

pub fn thread(
    run: Uuid,
    info: Row,
    transcript: &Transcript,
    preview: Option<&Preview>,
    cursor: Option<usize>,
) -> Result<Value> {
    let rows = messages(&info, transcript, preview);
    let end = cursor.unwrap_or(rows.len());
    ensure!(end <= rows.len(), "Invalid history cursor");
    let start = end.saturating_sub(PAGE);
    let mut messages = vec![];
    let mut items = vec![];
    let mut requests = vec![];
    let mut runs = vec![];
    let at = date(info.started.unwrap_or(info.entry.activity_ms));
    let node = format!("node-{}", info.id);
    for (i, m) in rows.iter().enumerate().take(end).skip(start) {
        let user = m.role == Role::User;
        let role = if user { "user" } else { "assistant" };
        let streaming = m.live && info.running && !user;
        let time = date(m.at);
        let mut msg = json!({"id":m.id,"threadId":info.id,"runId":null,"nodeId":null,"role":role,
            "text":m.text,"attachments":[],"streaming":streaming,"createdBy":if user {"user"} else {"agent"},
            "creationSource":"provider","createdAt":time,"updatedAt":time});
        if m.live {
            msg["runId"] = json!(info.run);
        }
        let fields = if user {
            json!({"type":"user_message","inputIntent":"turn_start","createdBy":"user","creationSource":"provider","attachments":[]})
        } else {
            json!({"type":"assistant_message","streaming":streaming})
        };
        let mut turn = item(
            &info,
            &format!("item-{}", m.id),
            i,
            &time,
            if streaming { "running" } else { "completed" },
            fields,
        );
        turn["runId"] = msg["runId"].clone();
        turn["messageId"] = json!(m.id);
        turn["text"] = json!(m.text);
        items.push(turn);
        messages.push(msg);
    }
    if cursor.is_none() {
        if let Some(id) = &info.run {
            runs.push(json!({"id":id,"threadId":info.id,"ordinal":1,"providerInstanceId":instance(info.choice.id.harness),
                "modelSelection":selection(&info.choice),"providerThreadId":null,
                "userMessageId":preview.map(|p|p.message_id.as_str()).unwrap_or("compact"),
                "rootNodeId":null,"activeAttemptId":null,"status":info.status(),"requestedAt":at,"startedAt":at,
                "completedAt":null,"checkpointId":null,"contextHandoffId":null}));
        }
        if let Some(p) = &info.pending {
            let mut request = item(
                &info,
                &format!("request-{}", p.id),
                end,
                &at,
                "pending",
                p.item(),
            );
            request["runId"] = json!(info.run);
            request["nodeId"] = json!(node);
            request["title"] = json!(p.title);
            items.push(request);
            if p.prompt != (Prompt::Question { secret: true }) {
                requests.push(json!({"id":p.id,"nodeId":node,"providerTurnId":null,"nativeRequestRef":null,
                    "kind":p.kind(),"status":"pending","responseCapability":{"type":"live","providerSessionId":info.id},
                    "createdAt":at,"resolvedAt":null}));
            }
        }
    }
    let visible = items.iter().enumerate().map(|(i,item)|json!({
        "position":start+i,"visibility":"local","sourceThreadId":info.id,"sourceItemId":item["id"],"item":item
    })).collect::<Vec<_>>();
    let next = (start > 0).then(|| start.to_string());
    if cursor.is_some() {
        return Ok(
            json!({"snapshotSequence":sequence(),"items":visible,"messages":messages,
            "nextCursor":next,"hasMoreHistory":start>0}),
        );
    }
    let thread = info.base();
    Ok(
        json!({"snapshotSequence":sequence(),"eventLogId":run.to_string(),"historyCursor":next,
        "hasMoreHistory":start>0,"latestLocalTurnOrdinal":items.last().map(|t|&t["ordinal"]),
        "projection":{"thread":thread,"runs":runs,"attempts":[],"nodes":[],"subagents":[],"providerSessions":[],
            "providerThreads":[],"providerTurns":[],"runtimeRequests":requests,"messages":messages,"plans":[],
            "turnItems":items,"checkpointScopes":[],"checkpoints":[],"contextHandoffs":[],"contextTransfers":[],
            "visibleTurnItems":visible,"updatedAt":thread["updatedAt"]}}),
    )
}
