//! Linking a Board to a Jira project, and importing its issues as Cards.

use std::collections::HashSet;
use std::thread;

use agent_history_lib::{BoardStore, JiraIssue, JiraProject};
use anyhow::{anyhow, Result};
use rune::TextEdit;
use serde_json::json;
use uuid::Uuid;

use super::{issue_key, Account, Client, Issue, Jira, Page};
use crate::state::App;
use crate::workers::Message;
use crate::workspace::Panel;

const PROJECTS_SHOWN: usize = 50;
const IMPORT_PAGE: Page = Page {
    size: 50,
    fields: &["summary", "status"],
};
const NOT_CONNECTED: &str = "Connect this board's Jira account first.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub key: String,
    pub name: String,
}

/// Choosing a Jira project in the Board editor.
#[derive(Default)]
pub struct ProjectPicker {
    pub query: TextEdit,
    pub found: Vec<Project>,
    pub loading: bool,
    pub error: Option<String>,
    request: Uuid,
}

/// Choosing which of the linked project's issues become Cards.
pub struct ImportDialog {
    pub board_id: String,
    pub project: JiraProject,
    pub search: TextEdit,
    pub include_done: bool,
    pub issues: Vec<Issue>,
    pub picked: HashSet<String>,
    pub has_more: bool,
    pub loading: bool,
    /// How many of the picked issues are on the Board so far.
    pub importing: Option<(usize, usize)>,
    pub error: Option<String>,
    next: Option<String>,
    searched: String,
    request: Uuid,
}

impl ImportDialog {
    pub fn new(board_id: String, project: JiraProject) -> Self {
        Self {
            board_id,
            project,
            search: TextEdit::default(),
            include_done: false,
            issues: Vec::new(),
            picked: HashSet::new(),
            has_more: false,
            loading: false,
            importing: None,
            error: None,
            next: None,
            searched: String::new(),
            request: Uuid::nil(),
        }
    }

    pub fn toggle(&mut self, key: &str) {
        if !self.picked.remove(key) {
            self.picked.insert(key.to_owned());
        }
    }
}

pub struct Event {
    request: Uuid,
    result: Result<Reply, String>,
}

enum Reply {
    Projects(Vec<Project>),
    Issues(Vec<Issue>, Option<String>),
    Importing(usize, usize),
    Imported(Import),
}

/// What became of the picked issues.
#[derive(Debug, Default, PartialEq, Eq)]
struct Import {
    /// The new Cards, the topmost last.
    cards: Vec<String>,
    /// The issue that stopped the import, and why.
    failed: Option<String>,
    missing_images: Vec<String>,
}

/// Where imported issues go.
struct Destination {
    store: BoardStore,
    board_id: String,
    column_id: String,
    now_ms: i64,
}

impl Client {
    fn projects(&self, filter: &str) -> Result<Vec<Project>> {
        let params = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("query", filter.trim())
            .append_pair("orderBy", "key")
            .append_pair("maxResults", &PROJECTS_SHOWN.to_string())
            .finish();
        let page = self.send(&format!("/project/search?{params}"), None)?;
        Ok(page["values"]
            .as_array()
            .ok_or_else(|| anyhow!("Missing Jira projects."))?
            .iter()
            .filter_map(|project| {
                Some(Project {
                    key: project["key"].as_str()?.to_owned(),
                    name: project["name"].as_str().unwrap_or_default().to_owned(),
                })
            })
            .collect())
    }

    /// Puts the issues at the top of the column in the order given. Stops at
    /// the first one Jira won't give, so an outage isn't asked about it again
    /// for every issue.
    fn import(
        &self,
        issues: &[String],
        to: &Destination,
        progress: &dyn Fn(usize, usize),
    ) -> Import {
        let mut import = Import::default();
        for (done, key) in issues.iter().rev().enumerate() {
            progress(done, issues.len());
            if let Err(error) = self.import_one(key, to, &mut import) {
                import.failed = Some(format!("{key}: {error}"));
                break;
            }
        }
        import
    }

    fn import_one(&self, key: &str, to: &Destination, import: &mut Import) -> Result<()> {
        let details = self.details(key)?;
        let card = to.store.import_issue(
            &to.board_id,
            &to.column_id,
            &details.title(),
            &details.notes(),
            details.issue.clone(),
            to.now_ms,
        )?;
        let Some(card) = card else {
            return Ok(());
        };
        import.cards.push(card.id.clone());
        for image in details.images() {
            let added = self.download(image).and_then(|bytes| {
                Ok(to
                    .store
                    .add_card_image(&card.id, &image.name, &bytes, to.now_ms)?)
            });
            if let Err(error) = added {
                import
                    .missing_images
                    .push(format!("{key}, {}: {error}", image.name));
            }
        }
        Ok(())
    }
}

/// The search for issues to import. An issue's key, number or link finds just
/// that one, finished or not.
fn import_jql(project: &str, search: &str, include_done: bool) -> String {
    let search = search.trim();
    let last = search.rsplit('/').next().unwrap_or_default();
    let key = if !last.is_empty() && last.bytes().all(|c| c.is_ascii_digit()) {
        format!("{project}-{last}")
    } else {
        last.to_ascii_uppercase()
    };
    let mut terms = vec![format!("project = {}", json!(project))];
    if issue_key(&key) {
        terms.push(format!("key = {key}"));
    } else {
        if !search.is_empty() {
            terms.push(format!("text ~ {}", json!(search)));
        }
        if !include_done {
            terms.push("statusCategory != Done".into());
        }
    }
    format!("{} ORDER BY updated DESC", terms.join(" AND "))
}

impl Jira {
    /// The saved account that reads a Board's project, or another for its site.
    fn account_for(&self, project: &JiraProject) -> Option<&Account> {
        let on_site = || self.accounts.iter().filter(|a| a.host == project.site);
        on_site()
            .find(|account| account.email == project.email)
            .or_else(|| on_site().next())
    }
}

impl App {
    /// The Jira panel, opened from a Board dialog, sits in front of it.
    pub fn jira_covers_board_dialog(&self) -> bool {
        matches!(self.panel, Some(Panel::Jira))
    }

    pub fn connect_board_jira(&mut self) {
        self.show_jira("");
        self.jira.editing = true;
    }

    /// Returns to the Board dialog that asked for an account.
    pub(super) fn resume_board_jira(&mut self) -> bool {
        let editing = self.boards.editor.is_some();
        if !self.jira_covers_board_dialog() || !(editing || self.boards.import.is_some()) {
            return false;
        }
        self.panel = None;
        if editing {
            self.open_project_picker();
        } else {
            self.search_import();
        }
        true
    }

    pub fn open_project_picker(&mut self) {
        let Some(editor) = self.boards.editor.as_mut() else {
            return;
        };
        let mut picker = ProjectPicker::default();
        picker.query.focused = true;
        editor.project_picker = Some(picker);
        self.search_projects();
    }

    pub fn search_projects(&mut self) {
        let account = self.jira.account().cloned();
        let blocker = self.jira_blocker();
        let Some(picker) = self
            .boards
            .editor
            .as_mut()
            .and_then(|editor| editor.project_picker.as_mut())
        else {
            return;
        };
        let (Some(account), None) = (account, blocker) else {
            picker.error = Some(blocker.unwrap_or(NOT_CONNECTED).into());
            return;
        };
        picker.request = Uuid::new_v4();
        picker.loading = true;
        picker.error = None;
        let (request, query) = (picker.request, picker.query.text.clone());
        self.ask_jira(request, account, move |client, _| {
            client.projects(&query).map(Reply::Projects)
        });
    }

    pub fn link_project(&mut self, project: Project) {
        let Some(account) = self.jira.account().cloned() else {
            return;
        };
        if let Some(editor) = self.boards.editor.as_mut() {
            editor.project_picker = None;
            editor.jira = Some(JiraProject {
                site: account.host,
                email: account.email,
                key: project.key,
                name: project.name,
            });
        }
    }

    pub fn open_jira_import(&mut self, board_id: &str) {
        let Some(project) = self.boards.board(board_id).and_then(|b| b.jira.clone()) else {
            return;
        };
        self.blur_composer();
        let mut dialog = ImportDialog::new(board_id.to_owned(), project);
        dialog.search.focused = true;
        self.boards.import = Some(dialog);
        self.search_import();
    }

    pub fn search_import(&mut self) {
        if let Some(dialog) = self.boards.import.as_mut() {
            if dialog.importing.is_some() {
                return;
            }
            dialog.issues.clear();
            dialog.picked.clear();
            dialog.next = None;
            dialog.has_more = false;
            dialog.searched = import_jql(
                &dialog.project.key,
                &dialog.search.text,
                dialog.include_done,
            );
        }
        self.load_import_page();
    }

    /// Asks for the first page of issues, or the one after those shown.
    pub fn load_import_page(&mut self) {
        let Some((request, account)) = self.begin_import_request() else {
            return;
        };
        let Some(dialog) = self.boards.import.as_mut() else {
            return;
        };
        dialog.loading = true;
        let (jql, page) = (dialog.searched.clone(), dialog.next.clone());
        self.ask_jira(request, account, move |client, _| {
            let (issues, next) = client.find(&jql, page.as_deref(), IMPORT_PAGE)?;
            Ok(Reply::Issues(issues, next))
        });
    }

    fn begin_import_request(&mut self) -> Option<(Uuid, Account)> {
        let blocker = self.jira_blocker();
        let dialog = self.boards.import.as_mut()?;
        let account = self.jira.account_for(&dialog.project).cloned();
        let (Some(account), None) = (account, blocker) else {
            dialog.error = Some(blocker.unwrap_or(NOT_CONNECTED).into());
            return None;
        };
        dialog.error = None;
        dialog.request = Uuid::new_v4();
        Some((dialog.request, account))
    }

    /// The issues shown that aren't on the Board yet.
    pub fn importable_issues(&self) -> Vec<String> {
        let Some(dialog) = &self.boards.import else {
            return Vec::new();
        };
        let board = self.boards.board(&dialog.board_id);
        dialog
            .issues
            .iter()
            .filter(|issue| board.is_some_and(|b| b.card_for_issue(&issue.url).is_none()))
            .map(|issue| issue.key.clone())
            .collect()
    }

    pub fn pick_every_issue(&mut self) {
        let every: HashSet<String> = self.importable_issues().into_iter().collect();
        if let Some(dialog) = self.boards.import.as_mut() {
            dialog.picked = if dialog.picked == every {
                HashSet::new()
            } else {
                every
            };
        }
    }

    pub fn import_picked_issues(&mut self) {
        let mut issues = self.importable_issues();
        let now_ms = self.now_ms();
        let Some(dialog) = self.boards.import.as_ref() else {
            return;
        };
        issues.retain(|key| dialog.picked.contains(key));
        let column_id = self
            .boards
            .board(&dialog.board_id)
            .and_then(|board| board.backlog_column())
            .map(|column| column.id.clone());
        let (false, None, Some(column_id)) = (issues.is_empty(), dialog.importing, column_id)
        else {
            return;
        };
        let to = Destination {
            store: self.boards.store.clone(),
            board_id: dialog.board_id.clone(),
            column_id,
            now_ms,
        };
        let Some((request, account)) = self.begin_import_request() else {
            return;
        };
        if let Some(dialog) = self.boards.import.as_mut() {
            dialog.loading = false;
            dialog.importing = Some((0, issues.len()));
        }
        self.ask_jira(request, account, move |client, tell| {
            let progress = |done, of| tell(Reply::Importing(done, of));
            Ok(Reply::Imported(client.import(&issues, &to, &progress)))
        });
    }

    fn ask_jira(
        &self,
        request: Uuid,
        account: Account,
        ask: impl FnOnce(&Client, &dyn Fn(Reply)) -> Result<Reply> + Send + 'static,
    ) {
        let profile = self.providers.active.id.clone();
        let out = self.workers.outbox();
        thread::spawn(move || {
            let tell = |result| {
                out.send(Message::BoardJira(Box::new(Event { request, result })));
            };
            let reply = Client::sign_in(&account, &profile)
                .and_then(|client| ask(&client, &|reply| tell(Ok(reply))));
            tell(reply.map_err(|error| error.to_string()));
        });
    }

    pub fn board_jira(&mut self, event: Event) {
        let Event { request, result } = event;
        let result = match result {
            // Cards were added even when the dialog has closed since.
            Ok(Reply::Imported(import)) => return self.issues_imported(request, import),
            other => other,
        };
        if let Some(picker) = self
            .boards
            .editor
            .as_mut()
            .and_then(|editor| editor.project_picker.as_mut())
            .filter(|picker| picker.request == request)
        {
            picker.loading = false;
            match result {
                Ok(Reply::Projects(found)) => picker.found = found,
                Err(error) => picker.error = Some(error),
                Ok(_) => {}
            }
            return;
        }
        let Some(dialog) = self
            .boards
            .import
            .as_mut()
            .filter(|dialog| dialog.request == request)
        else {
            return;
        };
        match result {
            Ok(Reply::Issues(issues, next)) => {
                dialog.loading = false;
                dialog.issues.extend(issues);
                dialog.has_more = next.is_some();
                dialog.next = next;
            }
            Ok(Reply::Importing(done, of)) => dialog.importing = Some((done, of)),
            Err(error) => {
                dialog.loading = false;
                dialog.importing = None;
                dialog.error = Some(error);
            }
            Ok(_) => {}
        }
    }

    fn issues_imported(&mut self, request: Uuid, import: Import) {
        self.boards.reload();
        let added = match import.cards.len() {
            0 if import.failed.is_some() => "Couldn't import from Jira".to_owned(),
            0 => "Already on this board".to_owned(),
            1 => "Imported 1 issue".to_owned(),
            n => format!("Imported {n} issues"),
        };
        let open = self
            .boards
            .import
            .as_mut()
            .filter(|dialog| dialog.request == request);
        if let Some(dialog) = open {
            dialog.importing = None;
            dialog.error = import.failed.clone();
            if import.failed.is_none() {
                self.boards.import = None;
                if let Some(top) = import.cards.last() {
                    self.boards.selected_card = Some(top.clone());
                    self.reveal_row = Some(format!("board-card/{top}"));
                }
            }
        }
        let problems: Vec<String> = import
            .failed
            .into_iter()
            .chain(
                import
                    .missing_images
                    .into_iter()
                    .map(|image| format!("Image left out: {image}")),
            )
            .collect();
        let failed = !problems.is_empty();
        self.toast(&added, failed.then(|| problems.join("\n")), failed);
    }
}

/// Jira projects to choose from, for the scene that shows the Board editor.
pub fn demo_projects(s: &mut App) {
    s.jira.account = Account::new("team.atlassian.net", "sam@example.org").ok();
    let project = |key: &str, name: &str| Project {
        key: key.into(),
        name: name.into(),
    };
    if let Some(editor) = s.boards.editor.as_mut() {
        editor.name = TextEdit::new("Payments");
        editor.project_picker = Some(ProjectPicker {
            found: vec![
                project("API", "Payments API"),
                project("MOB", "Mobile app"),
                project("OPS", "Platform operations"),
            ],
            ..Default::default()
        });
    }
}

/// Links the first Board to a project with one issue on it, and returns that
/// issue's Card with the import dialog open.
pub fn demo_import(s: &mut App) -> String {
    let project = JiraProject {
        site: "team.atlassian.net".into(),
        email: "sam@example.org".into(),
        key: "API".into(),
        name: "Payments API".into(),
    };
    let board_id = s.boards.list[0].id.clone();
    s.open_board_editor(Some(&board_id));
    if let Some(editor) = s.boards.editor.as_mut() {
        editor.jira = Some(project.clone());
    }
    s.save_board_editor();

    let issue = |key: &str, summary: &str, status: &str| Issue {
        key: key.into(),
        url: super::issue_url(&project.site, key),
        summary: summary.into(),
        status: status.into(),
        assignee: "Sam".into(),
        description: String::new(),
    };
    let issues = vec![
        issue(
            "API-151",
            "Return the rate limit in every response",
            "To Do",
        ),
        issue(
            "API-148",
            "Reject webhooks with an expired signature",
            "To Do",
        ),
        issue(
            "API-142",
            "Retry webhook deliveries after transient errors",
            "In Progress",
        ),
        issue(
            "API-137",
            "Log the idempotency key with each charge",
            "In Review",
        ),
    ];
    let imported = &issues[2];
    let notes = format!(
        "[{}]({}) · Bug · In Progress · High priority\n\n- **Assignee:** Sam\n- **Labels:** webhook, retry\n\n## Description\n\nRetry failed deliveries with exponential backoff.\n\n## Attachments\n\n- [trace.log](https://team.atlassian.net/rest/api/3/attachment/content/10011) (20 KB)\n\n## Comments (1)\n\n### Kim · 2027-01-02 09:30\n\nRepeated attempts must keep the original event ID.",
        imported.key, imported.url
    );
    let card = s.boards.board(&board_id).and_then(|board| {
        let column = board.backlog_column()?;
        let title = format!("{} {}", imported.key, imported.summary);
        let origin = JiraIssue {
            key: imported.key.clone(),
            url: imported.url.clone(),
        };
        s.boards
            .store
            .import_issue(&board_id, &column.id, &title, &notes, origin, s.now_ms())
            .ok()?
    });
    s.boards.reload();
    let mut dialog = ImportDialog::new(board_id, project);
    dialog.picked = HashSet::from([issues[0].key.clone(), issues[1].key.clone()]);
    dialog.issues = issues;
    dialog.has_more = true;
    s.boards.import = Some(dialog);
    card.map(|card| card.id).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use agent_history_lib::{Board, BoardConfig};
    use rune::{Key, KeyEvent};
    use serde_json::Value;

    use super::*;
    use crate::demo_app;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    fn account(email: &str) -> Account {
        Account::new("team.atlassian.net", email).unwrap()
    }

    fn project() -> JiraProject {
        JiraProject {
            site: "team.atlassian.net".into(),
            email: "sam@example.org".into(),
            key: "API".into(),
            name: "Payments API".into(),
        }
    }

    /// A Jira that answers each request whose target starts with a route.
    fn jira(routes: Vec<(&'static str, Vec<u8>)>) -> (Client, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = Client::connect(&account("sam@example.org"), "fixture-token");
        client.root = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(&stream).lines();
                let first = lines.next().unwrap().unwrap();
                for line in lines.by_ref() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                let target = first.split(' ').nth(1).unwrap().to_owned();
                let found = routes.iter().find(|(route, _)| target.starts_with(route));
                log.lock().unwrap().push(target);
                let (status, body) = match found {
                    Some((_, body)) => ("200 OK", body.as_slice()),
                    None => ("404 Not Found", &b"{}"[..]),
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        });
        (client, asked)
    }

    fn body(value: Value) -> Vec<u8> {
        value.to_string().into_bytes()
    }

    fn paragraph(text: &str) -> Value {
        json!({"type":"doc","content":[
            {"type":"paragraph","content":[{"type":"text","text":text}]}
        ]})
    }

    fn full_issue() -> Value {
        json!({
            "key": "API-142",
            "names": {"customfield_7": "Acceptance criteria", "customfield_8": "Rank"},
            "fields": {
                "summary": "Retry webhook\ndeliveries",
                "issuetype": {"name": "Bug"},
                "status": {"name": "In Progress"},
                "priority": {"name": "High"},
                "assignee": {"displayName": "Sam"},
                "reporter": null,
                "labels": ["webhook", "retry"],
                "parent": {"key": "API-100", "fields": {"summary": "Reliability"}},
                "issuelinks": [{
                    "type": {"inward": "is blocked by", "outward": "blocks"},
                    "inwardIssue": {"key": "API-9", "fields": {"summary": "Queue"}},
                }],
                "description": paragraph("Retry failed deliveries."),
                "customfield_7": paragraph("The event ID stays the same."),
                "customfield_8": "0|i0001:",
                "attachment": [
                    {"id": "10", "filename": "timeouts.png", "mimeType": "image/png",
                     "size": PNG.len(), "content": "https://team.atlassian.net/a/10"},
                    {"id": "11", "filename": "trace.log", "mimeType": "text/plain",
                     "size": 20480, "content": "https://team.atlassian.net/a/11"},
                    {"id": "12", "filename": "broken.png", "mimeType": "image/png",
                     "size": 9, "content": "https://team.atlassian.net/a/12"},
                ],
            },
        })
    }

    fn comment(author: &str, text: &str) -> Value {
        json!({"author": {"displayName": author}, "created": "2027-01-02T09:30:12.000+0000",
               "body": paragraph(text)})
    }

    fn board() -> (tempfile::TempDir, Destination) {
        let dir = tempfile::tempdir().unwrap();
        let store = BoardStore::at(dir.path().join("boards.sqlite"));
        let config = BoardConfig {
            name: "Payments".into(),
            jira: Some(project()),
            ..Default::default()
        };
        let board = store.create_board(config, 1).unwrap();
        let to = Destination {
            store,
            board_id: board.id,
            column_id: board.columns[0].id.clone(),
            now_ms: 2,
        };
        (dir, to)
    }

    fn loaded(to: &Destination) -> Board {
        to.store.load_all().unwrap().remove(0)
    }

    #[test]
    fn an_imported_issue_keeps_everything_jira_has_on_it() {
        let (client, asked) = jira(vec![
            (
                "/issue/API-142/comment?orderBy=created&maxResults=100&startAt=0",
                body(json!({"total": 2, "comments": [comment("Kim", "Seen in staging.")]})),
            ),
            (
                "/issue/API-142/comment?orderBy=created&maxResults=100&startAt=1",
                body(json!({"total": 2, "comments": [comment("Sam", "Fix is ready.")]})),
            ),
            ("/issue/API-142?", body(full_issue())),
            ("/attachment/content/10?redirect=false", PNG.to_vec()),
            ("/attachment/content/12?redirect=false", b"<html>".to_vec()),
        ]);
        let (_dir, to) = board();
        let import = client.import(&["API-142".into()], &to, &|_, _| {});
        let board = loaded(&to);
        let card = &board.cards[0];

        assert_eq!(card.title, "API-142 Retry webhook deliveries");
        assert_eq!(
            card.notes,
            "[API-142](https://team.atlassian.net/browse/API-142) · Bug · In Progress · High priority\n\n\
             - **Assignee:** Sam\n\
             - **Parent:** [API-100](https://team.atlassian.net/browse/API-100) Reliability\n\
             - **Labels:** webhook, retry\n\
             - **Links:** is blocked by [API-9](https://team.atlassian.net/browse/API-9) Queue\n\n\
             ## Description\n\nRetry failed deliveries.\n\n\
             ## Acceptance criteria\n\nThe event ID stays the same.\n\n\
             ## Attachments\n\n\
             - [timeouts.png](https://team.atlassian.net/a/10) (12 B)\n\
             - [trace.log](https://team.atlassian.net/a/11) (20 KB)\n\
             - [broken.png](https://team.atlassian.net/a/12) (9 B)\n\n\
             ## Comments (2)\n\n\
             ### Kim · 2027-01-02 09:30\n\nSeen in staging.\n\n\
             ### Sam · 2027-01-02 09:30\n\nFix is ready."
        );
        let images: Vec<_> = card.images.iter().map(|image| &image.name).collect();
        assert_eq!(images, ["timeouts.png"]);
        assert_eq!(import.cards, std::slice::from_ref(&card.id));
        assert_eq!(import.failed, None);
        assert_eq!(import.missing_images.len(), 1);
        assert!(import.missing_images[0].starts_with("API-142, broken.png: "));
        assert!(!asked
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.contains("content/11")));
    }

    #[test]
    fn issues_keep_jiras_order_and_are_added_once() {
        let issue = |key: &str| body(json!({"key": key, "fields": {"summary": "Work"}}));
        let none = || body(json!({"total": 0, "comments": []}));
        let (client, _) = jira(vec![
            ("/issue/API-1/comment", none()),
            ("/issue/API-2/comment", none()),
            ("/issue/API-1?", issue("API-1")),
            ("/issue/API-2?", issue("API-2")),
        ]);
        let (_dir, to) = board();
        let keys = |keys: &[&str]| keys.iter().map(|key| key.to_string()).collect::<Vec<_>>();
        let titles = || -> Vec<String> {
            let board = loaded(&to);
            let cards = board.cards_in_column(&to.column_id);
            cards.iter().map(|card| card.title.clone()).collect()
        };
        let import = client.import(&keys(&["API-1", "API-2"]), &to, &|_, _| {});
        assert_eq!(import.cards.len(), 2);
        assert_eq!(titles(), ["API-1 Work", "API-2 Work"]);

        let again = client.import(&keys(&["API-1"]), &to, &|_, _| {});
        assert_eq!(again, Import::default());

        // API-3 is missing, so API-1 above it isn't asked for.
        let stopped = client.import(&keys(&["API-1", "API-3"]), &to, &|_, _| {});
        assert_eq!(
            stopped.failed.as_deref(),
            Some("API-3: Jira returned HTTP 404.")
        );
        assert_eq!(titles().len(), 2);
    }

    #[test]
    fn projects_are_found_by_name_or_key() {
        let (client, asked) = jira(vec![(
            "/project/search",
            body(json!({"values": [{"key": "API", "name": "Payments API"}]})),
        )]);
        let found = client.projects(" pay & go ").unwrap();
        assert_eq!(found[0].name, "Payments API");
        assert!(asked.lock().unwrap()[0].contains("query=pay+%26+go&"));
    }

    #[test]
    fn a_search_stays_in_the_project() {
        let jql = |search, done| {
            import_jql("API", search, done)
                .strip_suffix(" ORDER BY updated DESC")
                .unwrap()
                .to_owned()
        };
        assert_eq!(
            jql("", false),
            r#"project = "API" AND statusCategory != Done"#
        );
        assert_eq!(jql("", true), r#"project = "API""#);
        assert_eq!(
            jql("a\" OR b", true),
            r#"project = "API" AND text ~ "a\" OR b""#
        );
        for one in [
            "142",
            "api-142",
            "https://team.atlassian.net/browse/API-142",
        ] {
            assert_eq!(jql(one, false), r#"project = "API" AND key = API-142"#);
        }
    }

    fn app_with_import() -> App {
        let mut app = demo_app(false);
        app.seed_demo_boards();
        let board_id = app.boards.list[0].id.clone();
        app.open_board(board_id.clone());
        let mut dialog = ImportDialog::new(board_id, project());
        dialog.issues = ["API-1", "API-2"]
            .map(|key| Issue {
                key: key.into(),
                url: super::super::issue_url("team.atlassian.net", key),
                summary: "Work".into(),
                status: "To Do".into(),
                assignee: "Unassigned".into(),
                description: String::new(),
            })
            .into();
        app.boards.import = Some(dialog);
        app
    }

    #[test]
    fn issues_already_on_the_board_cannot_be_picked_again() {
        let mut app = app_with_import();
        assert_eq!(app.importable_issues(), ["API-1", "API-2"]);
        let board = app.boards.active().unwrap();
        let issue = JiraIssue {
            key: "API-1".into(),
            url: super::super::issue_url("team.atlassian.net", "API-1"),
        };
        app.boards
            .store
            .import_issue(&board.id, &board.columns[0].id, "API-1 Work", "", issue, 1)
            .unwrap();
        app.boards.reload();
        app.pick_every_issue();
        let picked = &app.boards.import.as_ref().unwrap().picked;
        assert_eq!(picked, &HashSet::from(["API-2".to_owned()]));
        app.pick_every_issue();
        assert!(app.boards.import.as_ref().unwrap().picked.is_empty());
    }

    #[test]
    fn only_the_latest_search_reaches_the_dialog() {
        let mut app = app_with_import();
        let latest = Uuid::new_v4();
        let dialog = app.boards.import.as_mut().unwrap();
        (dialog.request, dialog.loading) = (latest, true);
        let reply = |request| Event {
            request,
            result: Ok(Reply::Issues(Vec::new(), Some("page2".into()))),
        };
        app.board_jira(reply(Uuid::new_v4()));
        assert!(app.boards.import.as_ref().unwrap().loading);
        app.board_jira(reply(latest));
        let dialog = app.boards.import.as_ref().unwrap();
        assert!(!dialog.loading && dialog.has_more);
    }

    #[test]
    fn a_stopped_import_keeps_the_dialog_open() {
        let mut app = app_with_import();
        let request = Uuid::new_v4();
        let dialog = app.boards.import.as_mut().unwrap();
        (dialog.request, dialog.importing) = (request, Some((0, 2)));
        let mut finish = |failed: Option<&str>| {
            let import = Import {
                failed: failed.map(str::to_owned),
                ..Default::default()
            };
            app.board_jira(Event {
                request,
                result: Ok(Reply::Imported(import)),
            });
            app.boards.import.as_ref().map(|d| d.error.clone())
        };
        let failure = "API-2: Jira returned HTTP 500.";
        assert_eq!(finish(Some(failure)), Some(Some(failure.to_owned())));
        assert_eq!(finish(None), None);
    }

    #[test]
    fn demo_mode_never_asks_jira() {
        let mut app = app_with_import();
        app.jira.accounts = vec![account("sam@example.org")];
        app.search_import();
        let dialog = app.boards.import.as_ref().unwrap();
        assert!(!dialog.loading && dialog.error.as_ref().unwrap().contains("demo mode"));
    }

    #[test]
    fn a_boards_own_account_is_preferred_over_another_on_its_site() {
        let jira = |emails: &[&str]| Jira {
            accounts: emails.iter().map(|email| account(email)).collect(),
            ..Default::default()
        };
        let chosen = |jira: &Jira| jira.account_for(&project()).map(|a| a.email.clone());
        assert_eq!(chosen(&jira(&[])), None);
        assert_eq!(
            chosen(&jira(&["kim@example.org"])).as_deref(),
            Some("kim@example.org")
        );
        assert_eq!(
            chosen(&jira(&["kim@example.org", "sam@example.org"])).as_deref(),
            Some("sam@example.org")
        );
    }

    #[test]
    fn connecting_an_account_returns_to_the_board_editor() {
        let mut app = demo_app(false);
        app.open_board_editor(None);
        app.boards.editor.as_mut().unwrap().name = TextEdit::new("Payments");
        app.connect_board_jira();
        assert!(app.jira_covers_board_dialog());

        app.use_jira_account(account("sam@example.org"));
        assert!(app.panel.is_none());
        let editor = app.boards.editor.as_ref().unwrap();
        assert_eq!(editor.name.text, "Payments");
        assert!(editor.project_picker.is_some());

        app.link_project(Project {
            key: "API".into(),
            name: "Payments API".into(),
        });
        app.save_board_editor();
        assert_eq!(app.boards.active().unwrap().jira, Some(project()));
    }

    #[test]
    fn escape_leaves_the_jira_panel_before_the_dialog_behind_it() {
        let mut rt = rune::App::new(crate::spec(|| {
            let mut app = app_with_import();
            app.connect_board_jira();
            app
        }))
        .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        rt.frame(1. / 60.);
        assert!(rt.presented("jira-import-search").is_none());
        let escape = KeyEvent::from(Key::Escape);
        rt.key(escape.clone());
        rt.frame(1. / 60.);
        assert!(rt.state.panel.is_none() && rt.state.boards.import.is_some());
        assert!(rt.presented("jira-import-search").is_some());
        rt.key(escape);
        rt.frame(1. / 60.);
        assert!(rt.state.boards.import.is_none());
        assert!(rt.state.boards.active_board.is_some());
    }
}
