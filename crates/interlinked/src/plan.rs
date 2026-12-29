//! Per-Session proposals and live checklist snapshots. Plan mode belongs to a draft.
use serde::{Deserialize, Serialize};

use crate::conversation::Composer;
use crate::runner::{PlanStep, PlanUpdate, StepStatus};
use crate::state::App;
use crate::workspace::Panel;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Plan {
    pub proposal: String,
    pub steps: Vec<PlanStep>,
    pub awaiting_answer: bool,
}

impl Plan {
    pub fn empty(&self) -> bool {
        !self.awaiting_answer && self.proposal.is_empty() && self.steps.is_empty()
    }

    pub fn update(&mut self, update: PlanUpdate) {
        match update {
            PlanUpdate::Steps(steps) => self.steps = steps,
            PlanUpdate::Task {
                id,
                subject,
                status,
                deleted,
            } => {
                if deleted {
                    self.steps.retain(|step| step.task.as_ref() != Some(&id));
                } else if let Some(step) = self
                    .steps
                    .iter_mut()
                    .find(|step| step.task.as_ref() == Some(&id))
                {
                    if let Some(label) = subject {
                        step.label = label;
                    }
                    if let Some(status) = status {
                        step.status = status;
                    }
                } else if let Some(label) = subject {
                    self.steps.retain(|step| step.task.is_some());
                    if self.steps.len() < 64 {
                        self.steps.push(PlanStep {
                            task: Some(id),
                            label,
                            status: status.unwrap_or(StepStatus::Pending),
                        });
                    }
                }
            }
            PlanUpdate::Proposal(text) => {
                self.awaiting_answer = false;
                let proposal = text
                    .trim()
                    .trim_start_matches("<proposed_plan>")
                    .trim_end_matches("</proposed_plan>")
                    .trim();
                if proposal.is_empty() || proposal == self.proposal {
                    return;
                }
                self.proposal = proposal.chars().take(32_768).collect();
                self.steps = checklist(&self.proposal);
            }
        }
    }

    pub fn progress(&self) -> String {
        if self.steps.is_empty() {
            return "Plan".into();
        }
        let done = self
            .steps
            .iter()
            .filter(|s| s.status == StepStatus::Done)
            .count();
        format!("Plan · {done}/{}", self.steps.len())
    }

    pub fn summary(&self) -> &str {
        self.steps
            .iter()
            .find(|s| s.status == StepStatus::Working)
            .or_else(|| self.steps.iter().find(|s| s.status == StepStatus::Pending))
            .map(|s| s.label.as_str())
            .unwrap_or(if self.steps.is_empty() {
                "Review proposal"
            } else {
                "Complete"
            })
    }
}

fn checklist(markdown: &str) -> Vec<PlanStep> {
    let mut code = false;
    markdown
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.starts_with("```") || line.starts_with("~~~") {
                code = !code;
                return None;
            }
            if code {
                return None;
            }
            let bullet = line
                .strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))
                .or_else(|| {
                    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
                    if rest.len() == line.len() {
                        return None;
                    }
                    rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))
                })?
                .trim();
            if let Some(done) = bullet
                .strip_prefix("[x] ")
                .or_else(|| bullet.strip_prefix("[X] "))
            {
                PlanStep::new(done, StepStatus::Done)
            } else {
                PlanStep::new(
                    bullet.strip_prefix("[ ] ").unwrap_or(bullet),
                    StepStatus::Pending,
                )
            }
        })
        .take(64)
        .collect()
}

impl Composer {
    pub fn finish_plan(&mut self, success: bool) {
        if std::mem::take(&mut self.record.plan.awaiting_answer) && success {
            if let Some(reply) = self
                .preview
                .as_ref()
                .map(|p| p.reply.as_str())
                .filter(|s| !s.trim().is_empty())
            {
                self.record.plan.update(PlanUpdate::Proposal(reply.into()));
            }
        }
    }
}

impl App {
    pub fn open_plan(&mut self) {
        if self
            .selected
            .as_ref()
            .is_some_and(|k| self.can_send(k) && self.composers.contains_key(k))
        {
            self.panel = Some(Panel::Plan);
        } else {
            self.toast("Open a live session to plan", None, true);
        }
    }

    pub fn plan_draft(&mut self, planning: bool, include_proposal: bool) {
        let Some(key) = self.selected.clone().filter(|k| self.can_send(k)) else {
            return;
        };
        let Some(c) = self.composers.get_mut(&key) else {
            return;
        };
        if include_proposal {
            if c.record.plan.proposal.is_empty() {
                return;
            }
            if !c.record.draft.empty() || !c.draft.text.trim().is_empty() {
                self.toast(
                    "Save the current draft first",
                    Some("Use the draft buffer or send it before preparing another prompt.".into()),
                    true,
                );
                return;
            }
            let request = if planning {
                "Revise this plan"
            } else {
                "Implement this plan, track progress step by step and verify the result"
            };
            c.record.draft.text = format!("{request}.\n\n{}", c.record.plan.proposal);
            if planning {
                c.record.draft.text.push_str("\n\nRequested changes — ");
            }
            c.reset_edit();
        }
        c.record.draft.plan = planning;
        self.panel = None;
        self.save_draft(&key);
        self.focus_prompt(&key);
    }

    pub fn edit_plan(&mut self, index: Option<usize>) {
        let Some(key) = self.selected.clone() else {
            return;
        };
        let Some(c) = self.composers.get_mut(&key) else {
            return;
        };
        if let Some(step) = index.and_then(|i| c.record.plan.steps.get_mut(i)) {
            step.status = if step.status == StepStatus::Done {
                StepStatus::Pending
            } else {
                StepStatus::Done
            };
        } else if index.is_none() && !c.running() {
            c.record.plan = Plan::default();
            self.panel = None;
        }
        self.save_draft(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo_app, runner::Update, scenes, workspace::Mode};

    #[test]
    fn plan_drafts_are_read_only_and_revise_or_implement_never_sends() {
        let mut app = demo_app(false);
        scenes::open(&mut app, "Fix flaky webhook");
        let key = app.selected.clone().unwrap();
        let c = app.composers.get_mut(&key).unwrap();
        c.record.mode = Mode::Auto;
        c.draft.text = "/plan Inspect the webhook".into();
        app.send_prompt(&key);
        let c = &app.composers[&key];
        assert!(c.record.draft.plan);
        assert!(!c.running());
        assert_eq!(c.draft.text, "Inspect the webhook");
        app.send_prompt(&key);
        let c = &app.composers[&key];
        assert_eq!(c.current_mode(), Mode::ReadOnly);
        assert!(c.record.active.as_ref().unwrap().plan);
        let generation = c.generation;
        app.turn_update(
            key.clone(),
            generation,
            Update::Text("1. Check\n2. Test".into()),
        );
        app.turn_update(key.clone(), generation, Update::Settled);
        app.turn_update(
            key.clone(),
            generation,
            Update::Text("Background result".into()),
        );
        app.turn_update(key.clone(), generation, Update::Finished(Ok(())));
        assert_eq!(app.composers[&key].current_mode(), Mode::Auto);
        assert_eq!(
            app.work.records[&key.row_key()].plan.progress(),
            "Plan · 0/2"
        );
        app.open_plan();
        app.plan_draft(true, true);
        let revision = app.composers[&key].draft.text.clone();
        assert!(revision.starts_with("Revise"));
        assert!(app.composers[&key].record.draft.plan);
        app.plan_draft(false, true);
        assert_eq!(app.composers[&key].draft.text, revision);
        let c = app.composers.get_mut(&key).unwrap();
        c.record.draft = Default::default();
        c.reset_edit();
        app.plan_draft(false, true);
        let c = &app.composers[&key];
        assert!(!c.running());
        assert!(!c.record.draft.plan);
        assert!(c.draft.text.starts_with("Implement"));
        assert!(c.draft.text.ends_with("2. Test"));
    }

    #[test]
    fn incremental_claude_tasks_are_idempotent() {
        let mut plan = Plan::default();
        let task = |subject: Option<&str>, status, deleted| PlanUpdate::Task {
            id: "1".into(),
            subject: subject.map(str::to_string),
            status,
            deleted,
        };
        for _ in 0..2 {
            plan.update(task(Some("Check"), Some(StepStatus::Pending), false));
            plan.update(task(None, Some(StepStatus::Done), false));
        }
        assert_eq!(plan.progress(), "Plan · 1/1");
        plan.update(task(None, None, true));
        assert!(plan.empty());
    }
    #[test]
    fn proposals_are_bounded_and_survive_replay_and_relaunch() {
        let mut plan = Plan::default();
        let event = PlanUpdate::Proposal(
            "<proposed_plan>\n1. Read\n2) Test\n- [x] Done\n```\n- ignore\n```\n</proposed_plan>"
                .into(),
        );
        plan.update(event.clone());
        assert_eq!(plan.progress(), "Plan · 1/3");
        plan.steps[0].status = StepStatus::Done;
        let mut restored: Plan =
            serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();
        restored.update(event);
        assert_eq!(restored.progress(), "Plan · 2/3");
        assert_eq!(restored.summary(), "Test");
        assert!(!restored.proposal.contains("proposed_plan>"));
        assert_eq!(checklist(&"- Item\n".repeat(200)).len(), 64);
    }
}
