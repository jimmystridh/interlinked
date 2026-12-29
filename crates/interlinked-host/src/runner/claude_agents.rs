//! Claude's parent can return a result while background agents still own work.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

use super::{AgentStop, Channel, Update};
use uuid::Uuid;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentActivity {
    pub waiting: bool,
    pub running: Vec<BackgroundAgent>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundAgent {
    pub id: String,
    pub description: String,
    pub detail: String,
    /// Commands and scheduled tasks also hold the worker open.
    #[serde(default)]
    pub is_task: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<AgentStop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<AgentMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent: Vec<String>,
}

/// The worker issues a fresh capability after each accepted message. A replay
/// cannot target a revived agent, and a timeout never causes an automatic retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentMessage {
    Ready(Uuid),
    Sending(Uuid),
    Accepted(Uuid, Uuid),
    Unconfirmed(Uuid),
}

impl AgentMessage {
    pub(super) fn ready() -> Self {
        Self::Ready(Uuid::new_v4())
    }

    pub fn token(self) -> Option<Uuid> {
        match self {
            Self::Ready(token) | Self::Accepted(_, token) => Some(token),
            _ => None,
        }
    }
}

impl BackgroundAgent {
    pub(super) fn note(&mut self, text: &str) {
        let line: String = text
            .trim()
            .chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .take(600)
            .collect();
        if line.is_empty() || self.recent.last() == Some(&line) {
            return;
        }
        if self.recent.len() >= 8 {
            self.recent.remove(0);
        }
        self.recent.push(line);
    }

    pub(super) fn begin_message(&mut self, token: Uuid) -> bool {
        if self.message.and_then(AgentMessage::token) != Some(token)
            || !matches!(self.stop, Some(AgentStop::Ready(_)))
        {
            return false;
        }
        self.message = Some(AgentMessage::Sending(token));
        true
    }

    pub(super) fn receipt(&mut self, token: Uuid, accepted: bool) {
        if self.message == Some(AgentMessage::Sending(token)) {
            self.message = Some(if accepted {
                AgentMessage::Accepted(token, Uuid::new_v4())
            } else {
                AgentMessage::Unconfirmed(token)
            });
        }
    }
}

#[derive(Default)]
struct Run {
    run_id: String,
    tool: Option<String>,
    partial: String,
    published: usize,
    missing: bool,
    background: bool,
    agent: BackgroundAgent,
}

#[derive(Default)]
pub(super) struct Agents {
    tasks: BTreeMap<String, Run>,
    last: AgentActivity,
    retired: BTreeSet<(String, String)>,
    pub(super) owed: BTreeSet<String>,
}

fn name(data: &Value) -> Option<String> {
    data["description"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            s.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(180)
                .collect()
        })
}

fn is_tracked_task(data: &Value) -> bool {
    data["ambient"] != true
        && (matches!(
            data["task_type"].as_str(),
            Some(
                "local_agent"
                    | "remote_agent"
                    | "local_bash"
                    | "remote_bash"
                    | "background_shell"
                    | "workflow"
                    | "local_workflow"
                    | "scheduled_task"
                    | "scheduled_wakeup"
            )
        ) || (data["task_type"].is_null() && data["subagent_type"].is_string()))
}

impl Agents {
    pub(super) fn begin_message(&mut self, token: Uuid) -> Option<String> {
        self.tasks.values_mut().find_map(|r| {
            (r.background && !r.missing && !r.agent.is_task && r.agent.begin_message(token))
                .then(|| r.agent.id.clone())
        })
    }

    pub(super) fn receipt(&mut self, token: Uuid, accepted: bool) {
        for run in self.tasks.values_mut() {
            run.agent.receipt(token, accepted);
        }
    }

    fn child_run(&mut self, tool: &str) -> Option<&mut Run> {
        let mut matches = self
            .tasks
            .values_mut()
            .filter(|r| !r.missing && r.tool.as_deref() == Some(tool) && !tool.is_empty());
        let one = matches.next()?;
        matches.next().is_none().then_some(one)
    }

    pub(super) fn child(&mut self, tool: &str) -> Option<&mut BackgroundAgent> {
        let run = self.child_run(tool)?;
        run.partial.clear();
        run.published = 0;
        Some(&mut run.agent)
    }

    pub(super) fn stream(&mut self, tool: &str, event: &Value) {
        let Some(run) = self.child_run(tool) else {
            return;
        };
        if event["type"] == "content_block_stop" {
            run.agent.note(&run.partial);
            if run.published > 0 {
                run.agent.detail.clear();
            }
            run.partial.clear();
            run.published = 0;
        } else if event["delta"]["type"] == "text_delta" {
            let Some(text) = event["delta"]["text"].as_str() else {
                return;
            };
            run.partial.push_str(text);
            if run.partial.len() > 1024 {
                let keep = run.partial.ceil_char_boundary(run.partial.len() - 1024);
                run.partial.drain(..keep);
            }
            if run.published == 0 || run.published + text.len() >= 256 {
                run.agent.detail.clone_from(&run.partial);
                run.published = 1;
            } else {
                run.published += text.len();
            }
        } else if let Some(name) = event["content_block"]["name"].as_str() {
            run.agent.note(name);
        }
    }

    pub(super) fn begin_stop(&mut self, token: Uuid) -> Option<String> {
        let run = self.tasks.values_mut().find(|r| {
            r.background && !r.missing && r.agent.stop.and_then(AgentStop::token) == Some(token)
        })?;
        run.agent.stop = Some(AgentStop::Stopping(token));
        Some(run.agent.id.clone())
    }

    pub(super) fn unconfirmed(&mut self, token: Uuid) {
        for control in self
            .tasks
            .values_mut()
            .filter_map(|run| run.agent.stop.as_mut())
        {
            control.unconfirmed(token);
        }
    }

    pub(super) fn missing(&self) -> bool {
        self.running()
            && self
                .tasks
                .values()
                .filter(|r| r.background)
                .all(|r| r.missing)
    }

    pub(super) fn running(&self) -> bool {
        self.tasks.values().any(|r| r.background)
    }

    pub(super) fn publish(&mut self, ui: &Channel, waiting: bool) {
        let next = AgentActivity {
            waiting,
            running: self
                .tasks
                .values()
                .filter(|r| r.background)
                .map(|r| r.agent.clone())
                .collect(),
        };
        if next != self.last {
            self.last = next.clone();
            ui.send(Update::Agents(next));
        }
    }

    fn start(&mut self, id: &str, data: &Value, background: bool) {
        if data["run_id"]
            .as_str()
            .is_some_and(|key| self.retired.contains(&(id.to_owned(), key.to_owned())))
        {
            return;
        }
        let run = self.tasks.entry(id.to_owned()).or_default();
        run.missing = false;
        if let Some(key) = data["run_id"].as_str() {
            if !run.run_id.is_empty() && key != run.run_id {
                self.retired.insert((id.to_owned(), run.run_id.clone()));
            }
            if run.run_id != key {
                run.agent = BackgroundAgent::default();
                run.tool = None;
                run.partial.clear();
                run.published = 0;
                run.run_id = key.into();
            }
        }
        run.background = background;
        run.agent.id = id.into();
        run.agent.is_task = !matches!(
            data["task_type"].as_str(),
            None | Some("local_agent" | "remote_agent")
        );
        if let Some(tool) = data["tool_use_id"].as_str() {
            run.tool = Some(tool.into());
        }
        if !id.trim().is_empty() && data["task_id"] == id {
            run.agent.stop.get_or_insert_with(AgentStop::ready);
            if !run.agent.is_task && data["accepts_messages"] == true {
                run.agent.message.get_or_insert_with(AgentMessage::ready);
            } else if data["accepts_messages"] == false || run.agent.is_task {
                run.agent.message = None;
            }
        }
        if let Some(label) = name(data) {
            run.agent.description = label;
        }
    }

    // Older CLIs also report launches and revivals in the tool result.
    pub(super) fn tool_result(&mut self, result: &Value) {
        if let Some(id) = agent_history_lib::claude_background_agent_id(result) {
            self.start(id, result, true);
        }
    }

    pub(super) fn system(&mut self, kind: &str, data: &Value, ui: &Channel) {
        if kind == "background_tasks_changed" {
            let Some(tasks) = data["tasks"].as_array() else {
                return;
            };
            for (id, run) in &mut self.tasks {
                run.missing = !tasks
                    .iter()
                    .any(|t| t["task_id"] == *id && is_tracked_task(t));
                if run.missing {
                    run.agent.stop = None;
                    run.agent.message = None;
                }
            }
            for task in tasks.iter().filter(|t| is_tracked_task(t)) {
                if let Some(id) = task["task_id"].as_str() {
                    self.start(id, task, true);
                }
            }
            return;
        }
        let Some(id) = data["task_id"].as_str() else {
            return;
        };
        if kind == "task_started" {
            if is_tracked_task(data) {
                self.start(id, data, data["is_backgrounded"] != false);
            }
            return;
        }
        let Some(run) = self.tasks.get_mut(id) else {
            return;
        };
        if data["run_id"]
            .as_str()
            .is_some_and(|key| !run.run_id.is_empty() && key != run.run_id)
        {
            return;
        }
        let status = match kind {
            "task_updated" => {
                let patch = &data["patch"];
                if let Some(bg) = patch["is_backgrounded"].as_bool() {
                    if bg != run.background && !id.trim().is_empty() {
                        run.agent.stop = bg.then(AgentStop::ready);
                        run.agent.message = None;
                    }
                    run.background = bg;
                }
                if let Some(accepts) = patch["accepts_messages"].as_bool() {
                    if accepts && !run.agent.is_task {
                        run.agent.message.get_or_insert_with(AgentMessage::ready);
                    } else {
                        run.agent.message = None;
                    }
                }
                if let Some(label) = name(patch) {
                    run.agent.description = label;
                }
                patch["status"].as_str()
            }
            "task_progress" => {
                let mut detail = Vec::new();
                if let Some(tool) = data["last_tool_name"].as_str() {
                    detail.push(tool.chars().take(80).collect::<String>());
                }
                if let Some(n) = data["usage"]["tool_uses"].as_u64() {
                    detail.push(format!("{n} tool calls"));
                }
                let detail = detail.join(" · ");
                if let Some(line) = data["summary"]
                    .as_str()
                    .or_else(|| data["description"].as_str())
                {
                    run.agent.note(line);
                } else {
                    run.agent.note(&detail);
                }
                run.agent.detail = detail;
                return;
            }
            "task_notification" => data["status"].as_str(),
            _ => return,
        };
        let outcome = match status {
            Some("completed") => "completed",
            Some("failed") => "failed",
            Some("killed" | "stopped") => "stopped",
            _ => return,
        };
        if !run.run_id.is_empty() {
            self.retired.insert((id.into(), run.run_id.clone()));
        }
        if run.background {
            if outcome == "completed" {
                self.owed.insert(format!("{id}/{}", run.run_id));
            }
            let what = if run.agent.is_task { "Task" } else { "Agent" };
            ui.working(&format!("{what} {outcome} · {}", run.agent.description));
        }
        self.tasks.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn live_work_rejects_replayed_messages_and_clears_a_revived_agents_details() {
        let mut agents = Agents::default();
        let data = |run| json!({"task_type":"local_agent","tool_use_id":"fork","task_id":"a","run_id":run,"accepts_messages":true});
        agents.start("a", &data("first"), true);
        let token = agents.tasks["a"].agent.message.unwrap().token().unwrap();
        agents.stream(
            "other",
            &json!({"delta":{"type":"text_delta","text":"other"}}),
        );
        agents.stream(
            "fork",
            &json!({"delta":{"type":"thinking_delta","thinking":"private"}}),
        );
        assert!(agents.tasks["a"].agent.detail.is_empty());
        agents.stream(
            "fork",
            &json!({"delta":{"type":"text_delta","text":"testing"}}),
        );
        assert_eq!(agents.tasks["a"].agent.detail, "testing");
        assert_eq!(agents.begin_message(token).as_deref(), Some("a"));
        assert!(agents.begin_message(token).is_none());
        agents.start("a", &data("second"), true);
        agents.receipt(token, true);
        let current = &agents.tasks["a"].agent;
        assert!(current.detail.is_empty() && current.recent.is_empty());
        let next = current.message.unwrap().token().unwrap();
        assert_ne!(token, next);
        assert!(agents.begin_message(token).is_none());
        assert_eq!(agents.begin_message(next).as_deref(), Some("a"));
        agents.receipt(next, false);
        assert_eq!(
            agents.tasks["a"].agent.message,
            Some(AgentMessage::Unconfirmed(next))
        );
        assert!(agents.begin_message(next).is_none());
    }

    #[test]
    fn live_work_old_snapshots_are_read_only_and_output_is_bounded() {
        let mut task: BackgroundAgent =
            serde_json::from_value(json!({"id":"abc","description":"Task","detail":""})).unwrap();
        assert!(task.stop.is_none() && task.message.is_none());
        for i in 0..10 {
            task.note(&format!("{i}{}", "🦀".repeat(900)));
        }
        assert_eq!(task.recent.len(), 8);
        assert_eq!(task.recent[0].chars().count(), 600);
        assert!(task.recent[0].starts_with('2'));
    }
}
