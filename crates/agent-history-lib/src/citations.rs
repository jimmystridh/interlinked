//! Render Codex file citations without changing the underlying Transcript.
use pulldown_cmark::{Event, Parser, Tag};
use std::borrow::Cow;
use std::ops::Range;
use url::Url;

use crate::Role;

const MARKER: &str = ":codex-file-citation{";

/// Markdown for a text Part. Keep the source for copying, search and serialization.
pub fn display_markdown(role: Role, text: &str) -> Cow<'_, str> {
    if role == Role::User {
        return Cow::Borrowed(text);
    }
    let links = file_citation_links(text);
    if links.is_empty() {
        return Cow::Borrowed(text);
    }
    let mut rendered = String::with_capacity(text.len());
    let mut from = 0;
    for (range, link) in links {
        rendered.push_str(&text[from..range.start]);
        rendered.push_str(&link);
        from = range.end;
    }
    rendered.push_str(&text[from..]);
    Cow::Owned(rendered)
}

/// Source byte ranges and replacement Markdown for renderers with source mapping.
pub fn file_citation_links(text: &str) -> Vec<(Range<usize>, String)> {
    if !text.contains(MARKER) {
        return Vec::new();
    }
    let mut literals = Parser::new(text)
        .into_offset_iter()
        .filter_map(|(event, span)| match event {
            Event::Start(
                Tag::CodeBlock(_) | Tag::Link { .. } | Tag::Image { .. } | Tag::HtmlBlock,
            )
            | Event::Code(_)
            | Event::InlineHtml(_) => Some(span),
            _ => None,
        })
        .peekable();
    let mut links = Vec::new();
    for (start, _) in text.match_indices(MARKER) {
        if text[..start].ends_with(['\\', '!', ':']) {
            continue;
        }
        let attrs = &text[start + MARKER.len()..];
        let Some(len) = attrs.find(['}', '{', '\n', '\r']) else {
            continue;
        };
        if !attrs[len..].starts_with('}') {
            continue;
        }
        let end = start + MARKER.len() + len + 1;
        while literals.peek().is_some_and(|span| span.end <= start) {
            literals.next();
        }
        if literals.peek().is_some_and(|span| span.start < end) {
            continue;
        }
        if let Some(link) = citation_link(&attrs[..len]) {
            links.push((start..end, link));
        }
    }
    links
}

fn citation_link(mut attrs: &str) -> Option<String> {
    let mut path = None;
    let mut purpose = None;
    while !attrs.trim().is_empty() {
        let (key, quoted) = attrs.trim_start().split_once("=\"")?;
        let (value, rest) = quoted.split_once('"')?;
        if value.is_empty() || !(rest.is_empty() || rest.starts_with(char::is_whitespace)) {
            return None;
        }
        match key {
            "path" if path.is_none() => path = Some(value),
            "purpose" if purpose.is_none() => purpose = Some(value),
            _ => return None,
        }
        attrs = rest;
    }
    let path = path?;
    if path.contains(['<', '>', '\\']) || path.chars().any(char::is_control) {
        return None;
    }
    let label = if path.starts_with("https://") || path.starts_with("http://") {
        let url = Url::parse(path).ok()?;
        web_label(&url)?
    } else if path.starts_with(['/', '~', '.']) && !path.starts_with("//") {
        path.rsplit('/').next()?.to_owned()
    } else {
        return None;
    };
    if label.is_empty() {
        return None;
    }
    let mut escaped = String::new();
    for c in label.chars() {
        if "[]*_~`".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    Some(format!("[{escaped}](<{path}>)"))
}

fn web_label(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    let mut segments = url.path_segments()?;
    if host == "docs.google.com" {
        let kind = match segments.next()? {
            "document" => "Google Docs",
            "spreadsheets" => "Google Sheets",
            "presentation" => "Google Slides",
            _ => return Some(host.to_owned()),
        };
        if let (Some("d"), Some(id)) = (segments.next(), segments.next()) {
            let prefix: String = id.chars().take(8).collect();
            let ellipsis = if prefix.len() < id.len() { "…" } else { "" };
            return Some(format!("{kind} · {prefix}{ellipsis}"));
        }
    }
    let name = url.path().trim_end_matches('/').rsplit('/').next()?;
    Some(if name.is_empty() {
        host.to_owned()
    } else {
        format!("{host} · {name}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn citation(path: &str) -> String {
        format!(r#":codex-file-citation{{path="{path}" purpose="output"}}"#)
    }

    #[test]
    fn documents_keep_their_order_and_distinct_destinations_around_headings() {
        let urls = ["1AaBbCcD_123", "1EfGhIjK-456", "1LmNoPqR_789"]
            .map(|id| format!("https://docs.google.com/document/d/{id}/edit?usp=drivesdk"));
        let [first, second, third] = urls.each_ref().map(|url| citation(url));
        let raw = format!("{first}\n\nStyrelsen\n\n{second}\n\n{third}");
        let rendered = display_markdown(Role::Assistant, &raw);
        assert!(rendered.contains("\n\nStyrelsen\n\n"));
        assert!(!rendered.contains(MARKER));
        let links = Parser::new(&rendered)
            .filter_map(|event| match event {
                Event::Start(Tag::Link { dest_url, .. }) => Some(dest_url.into_string()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(links, urls);
        for id in ["1AaBbCcD", "1EfGhIjK", "1LmNoPqR"] {
            assert!(rendered.contains(&format!("Google Docs · {id}…")));
        }
        assert_eq!(display_markdown(Role::User, &raw), raw);
    }

    #[test]
    fn only_complete_citations_in_prose_become_links() {
        let tag = citation("https://example.org/a(b)?x=1&y=two#three");
        let examples = format!("`{tag}`\n\n~~~text\n{tag}\n~~~\n\n    {tag}\n\n[{tag}](https://example.org)\n\n\\{tag}");
        assert_eq!(display_markdown(Role::Assistant, &examples), examples);
        let partial = tag.trim_end_matches('}');
        let text = format!("Åäö {tag}, {tag}.\n\n{partial}");
        let edits = file_citation_links(&text);
        assert_eq!(edits.len(), 2);
        for (range, replacement) in edits {
            assert_eq!(text[range], tag);
            assert!(replacement.contains("https://example.org/a(b)?x=1&y=two#three"));
        }
    }

    #[test]
    fn malformed_or_unsupported_citations_stay_literal() {
        for raw in [
            citation("javascript:alert(1)"),
            citation("//example.com/file"),
            citation("https://example.com/>)[oops](<bad"),
            citation(""),
            format!(r#"{MARKER}path="/a" path="/b"}}"#),
            format!(r#"{MARKER}purpose="output"}}"#),
        ] {
            assert!(matches!(
                display_markdown(Role::Assistant, &raw),
                Cow::Borrowed(_)
            ));
        }
    }

    #[test]
    fn local_file_names_are_link_labels_and_cannot_inject_markdown() {
        let path = "/project/A [draft] (2).pdf";
        let text = format!(r#"{MARKER}purpose="source" path="{path}"}}"#);
        let rendered = display_markdown(Role::Assistant, &text);
        assert_eq!(
            rendered,
            r"[A \[draft\] (2).pdf](</project/A [draft] (2).pdf>)"
        );
    }
}
