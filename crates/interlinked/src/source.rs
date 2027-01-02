//! One source control window is pinned to one local or SSH checkout.
use interlinked_host::protocol;
use interlinked_host::source::trees::Layout;
use interlinked_host::source::{self, git, pulls, review, trees, Request, Response};
use rune::TextEdit;
use uuid::Uuid;

use crate::catalog::SessionKey;
use crate::models::Choice;
use crate::state::App;
use crate::workers::Message;
use crate::workspace::Panel;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Changes,
    Files,
    History,
    Worktrees,
    Pulls,
    Review,
}

#[derive(Clone, Copy)]
pub enum Field {
    Commit,
    Branch,
    Base,
    Query,
    File,
    Find,
    Comment,
    Tree,
    TreeBase,
    PrBase,
    Title,
    Body,
    Review,
    Reviewer,
    PrNumber,
    Stack,
}

pub struct Window {
    pub key: Option<SessionKey>,
    pub cwd: String,
    pub tab: Tab,
    pub choice: Choice,
    pub status: Option<git::Status>,
    pub pending: Option<Uuid>,
    polling: Option<Uuid>,
    mutating: bool,
    pub confirm: Option<(String, Request)>,
    pub message: String,
    pub error: String,
    pub patch: String,
    pub finding: usize,
    pub new_review: bool,
    pub source: Option<review::Diff>,
    pub path: Option<String>,
    pub line: Option<(String, String)>,
    pub document: Option<review::Document>,
    rule: Option<&'static str>,
    pub archive: Option<(String, Vec<String>, Option<String>)>,
    pub conflict: Option<review::Document>,
    pub preview: bool,
    pub autosave: bool,
    pub saving: bool,
    pub save_after: f64,
    pub files: Vec<String>,
    pub total: usize,
    pub offset: usize,
    pub commits: Vec<(String, String)>,
    pub trees: Vec<trees::Tree>,
    pub cleanup: bool,
    pub layout: Layout,
    pub repo: String,
    pub default_branch: String,
    pub pulls: Vec<pulls::Pull>,
    pub detail: Option<Box<pulls::Detail>>,
    pub watch: bool,
    pub next_poll: f64,
    pub writing: bool,
    pub stack: bool,
    pub discard: bool,
    pub branches: bool,
    pub page: usize,
    pub reviewing: bool,
    pub board: Option<serde_json::Value>,
    pub fields: [TextEdit; 16],
}

impl Window {
    pub fn new(key: Option<SessionKey>, cwd: String, choice: Choice, tab: Tab) -> Self {
        let mut result = Self {
            key,
            cwd,
            tab,
            choice,
            status: None,
            pending: None,
            polling: None,
            mutating: false,
            confirm: None,
            message: String::new(),
            error: String::new(),
            patch: String::new(),
            finding: 0,
            new_review: false,
            source: None,
            path: None,
            line: None,
            document: None,
            rule: None,
            archive: None,
            conflict: None,
            preview: false,
            autosave: false,
            saving: false,
            save_after: 0.,
            files: Vec::new(),
            total: 0,
            offset: 0,
            commits: Vec::new(),
            trees: Vec::new(),
            cleanup: false,
            layout: Layout::default(),
            repo: String::new(),
            default_branch: String::new(),
            pulls: Vec::new(),
            detail: None,
            watch: false,
            next_poll: 0.,
            writing: false,
            stack: false,
            discard: false,
            branches: false,
            page: 0,
            reviewing: false,
            board: None,
            fields: std::array::from_fn(|_| TextEdit::new("")),
        };
        result.set(
            Field::Tree,
            &format!("session/{}", &Uuid::new_v4().simple().to_string()[..8]),
        );
        result.set(Field::TreeBase, "HEAD");
        result
    }

    pub fn with_layout(mut self, layout: Layout) -> Self {
        self.layout = layout;
        if layout == Layout::Wtm {
            self.set(Field::TreeBase, "");
        }
        self
    }

    pub fn edit(&self, field: Field) -> &TextEdit {
        &self.fields[field as usize]
    }
    pub fn value(&self, field: Field) -> &str {
        &self.edit(field).text
    }
    pub fn set(&mut self, field: Field, value: &str) {
        self.fields[field as usize] = TextEdit::new(value);
    }
    pub fn dirty(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(|doc| doc.text != self.value(Field::File))
    }
    pub fn reset_patch(&mut self) {
        self.board = None;
        self.line = None;
        self.page = 0;
        self.set(Field::Find, "");
        self.patch.clear();
        self.source = None;
        self.path = None;
    }

    fn initial(&self) -> Option<Request> {
        Some(match self.tab {
            Tab::Changes => return None,
            Tab::Files => Request::Review(review::Request::Files {
                query: self.value(Field::Query).into(),
                offset: 0,
            }),
            Tab::History | Tab::Review => Request::Review(review::Request::History),
            Tab::Worktrees => Request::Trees(trees::Request::List),
            Tab::Pulls => Request::Pulls(String::new(), pulls::Request::List),
        })
    }

    fn accept(&mut self, response: Response, request: Request) -> Option<Request> {
        match response {
            Response::Mobile(_) => unreachable!(),
            Response::Git(reply) => {
                if self.value(Field::Base).is_empty() {
                    self.set(Field::Base, &reply.status.base);
                }
                if matches!(
                    request,
                    Request::Git(git::Request::Apply {
                        action: git::Action::Create(_) | git::Action::Switch(_),
                        ..
                    })
                ) {
                    self.branches = false;
                    self.set(Field::Branch, "");
                }
                if matches!(
                    request,
                    Request::Git(git::Request::Apply {
                        action: git::Action::Commit(_),
                        ..
                    })
                ) {
                    self.set(Field::Commit, "");
                }
                self.status = Some(reply.status);
                if !reply.message.is_empty() {
                    self.message = reply.message;
                }
                self.reset_patch();
                if self.tab == Tab::Files {
                    if let Some(file) = self.rule.take() {
                        return Some(Request::Review(review::Request::Read(file.into())));
                    }
                }
                return self.initial();
            }
            Response::Review(r) => match r {
                review::Response::Files { paths, total } => {
                    self.files = paths;
                    self.total = total;
                    if let Request::Review(review::Request::Files { offset, .. }) = request {
                        self.offset = offset;
                    }
                }
                review::Response::History(list) => self.commits = list,
                review::Response::Patch { source, path, text } => {
                    self.reset_patch();
                    self.patch = text;
                    self.source = Some(source);
                    self.path = path;
                }
                review::Response::Archive {
                    path,
                    entries,
                    preview,
                } => {
                    self.archive = Some((path, entries, preview));
                    self.document = None;
                }
                review::Response::Pdf(_) => {}
                review::Response::OnDisk(doc) => {
                    self.conflict = Some(doc);
                    self.autosave = false;
                }
                review::Response::Saved(doc) => {
                    self.message = format!("Saved {}", doc.path);
                    self.conflict = None;
                    self.document = Some(doc);
                }
                review::Response::Document(doc) => {
                    self.archive = None;
                    self.conflict = None;
                    self.preview = false;
                    self.set(Field::File, &doc.text);
                    self.document = Some(doc);
                    self.page = 0;
                    self.reviewing = false;
                    self.set(Field::Find, "");
                    self.line = None;
                    if self.files.is_empty()
                        && matches!(request, Request::Review(review::Request::Read(_)))
                    {
                        return self.initial();
                    }
                }
            },
            Response::Trees(trees::Response::List(list)) => self.trees = list,
            Response::Trees(trees::Response::Removed) => {
                self.message = "Removed checkout. The branch is still available.".into();
                return self.initial();
            }
            Response::Trees(trees::Response::Created(_)) => unreachable!(),
            Response::Pulls(r) => match r {
                pulls::Response::List {
                    repo,
                    default,
                    pulls,
                } => {
                    self.repo = repo;
                    self.default_branch = default.clone();
                    if self.value(Field::PrBase).is_empty() {
                        self.set(Field::PrBase, &default);
                    }
                    self.pulls = pulls;
                }
                pulls::Response::Detail(d) => {
                    let changed = self.detail.as_ref().is_none_or(|old| {
                        old.pull.number != d.pull.number
                            || old.pull.head_ref_oid != d.pull.head_ref_oid
                            || old.pull.base_ref_name != d.pull.base_ref_name
                    });
                    if changed {
                        self.reset_patch();
                        self.set(Field::PrBase, &d.pull.base_ref_name);
                        self.set(Field::Review, "");
                        self.watch = true;
                    }
                    self.detail = Some(d);
                    self.writing = false;
                    self.stack = false;
                }
                pulls::Response::Board(board) => {
                    self.board = Some(board);
                }
                pulls::Response::Patch(patch) => {
                    self.reset_patch();
                    self.patch = patch;
                }
                pulls::Response::Done(message) => {
                    self.message = message;
                    if let Request::Pulls(
                        repo,
                        pulls::Request::Act {
                            number,
                            head,
                            base,
                            action,
                        },
                    ) = &request
                    {
                        use pulls::Action;
                        if matches!(action, Action::Inline { .. }) {
                            self.set(Field::Comment, "");
                            self.line = None;
                            return None;
                        }
                        if matches!(
                            action,
                            Action::Reply { .. } | Action::Viewed { .. } | Action::Resolve { .. }
                        ) {
                            if matches!(action, Action::Reply { .. }) {
                                self.set(Field::Review, "");
                            }
                            self.board = None;
                            return Some(Request::Pulls(
                                repo.clone(),
                                pulls::Request::ReviewBoard {
                                    number: *number,
                                    head: head.clone(),
                                    base: base.clone(),
                                },
                            ));
                        }
                    }
                    self.writing = false;
                    self.stack = false;
                    self.set(Field::Review, "");
                    if matches!(request, Request::Pulls(_, pulls::Request::Create { .. })) {
                        self.set(Field::Title, "");
                        self.set(Field::Body, "");
                    }
                    self.detail = None;
                    self.watch = false;
                    return Some(Request::Git(git::Request::Status));
                }
            },
        }
        None
    }
}

pub struct ResultEvent {
    id: Uuid,
    request: Request,
    result: Result<Response, String>,
}

pub(crate) fn run(
    history: &agent_history_lib::AgentHistory,
    location: &str,
    request: Request,
) -> anyhow::Result<Response> {
    if let Some((destination, cwd)) = crate::computers::split(location) {
        let reply = crate::computers::ssh::fetch(
            destination,
            protocol::Request::Source {
                cwd: cwd.into(),
                request: Box::new(request),
            },
        )?;
        let protocol::Event::Source(data) = reply else {
            anyhow::bail!("Update interlinked-host on this computer")
        };
        Ok(*data)
    } else {
        source::execute(history, location, request)
    }
}

impl App {
    pub fn source_pinned(&self) -> bool {
        self.source_window()
            .is_some_and(|w| w.dirty() || w.mutating && w.pending.is_some())
    }

    pub fn source_window(&self) -> Option<&Window> {
        match &self.panel {
            Some(Panel::Source(w)) => Some(w),
            _ => None,
        }
    }
    pub fn source_mut(&mut self) -> Option<&mut Window> {
        match &mut self.panel {
            Some(Panel::Source(w)) => Some(w),
            _ => None,
        }
    }
    pub fn open_rule(&mut self, file: &'static str) {
        if self.prepare_source(Tab::Files) {
            self.source_mut().unwrap().rule = Some(file);
            self.source_request(Request::Git(git::Request::Status));
        }
    }

    pub fn show_source(&mut self, tab: Tab) {
        if self.prepare_source(tab) {
            self.source_request(Request::Git(git::Request::Status));
        }
    }
    fn prepare_source(&mut self, tab: Tab) -> bool {
        let Some(key) = self.selected.clone() else {
            self.toast("Select a session first", None, true);
            return false;
        };
        let Some(cwd) = self.selected_entry().and_then(|e| e.meta.path.clone()) else {
            self.toast("No session folder", None, true);
            return false;
        };
        if let Err(e) = self.session_route(&key) {
            self.toast("Cannot connect to the checkout", Some(e.to_string()), true);
            return false;
        }
        let choice = self.choice(&key);
        self.panel = Some(Panel::Source(Box::new(
            Window::new(Some(key), cwd, choice, tab).with_layout(self.worktree_layout),
        )));
        true
    }

    pub fn isolate_new(&mut self) {
        let Some(Panel::New { path, harness, .. }) = &self.panel else {
            return;
        };
        let mut cwd = path.text.trim().to_owned();
        if let Some(dest) = &self.computers.new_on {
            let Some(host) = self
                .computers
                .hosts
                .get(dest)
                .filter(|c| c.online() && c.providers.contains(harness))
            else {
                self.toast("Check the remote computer and agent", None, true);
                return;
            };
            cwd = host.host.location(&cwd);
        }
        let choice = self
            .models
            .default_choice(self.project_folder(&cwd))
            .filter(|c| c.id.harness == *harness)
            .unwrap_or_else(|| Choice::default_for(*harness));
        self.panel = Some(Panel::Source(Box::new(
            Window::new(None, cwd, choice, Tab::Worktrees).with_layout(self.worktree_layout),
        )));
        self.source_request(Request::Git(git::Request::Status));
    }

    pub fn close_source(&mut self) {
        if let Some(w) = self.source_mut() {
            if w.pending.is_some() && w.mutating {
                w.error = "Wait for the current operation to finish.".into();
                return;
            }
            if w.dirty() {
                w.discard = true;
                return;
            }
        }
        self.panel = None;
    }

    pub fn source_tab(&mut self, tab: Tab) {
        let Some(w) = self.source_mut() else { return };
        if w.pending.is_some() {
            return;
        }
        if w.dirty() {
            w.error = "Save or discard your file edits first.".into();
            return;
        }
        w.tab = tab;
        w.rule = None;
        w.new_review = false;
        w.polling = None;
        w.message.clear();
        w.document = None;
        w.detail = None;
        w.writing = false;
        w.stack = false;
        w.watch = false;
        w.confirm = None;
        w.reset_patch();
        self.source_request(Request::Git(git::Request::Status));
    }

    pub fn source_request(&mut self, request: Request) {
        self.dispatch_source(request, false);
    }

    fn dispatch_source(&mut self, request: Request, poll: bool) {
        let demo = self.demo.is_some();
        let Some(w) = self.source_window() else {
            return;
        };
        if w.pending.is_some() {
            return;
        }
        let mut guard = None;
        if demo {
            guard = Some("Source control is unavailable in the demo.");
        }
        if w.dirty()
            && !matches!(
                request,
                Request::Review(review::Request::Save { .. } | review::Request::Compare(_))
            )
        {
            guard = Some("Save or discard your file edits first.");
        }
        let writes = matches!(
            request,
            Request::Git(git::Request::Apply { .. })
                | Request::Review(review::Request::Save { .. })
                | Request::Pulls(_, pulls::Request::Stack { .. })
        );
        if writes
            && self.catalog.entries().any(|e| {
                e.meta.path.as_deref() == Some(&w.cwd)
                    && (self.running(&e.key())
                        || matches!(
                            self.native_blocker(&e.key()),
                            Some(agent_history_lib::Blocker::RunningIn(_))
                        ))
            })
        {
            guard = Some("Wait for the running turn in this folder to finish.");
        }
        if let Request::Trees(trees::Request::Remove { id }) = &request {
            if let Some(tree) = w.trees.iter().find(|tree| tree.id == *id) {
                let cwd = crate::computers::split(&w.cwd)
                    .map(|(dest, _)| format!("ssh://{dest}/{}", tree.path))
                    .unwrap_or_else(|| tree.path.clone());
                if self.catalog.entries().any(|entry| {
                    entry.meta.path.as_deref() == Some(&cwd) && self.work.local(&entry.key())
                }) {
                    guard = Some("An open draft still uses this checkout.");
                }
            }
        }
        if let Some(message) = guard {
            let w = self.source_mut().unwrap();
            w.confirm = None;
            w.error = message.into();
            return;
        }
        let w = self.source_mut().unwrap();
        let cwd = w.cwd.clone();
        let id = Uuid::new_v4();
        if poll {
            w.polling = Some(id);
        } else {
            if w.tab == Tab::Review
                && matches!(request, Request::Review(review::Request::Diff { .. }))
            {
                w.reset_patch();
                w.detail = None;
                w.new_review = true;
            }
            w.mutating = writes
                || matches!(
                    request,
                    Request::Trees(trees::Request::Create { .. } | trees::Request::Remove { .. })
                        | Request::Pulls(
                            _,
                            pulls::Request::Act { .. } | pulls::Request::Create { .. }
                        )
                );
            w.saving = matches!(request, Request::Review(review::Request::Save { .. }));
            w.pending = Some(id);
            w.polling = None;
            w.confirm = None;
            w.error.clear();
        }
        let history = self.workers.history.clone();
        let out = self.workers.outbox();
        std::thread::spawn(move || {
            let result = run(&history, &cwd, request.clone()).map_err(|e| format!("{e:#}"));
            out.send(Message::Source(Box::new(ResultEvent {
                id,
                request,
                result,
            })));
        });
    }

    pub fn source_result(&mut self, event: ResultEvent) {
        let clock = self.clock;
        let Some(w) = self.source_mut() else { return };
        if w.polling == Some(event.id) {
            w.polling = None;
            w.next_poll = clock + 45.;
            let Some(old) = w.detail.as_ref().filter(|_| w.watch && w.confirm.is_none()) else {
                return;
            };
            match event.result {
                Ok(Response::Pulls(pulls::Response::Detail(d)))
                    if d.pull.number == old.pull.number =>
                {
                    if d.pull.head_ref_oid == old.pull.head_ref_oid
                        && d.pull.base_ref_name == old.pull.base_ref_name
                    {
                        w.detail = Some(d);
                    } else {
                        w.watch = false;
                        w.error =
                            "The pull request changed. Refresh to review the new changes.".into();
                    }
                }
                Err(message) => {
                    w.watch = false;
                    w.error = message;
                }
                _ => {}
            }
            return;
        }
        if w.pending != Some(event.id) {
            return;
        };
        w.pending = None;
        w.saving = false;
        w.next_poll = clock + 45.;
        match event.result {
            Err(e) => {
                w.error = e;
                w.watch = false;
                if let Request::Review(review::Request::Save { path, .. }) = event.request {
                    w.autosave = false;
                    if w.error.contains("File changed on disk") {
                        self.source_request(Request::Review(review::Request::Compare(path)));
                    }
                }
            }
            Ok(Response::Review(review::Response::Pdf(data))) => {
                #[cfg(target_os = "macos")]
                if let Ok(data) = std::ffi::CString::new(data) {
                    extern "C" {
                        fn interlinked_show_pdf(base64: *const std::ffi::c_char);
                    }
                    unsafe {
                        interlinked_show_pdf(data.as_ptr());
                    }
                }
                #[cfg(not(target_os = "macos"))]
                drop(data);
            }
            Ok(Response::Trees(trees::Response::Created(tree))) => {
                let mut path = tree.path;
                let cwd = w.cwd.clone();
                if let Some((dest, _)) = crate::computers::split(&cwd) {
                    if let Some(c) = self.computers.hosts.get(dest) {
                        path = c.host.location(&path);
                    } else {
                        self.toast(
                            "Created worktree on disconnected computer",
                            Some(path),
                            true,
                        );
                        return;
                    }
                }
                let choice = self.source_window().unwrap().choice.clone();
                self.create_local(path, choice, None, None, None, String::new());
            }
            Ok(response) => {
                if let Some(request) = w.accept(response, event.request) {
                    self.source_request(request);
                }
            }
        }
    }

    pub fn poll_source(&mut self, clock: f64) -> bool {
        if let Some(w) = self.source_window().filter(|w| {
            w.autosave
                && w.tab == Tab::Files
                && w.dirty()
                && w.pending.is_none()
                && !w.discard
                && w.confirm.is_none()
                && w.error.is_empty()
                && w.conflict.is_none()
        }) {
            if clock >= w.save_after {
                if let Some(doc) = &w.document {
                    self.source_request(Request::Review(review::Request::Save {
                        path: doc.path.clone(),
                        revision: doc.revision.clone(),
                        text: w.value(Field::File).into(),
                    }));
                }
            }
            return true;
        }
        let Some(w) = self.source_window().filter(|w| w.watch) else {
            return false;
        };
        if w.pending.is_none()
            && w.polling.is_none()
            && w.confirm.is_none()
            && w.value(Field::Review).is_empty()
            && w.value(Field::Comment).is_empty()
            && clock >= w.next_poll
        {
            if let Some(d) = w.detail.as_ref() {
                self.dispatch_source(
                    Request::Pulls(w.repo.clone(), pulls::Request::View(d.pull.number)),
                    true,
                );
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo_app, scenes, spec};
    use rune::motion_gate::Run;

    #[test]
    fn project_rules_load_in_the_checkout_editor_after_status() {
        let mut s = demo();
        let status = s.source_mut().unwrap().status.take().unwrap();
        s.open_rule("AGENTS.md");
        let w = s.source_mut().unwrap();
        let next = w.accept(
            Response::Git(git::Response {
                status,
                message: String::new(),
            }),
            Request::Git(git::Request::Status),
        );
        assert!(w.status.is_some());
        assert!(
            matches!(next,Some(Request::Review(review::Request::Read(name))) if name=="AGENTS.md")
        );
        assert!(w.rule.is_none());
    }

    #[test]
    fn the_wtm_setting_is_remembered_and_leaves_the_base_to_wtm() {
        let mut s = demo();
        s.show_source(Tab::Worktrees);
        assert_eq!(s.source_mut().unwrap().value(Field::TreeBase), "HEAD");

        s.toggle_wtm_worktrees();
        let saved = s.settings.section(crate::state::SETTINGS_SECTION);
        assert_eq!(
            Layout::from_setting(saved["worktree_layout"].as_str().unwrap()),
            Layout::Wtm
        );
        s.show_source(Tab::Worktrees);
        let w = s.source_mut().unwrap();
        assert_eq!(w.layout, Layout::Wtm);
        assert_eq!(w.value(Field::TreeBase), "");
    }

    #[test]
    fn saving_does_not_replace_newer_edits() {
        let mut s = demo();
        s.show_source(Tab::Files);
        let w = s.source_mut().unwrap();
        let doc = review::Document {
            path: "a.txt".into(),
            revision: "2".into(),
            text: "older".into(),
        };
        w.set(Field::File, "typed during save");
        w.accept(
            Response::Review(review::Response::Saved(doc.clone())),
            Request::Review(review::Request::Save {
                path: doc.path.clone(),
                text: doc.text.clone(),
                revision: "1".into(),
            }),
        );
        assert_eq!(w.value(Field::File), "typed during save");
        assert!(w.dirty());
        w.accept(
            Response::Review(review::Response::OnDisk(doc)),
            Request::Review(review::Request::Compare("a.txt".into())),
        );
        assert!(w.conflict.is_some());
        assert!(w.dirty());
    }
    fn demo() -> App {
        let mut app = demo_app(false);
        let scene = scenes::SCENES
            .iter()
            .find(|(name, _)| *name == "source-control")
            .unwrap()
            .1;
        scene(&mut app);
        app
    }

    #[test]
    fn inline_feedback_goes_only_to_the_selected_draft() {
        let mut rt =
            rune::App::new(spec(demo)).headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        for _ in 0..28 {
            rt.frame(1. / 60.);
        }
        let key = rt.state.selected.clone().unwrap();
        Run::tap(&mut rt, "draft-review");
        rt.frame(1. / 60.);
        assert!(rt.state.panel.is_none());
        let draft = &rt.state.composers[&key].draft.text;
        assert!(draft.contains("src/retry.ts:10"));
        assert!(draft.contains("Add a test for the maximum delay."));
        assert!(!rt.state.running(&key));
    }

    #[test]
    fn dirty_document_survives_navigation_and_unrelated_replies() {
        let mut app = demo();
        let w = app.source_mut().unwrap();
        w.tab = Tab::Files;
        w.document = Some(review::Document {
            path: "file.rs".into(),
            revision: "id".into(),
            text: "saved".into(),
        });
        w.set(Field::File, "unsaved");
        let owner = app.selected.clone().unwrap();
        let other = app
            .catalog
            .entries()
            .map(|e| e.key())
            .find(|key| key != &owner)
            .unwrap();
        app.select(other);
        assert!(app.source_pinned());
        assert_eq!(app.source_window().unwrap().key.as_ref(), Some(&owner));
        app.source_tab(Tab::History);
        app.source_result(ResultEvent {
            id: Uuid::new_v4(),
            request: Request::Git(git::Request::Status),
            result: Err("late".into()),
        });
        app.close_source();
        let w = app.source_window().unwrap();
        assert!(w.discard && w.tab == Tab::Files);
        assert!(w.error.contains("Save or discard"));
        assert_eq!(w.value(Field::File), "unsaved");
    }
}
