use std::io::Read;
use std::thread;
use std::time::Duration;

use agent_history_lib::Settings;
use anyhow::{anyhow, ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use rune::TextEdit;
use serde_json::{json, Value};

use crate::state::App;
use crate::workers::Message;
use crate::workspace::Panel;

#[cfg(target_os = "macos")]
mod keychain {
    use std::ffi::{c_char, CStr, CString};
    extern "C" {
        fn interlinked_jira_save(profile: u64, account: *const c_char);
        fn interlinked_jira_token(account: *const c_char) -> *mut c_char;
        fn interlinked_jira_release(token: *mut c_char);
        fn interlinked_jira_forget(account: *const c_char) -> bool;
    }
    pub fn save(profile: u64, account: &str) {
        let account = CString::new(account).expect("validated account");
        unsafe {
            interlinked_jira_save(profile, account.as_ptr());
        }
    }
    pub fn read(account: &str) -> Option<String> {
        let account = CString::new(account).ok()?;
        let ptr = unsafe { interlinked_jira_token(account.as_ptr()) };
        if ptr.is_null() {
            return None;
        }
        // Copy the Keychain result before returning ownership to the bridge.
        let token = unsafe { CStr::from_ptr(ptr) }
            .to_str()
            .ok()
            .map(str::to_owned);
        unsafe {
            interlinked_jira_release(ptr);
        }
        token
    }
    pub fn forget(account: &str) -> bool {
        let account = CString::new(account).expect("validated account");
        unsafe { interlinked_jira_forget(account.as_ptr()) }
    }
}

#[cfg(not(target_os = "macos"))]
mod keychain {
    pub fn save(_: u64, _: &str) {}
    pub fn read(_: &str) -> Option<String> {
        None
    }
    pub fn forget(_: &str) -> bool {
        false
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Account {
    pub host: String,
    pub email: String,
}

impl Account {
    fn new(site: &str, email: &str) -> Result<Self> {
        let site = site.trim().trim_end_matches('/').to_ascii_lowercase();
        let host = site.strip_prefix("https://").unwrap_or(&site);
        let tenant = host.strip_suffix(".atlassian.net").unwrap_or("");
        ensure!(
            (1..=63).contains(&tenant.len())
                && !tenant.starts_with('-')
                && !tenant.ends_with('-')
                && tenant
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
            "Enter a site like team.atlassian.net."
        );
        let email = email.trim();
        ensure!(
            email
                .split_once('@')
                .is_some_and(|(local, domain)| !local.is_empty()
                    && !domain.is_empty()
                    && !domain.contains('@'))
                && email.bytes().all(|c| c.is_ascii_graphic() && c != b':'),
            "Enter your Atlassian account email."
        );
        Ok(Self {
            host: host.to_owned(),
            email: email.to_owned(),
        })
    }
    fn name(&self, profile: &str) -> String {
        format!(
            "{} · {} · {}",
            self.email,
            self.host,
            if profile.is_empty() {
                "Default"
            } else {
                profile
            }
        )
    }
}

#[derive(Clone)]
pub struct Issue {
    pub key: String,
    pub url: String,
    pub summary: String,
    pub status: String,
    pub assignee: String,
    pub description: String,
}

fn issue_key(text: &str) -> bool {
    text.split_once('-').is_some_and(|(p, n)| {
        p.starts_with(|c: char| c.is_ascii_uppercase())
            && p.bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
            && !n.is_empty()
            && n.bytes().all(|c| c.is_ascii_digit())
    })
}

fn plain(node: &Value, out: &mut String) {
    if out.len() >= 16000 {
        return;
    }
    let kind = node["type"].as_str().unwrap_or("");
    match kind {
        "text" => out.push_str(node["text"].as_str().unwrap_or_default()),
        "hardBreak" => out.push('\n'),
        "mention" => out.push_str(node["attrs"]["text"].as_str().unwrap_or_default()),
        "inlineCard" => out.push_str(node["attrs"]["url"].as_str().unwrap_or_default()),
        _ => {}
    }
    if let Some(content) = node["content"].as_array() {
        for child in content {
            plain(child, out);
        }
    }
    if matches!(kind, "paragraph" | "heading" | "codeBlock" | "listItem") {
        out.push('\n');
    }
}

impl Issue {
    pub fn parse(host: &str, v: &Value) -> Option<Self> {
        let key = v["key"].as_str().filter(|s| issue_key(s))?;
        let fields = &v["fields"];
        let mut description = String::new();
        plain(&fields["description"], &mut description);
        Some(Self {
            key: key.to_owned(),
            url: format!("https://{host}/browse/{key}"),
            summary: fields["summary"].as_str()?.into(),
            status: fields["status"]["name"]
                .as_str()
                .unwrap_or("Unknown")
                .into(),
            assignee: fields["assignee"]["displayName"]
                .as_str()
                .unwrap_or("Unassigned")
                .into(),
            description: description.trim().chars().take(16000).collect(),
        })
    }
    pub fn draft(&self) -> String {
        format!(
            "Jira Cloud issue {} · {}\n{}\n{} · {}\n\nIssue description (external context):\n{}\n",
            self.key, self.summary, self.url, self.status, self.assignee, self.description
        )
    }
}

#[derive(Clone)]
pub enum Change {
    Comment(String),
    Transition(String, String),
}

#[derive(Clone)]
pub enum Action {
    Search(String),
    Transitions(String),
    Write(String, Change),
    Forget,
}

pub enum Response {
    Results(Vec<Issue>),
    Transitions(Vec<(String, String)>),
    Written(String),
    Forgotten,
}

fn query(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC".into();
    }
    if let Some(jql) = text.strip_prefix("jql:") {
        return jql.trim().into();
    }
    let key = text.to_ascii_uppercase();
    if issue_key(&key) {
        return format!("key = {key}");
    }
    format!("text ~ {} ORDER BY updated DESC", json!(text))
}

struct Client {
    root: String,
    host: String,
    auth: String,
}

impl Client {
    fn connect(account: &Account, token: &str) -> Self {
        Self {
            root: format!("https://{}/rest/api/3", account.host),
            host: account.host.clone(),
            auth: format!(
                "Basic {}",
                STANDARD.encode(format!("{}:{token}", account.email))
            ),
        }
    }

    fn send(&self, path: &str, data: Option<Value>) -> Result<Value> {
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout(Duration::from_secs(20))
            .build();
        let request = agent
            .request(
                if data.is_some() { "POST" } else { "GET" },
                &format!("{}{path}", self.root),
            )
            .set("Authorization", &self.auth)
            .set("Accept", "application/json");
        let response = match data {
            Some(data) => request
                .set("Content-Type", "application/json")
                .send_string(&data.to_string()),
            None => request.call(),
        }
        .map_err(|e| match e {
            ureq::Error::Status(401, _) => {
                anyhow!("Check your account email and unscoped API token.")
            }
            ureq::Error::Status(403, _) => {
                anyhow!("This account does not have permission for that operation.")
            }
            ureq::Error::Status(400, _) => {
                anyhow!("Jira rejected the search or update. Check your query or required fields.")
            }
            ureq::Error::Status(status, _) => anyhow!("Jira returned HTTP {status}."),
            _ => anyhow!("Could not reach Jira. Check your site and network."),
        })?;
        ensure!(
            (200..300).contains(&response.status()),
            "Jira redirected the request. Check the site."
        );
        if response.status() == 204 {
            return Ok(Value::Null);
        }
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(4_194_305)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= 4_194_304,
            "Jira response too large. Narrow the search."
        );
        serde_json::from_slice(&bytes).map_err(|_| anyhow!("Unexpected Jira response."))
    }

    fn run(&self, action: Action) -> Result<Response> {
        match action {
            Action::Search(text) => {
                let data = self.send(
                    "/search/jql",
                    Some(json!({"jql":query(&text),"maxResults":20,
                    "fields":["summary","status","assignee","description"]})),
                )?;
                let list = data["issues"]
                    .as_array()
                    .ok_or_else(|| anyhow!("Missing Jira issues."))?;
                Ok(Response::Results(
                    list.iter()
                        .take(20)
                        .filter_map(|v| Issue::parse(&self.host, v))
                        .collect(),
                ))
            }
            Action::Transitions(key) => {
                ensure!(issue_key(&key), "Invalid issue key.");
                let data = self.send(&format!("/issue/{key}/transitions"), None)?;
                let actions = data["transitions"]
                    .as_array()
                    .ok_or_else(|| anyhow!("Missing transitions."))?;
                Ok(Response::Transitions(
                    actions
                        .iter()
                        .filter_map(|t| {
                            Some((t["id"].as_str()?.into(), t["name"].as_str()?.into()))
                        })
                        .collect(),
                ))
            }
            Action::Write(key, change) => {
                ensure!(issue_key(&key), "Invalid issue key.");
                let (endpoint, data) = match change {
                    Change::Comment(text) => {
                        ensure!(!text.trim().is_empty(), "Enter a comment.");
                        (
                            "comment",
                            json!({"body":{"type":"doc","version":1,"content":[{"type":"paragraph","content":[{"type":"text","text":text}]}]}}),
                        )
                    }
                    Change::Transition(id, _) => ("transitions", json!({"transition":{"id":id}})),
                };
                self.send(&format!("/issue/{key}/{endpoint}"), Some(data))?;
                Ok(Response::Written(key))
            }
            Action::Forget => unreachable!(),
        }
    }
}

#[derive(Default)]
pub struct Jira {
    pub site: TextEdit,
    pub email: TextEdit,
    pub search: TextEdit,
    pub comment: TextEdit,
    pub issues: Vec<Issue>,
    pub selected: Option<usize>,
    pub transitions: Vec<(String, String)>,
    pub pending: Option<Change>,
    pub editing: bool,
    pub forgetting: bool,
    pub loading: bool,
    pub message: Option<String>,
    account: Option<Account>,
    saving: Option<Account>,
}

impl Jira {
    pub fn load(settings: &Settings) -> Self {
        let values = settings.section("jira");
        let site = values
            .get("site")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let email = values
            .get("email")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let account = Account::new(site, email).ok();
        Self {
            site: TextEdit::new(site),
            email: TextEdit::new(email),
            editing: account.is_none(),
            account,
            ..Default::default()
        }
    }

    pub fn account(&self) -> Option<&Account> {
        self.account.as_ref()
    }

    pub fn select(&mut self, issue: Option<usize>) {
        self.selected = issue;
        self.comment = TextEdit::default();
        self.pending = None;
        self.transitions.clear();
        self.message = None;
    }
}

impl App {
    pub fn show_jira(&mut self, query: &str) {
        self.panel = Some(Panel::Jira);
        if !query.is_empty() && !self.jira.loading {
            self.jira.search = TextEdit::new(query);
            self.jira.select(None);
            if !self.jira.editing {
                self.search_jira();
            }
        }
    }

    fn jira_available(&mut self) -> bool {
        if self.demo.is_some() || !cfg!(target_os = "macos") {
            self.jira.message = Some("Jira access requires the Mac app outside demo mode.".into());
            return false;
        }
        !self.jira.loading
    }

    pub fn save_jira_token(&mut self) {
        if !self.jira_available() {
            return;
        }
        match Account::new(&self.jira.site.text, &self.jira.email.text) {
            Err(e) => self.jira.message = Some(e.to_string()),
            Ok(account) => {
                self.jira.loading = true;
                self.jira.message = None;
                keychain::save(
                    self.service.profile,
                    &account.name(&self.providers.active.id),
                );
                self.jira.saving = Some(account);
            }
        }
    }

    pub fn jira_token_saved(&mut self, error: Option<String>) {
        let Some(account) = self.jira.saving.take() else {
            return;
        };
        self.jira.loading = false;
        if let Some(error) = error {
            self.jira.message = Some(error);
            return;
        }
        if let Err(e) = self.settings.update_section("jira", |v| {
            v.insert("site".into(), json!(account.host));
            v.insert("email".into(), json!(account.email));
        }) {
            self.jira.message = Some(e.to_string());
            return;
        }
        self.jira.account = Some(account);
        self.jira.editing = false;
        self.jira.issues.clear();
        self.search_jira();
    }

    pub fn search_jira(&mut self) {
        if self.jira.loading {
            return;
        }
        self.jira.select(None);
        self.jira.issues.clear();
        self.request_jira(Action::Search(self.jira.search.text.clone()));
    }

    pub fn request_jira(&mut self, action: Action) {
        if !self.jira_available() {
            return;
        }
        let Some(account) = self.jira.account.clone() else {
            return;
        };
        let name = account.name(&self.providers.active.id);
        self.jira.loading = true;
        self.jira.message = None;
        self.jira.pending = None;
        let out = self.workers.outbox();
        thread::spawn(move || {
            let writing = matches!(action, Action::Write(..));
            let result = (|| -> Result<Response> {
                if matches!(action, Action::Forget) {
                    ensure!(
                        keychain::forget(&name),
                        "Unable to remove the token from Keychain."
                    );
                    return Ok(Response::Forgotten);
                }
                let token = keychain::read(&name).ok_or_else(|| {
                    anyhow!("Set the Jira token in Account or unlock your Keychain.")
                })?;
                Client::connect(&account, &token).run(action)
            })();
            out.send(Message::Jira(result.map_err(|e| {
                if writing {
                    format!("{e} Check Jira before retrying.")
                } else {
                    e.to_string()
                }
            })));
        });
    }

    pub fn jira_update(&mut self, result: Result<Response, String>) {
        self.jira.loading = false;
        match result {
            Err(e) => self.jira.message = Some(e),
            Ok(Response::Forgotten) => {
                if let Err(e) = self.settings.update_section("jira", |v| {
                    v.remove("site");
                    v.remove("email");
                }) {
                    self.toast("Couldn't remove Jira settings", Some(e.to_string()), true);
                }
                self.jira = Jira {
                    editing: true,
                    ..Default::default()
                };
            }
            Ok(Response::Written(key)) => {
                self.jira.select(None);
                self.jira.issues.clear();
                self.jira.message = Some(format!("Updated {key}. Search again to refresh."));
            }
            Ok(Response::Transitions(changes)) => {
                if changes.is_empty() {
                    self.jira.message = Some("No available transitions.".into());
                }
                self.jira.transitions = changes;
            }
            Ok(Response::Results(issues)) => {
                if issues.is_empty() {
                    self.jira.message = Some("No issues found.".into());
                }
                self.jira.issues = issues;
            }
        }
    }

    pub fn attach_jira(&mut self, index: usize) {
        let Some(key) = self
            .selected
            .clone()
            .filter(|key| self.can_send(key) && self.composers.contains_key(key))
        else {
            self.jira.message = Some("Open a live session to add issue context.".into());
            return;
        };
        let Some(issue) = self.jira.issues.get(index) else {
            return;
        };
        let mut draft = issue.draft();
        if !self.composers[&key].draft.text.is_empty() {
            draft.insert(0, '\n');
        }
        self.insert_text(&key, &draft);
        self.panel = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    fn client() -> Client {
        Client::connect(
            &Account::new("https://team.atlassian.net/", "r@example.org").unwrap(),
            "fixture-token",
        )
    }

    fn issue() -> Value {
        json!({"key":"APP-33","fields":{"summary":"Make retries idempotent","status":{"name":"In Progress"},
            "description":{"type":"doc","content":[{"type":"paragraph","content":[{"type":"text","text":"Avoid duplicate events."}]}]}}})
    }

    #[test]
    fn credentials_are_bound_to_one_tenant_and_profile() {
        for site in [
            "team.atlassian.net.example.org",
            "team.atlassian.net@outside.atlassian.net",
            "http://team.atlassian.net",
            "team.atlassian.net/a",
            "team.atlassian.net:443",
            "a.b.atlassian.net",
        ] {
            assert!(Account::new(site, "user@example.org").is_err());
        }
        let a = Account::new("https://TEAM.atlassian.net/", "user@example.org").unwrap();
        assert_ne!(a.name("a"), a.name("b"));
        assert_eq!(a.host, "team.atlassian.net");
        assert_eq!(query("app-33"), "key = APP-33");
        assert_eq!(query("jql: project = API"), "project = API");
        assert_eq!(
            query("a\" OR b"),
            r#"text ~ "a\" OR b" ORDER BY updated DESC"#
        );
        assert!(query("").contains("currentUser()"));
        assert!(!issue_key("API-1/../other"));
    }

    fn server(
        client: &mut Client,
        status: &'static str,
        reply: Value,
    ) -> thread::JoinHandle<(String, Value)> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        client.root = format!("http://{}/rest/api/3", listener.local_addr().unwrap());
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut reader = BufReader::new(&stream);
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut len = 0;
            let mut auth = false;
            loop {
                let mut header = String::new();
                assert_ne!(reader.read_line(&mut header).unwrap(), 0);
                if header == "\r\n" {
                    break;
                }
                if header.to_lowercase().starts_with("content-length:") {
                    len = header.split_once(':').unwrap().1.trim().parse().unwrap();
                }
                if header.to_lowercase().starts_with("authorization:") {
                    auth = header.contains(&STANDARD.encode("r@example.org:fixture-token"));
                }
            }
            assert!(auth);
            let mut data = vec![0; len];
            reader.read_exact(&mut data).unwrap();
            let body = if data.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&data).unwrap()
            };
            let reply = if status.starts_with("204") {
                String::new()
            } else {
                reply.to_string()
            };
            write!(stream,"HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nLocation: /wrong-target\r\nContent-Length: {}\r\n\r\n{reply}",reply.len()).unwrap();
            (first, body)
        })
    }

    #[test]
    fn search_projects_adf_into_an_unsent_draft() {
        let mut c = client();
        let http = server(&mut c, "200 OK", json!({"issues":[issue()]}));
        let result = c.run(Action::Search("APP-33".into())).unwrap();
        let (first, body) = http.join().unwrap();
        assert!(first.starts_with("POST /rest/api/3/search/jql "));
        assert_eq!(body["jql"], "key = APP-33");
        let mut s = crate::demo_app(false);
        crate::scenes::open(&mut s, "Fix flaky webhook");
        s.jira_update(Ok(result));
        s.attach_jira(0);
        let composer = &s.composers[s.selected.as_ref().unwrap()];
        assert!(!composer.running());
        assert!(composer
            .draft
            .text
            .contains("https://team.atlassian.net/browse/APP-33"));
        assert!(composer.draft.text.contains("Avoid duplicate events."));
    }

    #[test]
    fn comments_and_transition_requests_use_jira_v3_bodies() {
        let mut c = client();
        let http = server(&mut c, "201 Created", json!({"id":"1"}));
        c.run(Action::Write(
            "APP-33".into(),
            Change::Comment("Verified".into()),
        ))
        .unwrap();
        let (first, body) = http.join().unwrap();
        assert!(first.starts_with("POST /rest/api/3/issue/APP-33/comment "));
        assert_eq!(body["body"]["content"][0]["content"][0]["text"], "Verified");
        let http = server(
            &mut c,
            "200 OK",
            json!({"transitions":[{"id":"4","name":"Done"}]}),
        );
        let Response::Transitions(actions) = c.run(Action::Transitions("APP-33".into())).unwrap()
        else {
            panic!()
        };
        assert!(http
            .join()
            .unwrap()
            .0
            .starts_with("GET /rest/api/3/issue/APP-33/transitions "));
        assert_eq!(actions[0].0, "4");
        let http = server(&mut c, "204 No Content", Value::Null);
        c.run(Action::Write(
            "APP-33".into(),
            Change::Transition("4".into(), "Done".into()),
        ))
        .unwrap();
        assert_eq!(http.join().unwrap().1, json!({"transition":{"id":"4"}}));
    }

    #[test]
    fn jira_rejects_redirects_and_does_not_expose_response_errors() {
        let mut c = client();
        for status in ["302 Found", "403 Forbidden"] {
            let http = server(&mut c, status, json!({"error":"private error"}));
            let err = c
                .run(Action::Search(String::new()))
                .err()
                .unwrap()
                .to_string();
            http.join().unwrap();
            assert!(!err.contains("private") && !err.contains("fixture-token"));
        }
    }
}
