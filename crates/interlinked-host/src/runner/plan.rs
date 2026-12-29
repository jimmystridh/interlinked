//! Native root-turn proposals and progress. Snapshots replace previous steps on replay.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

use super::{Channel, Update};

pub(super) const INSTRUCTIONS: &str = "\n\n[Interlinked Plan mode] Inspect and propose a plan only. Do not implement, modify project files, or leave Plan mode. Return the proposed plan as a numbered list of steps in your final answer. Include verification.";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PlanUpdate {
    Steps(Vec<PlanStep>),
    Proposal(String),
    Task {
        id: String,
        subject: Option<String>,
        status: Option<StepStatus>,
        deleted: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanStep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    pub label: String,
    pub status: StepStatus,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    Working,
    Done,
}

impl PlanStep {
    pub fn new(label: &str, status: StepStatus) -> Option<Self> {
        let label = label.trim();
        (!label.is_empty()).then(|| Self {
            task: None,
            label: label.chars().take(512).collect(),
            status,
        })
    }

    fn from_entry(v: &Value) -> Option<Self> {
        let label = v.get("step").or_else(|| v.get("content"))?.as_str()?;
        Self::new(
            label,
            match v["status"].as_str() {
                Some("inProgress" | "in_progress") => StepStatus::Working,
                Some("completed") => StepStatus::Done,
                _ => StepStatus::Pending,
            },
        )
    }
}

// Claude emits the editable task id only with a successful tool result. Pair
// each result with the root call, even when several calls finish out of order.
#[derive(Default)]
pub(super) struct ClaudeTasks(HashMap<String, (String, Value)>);

fn task_id(id: &Value) -> Option<String> {
    id.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map(str::to_owned)
}

fn task_status(status: &Value) -> Option<StepStatus> {
    match status.as_str()? {
        "pending" => Some(StepStatus::Pending),
        "in_progress" => Some(StepStatus::Working),
        "completed" => Some(StepStatus::Done),
        _ => None,
    }
}

impl ClaudeTasks {
    pub(super) fn begin(&mut self, id: &str, name: &str, input: &Value) {
        if self.0.len() < 64 && matches!(name, "TaskCreate" | "TaskList" | "TaskUpdate") {
            self.0.insert(id.into(), (name.into(), serde_json::json!({
                "taskId":input["taskId"], "subject":input["subject"], "status":input["status"],
            })));
        }
    }
    pub(super) fn finish(&mut self, user: &claude_agents_sdk::UserMessage, ui: &Channel) {
        use claude_agents_sdk::{ContentBlock, UserMessageContent};
        let UserMessageContent::Blocks(blocks) = &user.content else {
            return;
        };
        for block in blocks {
            let ContentBlock::ToolResult(r) = block else {
                continue;
            };
            let Some((name, input)) = self.0.remove(&r.tool_use_id) else {
                continue;
            };
            if r.is_error == Some(true) {
                continue;
            }
            if let Some(update) = user
                .tool_use_result
                .as_ref()
                .or(r.content.as_ref())
                .and_then(|result| task_update(&name, &input, result))
            {
                ui.send(Update::Plan(update));
            }
        }
    }
}

fn task_update(name: &str, input: &Value, result: &Value) -> Option<PlanUpdate> {
    if result["success"] == false {
        return None;
    }
    if name == "TaskList" {
        let tasks = result["tasks"].as_array()?;
        let steps = tasks
            .iter()
            .filter_map(|task| {
                let mut step =
                    PlanStep::new(task["subject"].as_str()?, task_status(&task["status"])?)?;
                step.task = Some(task_id(&task["id"])?);
                Some(step)
            })
            .take(64)
            .collect();
        return Some(PlanUpdate::Steps(steps));
    }
    let creating = name == "TaskCreate";
    let text = result.as_str().and_then(|s| {
        s.strip_prefix("Task #")?
            .split_once(" created successfully: ")
    });
    let task = &result["task"];
    let id = if creating {
        task_id(&task["id"]).or_else(|| task_id(&Value::String(text?.0.into())))?
    } else {
        if result
            .as_str()
            .is_some_and(|s| !s.starts_with("Updated task #"))
        {
            return None;
        }
        task_id(&input["taskId"]).or_else(|| task_id(&result["taskId"]))?
    };
    let subject = task["subject"]
        .as_str()
        .or(text.map(|t| t.1))
        .or(input["subject"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(512).collect());
    let status = if creating {
        Some(StepStatus::Pending)
    } else {
        task_status(&input["status"])
    };
    Some(PlanUpdate::Task {
        id,
        subject,
        status,
        deleted: input["status"] == "deleted",
    })
}

impl Channel {
    pub(super) fn plan_steps(&self, entries: Option<&Value>) {
        if let Some(items) = entries.and_then(Value::as_array) {
            let steps: Vec<_> = items
                .iter()
                .filter_map(PlanStep::from_entry)
                .take(64)
                .collect();
            if items.is_empty() || !steps.is_empty() {
                self.send(Update::Plan(PlanUpdate::Steps(steps)));
            }
        }
    }

    pub(super) fn proposal(&self, text: Option<&Value>) {
        if let Some(text) = text
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.send(Update::Plan(PlanUpdate::Proposal(
                text.chars().take(32_768).collect(),
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn claude_task_results_preserve_identifiers_and_ignore_failures() {
        let created = task_update(
            "TaskCreate",
            &json!({}),
            &json!("Task #7 created successfully: Check"),
        )
        .unwrap();
        assert_eq!(
            Some(created),
            task_update(
                "TaskCreate",
                &json!({}),
                &json!({"task":{"id":"7","subject":"Check"}})
            )
        );
        let input = json!({"taskId":"7","status":"completed"});
        assert!(task_update("TaskUpdate", &input, &json!({"success":false})).is_none());
        assert!(matches!(
            task_update("TaskUpdate", &input, &json!({"success":true})),
            Some(PlanUpdate::Task {
                status: Some(StepStatus::Done),
                ..
            })
        ));
        assert!(
            matches!(task_update("TaskList",&json!({}),&json!({"tasks":[{"id":"7","subject":"Check","status":"completed"}]})),Some(PlanUpdate::Steps(steps)) if steps[0].task.as_deref()==Some("7"))
        );
    }
    #[test]
    fn native_plan_steps_match_across_harnesses() {
        let codex = PlanStep::from_entry(&json!({"step":"Test","status":"inProgress"})).unwrap();
        assert_eq!(codex.status, StepStatus::Working);
        assert_eq!(
            Some(codex),
            PlanStep::from_entry(&json!({"content":"Test","status":"in_progress"}))
        );
        assert_eq!(
            PlanStep::from_entry(&json!({"content":"Test","status":"completed"}))
                .unwrap()
                .status,
            StepStatus::Done
        );
        assert!(PlanStep::from_entry(&json!({"content":"  "})).is_none());
    }
}
