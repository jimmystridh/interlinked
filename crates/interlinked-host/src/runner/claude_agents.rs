//! Claude's parent can return a result while background agents still own work.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use super::{Channel, Update};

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
}

#[derive(Default)]
struct Run {
    run_id: String,
    background: bool,
    agent: BackgroundAgent,
}

#[derive(Default)]
pub(super) struct Agents {
    tasks: BTreeMap<String, Run>,
    last: AgentActivity,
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

fn is_agent(data: &Value) -> bool {
    data["ambient"] != true
        && (matches!(
            data["task_type"].as_str(),
            Some("local_agent" | "remote_agent")
        ) || (data["task_type"].is_null() && data["subagent_type"].is_string()))
}

impl Agents {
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
        let run = self.tasks.entry(id.to_owned()).or_default();
        if let Some(key) = data["run_id"].as_str() {
            if key < run.run_id.as_str() {
                return;
            }
            if run.run_id != key {
                run.agent.detail.clear();
                run.run_id = key.into();
            }
        }
        run.background = background;
        run.agent.id = id.into();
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
            self.tasks.retain(|id, r| {
                !r.background || tasks.iter().any(|t| t["task_id"] == *id && is_agent(t))
            });
            for task in tasks.iter().filter(|t| is_agent(t)) {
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
            if is_agent(data) {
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
                    run.background = bg;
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
                run.agent.detail = detail.join(" · ");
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
        if run.background {
            ui.working(&format!("Agent {outcome} · {}", run.agent.description));
        }
        self.tasks.remove(id);
    }
}
