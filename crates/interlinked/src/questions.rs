//! Portable questions are ordinary read-only turns. A reply is always a new draft.
use serde::{Deserialize, Serialize};

use crate::conversation::Composer;
use crate::state::App;
use crate::workspace::Draft;

const REQUEST: &str =
    "Help me decide. Ask one multiple-choice question about the following topic.\n\n";
const FORMAT: &str = "\n\nDo not implement anything or invoke a question tool. Return only JSON with a question, a boolean multiple (true only when several answers can apply), and two to eight distinct, concise option strings. Example schema\n{\"question\":\"Which approach?\",\"multiple\":false,\"options\":[\"First\",\"Second\"]}";

pub fn prepare(draft: &mut Draft) {
    if requested(draft) {
        draft.guidance.instructions.push_str(FORMAT);
        draft.guidance.without_managed_tools = true;
    }
}

pub fn request(topic: &str) -> String {
    format!("{REQUEST}{topic}")
}

pub fn requested(draft: &Draft) -> bool {
    draft.text.starts_with(REQUEST)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Question {
    pub question: String,
    #[serde(default)]
    pub multiple: bool,
    pub options: Vec<String>,
    #[serde(default)]
    pub selected: Vec<usize>,
}

impl Question {
    fn parse(reply: &str) -> Option<Self> {
        if reply.len() > 16_384 {
            return None;
        }
        let text = reply.trim();
        let data = if text.starts_with("```") {
            text.strip_prefix("```json")
                .or_else(|| text.strip_prefix("```"))?
                .strip_suffix("```")?
                .trim()
        } else {
            text
        };
        let mut question: Self = serde_json::from_str(data).ok()?;
        question.selected.clear();
        question.question = question.question.trim().into();
        if !(2..=8).contains(&question.options.len())
            || question.question.is_empty()
            || question.question.len() > 1024
        {
            return None;
        }
        let mut seen = std::collections::HashSet::new();
        for option in &mut question.options {
            *option = option.trim().into();
            if option.is_empty()
                || option.len() > 512
                || option.contains(['\n', '\r'])
                || !seen.insert(option.to_lowercase())
            {
                return None;
            }
        }
        Some(question)
    }

    fn toggle(&mut self, index: usize) {
        if index >= self.options.len() {
            return;
        }
        if let Some(position) = self.selected.iter().position(|&n| n == index) {
            self.selected.remove(position);
        } else {
            if !self.multiple {
                self.selected.clear();
            }
            self.selected.push(index);
        }
    }

    fn answer(&self) -> Option<String> {
        let choices = self
            .selected
            .iter()
            .map(|&i| self.options.get(i).map(String::as_str))
            .collect::<Option<Vec<_>>>()?;
        (!choices.is_empty()).then(|| {
            format!(
                "My answer to “{}” is {}.",
                self.question,
                choices.join(", ")
            )
        })
    }
}

impl Composer {
    pub fn finish_question(&mut self) {
        if self.record.parent_replied || !self.record.active.as_ref().is_some_and(requested) {
            return;
        }
        if let Some(question) = self
            .preview
            .as_ref()
            .and_then(|p| Question::parse(&p.reply))
        {
            self.record.question = Some(question);
        }
    }
}

impl App {
    pub fn choose_option(&mut self, index: usize) {
        let Some(key) = self.selected.clone() else {
            return;
        };
        let Some(question) = self
            .composers
            .get_mut(&key)
            .and_then(|c| c.record.question.as_mut())
        else {
            return;
        };
        question.toggle(index);
        self.save_draft(&key);
    }

    pub fn close_question(&mut self, prepare: bool) {
        let Some(key) = self.selected.clone() else {
            return;
        };
        self.save_draft(&key);
        let Some(c) = self.composers.get_mut(&key) else {
            return;
        };
        if prepare {
            let Some(answer) = c.record.question.as_ref().and_then(Question::answer) else {
                return;
            };
            if !c.record.draft.empty() || c.record.draft.plan {
                c.record.stashes.push(std::mem::take(&mut c.record.draft));
            }
            c.record.draft.text = answer;
            c.reset_edit();
        }
        c.record.question = None;
        self.panel = None;
        self.save_draft(&key);
        self.focus_prompt(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo_app, runner::Update, scenes, workspace::Mode};

    #[test]
    fn portable_questions_reject_duplicates_and_model_selected_answers() {
        assert!(Question::parse(r#"{"question":"Which?", "options":["X"," x"]}"#).is_none());
        let mut q = Question::parse(r#"{"question":"Which?", "options":["X","Y"],"selected":[0]}"#)
            .unwrap();
        assert!(q.answer().is_none());
        q.toggle(1);
        q.toggle(0);
        assert_eq!(q.answer().as_deref(), Some("My answer to “Which?” is X."));
        q.toggle(0);
        assert!(q.answer().is_none());
    }

    #[test]
    fn portable_question_preserves_current_draft_and_never_responds_without_send() {
        let mut app = demo_app(false);
        scenes::open(&mut app, "Fix flaky webhook");
        let key = app.selected.clone().unwrap();
        let c = app.composers.get_mut(&key).unwrap();
        c.record.mode = Mode::Auto;
        c.draft.text = "/ask Deployment targets".into();
        app.send_prompt(&key);
        assert!(!app.running(&key));
        app.send_prompt(&key);
        let c = &app.composers[&key];
        assert_eq!(c.current_mode(), Mode::ReadOnly);
        let generation = c.generation;
        app.turn_update(key.clone(),generation,Update::Text("```json\n{\"question\":\"Which?\",\"multiple\":true,\"options\":[\"A\",\"B\"]}\n```".into()));
        app.turn_update(key.clone(), generation, Update::Finished(Ok(())));
        app.composers.get_mut(&key).unwrap().draft.text = "Personal draft".into();
        app.choose_option(0);
        app.choose_option(1);
        app.close_question(true);
        let c = &app.composers[&key];
        assert_eq!(c.draft.text, "My answer to “Which?” is A, B.");
        assert_eq!(c.record.stashes.last().unwrap().text, "Personal draft");
        assert_eq!(c.current_mode(), Mode::Auto);
        assert!(!c.running());
    }
}
