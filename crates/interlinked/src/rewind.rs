use agent_history_lib::{Part, Role};
use anyhow::{bail, ensure, Result};
use interlinked_host::protocol::{Event, Request};
use interlinked_host::rewind::{self, Preview};
use uuid::Uuid;

use crate::models::Choice;
use crate::state::App;
use crate::workers::Message;
use crate::workspace::{Kind, Panel, Relation};

pub struct Editor {
    id: Uuid,
    turn: String,
    relation: Relation,
    choice: Choice,
    seed: Option<String>,
    pub cwd: String,
    pub prompt: String,
    pub preview: Option<Result<Preview, String>>,
    pub confirm: bool,
    pub restoring: bool,
}

impl App {
    pub fn edit_from_here(&mut self, turn_key: &str) {
        let Some(open) = &self.open else { return };
        let key = &open.key;
        let Some(c) = self.composers.get(key) else {
            return;
        };
        if self.work.local(key) || open.meta.archived || self.running(key) {
            self.toast("Open an idle session to edit a prompt", None, true);
            return;
        }
        let Some(t) = &open.transcript else { return };
        let Some(i) = t
            .turns
            .iter()
            .position(|u| u.key == turn_key && u.role == Role::User)
        else {
            return;
        };
        let prompt = t.turns[i]
            .parts
            .iter()
            .filter_map(|p| match p {
                Part::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let Some(cwd) = open.meta.path.clone() else {
            return;
        };
        if prompt.trim().is_empty() {
            return;
        }
        let relation = Relation {
            parent: key.clone(),
            kind: Kind::Rewind,
            ceiling: c.record.mode,
            name: self
                .selected_entry()
                .map(|e| e.title.clone())
                .unwrap_or_default(),
        };
        let mut editor = Editor {
            id: Uuid::new_v4(),
            turn: turn_key.to_owned(),
            relation,
            choice: self.choice(key),
            seed: i
                .checked_sub(1)
                .map(|end| crate::handoff::excerpt(key, t, Some(end))),
            cwd,
            prompt,
            preview: None,
            confirm: false,
            restoring: false,
        };
        if let Err(e) = self.load_checkpoint(&editor, None) {
            editor.preview = Some(Err(e.to_string()));
        }
        self.panel = Some(Panel::Rewind(Box::new(editor)));
    }

    fn load_checkpoint(&self, edit: &Editor, confirm: Option<String>) -> Result<()> {
        let key = &edit.relation.parent;
        ensure!(
            self.demo.is_none(),
            "File restore is unavailable in the demo."
        );
        ensure!(
            self.pairs.pair(key).is_none(),
            "Linked sessions share the folder. Keep the current files."
        );
        ensure!(
            self.blocker(key).is_none(),
            "The session is open elsewhere. Keep the current files."
        );
        ensure!(
            self.catalog.get(key).and_then(|e| e.meta.path.as_deref()) == Some(&edit.cwd),
            "The session has moved."
        );
        let host = self.session_route(key)?;
        let (native, cwd) = match &host {
            Some(route) => (route.native_key(key)?, route.cwd.clone()),
            None => (key.clone(), edit.cwd.clone()),
        };
        let restoring = confirm.is_some();
        let req = rewind::Request {
            key: native,
            cwd,
            turn: edit.turn.clone(),
            confirm,
        };
        let history = self.workers.history.clone();
        let out = self.workers.outbox();
        let id = edit.id;
        std::thread::spawn(move || {
            let fetch = || -> Result<Preview> {
                if let Some(route) = host {
                    let Event::Rewind(reply) = crate::computers::ssh::fetch(
                        &route.host.destination,
                        Request::Rewind(req),
                    )?
                    else {
                        bail!("Update interlinked-host for file restore.");
                    };
                    Ok(reply)
                } else {
                    rewind::execute(&history, req)
                }
            };
            let result = fetch()
                .and_then(|p| {
                    ensure!(
                        p.backup.is_some() == restoring,
                        "Unexpected checkpoint response"
                    );
                    Ok(p)
                })
                .map_err(|e| e.to_string());
            out.send(Message::Rewind(id, restoring, result));
        });
        Ok(())
    }

    pub fn checkpoint_ready(
        &mut self,
        id: Uuid,
        restoring: bool,
        result: Result<Preview, String>,
    ) -> bool {
        let current = matches!(&self.panel, Some(Panel::Rewind(edit)) if edit.id == id && edit.restoring == restoring);
        if restoring {
            match result {
                Ok(p) => {
                    let detail = p.backup.map(|p| {
                        format!("Backup saved on the session computer at {}", p.display())
                    });
                    self.toast("Worktree files restored", detail, false);
                    if current {
                        self.open_rewind_draft();
                    }
                }
                Err(e) => {
                    if current {
                        self.panel = None;
                    }
                    self.toast("Check the worktree before retrying", Some(e), true);
                }
            }
            return true;
        }
        if current {
            if let Some(Panel::Rewind(edit)) = &mut self.panel {
                edit.preview = Some(result);
            }
        }
        current
    }

    pub fn restore_checkpoint(&mut self) {
        let Some(Panel::Rewind(edit)) = &self.panel else {
            return;
        };
        if !edit.confirm || edit.restoring {
            return;
        }
        let Some(Ok(preview)) = &edit.preview else {
            return;
        };
        let result = self.load_checkpoint(edit, Some(preview.revision.clone()));
        if let Some(Panel::Rewind(edit)) = &mut self.panel {
            match result {
                Ok(()) => edit.restoring = true,
                Err(e) => {
                    edit.confirm = false;
                    edit.preview = Some(Err(e.to_string()));
                }
            }
        }
    }

    pub fn open_rewind_draft(&mut self) {
        let Some(Panel::Rewind(edit)) = self.panel.take() else {
            return;
        };
        let key = &edit.relation.parent;
        let path = self.catalog.get(key).and_then(|e| e.meta.path.as_deref());
        if path != Some(&edit.cwd) || self.running(key) {
            self.toast("Session changed. Reopen it before editing.", None, true);
            return;
        }
        self.create_local(
            edit.cwd,
            edit.choice,
            Some(edit.relation),
            edit.seed,
            None,
            edit.prompt,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_history_lib::Turn;

    #[test]
    fn preview_shows_alternatives_before_a_separate_restore_confirmation() {
        fn app() -> App {
            let mut s = crate::demo_app(false);
            crate::scenes::open(&mut s, "Fix flaky webhook");
            let t = s.open.as_ref().unwrap().transcript.as_ref().unwrap();
            let turn = t
                .turns
                .iter()
                .find(|t| t.role == Role::User)
                .unwrap()
                .key
                .clone();
            s.edit_from_here(&turn);
            let Some(Panel::Rewind(edit)) = &mut s.panel else {
                panic!("no editor")
            };
            edit.preview = Some(Ok(Preview {
                revision: "sample".into(),
                files: vec!["Restore  src/main.rs".into(), "Remove  added.txt".into()],
                backup: None,
            }));
            s
        }
        let mut rt = rune::App::new(crate::spec(app))
            .headless_runtime((1200., 820.), rune::Env::new(true, 1.));
        for _ in 0..4 {
            rt.frame(1. / 60.);
        }
        assert!(rt.presented("edit-keep-files").is_some());
        assert!(rt.presented("review-restore").is_some());
        assert!(rt.presented("restore-files").is_none());
        rt.update(|s, _| {
            assert!(!s.checkpoint_ready(Uuid::new_v4(), false, Err("stale".into())));
            if let Some(Panel::Rewind(edit)) = &mut s.panel {
                edit.confirm = true;
            }
        });
        for _ in 0..4 {
            rt.frame(1. / 60.);
        }
        assert!(rt.presented("restore-files").is_some());
    }

    #[test]
    fn edit_starts_an_unsent_draft_before_the_selected_prompt_and_preserves_its_parent() {
        for index in [0, 2] {
            let mut s = crate::demo_app(false);
            crate::scenes::open(&mut s, "Fix flaky webhook");
            let parent = s.selected.clone().unwrap();
            s.insert_text(&parent, "unsent");
            let t = std::sync::Arc::make_mut(s.open.as_mut().unwrap().transcript.as_mut().unwrap());
            t.turns = [
                "first question",
                "first answer",
                "second question",
                "second answer",
            ]
            .into_iter()
            .enumerate()
            .map(|(i, text)| Turn {
                key: i.to_string(),
                role: if i % 2 == 0 {
                    Role::User
                } else {
                    Role::Assistant
                },
                timestamp_ms: None,
                model: None,
                parts: vec![Part::Text {
                    key: format!("p{i}"),
                    text: text.into(),
                }],
            })
            .collect();
            s.edit_from_here("1");
            assert!(s.panel.is_none());
            s.edit_from_here(&index.to_string());
            assert!(matches!(&s.panel,Some(Panel::Rewind(e)) if matches!(e.preview,Some(Err(_)))));
            s.open_rewind_draft();
            let child = s.selected.clone().unwrap();
            assert_ne!(child, parent);
            assert!(s.work.local(&child) && !s.running(&child));
            assert_eq!(s.composers[&parent].draft.text, "unsent");
            let c = &s.composers[&child];
            let r = c.record.relation.as_ref().unwrap();
            assert_eq!(r.parent, parent);
            assert_eq!(r.kind, Kind::Rewind);
            let start = c.record.start.as_ref().unwrap();
            assert!(start.fork.is_none() && start.bound.is_none());
            if index == 0 {
                assert!(start.seed.is_none());
                assert_eq!(c.draft.text, "first question");
            } else {
                let seed = start.seed.as_ref().unwrap();
                assert!(seed.contains("first question") && seed.contains("first answer"));
                assert!(!seed.contains("second"));
                assert_eq!(c.draft.text, "second question");
            }
        }
    }
}
