//! Atlassian Document Format, the rich text of Jira issues, as Markdown.

use chrono::DateTime;
use serde_json::Value;

/// Writes `document` as Markdown whose headings all sit below `level`.
pub fn markdown(document: &Value, level: usize) -> String {
    blocks(children(document), level, "\n\n")
}

fn children(node: &Value) -> &[Value] {
    node["content"].as_array().map_or(&[], Vec::as_slice)
}

fn kind(node: &Value) -> &str {
    node["type"].as_str().unwrap_or_default()
}

fn attr<'a>(node: &'a Value, name: &str) -> &'a str {
    node["attrs"][name].as_str().unwrap_or_default()
}

fn is_inline(node: &Value) -> bool {
    matches!(
        kind(node),
        "text"
            | "hardBreak"
            | "mention"
            | "emoji"
            | "date"
            | "status"
            | "inlineCard"
            | "mediaInline"
    )
}

fn blocks(nodes: &[Value], level: usize, between: &str) -> String {
    nodes
        .iter()
        .map(|node| block(node, level))
        .filter(|block| !block.is_empty())
        .collect::<Vec<_>>()
        .join(between)
}

fn block(node: &Value, level: usize) -> String {
    match kind(node) {
        "heading" => {
            let own = node["attrs"]["level"].as_u64().unwrap_or(1) as usize;
            let text = inline(children(node));
            if text.is_empty() {
                return text;
            }
            format!("{} {text}", "#".repeat((level + own).min(6)))
        }
        "bulletList" | "decisionList" => list(node, level, &|_, _| "- ".into()),
        "orderedList" => {
            let first = node["attrs"]["order"].as_u64().unwrap_or(1) as usize;
            list(node, level, &|i, _| format!("{}. ", first + i))
        }
        "taskList" => list(node, level, &|_, item| {
            let done = attr(item, "state") == "DONE";
            format!("- [{}] ", if done { "x" } else { " " })
        }),
        "codeBlock" => {
            let code = inline(children(node));
            let fence = fence(&code);
            format!("{fence}{}\n{code}\n{fence}", attr(node, "language"))
        }
        "blockquote" | "panel" => blocks(children(node), level, "\n\n")
            .lines()
            .map(|line| format!("> {line}").trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n"),
        "expand" | "nestedExpand" => {
            let body = blocks(children(node), level, "\n\n");
            match attr(node, "title") {
                "" => body,
                title => format!("**{title}**\n\n{body}").trim_end().to_owned(),
            }
        }
        "rule" => "---".into(),
        "table" => table(node, level),
        "mediaGroup" => blocks(children(node), level, "\n"),
        "media" | "mediaInline" => media(node),
        "blockCard" | "embedCard" => attr(node, "url").to_owned(),
        _ if is_inline(node) => inline(std::slice::from_ref(node)),
        _ if children(node).first().is_some_and(is_inline) => inline(children(node)),
        _ => blocks(children(node), level, "\n\n"),
    }
}

/// A fence longer than any run of backticks in the code.
fn fence(code: &str) -> String {
    let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

fn list(node: &Value, level: usize, marker: &dyn Fn(usize, &Value) -> String) -> String {
    let mut out = Vec::new();
    for (i, item) in children(node).iter().enumerate() {
        // Jira puts a nested task list beside its items instead of in one.
        if kind(item) == kind(node) {
            out.push(indent(&list(item, level, marker), "  "));
            continue;
        }
        let marker = marker(i, item);
        let body = if children(item).first().is_some_and(is_inline) {
            inline(children(item))
        } else {
            blocks(children(item), level, "\n")
        };
        let body = indent(&body, &" ".repeat(marker.len().min(4)));
        out.push(format!("{marker}{}", body.trim_start()).trim_end().into());
    }
    out.join("\n")
}

fn indent(text: &str, by: &str) -> String {
    text.lines()
        .map(|line| format!("{by}{line}").trim_end().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

fn table(node: &Value, level: usize) -> String {
    let mut lines = Vec::new();
    for row in children(node) {
        let cells: Vec<String> = children(row)
            .iter()
            .map(|cell| {
                blocks(children(cell), level, "\n")
                    .replace('|', "\\|")
                    .replace('\n', "<br>")
            })
            .collect();
        lines.push(format!("| {} |", cells.join(" | ")));
        if lines.len() == 1 {
            lines.push(format!("|{}", " --- |".repeat(cells.len())));
        }
    }
    lines.join("\n")
}

fn media(node: &Value) -> String {
    let name = match attr(node, "alt") {
        "" => "attachment",
        alt => alt,
    };
    match attr(node, "url") {
        "" => format!("[{name}]"),
        url => format!("![{name}]({url})"),
    }
}

fn inline(nodes: &[Value]) -> String {
    let mut out = String::new();
    for node in nodes {
        match kind(node) {
            "text" => out.push_str(&marked(node)),
            "hardBreak" => out.push('\n'),
            "mention" | "status" => out.push_str(attr(node, "text")),
            "emoji" => out.push_str(match attr(node, "text") {
                "" => attr(node, "shortName"),
                text => text,
            }),
            "date" => out.push_str(&date(node)),
            "inlineCard" => out.push_str(attr(node, "url")),
            "mediaInline" => out.push_str(&media(node)),
            _ => out.push_str(&inline(children(node))),
        }
    }
    out.trim().to_owned()
}

fn date(node: &Value) -> String {
    let timestamp = &node["attrs"]["timestamp"];
    timestamp
        .as_str()
        .and_then(|ms| ms.parse().ok())
        .or_else(|| timestamp.as_i64())
        .and_then(DateTime::from_timestamp_millis)
        .map(|date| date.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

fn marked(node: &Value) -> String {
    let text = node["text"].as_str().unwrap_or_default();
    let marks = node["marks"].as_array().map_or(&[][..], Vec::as_slice);
    let has = |name: &str| marks.iter().any(|mark| kind(mark) == name);
    let inner = text.trim();
    if inner.is_empty() || marks.is_empty() {
        return text.to_owned();
    }
    let mut out = inner.to_owned();
    for (name, sign) in [
        ("code", "`"),
        ("em", "_"),
        ("strong", "**"),
        ("strike", "~~"),
    ] {
        if has(name) {
            out = format!("{sign}{out}{sign}");
        }
    }
    let link = marks.iter().find(|mark| kind(mark) == "link");
    if let Some(href) = link
        .map(|link| attr(link, "href"))
        .filter(|h| !h.is_empty())
    {
        out = if href == inner {
            href.to_owned()
        } else {
            format!("[{out}]({href})")
        };
    }
    // Markdown only recognises a mark that touches the words it covers.
    let start = text.len() - text.trim_start().len();
    let end = text.trim_end().len();
    format!("{}{out}{}", &text[..start], &text[end..])
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn text(text: &str) -> Value {
        json!({"type": "text", "text": text})
    }

    fn marked(value: &str, marks: Value) -> Value {
        json!({"type": "text", "text": value, "marks": marks})
    }

    fn node(kind: &str, content: Vec<Value>) -> Value {
        json!({"type": kind, "content": content})
    }

    fn written(content: Vec<Value>) -> String {
        markdown(&node("doc", content), 2)
    }

    #[test]
    fn headings_sit_below_the_section_they_are_written_into() {
        let heading =
            |level| json!({"type":"heading","attrs":{"level":level},"content":[text("Steps")]});
        assert_eq!(
            written(vec![heading(1), heading(6)]),
            "### Steps\n\n###### Steps"
        );
    }

    #[test]
    fn marks_hug_the_words_they_cover() {
        let paragraph = node(
            "paragraph",
            vec![
                text("Set"),
                marked(" retries ", json!([{"type": "strong"}])),
                text("in "),
                marked("config.rs", json!([{"type": "code"}])),
                text(", see "),
                marked(
                    "the docs",
                    json!([{"type": "link", "attrs": {"href": "https://example.org/docs"}}]),
                ),
            ],
        );
        assert_eq!(
            written(vec![paragraph]),
            "Set **retries** in `config.rs`, see [the docs](https://example.org/docs)"
        );
    }

    #[test]
    fn lists_nest_and_keep_their_numbers_and_ticks() {
        let item = |content| node("listItem", content);
        let paragraph = |value| node("paragraph", vec![text(value)]);
        let nested = node("bulletList", vec![item(vec![paragraph("Inner")])]);
        let ordered = json!({"type":"orderedList","attrs":{"order":3},"content":[
            item(vec![paragraph("Outer"), nested]),
            item(vec![paragraph("Next")]),
        ]});
        let task = |state, value| json!({"type":"taskItem","attrs":{"state":state},"content":[text(value)]});
        let tasks = node(
            "taskList",
            vec![
                task("DONE", "Reproduce"),
                task("TODO", "Fix"),
                node("taskList", vec![task("TODO", "Test")]),
            ],
        );
        assert_eq!(
            written(vec![ordered, tasks]),
            "3. Outer\n   - Inner\n4. Next\n\n- [x] Reproduce\n- [ ] Fix\n  - [ ] Test"
        );
    }

    #[test]
    fn code_quotes_and_tables_survive() {
        let code = json!({"type":"codeBlock","attrs":{"language":"sh"},"content":[text("echo ```\n  done")]});
        let paragraph = |value| node("paragraph", vec![text(value)]);
        let quote = node("panel", vec![paragraph("One"), paragraph("Two")]);
        let table = node(
            "table",
            vec![
                node(
                    "tableRow",
                    vec![
                        node("tableHeader", vec![paragraph("Case")]),
                        node("tableHeader", vec![paragraph("Result")]),
                    ],
                ),
                node(
                    "tableRow",
                    vec![
                        node("tableCell", vec![paragraph("a|b")]),
                        node("tableCell", vec![paragraph("1"), paragraph("2")]),
                    ],
                ),
            ],
        );
        assert_eq!(
            written(vec![code, quote, table]),
            "````sh\necho ```\n  done\n````\n\n> One\n>\n> Two\n\n\
             | Case | Result |\n| --- | --- |\n| a\\|b | 1<br>2 |"
        );
    }

    #[test]
    fn people_dates_cards_and_pictures_become_text() {
        let paragraph = node(
            "paragraph",
            vec![
                json!({"type":"mention","attrs":{"text":"@Sam"}}),
                text(" by "),
                json!({"type":"date","attrs":{"timestamp":"1767312000000"}}),
                json!({"type":"hardBreak"}),
                json!({"type":"inlineCard","attrs":{"url":"https://example.org/a"}}),
            ],
        );
        let picture = node(
            "mediaSingle",
            vec![json!({"type":"media","attrs":{"type":"file","id":"1","alt":"shot.png"}})],
        );
        assert_eq!(
            written(vec![paragraph, picture]),
            "@Sam by 2026-01-02\nhttps://example.org/a\n\n[shot.png]"
        );
    }

    #[test]
    fn unknown_nodes_keep_their_text() {
        let unknown = node("layoutSection", vec![node("paragraph", vec![text("Kept")])]);
        assert_eq!(written(vec![unknown]), "Kept");
        assert_eq!(markdown(&Value::Null, 2), "");
    }
}
