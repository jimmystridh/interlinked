//! A global prompt owns a separate draft until the user submits it.
use agent_history_lib::{AgentHistory, Harness};
use anyhow::{ensure, Result};
use interlinked_host::scratch::{run, Operation};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;
use uuid::Uuid;

use crate::{
    models::{Choice, ModelId, Tab},
    shortcuts::{Command, Keys},
    state::App,
    workers::Message,
};

#[cfg(target_os = "macos")]
extern "C" {
    fn interlinked_quick_bind(letter: u8, bits: u8, profile: u64) -> bool;
    fn interlinked_quick_show();
    fn interlinked_quick_update(token: u64, json: *const std::ffi::c_char);
}

#[derive(Default)]
pub struct State {
    generation: Option<u64>,
    pub(crate) pending: bool,
    path: Option<String>,
}

#[derive(Deserialize)]
struct Submission {
    text: String,
    path: Option<String>,
    model: Option<ModelId>,
    effort: Option<String>,
}

pub struct Ready {
    token: u64,
    location: Result<(String, Option<Uuid>)>,
    choice: Choice,
    text: String,
}

fn prepare(history: &AgentHistory, path: Option<String>) -> Result<(String, Option<Uuid>)> {
    if let Some(path) = path {
        let dir = Path::new(&path);
        ensure!(
            interlinked_host::workspace::project_folder(dir, false)?,
            "Folder unavailable. Choose another folder."
        );
        let scratch = history.data_dir().join("scratch");
        if scratch.try_exists()? {
            ensure!(
                !dir.canonicalize()?.starts_with(scratch.canonicalize()?),
                "Choose a project outside Scratch storage."
            );
        }
        Ok((path, None))
    } else {
        let id = Uuid::new_v4();
        Ok((run(history, id, Operation::Create)?.path, Some(id)))
    }
}

impl App {
    pub fn bind_quick(&mut self) {
        if self.demo.is_some() {
            return;
        }
        let (letter, bits) = match self.shortcuts.keys(Command::QuickPrompt).first() {
            Some(Keys::Modified(c, b)) => (*c as u8, *b),
            _ => (0, 0),
        };
        #[cfg(not(target_os = "macos"))]
        let _ = (letter, bits);
        #[cfg(target_os = "macos")]
        if !unsafe { interlinked_quick_bind(letter, bits, self.service.profile) } {
            let error = "Quick prompt shortcut unavailable. Choose another in Keyboard shortcuts.";
            self.shortcuts.error = Some(error.into());
            self.toast(error, None, true);
        }
    }

    pub fn show_quick(&self) {
        #[cfg(target_os = "macos")]
        if self.demo.is_none() {
            unsafe { interlinked_quick_show() }
        }
    }

    fn quick_update(&self, token: u64, data: Value) {
        #[cfg(not(target_os = "macos"))]
        let _ = (token, data);
        #[cfg(target_os = "macos")]
        if self.demo.is_none() {
            let payload = std::ffi::CString::new(data.to_string()).unwrap();
            unsafe { interlinked_quick_update(token, payload.as_ptr()) }
        }
    }

    fn quick_default(&self, path: Option<&str>) -> Choice {
        self.models
            .default_choice(path.map(|p| self.project_folder(p)).unwrap_or_default())
            .or_else(|| self.models.codex_default.clone())
            .unwrap_or_else(|| Choice::default_for(Harness::Codex))
    }

    fn quick_options(&self) -> Value {
        let rows = self.models.list(Tab::All, "", false, false);
        let default = self.quick_default(self.quick.path.as_deref());
        let mut models = vec![
            json!({"label":format!("Auto · {}",self.models.title(&default.id)), "id":null,
            "efforts":rows.iter().find(|r|r.id==default.id).map(|r|r.efforts.as_slice()).unwrap_or_default()}),
        ];
        models.extend(rows.iter().map(|r|json!({"label":format!("{} · {}",r.id.harness.label(),r.title), "id":r.id, "efforts":r.efforts})));
        let scratch = self.history().data_dir().join("scratch");
        let mut projects = Vec::new();
        for path in self
            .catalog
            .live()
            .entries()
            .filter_map(|e| e.meta.path.as_deref())
        {
            if Path::new(path).is_absolute()
                && !Path::new(path).starts_with(&scratch)
                && !projects.contains(&path)
            {
                projects.push(path);
                if projects.len() == 15 {
                    break;
                }
            }
        }
        let boards: Vec<Value> = self
            .boards
            .list
            .iter()
            .map(|b| json!({"id": b.id, "name": b.name}))
            .collect();
        json!({"models":models,"projects":projects,"boards":boards})
    }

    pub fn refresh_quick_options(&self) {
        if let Some(token) = self.quick.generation.filter(|_| !self.quick.pending) {
            self.quick_update(token, self.quick_options());
        }
    }

    fn quick_choice(&self, request: &Submission) -> Result<Choice> {
        ensure!(!request.text.trim().is_empty(), "Enter a prompt.");
        let mut choice = self.quick_default(request.path.as_deref());
        let rows = self.models.list(Tab::All, "", false, false);
        if let Some(id) = &request.model {
            ensure!(
                rows.iter().any(|r| r.id == *id),
                "Choose an available model."
            );
            choice = Choice {
                id: id.clone(),
                effort: None,
                tier: None,
            };
        }
        if let Some(level) = &request.effort {
            ensure!(
                rows.iter()
                    .any(|r| r.id == choice.id && r.efforts.contains(level)),
                "Select a model that supports this effort."
            );
            choice.effort = Some(level.clone());
        }
        Ok(choice)
    }

    pub fn quick_event(&mut self, token: u64, kind: &str, value: &str) {
        if self.demo.is_some() || self.quick.pending {
            return;
        }
        if kind == "quick-open" {
            self.quick.generation = Some(token);
            self.quick.path = (!value.is_empty()).then(|| value.to_owned());
            self.refresh_quick_options();
            self.refresh_models(false);
            return;
        }
        if kind == "quick-project" && self.quick.generation == Some(token) {
            self.quick.path = (!value.is_empty()).then(|| value.to_owned());
            self.refresh_quick_options();
            return;
        }
        if kind == "quick-board" && self.quick.generation == Some(token) {
            #[derive(Deserialize)]
            struct BoardSubmission {
                board_id: String,
                text: String,
            }
            match serde_json::from_str::<BoardSubmission>(value)
                .map_err(anyhow::Error::from)
                .and_then(|req| self.board_quick_capture(&req.board_id, &req.text))
            {
                Ok(board_name) => {
                    self.quick.generation = None;
                    self.toast(&format!("Saved to {board_name} backlog"), None, false);
                    self.quick_update(token, json!({"silent": true}));
                }
                Err(e) => {
                    self.quick_update(token, json!({"error": e.to_string()}));
                }
            }
            return;
        }
        if kind != "quick-send" || self.quick.generation != Some(token) {
            return;
        }
        if self.panel.is_some()
            || self.dialog.is_some()
            || self.label_picker.is_some()
            || self.project_picker.is_some()
            || self.palette.is_some()
            || self.models.picker.is_some()
        {
            self.quick_update(
                token,
                json!({"error":"Close the open dialog in Interlinked first."}),
            );
            crate::native::show_main();
            return;
        }
        let parsed = serde_json::from_str::<Submission>(value)
            .map_err(anyhow::Error::from)
            .and_then(|r| self.quick_choice(&r).map(|c| (r, c)));
        let (request, choice) = match parsed {
            Ok(x) => x,
            Err(e) => {
                self.quick_update(token, json!({"error":e.to_string()}));
                return;
            }
        };
        self.quick.pending = true;
        let roots = self.roots.clone();
        let out = self.workers.outbox();
        std::thread::spawn(move || {
            let location = prepare(&AgentHistory::with_roots(roots), request.path);
            out.send(Message::QuickReady(Box::new(Ready {
                token,
                location,
                choice,
                text: request.text,
            })));
        });
    }

    pub fn quick_ready(&mut self, ready: Ready) {
        let Ready {
            token,
            location,
            choice,
            text,
        } = ready;
        if !self.quick.pending || self.quick.generation != Some(token) {
            return;
        }
        self.quick.pending = false;
        let (cwd, id) = match location {
            Ok(x) => x,
            Err(e) => {
                self.quick_update(token, json!({"error":e.to_string()}));
                return;
            }
        };
        self.quick.generation = None;
        self.computers.filter = None;
        self.scratch.only = false;
        let key = self.create_local(cwd.clone(), choice, None, None, None, text);
        if let Some(id) = id {
            self.mark_scratch(cwd, Some(id));
        }
        if self.demo.is_none() {
            crate::native::show_main();
            self.quick_update(token, json!({}));
        }
        self.send_prompt(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo_app, scenes};

    #[test]
    fn quick_scratch_sends_once_and_preserves_the_previous_draft() {
        let mut app = demo_app(false);
        scenes::open(&mut app, "Fix flaky webhook");
        let previous = app.selected.clone().unwrap();
        app.insert_text(&previous, "leave this here");
        assert_eq!(app.shortcuts.hint(Command::QuickPrompt), "⌃⌥Space");
        assert!(app.quick_options()["models"][0]["id"].is_null());
        let request: Submission = serde_json::from_value(json!({"text":"temporary"})).unwrap();
        let choice = app.quick_choice(&request).unwrap();
        let (cwd, id) = prepare(app.history(), None).unwrap();
        let ready = || Ready {
            token: 1,
            location: Ok((cwd.clone(), id)),
            choice: choice.clone(),
            text: request.text.clone(),
        };
        app.quick.pending = true;
        app.quick.generation = Some(1);
        app.quick_ready(ready());
        let key = app.selected.clone().unwrap();
        assert_ne!(key, previous);
        assert!(app.running(&key));
        assert_eq!(app.scratch_session(&key).unwrap().owned, id);
        assert_eq!(app.composers[&previous].draft.text, "leave this here");
        app.quick_ready(ready());
        assert_eq!(app.selected, Some(key));
        assert!(prepare(app.history(), Some(cwd.clone())).is_err());
        assert_ne!(prepare(app.history(), None).unwrap().0, cwd);
    }

    #[test]
    fn quick_project_uses_the_requested_model_and_never_falls_back_to_scratch() {
        let mut app = demo_app(false);
        let path = app.demo.as_ref().unwrap().path().join("test project");
        let cwd = path.to_str().unwrap().to_string();
        let mut request = Submission {
            text: "hello".into(),
            path: Some(cwd.clone()),
            model: Some(ModelId {
                harness: Harness::Claude,
                slug: "sonnet".into(),
            }),
            effort: Some("high".into()),
        };
        let choice = app.quick_choice(&request).unwrap();
        request.effort = Some("unknown".into());
        assert!(app.quick_choice(&request).is_err());
        app.quick.pending = true;
        app.quick.generation = Some(2);
        let ready = |app: &App| Ready {
            token: 2,
            location: prepare(app.history(), request.path.clone()),
            choice: choice.clone(),
            text: request.text.clone(),
        };
        let previous = app.selected.clone();
        app.quick_ready(ready(&app));
        assert_eq!(previous, app.selected);
        assert_eq!(app.quick.generation, Some(2));
        assert!(!path.exists());
        std::fs::create_dir(&path).unwrap();
        app.quick.pending = true;
        app.quick_ready(ready(&app));
        let key = app.selected.as_ref().unwrap();
        assert_eq!(app.choice(key), choice);
        assert_eq!(app.composers[key].record.start.as_ref().unwrap().cwd, cwd);
        assert!(app.scratch_session(key).is_none());
        assert!(app.running(key));
    }
}
