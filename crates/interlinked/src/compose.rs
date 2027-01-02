use agent_history_lib::{Harness, Part, Role, Transcript, Turn};
use rune::{TextEdit, Tx};
use std::path::{Path, PathBuf};

use crate::catalog::SessionKey;
use crate::conversation::Composer;
use crate::models::Tab;
use crate::shortcuts::PromptStep;
use crate::state::App;
use crate::workers::Message;
use crate::workspace::{Draft, Kind, Panel};

const COMMANDS: &[(&str, &str)] = &[
    ("new", "New session"),
    ("model", "Switch model or provider"),
    ("permissions", "Change access"),
    ("browser", "Open the session browser"),
    ("git", "Source control and branches"),
    (
        "review",
        "Review changes, a commit, a branch or a pull request",
    ),
    ("files", "Browse and edit files"),
    ("worktree", "Isolate a new session"),
    ("pr", "GitHub pull requests and CI"),
    ("usage", "Usage dashboard"),
    ("goal", "Set or review a session goal"),
    ("plan", "Plan a change or review the current steps"),
    ("ask", "Request a choice about a topic"),
    ("voice", "Dictate or read a reply aloud"),
    ("computers", "Manage remote computers"),
    ("jira", "Search Jira Cloud issues"),
    ("activity", "Background work"),
    ("external", "Review external agent requests"),
    ("accounts", "Accounts and limits"),
    ("mcp", "Manage servers and project skills"),
    ("context", "Context usage"),
    ("memory", "Saved instructions and project rules"),
    ("visual", "Ask for a visual reply"),
    ("compact", "Compact this provider’s session"),
    ("fork", "Continue in a fork"),
    ("side", "Start a side chat"),
    ("team", "Specialists and shared tasks"),
    ("tasks", "Inspect running agents and tasks"),
    ("delegate", "Delegate a task"),
    ("queue", "Review messages"),
    ("stash", "Save a draft for later"),
    ("recover", "Permit retry of an uncertain handoff"),
];

#[derive(Clone, Debug)]
pub enum Suggestion {
    Command(&'static str, &'static str),
    File(String, PathBuf),
    Skill(String, PathBuf),
    Reference(String, String),
}
impl Suggestion {
    pub fn label(&self) -> String {
        match self {
            Self::Command(cmd, hint) => format!("/{cmd}   {hint}"),
            Self::File(name, _) => format!("@{name}"),
            Self::Skill(name, path) => format!("${name}   {}", path.display()),
            Self::Reference(name, _) => name.clone(),
        }
    }
}

pub(crate) struct PromptHistory {
    draft: TextEdit,
    turn: usize,
}

pub(crate) fn prompt_text(turn: &Turn) -> String {
    turn.parts
        .iter()
        .filter_map(|p| match p {
            Part::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn token(edit: &TextEdit) -> Option<&str> {
    let before = edit.text.get(..edit.focus)?;
    let word = before.split(char::is_whitespace).next_back()?;
    (word.starts_with(['@', '$']) || word.starts_with('/') && before.trim_start() == word)
        .then_some(word)
}

fn files(cwd: &Path, query: &str) -> Vec<Suggestion> {
    let mut rows = Vec::new();
    let mut todo = std::collections::VecDeque::from([cwd.to_path_buf()]);
    let mut scanned = 0;
    while let Some(dir) = todo.pop_front() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            scanned += 1;
            if scanned > 12_000 || rows.len() >= 8 {
                return rows;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            let file = entry.file_name();
            if kind.is_symlink()
                || matches!(
                    file.to_str(),
                    Some(".git" | "target" | "node_modules" | ".build" | ".venv")
                )
            {
                continue;
            }
            if kind.is_dir() {
                todo.push_back(path.clone());
            }
            let name = path
                .strip_prefix(cwd)
                .unwrap_or(&path)
                .display()
                .to_string();
            if name.to_lowercase().contains(query) {
                rows.push(Suggestion::File(
                    if kind.is_dir() {
                        format!("{name}/")
                    } else {
                        name
                    },
                    path,
                ));
            }
        }
    }
    rows
}

fn skills(
    roots: Vec<PathBuf>,
    query: &str,
    hidden: &std::collections::BTreeSet<String>,
) -> Vec<Suggestion> {
    let mut result = Vec::new();
    for dir in roots {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let path = entry.path().join("SKILL.md");
            if !hidden.contains(&name) && name.to_lowercase().contains(query) && path.is_file() {
                result.push(Suggestion::Skill(name, path));
            }
            if result.len() >= 8 {
                return result;
            }
        }
    }
    result
}

impl Composer {
    pub fn steering_issue(&self, draft: &Draft) -> Option<&'static str> {
        if !self.running() || self.stopping() {
            Some("No active turn to steer")
        } else if self.disconnected || self.restoring {
            Some("Wait for the worker to reconnect")
        } else if self.turn_commands.as_ref().is_none_or(|s| s.is_closed()) {
            Some("This turn doesn’t support steering")
        } else if self
            .record
            .running_choice
            .as_ref()
            .or(self.choice.as_ref())
            .is_some_and(|c| c.id.harness == Harness::Antigravity)
            && !self.waiting_for_agents()
        {
            Some("Wait for the Antigravity reply before sending")
        } else if self.record.steering.is_some() {
            Some("Waiting for the previous instruction")
        } else if !self.approvals.is_empty() {
            Some("Respond to the pending request before steering")
        } else if draft.plan || crate::questions::requested(draft) || self.record.scoped_read_only()
        {
            Some("This read-only request needs a separate turn")
        } else if !draft.files.is_empty()
            || !draft.skills.is_empty()
            || draft
                .phone
                .as_ref()
                .is_some_and(|p| !p.attachments.is_empty())
        {
            Some("Files and skills need a separate turn")
        } else if draft.phone.as_ref().is_some_and(|p| p.fresh_context) {
            Some("A fresh context needs a separate turn")
        } else if draft.text.trim().is_empty() {
            Some("Enter an instruction to steer the turn")
        } else {
            None
        }
    }

    pub fn send_steer(&self, draft: &Draft) -> Result<(), &'static str> {
        if let Some(reason) = self.steering_issue(draft) {
            return Err(reason);
        }
        self.turn_commands
            .as_ref()
            .ok_or("Cannot steer this turn")?
            .send(crate::runner::TurnCommand::Steer(draft.text.clone()))
            .map_err(|_| "The turn ended before the instruction was sent")
    }

    pub fn promote_queued(&mut self, index: usize) -> Result<(), &'static str> {
        let draft = self
            .record
            .queue
            .get(index)
            .ok_or("Queued message changed")?;
        self.send_steer(draft)?;
        self.record.steering = self.record.queue.remove(index);
        self.record.steering_index = Some(index);
        Ok(())
    }

    fn adjacent_prompt(
        &self,
        transcript: &Transcript,
        step: PromptStep,
    ) -> Option<(usize, String)> {
        let end = transcript.turns.len();
        let cursor = self.prompt_history.as_ref().map_or(end + 1, |h| h.turn);
        let prompt_at = |index: usize| {
            let text = match transcript.turns.get(index) {
                Some(turn) if turn.role == Role::User => prompt_text(turn),
                Some(_) => return None,
                None => self.preview.as_ref()?.pending(transcript).0.to_owned(),
            };
            (!text.trim().is_empty()).then_some((index, text))
        };
        match step {
            PromptStep::Older => (0..cursor.min(end + 1)).rev().find_map(prompt_at),
            PromptStep::Newer => (cursor + 1..=end).find_map(prompt_at),
        }
    }
}

impl App {
    pub fn step_prompt(&mut self, key: &SessionKey, step: PromptStep) -> bool {
        let Some(c) = self.composers.get_mut(key) else {
            return false;
        };
        if c.draft.is_composing() {
            return false;
        }
        let n = c.suggestions.len();
        if n > 0 {
            c.highlight = match step {
                PromptStep::Older => (c.highlight + n - 1) % n,
                PromptStep::Newer => (c.highlight + 1) % n,
            };
            return true;
        }
        let at_start = c.draft.focus == 0;
        let at_recalled_end = c.prompt_history.is_some() && c.draft.focus == c.draft.text.len();
        if c.draft.anchor != c.draft.focus || !(at_start || at_recalled_end) {
            return false;
        }
        let Some(transcript) = self
            .open
            .as_ref()
            .filter(|o| o.key == *key)
            .and_then(|o| o.transcript.as_deref())
        else {
            return false;
        };
        if let Some((turn, text)) = c.adjacent_prompt(transcript, step) {
            let draft = std::mem::replace(&mut c.draft, TextEdit::new(text));
            if let Some(history) = &mut c.prompt_history {
                history.turn = turn;
            } else {
                c.prompt_history = Some(Box::new(PromptHistory { draft, turn }));
            }
            c.draft.focused = true;
        } else if step == PromptStep::Newer {
            let Some(history) = c.prompt_history.take() else {
                return false;
            };
            c.draft = history.draft;
        } else {
            return c.prompt_history.is_some();
        }
        c.follow_up.edited();
        c.request += 1;
        self.save_draft(key);
        true
    }

    pub fn insert_text(&mut self, key: &SessionKey, text: &str) {
        if let Some(c) = self.composers.get_mut(key) {
            c.draft.insert_user(text);
            c.draft.focused = true;
        }
        self.draft_changed(key);
    }

    pub fn draft_changed(&mut self, key: &SessionKey) {
        self.save_draft(key);
        let Some(c) = self.composers.get_mut(key) else {
            return;
        };
        c.prompt_history = None;
        c.follow_up.edited();
        c.request += 1;
        c.suggestions.clear();
        c.highlight = 0;
        let Some(word) = token(&c.draft) else { return };
        let query = word[1..].to_lowercase();
        let marker = word.as_bytes()[0];
        let request = c.request;
        if marker == b'/' {
            c.suggestions = COMMANDS
                .iter()
                .filter(|(cmd, _)| cmd.starts_with(&query) && cmd != &query)
                .map(|(cmd, hint)| Suggestion::Command(cmd, hint))
                .take(5)
                .collect();
            return;
        }
        if self.is_ssh(key) {
            return;
        }
        let Some(cwd) = self
            .catalog
            .get(key)
            .and_then(|e| e.meta.path.as_ref())
            .map(PathBuf::from)
        else {
            return;
        };
        let mut refs = vec![];
        if marker == b'@' {
            refs.push(Suggestion::Reference(
                format!("Project · {}", cwd.display()),
                cwd.display().to_string(),
            ));
            for e in self
                .catalog
                .entries()
                .filter(|e| {
                    !e.meta.file.as_os_str().is_empty() && e.title.to_lowercase().contains(&query)
                })
                .take(3)
            {
                refs.push(Suggestion::Reference(
                    format!("Session · {}", e.title),
                    format!(
                        "Session {:?} (local transcript {})",
                        e.title,
                        e.meta.file.display()
                    ),
                ));
            }
            for m in self
                .models
                .list(Tab::All, &query, false, false)
                .into_iter()
                .take(2)
            {
                refs.push(Suggestion::Reference(
                    format!("Model · {}", m.title),
                    format!("{} {}", m.id.harness.label(), m.id.slug),
                ));
            }
            refs.retain(|r| r.label().to_lowercase().contains(&query));
        }
        if self.demo.is_some() {
            self.receive_suggestions(key.clone(), request, refs);
            return;
        }
        let roots = self.roots.clone();
        let settings = self.settings.clone();
        let key = key.clone();
        let out = self.workers.outbox();
        std::thread::spawn(move || {
            let mut rows = if marker == b'$' {
                use interlinked_host::mcp::catalog::{hidden, skill_roots};
                let dirs = skill_roots(&roots, dirs::home_dir().as_deref(), &cwd);
                skills(dirs, &query, &hidden(&settings, &cwd.to_string_lossy()))
            } else {
                files(&cwd, &query)
            };
            if !refs.is_empty() {
                rows.truncate(4);
            }
            rows.extend(refs);
            rows.truncate(7);
            out.send(Message::Suggestions { key, request, rows });
        });
    }

    pub fn receive_suggestions(&mut self, key: SessionKey, request: u64, rows: Vec<Suggestion>) {
        if let Some(c) = self
            .composers
            .get_mut(&key)
            .filter(|c| c.request == request)
        {
            c.suggestions = rows;
        }
    }

    pub fn pick_suggestion(&mut self, key: &SessionKey, index: usize) {
        let Some(c) = self.composers.get_mut(key) else {
            return;
        };
        let Some(row) = c.suggestions.get(index).cloned() else {
            return;
        };
        let Some(word) = token(&c.draft) else { return };
        c.draft.anchor = c.draft.focus - word.len();
        let text = match row {
            Suggestion::Command(cmd, _) => format!("/{cmd} "),
            Suggestion::File(_, path) => {
                if !c.record.draft.files.contains(&path) {
                    c.record.draft.files.push(path);
                }
                String::new()
            }
            Suggestion::Skill(name, path) => {
                let item = (name, path);
                if !c.record.draft.skills.contains(&item) {
                    c.record.draft.skills.push(item);
                }
                String::new()
            }
            Suggestion::Reference(_, text) => format!("{text} "),
        };
        c.draft.insert_user(&text);
        c.draft.focused = true;
        c.suggestions.clear();
        c.request += 1;
        self.save_draft(key);
    }

    pub fn attach_files(&mut self, key: &SessionKey, files: Vec<PathBuf>) {
        if self.is_ssh(key) && files.len() > 16 {
            self.toast("Attach up to 16 files", None, true);
            return;
        }
        let Some(c) = self.composers.get_mut(key) else {
            return;
        };
        for path in files {
            if path.is_absolute() && !c.record.draft.files.contains(&path) {
                c.follow_up.edited();
                c.record.draft.files.push(path);
            }
        }
        c.draft.focused = true;
        self.save_draft(key);
    }

    pub fn choose_files(&self, key: SessionKey, tx: &mut Tx) {
        if self.demo.is_some() {
            return;
        }
        let remote = self.is_ssh(&key);
        let directory = self
            .catalog
            .get(&key)
            .and_then(|e| e.meta.path.as_ref())
            .filter(|_| !remote)
            .map(PathBuf::from);
        tx.open_files(
            rune::FileDialogOptions {
                title: if remote {
                    "Send files to remote computer · 32 MiB total"
                } else {
                    "Attach files or folders"
                }
                .into(),
                directory,
                allow_directories: !remote,
                ..Default::default()
            },
            move |s: &mut App, result, _| match result {
                Ok(Some(files)) => s.attach_files(&key, files),
                Err(e) => s.toast("Could not attach files", Some(e.to_string()), true),
                _ => {}
            },
        );
    }

    pub fn paste_attachment(&mut self, key: &SessionKey, data: &rune::ClipboardContent) -> bool {
        if self.demo.is_some() {
            return false;
        }
        if !data.files().is_empty() {
            self.attach_files(key, data.files().to_vec());
            return true;
        }
        let Some(image) = data.image() else {
            return false;
        };
        let bytes = image.png().to_vec();
        let dir = self.roots.data_dir.join("workspace/images");
        let out = self.workers.outbox();
        let key = key.clone();
        std::thread::spawn(move || {
            let file = dir.join(format!("{}.png", uuid::Uuid::new_v4()));
            let result = crate::workspace::private_dir()
                .create(dir)
                .and_then(|_| std::fs::write(&file, bytes));
            out.send(match result {
                Ok(()) => Message::Attached { key, file },
                Err(e) => Message::StorageError(e.to_string()),
            });
        });
        true
    }

    pub fn buffer_draft(&mut self, key: &SessionKey) {
        self.save_draft(key);
        let Some(c) = self.composers.get_mut(key) else {
            return;
        };
        if c.record.draft.empty() {
            if !c.restore_buffer(true) {
                self.toast("Type a message to save it for later", None, false);
                return;
            }
        } else {
            c.record.buffers.push(crate::workspace::BufferedDraft {
                draft: std::mem::take(&mut c.record.draft),
                anchor: c.draft.anchor,
                focus: c.draft.focus,
                waiting: false,
            });
            c.reset_edit();
        }
        self.save_draft(key);
    }

    pub fn restore_buffer_now(&mut self, key: &SessionKey) {
        self.save_draft(key);
        if let Some(c) = self.composers.get_mut(key) {
            c.restore_buffer(true);
        }
        self.save_draft(key);
    }

    pub fn stash(&mut self, key: &SessionKey) {
        self.save_draft(key);
        let Some(c) = self.composers.get_mut(key) else {
            return;
        };
        if c.record.draft.empty() {
            self.panel = Some(Panel::Queue);
            return;
        }
        c.record.stashes.push(std::mem::take(&mut c.record.draft));
        c.reset_edit();
        self.save_draft(key);
    }

    pub fn restore_message(&mut self, key: &SessionKey, index: usize, stash: bool, remove: bool) {
        self.save_draft(key);
        let Some(c) = self.composers.get_mut(key) else {
            return;
        };
        let item = if stash {
            if index >= c.record.stashes.len() {
                return;
            }
            c.record.stashes.remove(index)
        } else {
            let Some(item) = c.record.queue.remove(index) else {
                return;
            };
            item
        };
        if !remove {
            if !c.record.draft.empty() {
                c.record.stashes.push(std::mem::take(&mut c.record.draft));
            }
            c.record.draft = item;
            c.reset_edit();
            self.panel = None;
        }
        self.save_draft(key);
    }

    pub fn steer(&mut self, key: &SessionKey) {
        self.save_draft(key);
        let Some(c) = self.composers.get_mut(key) else {
            return;
        };
        if let Err(reason) = c.send_steer(&c.record.draft) {
            self.toast(reason, None, false);
            return;
        }
        c.record.steering = Some(std::mem::take(&mut c.record.draft));
        c.reset_edit();
        self.track_steering(key);
        self.save_draft(key);
    }

    pub fn steer_queued(&mut self, key: &SessionKey, generation: u64, index: usize, text: &str) {
        let Some(c) = self.composers.get_mut(key) else {
            return;
        };
        if c.generation != generation || c.record.queue.get(index).is_none_or(|d| d.text != text) {
            self.toast(
                "The turn or queue changed. Choose the message again.",
                None,
                false,
            );
            return;
        }
        match c.promote_queued(index) {
            Ok(()) => {
                self.track_steering(key);
                self.save_draft(key)
            }
            Err(reason) => self.toast(reason, None, false),
        }
    }

    pub fn recover_delivery(&mut self, key: &SessionKey) {
        if self.running(key) {
            self.toast("Wait for the current turn to finish", None, true);
            return;
        }
        self.link_recorded_sessions();
        if let Some(pair) = self.pairs.pair(key).filter(|_| {
            self.composers
                .get(key)
                .is_none_or(|c| c.record.linking.is_none())
        }) {
            let store = crate::handoff::ledger(self.history());
            if let Some(codex) = pair.member(Harness::Codex) {
                let result = pair
                    .keys()
                    .filter(|k| *k != codex)
                    .try_for_each(|k| crate::handoff::retry(&store, codex, k));
                if let Err(e) = result {
                    self.toast("Could not recover context", Some(e.to_string()), true);
                    return;
                }
            }
        } else if let Some(c) = self.composers.get_mut(key) {
            let pending = c
                .record
                .linking
                .take()
                .or_else(|| c.record.start.as_mut()?.bound.take());
            if pending.is_none() {
                self.toast("No interrupted handoff", None, true);
                return;
            }
            c.pending = None;
            if let Some(prompt) = c.record.interrupted.take() {
                c.hand_back(prompt);
            }
            self.save_draft(key);
        }
        if let Some(c) = self.composers.get_mut(key) {
            c.error = None;
        }
        self.toast(
            "Retry enabled. Review the draft before sending.",
            None,
            false,
        );
    }

    pub fn command(&mut self, key: &SessionKey) -> bool {
        let Some(c) = self.composers.get_mut(key) else {
            return false;
        };
        let Some(input) = c.draft.text.trim().strip_prefix('/') else {
            return false;
        };
        let (cmd, args) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
        let Some(&(cmd, _)) = COMMANDS.iter().find(|(name, _)| name == &cmd) else {
            return false;
        };
        let args = args.trim().to_owned();
        if self.work.local(key) && matches!(cmd, "side" | "fork" | "delegate") {
            self.toast("Send your first message before branching", None, true);
            return true;
        }
        c.prompt_history = None;
        let branch = matches!(cmd, "side" | "fork" | "delegate");
        let args = if cmd == "ask" && !args.is_empty() {
            c.record.draft.plan = false;
            crate::questions::request(&args)
        } else if cmd == "visual" {
            crate::visual::request(&args)
        } else {
            args
        };
        c.draft = TextEdit::new(
            if branch
                || matches!(
                    cmd,
                    "team" | "memory" | "compact" | "context" | "goal" | "jira" | "browser"
                )
            {
                ""
            } else {
                &args
            },
        );
        c.request += 1;
        c.suggestions.clear();
        self.save_draft(key);
        match cmd {
            "visual" => self.send_prompt(key),
            "new" => self.open_new(),
            "model" => {
                self.open_models();
            }
            "permissions" => self.panel = Some(Panel::Permissions(false)),
            "browser" => self.open_browser(&args),
            "git" => self.show_source(crate::source::Tab::Changes),
            "review" => self.show_code_review(),
            "files" => self.show_source(crate::source::Tab::Files),
            "worktree" => self.show_source(crate::source::Tab::Worktrees),
            "pr" => self.show_source(crate::source::Tab::Pulls),
            "usage" => self.show_dashboard(),
            "goal" => self.edit_goal(&args),
            "plan" if args.is_empty() => self.open_plan(),
            "plan" => self.plan_draft(true, false),
            "ask" if args.is_empty() => self.panel = Some(Panel::Question),
            "ask" => self.focus_prompt(key),
            "computers" => self.show_computers(),
            "jira" => self.show_jira(&args),
            "voice" => self.show_voice(),
            "activity" => self.panel = Some(Panel::Activity),
            "team" => self.show_team(&args),
            "tasks" => self.show_live_tasks(),
            "external" => self.show_external(),
            "accounts" => self.show_providers(),
            "mcp" => self.show_mcp(),
            "context" => self.inspect_context(None, &args),
            "memory" => self.show_memory(&args),
            "compact" => self.compact_with(key, &args),
            "queue" => self.panel = Some(Panel::Queue),
            "stash" => self.stash(key),
            "recover" => self.recover_delivery(key),
            _ => self.branch(
                match cmd {
                    "side" => Kind::Side,
                    "fork" => Kind::Fork,
                    _ => Kind::Delegate,
                },
                None,
                args,
            ),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo_app, scenes};
    #[test]
    fn project_lookup_skips_build_outputs_and_reads_skill_directories() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        for path in ["src", "target", ".agents/skills/check"] {
            std::fs::create_dir_all(root.join(path)).unwrap();
        }
        for file in [
            "src/thing.rs",
            "target/thing.rs",
            ".agents/skills/check/SKILL.md",
        ] {
            std::fs::write(root.join(file), "example").unwrap();
        }
        assert_eq!(files(root, "thing").len(), 1);
        assert_eq!(
            skills(
                vec![root.join(".agents/skills")],
                "che",
                &Default::default()
            )
            .len(),
            1
        );
        assert!(skills(
            vec![root.join(".agents/skills")],
            "che",
            &["check".to_owned()].into()
        )
        .is_empty());
    }
    #[test]
    fn suggestions_replace_the_token_and_ignore_stale_searches() {
        let mut s = demo_app(false);
        scenes::open(&mut s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        s.insert_text(&key, "review 🦀 @");
        let request = s.composers[&key].request;
        s.insert_text(&key, "mod");
        s.receive_suggestions(
            key.clone(),
            request,
            vec![Suggestion::Reference("stale".into(), "bad".into())],
        );
        assert!(s.composers[&key]
            .suggestions
            .iter()
            .all(|r| !r.label().contains("stale")));
        s.receive_suggestions(
            key.clone(),
            request + 1,
            vec![Suggestion::Reference("model".into(), "test".into())],
        );
        s.pick_suggestion(&key, 0);
        assert_eq!(s.composers[&key].draft.text, "review 🦀 test ");
        s.stash(&key);
        s.insert_text(&key, "/side check");
        s.send_prompt(&key);
        assert_ne!(s.selected.as_ref(), Some(&key));
        assert_eq!(
            s.composers[s.selected.as_ref().unwrap()].draft.text,
            "check"
        );
    }
}
