//! Review only uses the patches in the Session. There are no workspace snapshots to restore.
use super::{bridge::Row, wire::date};
use agent_history_lib::{EditChange, FileEdit, ToolCall, ToolKind, ToolStatus, Transcript, Turn};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn edits(turn: &Turn) -> impl Iterator<Item = &ToolCall> {
    turn.parts
        .iter()
        .filter_map(|p| p.as_tool_call())
        .filter(|c| {
            c.status == ToolStatus::Succeeded
                && c.kind == ToolKind::Edit
                && (!c.edits.is_empty() || c.deferred)
        })
}
pub(super) fn has_edits(turn: &Turn) -> bool {
    edits(turn).next().is_some()
}

pub(super) fn run_id(info: &Row, n: usize) -> String {
    format!("review-{}-{n}", info.id)
}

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

pub(super) fn checkpoints(info: &Row, transcript: &Transcript) -> (Vec<Value>, Vec<Value>) {
    let mut scopes = vec![];
    let mut checkpoints = vec![];
    for (i, turn) in transcript.turns.iter().enumerate() {
        let mut files = BTreeMap::new();
        for edit in edits(turn).flat_map(|call| &call.edits) {
            let (add, del) = edit.change.line_stats();
            let kind = match operation(&edit.change) {
                "create" => "added",
                "delete" => "deleted",
                _ => "modified",
            };
            let entry = files.entry(path(info, edit)).or_insert((kind, 0, 0));
            entry.1 += add;
            entry.2 += del;
        }
        if files.is_empty() {
            continue;
        }
        let files=files.into_iter().map(|(path,(kind,add,del))|json!({"path":path,"kind":kind,"additions":add,"deletions":del})).collect::<Vec<_>>();
        let n = i + 1;
        let run = run_id(info, n);
        let scope = format!("scope-{run}");
        let at = date(turn.timestamp_ms.unwrap_or(info.entry.created_ms));
        scopes.push(json!({"id":scope,"threadId":info.id,"runId":run,"nodeId":run,"parentScopeId":null,"providerThreadId":null,"kind":"tool","ordinalWithinParent":i,"advancesAppRunCount":false,"cwd":cwd(info),"createdAt":at}));
        checkpoints.push(json!({"id":format!("patch-{run}"),"threadId":info.id,"scopeId":scope,"runId":run,"nodeId":run,"parentCheckpointId":null,"ordinalWithinScope":1,"appRunOrdinal":n,"ref":run,"status":"ready","files":files,"capturedAt":at}));
    }
    (scopes, checkpoints)
}

pub(super) fn diff(
    info: &Row,
    t: &Transcript,
    from: usize,
    to: usize,
    mut load: impl FnMut(&str) -> Result<interlinked_host::protocol::Detail>,
) -> Result<Value> {
    ensure!(from <= to && to <= t.turns.len(), "Invalid review range");
    let mut diff = String::new();
    for call in t.turns[from..to].iter().flat_map(edits) {
        let full;
        let edits = if call.deferred {
            full = load(&call.key)?;
            &full.edits
        } else {
            &call.edits
        };
        for edit in edits {
            diff.push_str(&patch(&path(info, edit), &edit.change));
            if !diff.ends_with('\n') {
                diff.push('\n')
            }
        }
    }
    Ok(json!({"threadId":info.id,"fromTurnCount":from,"toTurnCount":to,"diff":diff}))
}
