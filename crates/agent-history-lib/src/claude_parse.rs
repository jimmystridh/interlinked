//! Claude Code (and Droid, which shares its schema) JSONL → Transcript.

use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::formatting::normalize_role;
use crate::injected::{self, UserRecord};
use crate::reader::line_timestamp;
use crate::transcript::{
    ChildRef, Part, Role, TokenUsage, ToolCall, ToolKind, ToolStatus, Transcript,
    TranscriptBuilder, TurnMeta,
};

/// Agent launch or revival acknowledged by a Claude Code tool result.
pub fn claude_background_agent_id(result: &Value) -> Option<&str> {
    if result["success"] == false {
        return None;
    }
    let id = result["resumedAgentId"]
        .as_str()
        .or_else(|| result["revivedAgentId"].as_str())
        .or_else(|| {
            if result["isAsync"] == true || result["status"] == "async_launched" {
                result["agentId"].as_str()
            } else {
                None
            }
        })?;
    (!id.is_empty()).then_some(id)
}

/// Session-level fields discovered while parsing.
#[derive(Debug, Clone, Default)]
pub(crate) struct ClaudeHeader {
    pub summary: Option<String>,
    pub custom_title: Option<String>,
    pub ai_title: Option<String>,
    pub cwd: Option<String>,
    pub created_at: Option<i64>,
}

/// Feeds JSONL lines one at a time so the same parser serves full loads and
/// appended-bytes live tailing.
#[derive(Debug, Clone)]
pub(crate) struct ClaudeParser {
    builder: TranscriptBuilder,
    session_file: PathBuf,
    header: ClaudeHeader,
    current_model: Option<String>,
    runtime: crate::transcript::SessionRuntime,
    seen_usage: HashSet<String>,
    stream: Option<(String, String)>,
    line_no: usize,
}

impl ClaudeParser {
    pub fn new(session_file: &Path) -> Self {
        Self {
            builder: TranscriptBuilder::new(),
            session_file: session_file.to_path_buf(),
            header: ClaudeHeader::default(),
            current_model: None,
            runtime: Default::default(),
            seen_usage: HashSet::new(),
            stream: None,
            line_no: 0,
        }
    }

    pub fn feed(&mut self, line: &str) {
        self.line_no += 1;
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        self.read_header(&v);

        let line_type = v.get("type").and_then(Value::as_str).unwrap_or("");
        match line_type {
            "queue-operation" if v["operation"] == "enqueue" => {
                if let Some(text) = v["content"].as_str() {
                    self.agent_notice(text, line_timestamp(&v));
                }
                return;
            }
            "attachment" => {
                let a = &v["attachment"];
                if a["type"] == "queued_command" && a["origin"]["kind"] == "task-notification" {
                    if let Some(text) = a["prompt"].as_str() {
                        self.agent_notice(text, line_timestamp(&v));
                    }
                } else if a["type"] == "task_status" && a["taskType"] == "local_agent" {
                    if let (Some(id), Some(status)) = (a["taskId"].as_str(), a["status"].as_str()) {
                        self.end_agent(id, None, status, line_timestamp(&v));
                    }
                }
                return;
            }
            "message_start" => {
                self.flush_stream();
                self.stream = Some((format!("stream-{}", self.line_no), String::new()));
                return;
            }
            "content_block_start" | "content_block_delta" => {
                let text = v
                    .get("delta")
                    .or_else(|| v.get("content_block"))
                    .and_then(|d| d.get("text"))
                    .and_then(Value::as_str);
                if let (Some((_, buf)), Some(text)) = (self.stream.as_mut(), text) {
                    buf.push_str(text);
                }
                return;
            }
            "message_stop" => {
                self.flush_stream();
                return;
            }
            "system" if v["subtype"] == "turn_duration" => {
                self.runtime.duration_ms = v["durationMs"].as_i64().filter(|ms| *ms >= 0);
                return;
            }
            "system" if v.get("subtype").and_then(Value::as_str) == Some("compact_boundary") => {
                self.runtime.context_tokens = None;
                let key = self.line_key(&v);
                self.builder.push(
                    &key,
                    Role::Assistant,
                    TurnMeta::default(),
                    Part::Notice {
                        key: key.clone(),
                        text: "Context compacted".into(),
                    },
                );
                return;
            }
            _ => {}
        }

        // Only conversation records: newer Claude Code files also carry
        // `api-request-blob` replays of earlier messages, attachments, etc.
        if !matches!(line_type, "user" | "assistant" | "message" | "") {
            return;
        }
        if line_type == "user" {
            let content = &v["message"]["content"];
            if let Some(text) = content.as_str() {
                self.agent_notice(text, line_timestamp(&v));
            } else if let Some(blocks) = content.as_array() {
                for block in blocks.iter().filter(|b| b["type"] == "text") {
                    if let Some(text) = block["text"].as_str() {
                        self.agent_notice(text, line_timestamp(&v));
                    }
                }
            }
        }
        if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
            return;
        }
        if v.get("message").is_none() && v.get("role").is_none() && v.get("content").is_none() {
            return;
        }
        self.flush_stream();
        self.read_message(&v);
    }

    /// The Transcript so far, leaving the parser ready for more lines.
    pub fn snapshot(&self) -> Transcript {
        self.clone().finish().1
    }

    pub fn finish(mut self) -> (ClaudeHeader, Transcript) {
        self.flush_stream();
        let mut transcript = self.builder.finish();
        self.runtime.model = self.current_model;
        transcript.runtime = self.runtime;
        (self.header, transcript)
    }

    fn read_header(&mut self, v: &Value) {
        match v.get("type").and_then(Value::as_str) {
            Some("summary") if self.header.summary.is_none() => {
                self.header.summary = v.get("summary").and_then(Value::as_str).map(String::from);
            }
            Some("ai-title") => {
                self.header.ai_title = v.get("aiTitle").and_then(Value::as_str).map(String::from);
            }
            Some("custom-title") => {
                self.header.custom_title = v
                    .get("customTitle")
                    .and_then(Value::as_str)
                    .map(String::from);
            }
            _ => {}
        }
        if self.header.cwd.is_none() {
            self.header.cwd = ["cwd", "workspace"]
                .iter()
                .find_map(|key| v.get(*key).and_then(Value::as_str))
                .map(String::from);
        }
        if self.header.created_at.is_none() {
            self.header.created_at = line_timestamp(v);
        }
    }

    fn line_key(&self, v: &Value) -> String {
        v.get("uuid")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| format!("line-{}", self.line_no))
    }

    fn flush_stream(&mut self) {
        if let Some((key, text)) = self.stream.take() {
            if !text.trim().is_empty() {
                self.builder.push(
                    &key,
                    Role::Assistant,
                    TurnMeta::default(),
                    Part::Text {
                        key: key.clone(),
                        text: text.trim().to_string(),
                    },
                );
            }
        }
    }

    fn read_message(&mut self, v: &Value) {
        let message = v.get("message").unwrap_or(v);
        let role = match message
            .get("role")
            .or_else(|| v.get("type"))
            .and_then(Value::as_str)
            .map(normalize_role)
            .as_deref()
        {
            Some("user") => Role::User,
            _ => Role::Assistant,
        };
        if let Some(model) = message.get("model").and_then(Value::as_str) {
            if !model.is_empty() && !model.starts_with('<') {
                self.current_model = Some(model.to_string());
            }
        }
        if role == Role::User
            && (message["content"].is_string()
                || message["content"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item["type"] == "text")))
        {
            self.runtime.started_ms = line_timestamp(v);
            self.runtime.duration_ms = None;
        }
        self.read_usage(message);

        let key = self.line_key(v);
        let meta = TurnMeta {
            model: (role == Role::Assistant)
                .then(|| self.current_model.clone())
                .flatten(),
            timestamp_ms: line_timestamp(v),
        };
        let tool_use_result = v.get("toolUseResult");

        match message.get("content") {
            Some(Value::String(text)) => self.push_text(&key, role, meta, &key, text),
            Some(Value::Array(blocks)) => {
                for (index, block) in blocks.iter().enumerate() {
                    let part_key = format!("{key}:{index}");
                    self.read_block(&key, role, meta.clone(), &part_key, block, tool_use_result);
                }
            }
            _ => {}
        }
    }

    fn read_block(
        &mut self,
        turn_key: &str,
        role: Role,
        meta: TurnMeta,
        part_key: &str,
        block: &Value,
        tool_use_result: Option<&Value>,
    ) {
        let text_of = |key: &str| block.get(key).and_then(Value::as_str).unwrap_or("");
        match block.get("type").and_then(Value::as_str) {
            Some("text") => self.push_text(turn_key, role, meta, part_key, text_of("text")),
            Some("thinking") => {
                let text = text_of("thinking");
                if !text.trim().is_empty() {
                    self.builder.push(
                        turn_key,
                        Role::Assistant,
                        meta,
                        Part::Thinking {
                            key: part_key.into(),
                            text: text.trim().into(),
                        },
                    );
                }
            }
            Some("tool_use") => {
                let id = block.get("id").and_then(Value::as_str).unwrap_or(part_key);
                let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                let input = block.get("input").cloned().unwrap_or(Value::Null);
                self.builder.push(
                    turn_key,
                    Role::Assistant,
                    meta,
                    Part::ToolCall(ToolCall::new(id, name, input)),
                );
            }
            Some("tool_result") => {
                let id = block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let failed = block.get("is_error").and_then(Value::as_bool) == Some(true);
                let output = block
                    .get("content")
                    .and_then(crate::transcript::app_output)
                    .or_else(|| tool_result_text(block.get("content")))
                    .or_else(|| tool_use_result.and_then(stdout_and_stderr));
                let result = tool_use_result.unwrap_or(&Value::Null);
                let background = claude_background_agent_id(result).filter(|_| !failed);
                let child = background
                    .or_else(|| result["agentId"].as_str())
                    .and_then(|id| self.child_ref(id));
                let description = background.and_then(|agent| {
                    self.builder
                        .tool_call_for_child_mut(&format!("agent-{agent}"))
                        .map(|previous| previous.target.clone())
                });
                if !failed && result["success"] != false && result["task_type"] == "local_agent" {
                    if let Some(task) = result["task_id"].as_str() {
                        self.end_agent(task, None, "stopped", meta.timestamp_ms);
                    }
                }
                let duration_ms = tool_use_result
                    .and_then(|r| r.get("totalDurationMs").or_else(|| r.get("durationMs")))
                    .and_then(Value::as_i64);
                if let Some(call) = self.builder.tool_call_mut(id) {
                    call.exit_code = tool_use_result
                        .and_then(|r| r.get("exitCode").or_else(|| r.get("exit_code")))
                        .and_then(Value::as_i64);
                    if background.is_some()
                        && child.is_some()
                        && (call.kind == ToolKind::SubAgent || call.name == "SendMessage")
                    {
                        call.kind = ToolKind::SubAgent;
                        call.output = output;
                        if let Some(description) = description {
                            call.target = description;
                        }
                        call.child = child;
                        return;
                    }
                    call.finish(output, failed || call.exit_code.is_some_and(|c| c != 0));
                    call.duration_ms = duration_ms.or(call.duration_ms);
                    call.completed_at(meta.timestamp_ms);
                    if child.is_some() {
                        call.child = child;
                    }
                }
            }
            _ => {
                if let Some(text) = block.as_str() {
                    self.push_text(turn_key, role, meta, part_key, text);
                }
            }
        }
    }

    fn push_text(&mut self, turn_key: &str, role: Role, meta: TurnMeta, key: &str, text: &str) {
        if role == Role::User {
            match injected::classify(text) {
                UserRecord::Prompt(text) => self.builder.push(
                    turn_key,
                    role,
                    meta,
                    Part::Text {
                        key: key.into(),
                        text,
                    },
                ),
                UserRecord::Notice(text) => self.builder.push(
                    turn_key,
                    Role::Assistant,
                    TurnMeta {
                        model: None,
                        ..meta
                    },
                    Part::Notice {
                        key: key.into(),
                        text,
                    },
                ),
                UserRecord::Hidden => {}
            }
            return;
        }
        if text.trim().is_empty() {
            return;
        }
        self.builder.push(
            turn_key,
            role,
            meta,
            Part::Text {
                key: key.into(),
                text: text.to_string(),
            },
        );
    }

    fn read_usage(&mut self, message: &Value) {
        let Some(usage) = message.get("usage") else {
            return;
        };
        if let Some(id) = message.get("id").and_then(Value::as_str) {
            if !self.seen_usage.insert(id.to_string()) {
                return;
            }
        }
        let field = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        let used = field("input_tokens")
            + field("cache_creation_input_tokens")
            + field("cache_read_input_tokens");
        if used > 0 {
            self.runtime.context_tokens = Some(used);
            self.runtime.context_window = usage["context_window"].as_u64();
        }
        self.builder.add_usage(TokenUsage {
            input: field("input_tokens") + field("cache_creation_input_tokens"),
            output: field("output_tokens"),
            cached: field("cache_read_input_tokens"),
        });
    }

    fn agent_notice(&mut self, text: &str, at: Option<i64>) {
        let Some(body) = text.trim_start().strip_prefix("<task-notification>") else {
            return;
        };
        let Some((header, rest)) = body.split_once("<status>") else {
            return;
        };
        let Some((status, _)) = rest.split_once("</status>") else {
            return;
        };
        let tool = header
            .split_once("<tool-use-id>")
            .and_then(|(_, s)| s.split_once("</tool-use-id>"))
            .map(|(id, _)| id.trim());
        for (id, _) in header
            .split("<task-id>")
            .skip(1)
            .filter_map(|s| s.split_once("</task-id>"))
        {
            self.end_agent(id.trim(), tool, status.trim(), at);
        }
    }

    fn end_agent(&mut self, id: &str, tool: Option<&str>, status: &str, at: Option<i64>) {
        let status = match status {
            "completed" => ToolStatus::Succeeded,
            "failed" => ToolStatus::Failed,
            "stopped" | "killed" => ToolStatus::Stopped,
            _ => return,
        };
        let Some(call) = self.builder.tool_call_for_child_mut(&format!("agent-{id}")) else {
            return;
        };
        if call.status != ToolStatus::Running
            || tool.is_some_and(|key| call.key != key)
            || at
                .zip(call.started_ms)
                .is_some_and(|(end, start)| end < start)
        {
            return;
        }
        call.status = status;
        // Stop notices may be delivered hours later, on the next resume.
        if status != ToolStatus::Stopped {
            call.completed_at(at);
        }
    }

    fn child_ref(&self, agent_id: &str) -> Option<ChildRef> {
        if agent_id.is_empty() || agent_id.contains(['/', '\\']) {
            return None;
        }
        let stem = self.session_file.file_stem()?;
        let file = self
            .session_file
            .with_file_name(stem)
            .join("subagents")
            .join(format!("agent-{agent_id}.jsonl"));
        Some(ChildRef {
            id: format!("agent-{agent_id}"),
            file: file.exists().then_some(file),
        })
    }
}

fn tool_result_text(content: Option<&Value>) -> Option<String> {
    match content? {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => {
            let texts: Vec<&str> = items
                .iter()
                .filter_map(|item| item.get("text").and_then(Value::as_str))
                .collect();
            (!texts.is_empty()).then(|| texts.join("\n"))
        }
        _ => None,
    }
}

fn stdout_and_stderr(result: &Value) -> Option<String> {
    let out: Vec<&str> = ["stdout", "stderr"]
        .iter()
        .filter_map(|key| result.get(*key).and_then(Value::as_str))
        .filter(|text| !text.trim().is_empty())
        .collect();
    (!out.is_empty()).then(|| out.join("\n"))
}

pub(crate) fn parse_claude_file(path: &Path) -> std::io::Result<(ClaudeHeader, Transcript)> {
    let file = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut parser = ClaudeParser::new(path);
    for line in crate::formatting::lossy_lines(file) {
        parser.feed(&line);
    }
    Ok(parser.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{ToolKind, ToolStatus};

    fn parse(lines: &[&str]) -> Transcript {
        let mut parser = ClaudeParser::new(Path::new("/nonexistent/session.jsonl"));
        for line in lines {
            parser.feed(line);
        }
        parser.finish().1
    }

    #[test]
    fn latest_claude_input_includes_cached_tokens_and_preserves_turn_time() {
        let t = parse(&[
            r#"{"type":"assistant","message":{"role":"assistant","model":"sonnet","usage":{"input_tokens":9000},"content":"first"}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","model":"opus","usage":{"input_tokens":2,"cache_creation_input_tokens":3,"cache_read_input_tokens":700},"content":"second"}}"#,
            r#"{"type":"system","subtype":"turn_duration","durationMs":12345}"#,
        ]);
        assert_eq!(t.runtime.model.as_deref(), Some("opus"));
        assert_eq!(t.runtime.context_tokens, Some(705));
        assert_eq!(t.runtime.duration_ms, Some(12_345));
    }

    #[test]
    fn harness_records_read_as_what_the_person_did() {
        let transcript = parse(&[
            r#"{"type":"user","uuid":"a","message":{"role":"user","content":"<command-name>/model</command-name>\n<command-message>model</command-message>\n<command-args></command-args>"}}"#,
            r#"{"type":"user","uuid":"b","message":{"role":"user","content":"<local-command-stdout>Set model to Opus</local-command-stdout>"}}"#,
            r#"{"type":"user","uuid":"c","message":{"role":"user","content":"Port the parser"}}"#,
        ]);

        assert_eq!(
            transcript.first_user_text(),
            Some("Port the parser"),
            "a bare command is not the title"
        );
        let parts: Vec<&Part> = transcript.turns.iter().flat_map(|t| &t.parts).collect();
        assert!(matches!(parts[0], Part::Text { text, .. } if text == "/model"));
        assert!(matches!(parts[1], Part::Notice { text, .. } if text == "Set model to Opus"));
        assert_eq!(
            transcript.turns[1].role,
            Role::Assistant,
            "command output is not the person speaking"
        );
    }

    #[test]
    fn user_and_assistant_become_two_turns() {
        let transcript = parse(&[
            r#"{"type":"user","uuid":"u1","message":{"role":"user","content":"List skills"}}"#,
            r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","model":"claude-x","content":[{"type":"text","text":"None."}]}}"#,
        ]);
        assert_eq!(transcript.turns.len(), 2);
        assert_eq!(transcript.turns[0].role, Role::User);
        assert_eq!(transcript.turns[1].model.as_deref(), Some("claude-x"));
        assert_eq!(transcript.first_user_text(), Some("List skills"));
    }

    #[test]
    fn tool_result_pairs_with_its_call_without_a_user_turn() {
        let transcript = parse(&[
            r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test"}}]}}"#,
            r#"{"type":"user","uuid":"u2","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok","is_error":false}]}}"#,
        ]);
        assert_eq!(transcript.turns.len(), 1, "tool result adds no user turn");
        let call = transcript.tool_calls().next().expect("one call");
        assert_eq!(call.kind, ToolKind::Command);
        assert_eq!(call.target, "cargo test");
        assert_eq!(call.status, ToolStatus::Succeeded);
        assert_eq!(call.output.as_deref(), Some("ok"));
    }

    #[test]
    fn failed_tool_result_falls_back_to_structured_stdout() {
        let transcript = parse(&[
            r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"false"}}]}}"#,
            r#"{"type":"user","uuid":"u2","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","is_error":true}]},"toolUseResult":{"stdout":"hello","stderr":"warning"}}"#,
        ]);
        let call = transcript.tool_calls().next().expect("one call");
        assert_eq!(call.status, ToolStatus::Failed);
        assert_eq!(call.output.as_deref(), Some("hello\nwarning"));
    }

    #[test]
    fn unanswered_tool_call_stays_running() {
        let transcript = parse(&[
            r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"a.rs"}}]}}"#,
        ]);
        let call = transcript.tool_calls().next().expect("one call");
        assert_eq!(call.status, ToolStatus::Running);
        assert_eq!(call.kind, ToolKind::Read);
    }

    #[test]
    fn usage_is_counted_once_per_message_id() {
        let line = r#"{"type":"assistant","uuid":"a1","message":{"id":"m1","role":"assistant","usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":100},"content":[{"type":"text","text":"x"}]}}"#;
        let transcript = parse(&[line, &line.replace("\"a1\"", "\"a2\"")]);
        assert_eq!(
            transcript.usage,
            Some(TokenUsage {
                input: 10,
                output: 5,
                cached: 100
            })
        );
    }

    #[test]
    fn meta_lines_and_thinking_are_handled() {
        let transcript = parse(&[
            r#"{"type":"user","isMeta":true,"uuid":"m","message":{"role":"user","content":"<caveat>"}}"#,
            r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"done"}]}}"#,
        ]);
        assert_eq!(transcript.turns.len(), 1, "meta line skipped");
        assert!(matches!(
            transcript.turns[0].parts[0],
            Part::Thinking { .. }
        ));
    }

    #[test]
    fn background_agent_runs_follow_grouped_stops_revivals_and_queued_results() {
        let mut parser = ClaudeParser::new(Path::new("/fixture/session.jsonl"));
        let launch = |name: &str, id: &str, task: &str, result: &str| {
            let call = serde_json::json!({"type":"assistant","message":{"content":[{
                "type":"tool_use","id":id,"name":name,"input":{"description":"Review"}
            }]}});
            let response = serde_json::json!({"type":"user","toolUseResult":serde_json::from_str::<Value>(result).unwrap(),
                "message":{"content":[{"type":"tool_result","tool_use_id":id,"content":task}]}});
            [call.to_string(), response.to_string()]
        };
        for id in ["a1", "a2"] {
            let result =
                format!(r#"{{"status":"async_launched","agentId":"{id}","isAsync":true}}"#);
            for record in launch("Agent", id, id, &result) {
                parser.feed(&record);
            }
        }
        let states = |parser: &ClaudeParser| {
            parser
                .snapshot()
                .tool_calls()
                .map(|c| c.status)
                .collect::<Vec<_>>()
        };
        assert_eq!(states(&parser), [ToolStatus::Running; 2]);
        parser.feed(r#"{"type":"user","message":{"content":"<task-notification>\n<task-id>a1</task-id>\n<task-id>a2</task-id>\n<status>stopped</status>\n</task-notification>"}}"#);
        assert_eq!(states(&parser), [ToolStatus::Stopped; 2]);
        for record in launch(
            "SendMessage",
            "resume",
            "a1",
            r#"{"success":true,"resumedAgentId":"a1","revivedAgentId":"a1"}"#,
        ) {
            parser.feed(&record);
        }
        parser.feed(r#"{"type":"queue-operation","operation":"enqueue","content":"<task-notification><task-id>a1</task-id><tool-use-id>a1</tool-use-id><status>failed</status></task-notification>"}"#);
        assert_eq!(states(&parser)[2], ToolStatus::Running);
        parser.feed(r#"{"type":"attachment","attachment":{"type":"queued_command","origin":{"kind":"task-notification"},"prompt":"<task-notification><task-id>a1</task-id><tool-use-id>resume</tool-use-id><status>completed</status></task-notification>"}}"#);
        let t = parser.finish().1;
        let last = t.tool_calls().last().unwrap();
        assert_eq!(last.status, ToolStatus::Succeeded);
        assert_eq!(last.kind, ToolKind::SubAgent);
        assert_eq!(last.child.as_ref().unwrap().id, "agent-a1");
    }

    #[test]
    fn task_result_links_child_session() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let session = dir.path().join("s1.jsonl");
        let child = dir
            .path()
            .join("s1")
            .join("subagents")
            .join("agent-abc.jsonl");
        std::fs::create_dir_all(child.parent().expect("parent")).expect("mkdir");
        std::fs::write(&child, "").expect("write child");

        let mut parser = ClaudeParser::new(&session);
        parser.feed(r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Task","input":{"description":"Explore"}}]}}"#);
        parser.feed(r#"{"type":"user","uuid":"u2","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"found"}]},"toolUseResult":{"agentId":"abc","totalDurationMs":1200}}"#);
        let (_, transcript) = parser.finish();

        let call = transcript.tool_calls().next().expect("one call");
        assert_eq!(call.kind, ToolKind::SubAgent);
        assert_eq!(call.duration_ms, Some(1200));
        let link = call.child.as_ref().expect("child link");
        assert_eq!(link.id, "agent-abc");
        assert_eq!(link.file.as_deref(), Some(child.as_path()));
    }

    #[test]
    fn request_blob_replays_do_not_reopen_finished_calls() {
        let transcript = parse(&[
            r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
            r#"{"type":"user","uuid":"u2","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"a"}]}}"#,
            r#"{"type":"api-request-blob","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
        ]);
        let calls: Vec<_> = transcript.tool_calls().collect();
        assert_eq!(calls.len(), 1, "replay ignored");
        assert_eq!(calls[0].status, ToolStatus::Succeeded);
    }

    #[test]
    fn legacy_streaming_events_become_text() {
        let transcript = parse(&[
            r#"{"type":"message_start","message":{"role":"assistant"}}"#,
            r#"{"type":"content_block_delta","delta":{"text":"hel"}}"#,
            r#"{"type":"content_block_delta","delta":{"text":"lo"}}"#,
            r#"{"type":"message_stop"}"#,
        ]);
        assert_eq!(transcript.last_assistant_text(), Some("hello"));
    }
}
