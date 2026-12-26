use rune::TextEdit;
use serde::{Deserialize, Serialize};

use crate::catalog::SessionKey;
use crate::state::App;
use crate::workspace::{Draft, Panel};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Status {
    Active,
    Paused,
    Blocked,
    Complete,
    Limit,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Goal {
    pub objective: String,
    pub status: Status,
    pub limit: u16,
    pub used: u16,
}

impl Goal {
    pub fn label(&self) -> String {
        let status = match self.status {
            Status::Active => "Active",
            Status::Paused => "Paused",
            Status::Blocked => "Needs input",
            Status::Complete => "Complete",
            Status::Limit => "Budget reached",
        };
        format!("{status} · {} of {} turns", self.used, self.limit)
    }

    pub fn active(&self) -> bool {
        self.status == Status::Active && self.used < self.limit
    }

    pub fn next_turn(&mut self) -> Option<Draft> {
        if !self.active() {
            return None;
        }
        self.used += 1;
        Some(Draft {
            text: format!(
                "Session goal (turn {} of {}): {}\n\nWork toward this goal within the current permissions. Verify results. End with exactly one status on its own line: [[goal:complete]] when verified, [[goal:blocked]] if you need input, or [[goal:continue]] if another turn of work is needed. Summarize progress before the status.",
                self.used, self.limit, self.objective
            ),
            ..Default::default()
        })
    }

    pub fn finish(&mut self, reply: &str, interrupted: bool) {
        if self.status != Status::Active {
            return;
        }
        self.status = match reply.trim().lines().next_back().map(str::trim) {
            _ if interrupted => Status::Paused,
            Some("[[goal:complete]]") => Status::Complete,
            Some("[[goal:blocked]]") => Status::Blocked,
            Some("[[goal:continue]]") if self.used < self.limit => Status::Active,
            Some("[[goal:continue]]") => Status::Limit,
            _ => Status::Paused,
        };
    }
}

pub struct Editor {
    pub key: SessionKey,
    pub text: TextEdit,
    pub turns: u16,
}

impl App {
    pub fn edit_goal(&mut self, objective: &str) {
        let Some(key) = self
            .selected
            .clone()
            .filter(|k| self.can_send(k) && self.composers.contains_key(k))
        else {
            self.toast("Open a live session to set a goal", None, true);
            return;
        };
        let mut text = TextEdit::new(objective);
        text.focused = true;
        self.panel = Some(Panel::Goal(Editor {
            key,
            text,
            turns: 3,
        }));
    }

    pub fn start_goal(&mut self) {
        let Some(Panel::Goal(edit)) = &self.panel else {
            return;
        };
        let key = edit.key.clone();
        if !self.can_send(&key)
            || self.selected.as_ref() != Some(&key)
            || !matches!(edit.turns, 1 | 3 | 5 | 10)
        {
            return;
        }
        let Some(c) = self.composers.get_mut(&key) else {
            return;
        };
        if c.running()
            || !c.record.queue.is_empty()
            || c.record.linking.is_some()
            || c.record.start.as_ref().is_some_and(|s| s.bound.is_some())
        {
            self.toast("Finish pending work before starting a goal", None, true);
            return;
        }
        let mut goal = c.record.goal.clone().unwrap_or_else(|| Goal {
            objective: edit.text.text.trim().to_owned(),
            status: Status::Active,
            limit: 0,
            used: 0,
        });
        if goal.objective.is_empty() || goal.status == Status::Complete {
            return;
        }
        if goal.used >= goal.limit {
            goal.limit = goal.used.saturating_add(edit.turns);
        }
        goal.status = Status::Active;
        c.record.goal = Some(goal);
        c.paused = false;
        self.panel = None;
        self.save_draft(&key);
        self.drain_queues();
    }

    pub fn pause_goal(&mut self, key: &SessionKey) {
        if let Some(c) = self.composers.get_mut(key) {
            if let Some(goal) = c.record.goal.as_mut() {
                goal.status = Status::Paused;
                if c.goal_turn {
                    c.stop();
                }
                self.save_draft(key);
            }
        }
    }

    pub fn clear_goal(&mut self, key: &SessionKey) {
        if let Some(c) = self.composers.get_mut(key).filter(|c| !c.running()) {
            c.record.goal = None;
            self.save_draft(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{conversation::Composer, runner::Update, workspace::Record};

    fn example() -> Goal {
        Goal {
            objective: "Fix build".into(),
            status: Status::Active,
            used: 0,
            limit: 2,
        }
    }

    #[test]
    fn only_a_final_continue_marker_can_request_another_turn_within_budget() {
        for (text, interrupted, expected) in [
            ("[[goal:continue]]\nmore", false, Status::Paused),
            ("[[goal:continue]]", true, Status::Paused),
            ("All done!\n[[goal:complete]]", false, Status::Complete),
            ("[[goal:blocked]]", false, Status::Blocked),
        ] {
            let mut goal = example();
            goal.next_turn().unwrap();
            goal.finish(text, interrupted);
            assert_eq!(goal.status, expected);
            assert!(goal.next_turn().is_none());
        }
        let mut goal = example();
        for n in 1..=2 {
            assert!(goal
                .next_turn()
                .unwrap()
                .text
                .contains(&format!("turn {n} of 2")));
            goal.finish("[[goal:continue]]", false);
        }
        assert_eq!(goal.status, Status::Limit);
        assert!(goal.next_turn().is_none());
    }

    #[test]
    fn goals_resume_only_on_request_after_restarting() {
        let c = Composer::restore(
            Record {
                goal: Some(example()),
                ..Default::default()
            },
            None,
        );
        assert_eq!(c.record.goal.unwrap().status, Status::Paused);
    }

    #[test]
    fn a_goal_runs_in_the_original_session_and_leaves_the_draft_alone() {
        let mut s = crate::demo_app(false);
        crate::scenes::open(&mut s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        s.insert_text(&key, "Unsent draft");
        s.edit_goal("Fix build");
        s.start_goal();
        let generation = s.composers[&key].generation;
        assert!(s.composers[&key].goal_turn);
        crate::scenes::open(&mut s, "Retry billing client");
        s.turn_update(
            key.clone(),
            generation,
            Update::Text("[[goal:continue]]".into()),
        );
        s.turn_update(key.clone(), generation, Update::Finished(Ok(())));
        let c = &s.composers[&key];
        assert_eq!(c.generation, generation + 1);
        assert_eq!(c.record.goal.as_ref().unwrap().used, 2);
        s.turn_update(
            key.clone(),
            generation + 1,
            Update::Finished(Err("offline".into())),
        );
        let c = &s.composers[&key];
        assert_eq!(c.record.goal.as_ref().unwrap().status, Status::Paused);
        assert!(c.record.queue.is_empty());
        assert_eq!(c.draft.text, "Unsent draft");
    }
}
