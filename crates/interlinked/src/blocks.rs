//! How a Transcript reads on screen: a list of blocks, each one row of the
//! transcript view.
//!
//! Tools and reasoning between two pieces of prose fold into one Step group.
//! Child Sessions keep their own disclosures.
//! Block keys come from the Parts' own keys, and a Step group is keyed by its
//! first call, so a live Session growing by one call updates the group in
//! place instead of rebuilding the rows around it.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use agent_history_lib::{Part, Role, ToolCall, ToolKind, ToolStatus, Transcript};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub key: String,
    pub turn: usize,
    pub kind: BlockKind,
    /// Changes whenever what the block shows changes; rows are rebuilt only then.
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    /// A user Turn, its text joined.
    User,
    Prose(usize),
    Widget(usize),
    Thinking(usize),
    Notice(usize),
    /// Part indices of the folded Tool calls.
    Steps(Vec<usize>),
    SubAgent(usize),
}

pub fn blocks(transcript: &Transcript) -> Vec<Block> {
    let mut out = Vec::new();
    for (turn_index, turn) in transcript.turns.iter().enumerate() {
        if turn.role == Role::User {
            let mut hasher = DefaultHasher::new();
            for part in &turn.parts {
                part_revision(part, &mut hasher);
            }
            out.push(Block {
                key: format!("turn/{}", turn.key),
                turn: turn_index,
                kind: BlockKind::User,
                revision: hasher.finish(),
            });
            continue;
        }
        let mut steps: Vec<usize> = Vec::new();
        let flush = |steps: &mut Vec<usize>, out: &mut Vec<Block>| {
            if steps.is_empty() {
                return;
            }
            let mut hasher = DefaultHasher::new();
            for index in steps.iter() {
                part_revision(&turn.parts[*index], &mut hasher);
            }
            if steps
                .iter()
                .all(|i| matches!(turn.parts[*i], Part::Thinking { .. }))
            {
                for i in steps.drain(..) {
                    out.push(Block {
                        key: format!("steps/{}", turn.parts[i].key()),
                        turn: turn_index,
                        kind: BlockKind::Thinking(i),
                        revision: hasher.finish(),
                    });
                }
                return;
            }
            out.push(Block {
                key: format!("steps/{}", turn.parts[steps[0]].key()),
                turn: turn_index,
                kind: BlockKind::Steps(std::mem::take(steps)),
                revision: hasher.finish(),
            });
        };
        for (index, part) in turn.parts.iter().enumerate() {
            let kind = match part {
                Part::ToolCall(call) if crate::visual::widget::source(call).is_some() => {
                    BlockKind::Widget(index)
                }
                Part::ToolCall(call) if call.kind == ToolKind::SubAgent => {
                    BlockKind::SubAgent(index)
                }
                Part::ToolCall(_) | Part::Thinking { .. } => {
                    steps.push(index);
                    continue;
                }
                Part::Text { .. } | Part::Answer { .. } => BlockKind::Prose(index),
                Part::Notice { .. } => BlockKind::Notice(index),
            };
            flush(&mut steps, &mut out);
            let mut hasher = DefaultHasher::new();
            part_revision(part, &mut hasher);
            out.push(Block {
                key: format!("part/{}", part.key()),
                turn: turn_index,
                kind,
                revision: hasher.finish(),
            });
        }
        flush(&mut steps, &mut out);
    }
    out
}

fn part_revision(part: &Part, hasher: &mut DefaultHasher) {
    match part {
        Part::Text { text, .. } | Part::Thinking { text, .. } | Part::Notice { text, .. } => {
            text.hash(hasher)
        }
        Part::Answer {
            question, answer, ..
        } => {
            question.hash(hasher);
            answer.hash(hasher);
        }
        Part::ToolCall(call) => {
            call.key.hash(hasher);
            if let Some(source) = crate::visual::widget::source(call) {
                source.hash(hasher);
                call.input["title"].as_str().hash(hasher);
            }
            call.target.hash(hasher);
            call.child.as_ref().map(|child| &child.id).hash(hasher);
            call.status.hash(hasher);
            call.duration_ms.hash(hasher);
            call.exit_code.hash(hasher);
            call.deferred.hash(hasher);
            call.output.as_ref().map(String::len).hash(hasher);
            call.edits.len().hash(hasher);
        }
    }
}

/// "Edited 7 files, ran 8 commands".
pub fn steps_summary(calls: &[&ToolCall]) -> String {
    let count = |kind: ToolKind| calls.iter().filter(|call| call.kind == kind).count();
    let plural = |n: usize, one: &str, many: &str| {
        if n == 1 {
            one.to_string()
        } else {
            many.to_string()
        }
    };
    let mut pieces = Vec::new();
    let edits = count(ToolKind::Edit);
    if edits > 0 {
        let mut files = std::collections::HashSet::new();
        let mut unknown = 0;
        for call in calls.iter().filter(|c| c.kind == ToolKind::Edit) {
            if call.edits.is_empty() {
                if call.target.is_empty() {
                    unknown += 1;
                } else {
                    files.insert(call.target.as_str());
                }
            } else {
                files.extend(call.edits.iter().map(|e| e.path.as_str()));
            }
        }
        let n = files.len() + unknown;
        pieces.push(format!("edited {n} {}", plural(n, "file", "files")));
    }
    let reads = count(ToolKind::Read);
    if reads > 0 {
        pieces.push(format!("read {reads} {}", plural(reads, "file", "files")));
    }
    let searches = count(ToolKind::Search);
    if searches > 0 {
        pieces.push(format!(
            "searched {searches} {}",
            plural(searches, "time", "times")
        ));
    }
    let commands = count(ToolKind::Command);
    if commands > 0 {
        pieces.push(format!(
            "ran {commands} {}",
            plural(commands, "command", "commands")
        ));
    }
    let others = calls.len() - edits - reads - searches - commands;
    if others > 0 {
        pieces.push(format!("used {others} {}", plural(others, "tool", "tools")));
    }
    let mut summary = pieces.join(", ");
    if let Some(first) = summary.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    summary
}

/// Commands can legitimately return nonzero, for example when a search has no hits.
pub fn steps_status(calls: &[&ToolCall]) -> ToolStatus {
    if calls.iter().any(|call| call.status == ToolStatus::Running) {
        ToolStatus::Running
    } else if calls.iter().any(|call| {
        call.status == ToolStatus::Failed
            && call.exit_code.is_none()
            && call.kind != ToolKind::Command
    }) {
        ToolStatus::Failed
    } else {
        ToolStatus::Succeeded
    }
}

/// The verb a lone Tool call row starts with.
pub fn tool_verb(call: &ToolCall) -> &'static str {
    match (call.kind, call.status) {
        (ToolKind::Read, ToolStatus::Running) => "Reading",
        (ToolKind::Read, _) => "Read",
        (ToolKind::Search, ToolStatus::Running) => "Searching",
        (ToolKind::Search, _) => "Searched",
        (ToolKind::Command, ToolStatus::Running) => "Running",
        (ToolKind::Command, _) => "Ran",
        (ToolKind::Edit, ToolStatus::Running) => "Editing",
        (ToolKind::Edit, _) => "Edited",
        (ToolKind::SubAgent, ToolStatus::Running) if call.child.is_some() => "Running",
        (ToolKind::SubAgent, ToolStatus::Running) => "Delegating",
        (ToolKind::SubAgent, ToolStatus::Stopped) => "Stopped",
        (ToolKind::SubAgent, ToolStatus::Failed) => "Failed",
        (ToolKind::SubAgent, ToolStatus::Succeeded)
            if matches!(call.name.as_str(), "SendMessage" | "Agent")
                || call.input["run_in_background"] == true =>
        {
            "Completed"
        }
        (ToolKind::SubAgent, _) => "Delegated",
        (ToolKind::Other, _) => "Used",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_history_lib::{EditChange, FileEdit, Turn};
    use serde_json::json;

    fn call(key: &str, kind: ToolKind) -> Part {
        let mut call = ToolCall::new(key, "Tool", json!({})).with_kind(kind);
        if kind == ToolKind::Edit {
            call.edits.push(FileEdit {
                path: "a.rs".into(),
                change: EditChange::Replace {
                    old: "a\n".into(),
                    new: "b\nc\n".into(),
                },
            });
        }
        Part::ToolCall(call)
    }

    fn text(key: &str) -> Part {
        Part::Text {
            key: key.into(),
            text: format!("text {key}"),
        }
    }

    fn transcript(parts: Vec<Part>) -> Transcript {
        Transcript {
            turns: vec![
                Turn {
                    key: "u".into(),
                    role: Role::User,
                    model: None,
                    timestamp_ms: None,
                    parts: vec![text("q")],
                },
                Turn {
                    key: "a".into(),
                    role: Role::Assistant,
                    model: None,
                    timestamp_ms: None,
                    parts,
                },
            ],
            usage: None,
            ..Default::default()
        }
    }

    #[test]
    fn runs_of_calls_fold_with_edits() {
        let t = transcript(vec![
            text("t1"),
            call("c1", ToolKind::Read),
            call("c2", ToolKind::Search),
            call("e1", ToolKind::Edit),
            call("c3", ToolKind::Command),
            text("t2"),
        ]);
        let kinds: Vec<BlockKind> = blocks(&t).into_iter().map(|b| b.kind).collect();
        assert_eq!(
            kinds,
            vec![
                BlockKind::User,
                BlockKind::Prose(0),
                BlockKind::Steps(vec![1, 2, 3, 4]),
                BlockKind::Prose(5),
            ]
        );
    }

    #[test]
    fn a_growing_step_group_keeps_its_key_and_changes_revision() {
        let before = blocks(&transcript(vec![call("c1", ToolKind::Read)]));
        let after = blocks(&transcript(vec![
            call("c1", ToolKind::Read),
            call("c2", ToolKind::Command),
        ]));
        assert_eq!(before[1].key, after[1].key);
        assert_ne!(before[1].revision, after[1].revision);
        assert_eq!(before[0], after[0], "the user turn is untouched");
    }

    #[test]
    fn summaries_count_unique_files_and_keep_command_exits_quiet() {
        let mut parts = [
            call("a", ToolKind::Edit),
            call("b", ToolKind::Edit),
            call("c", ToolKind::Command),
            call("d", ToolKind::Command),
        ];
        let Part::ToolCall(cmd) = &mut parts[2] else {
            unreachable!()
        };
        cmd.status = ToolStatus::Failed;
        cmd.exit_code = Some(1);
        let calls: Vec<_> = parts.iter().filter_map(Part::as_tool_call).collect();
        assert_eq!(steps_summary(&calls), "Edited 1 file, ran 2 commands");
        assert_eq!(steps_status(&[calls[2]]), ToolStatus::Succeeded);
    }

    #[test]
    fn summary_counts_by_tool_kind() {
        let parts = [
            call("a", ToolKind::Read),
            call("b", ToolKind::Read),
            call("c", ToolKind::Search),
            call("d", ToolKind::Command),
            call("e", ToolKind::Other),
        ];
        let calls: Vec<&ToolCall> = parts
            .iter()
            .filter_map(|part| match part {
                Part::ToolCall(call) => Some(call),
                _ => None,
            })
            .collect();
        assert_eq!(
            steps_summary(&calls),
            "Read 2 files, searched 1 time, ran 1 command, used 1 tool"
        );
        let Part::ToolCall(edit) = call("e", ToolKind::Edit) else {
            unreachable!()
        };
        assert_eq!(edit.diff_stats(), (2, 1));
    }
}
