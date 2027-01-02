//! Everything Jira holds on one issue, written as a Card's title and notes.

use agent_history_lib::{JiraIssue, MAX_CARD_IMAGE_BYTES};
use anyhow::{anyhow, ensure, Result};
use serde_json::Value;

use super::{adf, issue_key, issue_url, read_up_to, Client, DOWNLOAD_TIMEOUT};

const COMMENT_PAGE: usize = 100;
const IMAGE_TYPES: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp"];
/// The level of the notes' own sections, such as Description.
const SECTION: usize = 2;

pub(super) struct Details {
    pub issue: JiraIssue,
    summary: String,
    /// Type, status and priority.
    state: Vec<String>,
    facts: Vec<(&'static str, String)>,
    /// The description and the project's own rich-text fields, by name.
    texts: Vec<(String, String)>,
    attachments: Vec<Attachment>,
    comments: Vec<Comment>,
}

pub(super) struct Attachment {
    pub id: String,
    pub name: String,
    kind: String,
    url: String,
    size: u64,
}

struct Comment {
    author: String,
    written: String,
    text: String,
}

impl Client {
    pub(super) fn details(&self, key: &str) -> Result<Details> {
        ensure!(issue_key(key), "Invalid issue key.");
        let issue = self.send(
            &format!("/issue/{key}?fields=*all,-comment,-worklog&expand=names"),
            None,
        )?;
        let mut details =
            Details::parse(&self.host, &issue).ok_or_else(|| anyhow!("Unexpected Jira issue."))?;
        details.comments = self.comments(key)?;
        Ok(details)
    }

    fn comments(&self, key: &str) -> Result<Vec<Comment>> {
        let mut comments = Vec::new();
        loop {
            let page = self.send(
                &format!(
                    "/issue/{key}/comment?orderBy=created&maxResults={COMMENT_PAGE}&startAt={}",
                    comments.len()
                ),
                None,
            )?;
            let found = page["comments"]
                .as_array()
                .ok_or_else(|| anyhow!("Missing comments."))?;
            comments.extend(found.iter().map(Comment::parse));
            let total = page["total"].as_u64().unwrap_or(0) as usize;
            if found.is_empty() || comments.len() >= total {
                return Ok(comments);
            }
        }
    }

    /// An image's bytes. Asks Jira to send them itself, so that the token
    /// never follows a redirect to another host.
    pub(super) fn download(&self, image: &Attachment) -> Result<Vec<u8>> {
        ensure!(
            !image.id.is_empty() && image.id.bytes().all(|c| c.is_ascii_digit()),
            "Invalid attachment."
        );
        let response = self.call(
            "GET",
            &format!("/attachment/content/{}?redirect=false", image.id),
            None,
            "*/*",
            DOWNLOAD_TIMEOUT,
        )?;
        read_up_to(response, MAX_CARD_IMAGE_BYTES)?
            .ok_or_else(|| anyhow!("The image is too large for a card."))
    }
}

impl Details {
    fn parse(host: &str, v: &Value) -> Option<Self> {
        let key = v["key"].as_str().filter(|key| issue_key(key))?;
        let fields = &v["fields"];
        let name = |field: &str| fields[field]["name"].as_str().map(str::to_owned);
        let person = |field: &str| fields[field]["displayName"].as_str().map(str::to_owned);
        let list = |field: &str, text: &dyn Fn(&Value) -> Option<String>| {
            let items: Vec<String> = fields[field].as_array()?.iter().filter_map(text).collect();
            (!items.is_empty()).then(|| items.join(", "))
        };
        let plain = |v: &Value| v.as_str().map(str::to_owned);
        let named = |v: &Value| plain(&v["name"]);
        let related = |v: &Value| related(host, v);

        let facts = [
            ("Assignee", person("assignee")),
            ("Reporter", person("reporter")),
            ("Parent", related(&fields["parent"])),
            ("Labels", list("labels", &plain)),
            ("Components", list("components", &named)),
            ("Fix versions", list("fixVersions", &named)),
            ("Due", plain(&fields["duedate"])),
            ("Subtasks", list("subtasks", &related)),
            ("Links", list("issuelinks", &|link| linked(host, link))),
        ];
        Some(Self {
            issue: JiraIssue {
                key: key.to_owned(),
                url: issue_url(host, key),
            },
            summary: one_line(fields["summary"].as_str()?),
            state: [
                name("issuetype"),
                name("status"),
                name("priority").map(|priority| format!("{priority} priority")),
            ]
            .into_iter()
            .flatten()
            .collect(),
            facts: facts
                .into_iter()
                .filter_map(|(label, value)| Some((label, one_line(&value?))))
                .collect(),
            texts: texts(v),
            attachments: fields["attachment"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Attachment::parse)
                .collect(),
            comments: Vec::new(),
        })
    }

    pub fn title(&self) -> String {
        format!("{} {}", self.issue.key, self.summary)
    }

    /// The attachments a Card can show as its own images.
    pub fn images(&self) -> impl Iterator<Item = &Attachment> {
        self.attachments.iter().filter(|attachment| {
            IMAGE_TYPES.contains(&attachment.kind.as_str())
                && attachment.size <= MAX_CARD_IMAGE_BYTES
        })
    }

    pub fn notes(&self) -> String {
        let mut head = format!("[{}]({})", self.issue.key, self.issue.url);
        for part in &self.state {
            head.push_str(&format!(" · {part}"));
        }
        let mut parts = vec![head];
        if !self.facts.is_empty() {
            let facts = self.facts.iter();
            parts.push(lines(
                facts.map(|(label, value)| format!("- **{label}:** {value}")),
            ));
        }
        for (name, text) in &self.texts {
            parts.push(format!("## {name}\n\n{text}"));
        }
        if !self.attachments.is_empty() {
            let files =
                lines(self.attachments.iter().map(|file| {
                    format!("- [{}]({}) ({})", file.name, file.url, file_size(file.size))
                }));
            parts.push(format!("## Attachments\n\n{files}"));
        }
        if !self.comments.is_empty() {
            parts.push(format!("## Comments ({})", self.comments.len()));
            for comment in &self.comments {
                parts.push(format!(
                    "### {} · {}\n\n{}",
                    comment.author, comment.written, comment.text
                ));
            }
        }
        parts.join("\n\n")
    }
}

impl Attachment {
    fn parse(v: &Value) -> Option<Self> {
        Some(Self {
            id: v["id"].as_str()?.to_owned(),
            name: one_line(v["filename"].as_str()?),
            kind: v["mimeType"].as_str().unwrap_or_default().to_owned(),
            url: v["content"].as_str()?.to_owned(),
            size: v["size"].as_u64().unwrap_or(0),
        })
    }
}

impl Comment {
    fn parse(v: &Value) -> Self {
        let written = v["created"].as_str().unwrap_or_default();
        Self {
            author: one_line(v["author"]["displayName"].as_str().unwrap_or("Unknown")),
            written: written
                .chars()
                .take(16)
                .collect::<String>()
                .replace('T', " "),
            text: adf::markdown(&v["body"], SECTION + 1),
        }
    }
}

/// The description first, then every rich-text field of the project's own,
/// such as acceptance criteria.
fn texts(issue: &Value) -> Vec<(String, String)> {
    let fields = &issue["fields"];
    let text = |value: &Value| Some(adf::markdown(value, SECTION)).filter(|text| !text.is_empty());
    let description =
        text(&fields["description"]).map(|description| ("Description".to_owned(), description));
    let own = fields
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(id, value)| id.starts_with("customfield_") && value["type"] == "doc")
        .filter_map(|(id, value)| {
            let name = issue["names"][id].as_str().unwrap_or("More details");
            Some((one_line(name), text(value)?))
        });
    description.into_iter().chain(own).collect()
}

fn related(host: &str, issue: &Value) -> Option<String> {
    let key = issue["key"].as_str().filter(|key| issue_key(key))?;
    let summary = issue["fields"]["summary"].as_str().unwrap_or_default();
    Some(
        format!("[{key}]({}) {summary}", issue_url(host, key))
            .trim_end()
            .to_owned(),
    )
}

fn linked(host: &str, link: &Value) -> Option<String> {
    let (relation, issue) = match related(host, &link["outwardIssue"]) {
        Some(issue) => (&link["type"]["outward"], issue),
        None => (
            &link["type"]["inward"],
            related(host, &link["inwardIssue"])?,
        ),
    };
    Some(format!(
        "{} {issue}",
        relation.as_str().unwrap_or("relates to")
    ))
}

fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn lines(lines: impl Iterator<Item = String>) -> String {
    lines.collect::<Vec<_>>().join("\n")
}

fn file_size(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1_048_575 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.),
    }
}
