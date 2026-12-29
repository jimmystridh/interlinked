//! File edits as unified diffs, made from the patches in the Session.
use super::bridge::Row;
use agent_history_lib::{EditChange, FileEdit};
use serde_json::{json, Value};

fn cwd(info: &Row) -> &str {
    let path = info
        .entry
        .meta
        .path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(".");
    crate::computers::split(path).map_or(path, |(_, cwd)| cwd)
}

fn path(info: &Row, edit: &FileEdit) -> String {
    let path = edit.path.replace('\\', "/");
    let base = cwd(info).replace('\\', "/");
    let path = path
        .strip_prefix(base.trim_end_matches('/'))
        .and_then(|s| s.strip_prefix('/'))
        .unwrap_or(&path);
    if path.trim().is_empty() {
        "file".into()
    } else {
        path.replace(['\r', '\n'], " ")
    }
}

fn operation(change: &EditChange) -> &'static str {
    match change {
        EditChange::Write { .. } | EditChange::Summary { created: true, .. } => "create",
        EditChange::Delete => "delete",
        EditChange::Diff { unified } if unified.lines().nth(1) == Some("+++ /dev/null") => "delete",
        _ => "edit",
    }
}

fn patch(path: &str, change: &EditChange) -> String {
    let from = format!("a/{path}");
    let to = format!("b/{path}");
    let body = match change {
        EditChange::Replace { old, new } => similar::TextDiff::from_lines(old, new)
            .unified_diff()
            .header(&from, &to)
            .to_string(),
        EditChange::Write { content } => similar::TextDiff::from_lines("", content)
            .unified_diff()
            .header("/dev/null", &to)
            .to_string(),
        EditChange::Diff { unified } if unified.starts_with("diff --git ") => {
            return unified.clone()
        }
        EditChange::Diff { unified } if unified.starts_with("--- ") => unified.clone(),
        EditChange::Diff { unified } if !unified.is_empty() => {
            let mut out = format!("--- {from}\n+++ {to}\n");
            if unified.starts_with("@@ -") {
                out.push_str(unified);
            } else {
                // Codex apply_patch records context without source line numbers.
                let mut old = String::new();
                let mut new = String::new();
                for line in unified.lines().filter(|l| !l.starts_with("@@")) {
                    let text = line.strip_prefix([' ', '-', '+']).unwrap_or(line);
                    if !line.starts_with('+') {
                        old.push_str(text);
                        old.push('\n');
                    }
                    if !line.starts_with('-') {
                        new.push_str(text);
                        new.push('\n');
                    }
                }
                return patch(path, &EditChange::Replace { old, new });
            }
            out
        }
        _ => return String::new(),
    };
    if body.is_empty() {
        return body;
    }
    format!("diff --git {from} {to}\n{}\n", body.trim_end_matches('\n'))
}

pub(super) fn file_fields(info: &Row, edit: &FileEdit) -> Value {
    let path = path(info, edit);
    let mut fields =
        json!({"type":"file_change","fileName":path,"operation":operation(&edit.change)});
    if !matches!(edit.change, EditChange::Delete) {
        let (added, removed) = edit.change.line_stats();
        fields["additions"] = json!(added);
        fields["deletions"] = json!(removed);
        let diff = patch(&path, &edit.change);
        if !diff.is_empty() {
            fields["diffStr"] = json!(diff);
        }
    }
    fields
}
