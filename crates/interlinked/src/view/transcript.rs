//! The open Session's Transcript: a centered column of blocks in a
//! virtualised growth stack. Each row is memoised on its block's revision and
//! expansion, so a live append rebuilds only the rows that changed and only
//! new rows animate in.

use agent_history_lib::{EditChange, FileEdit, Part, ToolCall, ToolKind, ToolStatus, Transcript};
use rune::{
    col, el, icon, memo, row, text, Cursor, El, GrowthSpec, ScrollSpec, Spring, Transition,
};
use rune_kit::{ControlSize, CopyButton, Kit, Markdown, Spinner};
use rune_theme_opencode::icons;

use crate::blocks::{self, Block, BlockKind};
use crate::state::{App, ChildState, OpenSession};

pub const COLUMN_WIDTH: f32 = 760.0;
const DIFF_LINES: usize = 400;

pub fn view(s: &App, k: &'static Kit, second: bool) -> El {
    let Some(open) = s.pane(second) else {
        return empty(
            k,
            if s.catalog.is_loaded() {
                "Select a session"
            } else {
                "Loading sessions…"
            },
        );
    };
    if let Some(error) = &open.error {
        if open.transcript.is_none() {
            #[cfg(target_os = "macos")]
            if !s.is_ssh(&open.key) && crate::disk_access::denied(error) {
                let key = open.key.clone();
                return empty(k, "Interlinked couldn’t access this session on your Mac.")
                    .gap(10.)
                    .child(
                        row()
                            .gap(8.)
                            .child(
                                rune_kit::Button::new("Review file access…")
                                    .on_press(App::open_disk_access)
                                    .build(k)
                                    .key("review-session-access"),
                            )
                            .child(
                                rune_kit::Button::new("Try again")
                                    .on_press(move |s: &mut App| s.retry_local_session(&key))
                                    .build(k)
                                    .key("retry-session"),
                            ),
                    );
            }
            return empty(k, &format!("Couldn't read this session: {error:#}"));
        }
    }
    if open.transcript.is_none() {
        return col()
            .key("transcript-loading")
            .w_full()
            .grow(1.0)
            .center()
            .child(Spinner::new().build(k));
    }
    startup_trace!("Transcript view ({} blocks)", open.blocks.len());
    let rows = open.blocks.len()
        + reviews(s, open).len()
        + usize::from(super::composer::pending(s, open).is_some());
    let viewport = col()
        .key(format!("transcript-scroll/{}", open.key.row_key()))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .child(
            col()
                .key(format!("transcript-rows/{}", open.key.row_key()))
                .w_full()
                .pt(24.0)
                .pb(18.0)
                .growth(GrowthSpec {
                    spring: Spring::new(0.28, 0.0),
                    ..GrowthSpec::default()
                })
                .virtual_rows(
                    rows,
                    64.0,
                    move |s: &App, i| {
                        s.pane(second)
                            .and_then(|open| open.blocks.get(i))
                            .map(|block| block.key.as_str().into())
                            .unwrap_or_else(|| {
                                s.pane(second)
                                    .and_then(|o| reviews(s, o).get(i.checked_sub(o.blocks.len())?))
                                    .map(|r| format!("review/{}/{}", r.thread, r.turn).into())
                                    .unwrap_or_else(|| "turn-preview".into())
                            })
                    },
                    move |s: &App, i| block_row(s, i, k, second),
                ),
        );
    open.reading.track(viewport, &open.key)
}

fn empty(k: &Kit, message: &str) -> El {
    col()
        .key("transcript-empty")
        .w_full()
        .grow(1.0)
        .center()
        .child(
            text(message.to_string())
                .font(k.ty.body)
                .color(k.c.text_faint),
        )
}

fn reviews<'a>(s: &'a App, open: &OpenSession) -> &'a [crate::runner::Review] {
    s.composers
        .get(&open.key)
        .map(|c| &c.record)
        .or_else(|| s.work.records.get(&open.key.row_key()))
        .map(|r| r.reviews.as_slice())
        .unwrap_or_default()
}

fn block_row(s: &App, i: usize, k: &'static Kit, second: bool) -> El {
    let Some(open) = s.pane(second) else {
        return el();
    };
    if i >= open.blocks.len() {
        if let Some(r) = reviews(s, open).get(i - open.blocks.len()) {
            let id = format!("review/{}/{}", r.thread, r.turn);
            let body = col()
                .w_full()
                .gap(6.)
                .py(10.)
                .child(
                    text("Background review")
                        .font(k.ty.body)
                        .color(k.c.text_base),
                )
                .child(
                    text(r.text.clone())
                        .font(k.ty.body)
                        .color(k.c.text_base)
                        .wrap_anywhere()
                        .selectable(true),
                )
                .children(copy_row(s, open, &id, r.text.clone(), k));
            return row().w_full().center().child(body.max_w(COLUMN_WIDTH));
        }
        return super::composer::preview(s, open, k);
    }
    let (Some(block), Some(transcript)) = (open.blocks.get(i), open.transcript.as_ref()) else {
        return el();
    };
    startup_trace!(
        "First transcript row ({} sessions, {} blocks)",
        s.catalog.len(),
        open.blocks.len()
    );
    let expanded = open.is_expanded(block);
    let found = second == s.split.second && s.current_find_match() == Some(block.key.as_str());
    let child_version = child_version(open, transcript, block);
    let turn = &transcript.turns[block.turn];
    let starts_reply = !matches!(block.kind, BlockKind::User | BlockKind::Notice(_))
        && (i == 0
            || matches!(
                open.blocks[i - 1].kind,
                BlockKind::User | BlockKind::Notice(_)
            ));
    let version = (
        (
            starts_reply,
            turn.timestamp_ms,
            turn.model.clone(),
            s.composers.contains_key(&open.key),
            s.copied_message(&open.key).filter(|id| {
                *id == block.key
                    || (matches!(block.kind, BlockKind::SubAgent(_)) && id.starts_with("child/"))
            }),
        ),
        open.key.row_key(),
        block.revision,
        s.pictures.revision,
        expanded,
        found,
        k.dark,
        child_version,
        (open.toggled.len(), open.detail_revision),
    );
    let content = memo(block.key.clone(), version, || {
        let ctx = Ctx {
            app: s,
            open,
            transcript,
            prefix: "",
            depth: 0,
            k,
            cwd: open.meta.path.as_deref(),
        };
        let content = ctx.block(block, expanded);
        let content = if matches!(block.kind, BlockKind::User | BlockKind::Prose(_)) {
            let message = crate::state::transcript_text(transcript, block);
            let key = open.key.clone();
            let writable = s.composers.contains_key(&key);
            let anchor = turn.key.clone();
            let rewind = (writable
                && matches!(block.kind, BlockKind::User)
                && turn.parts.iter().any(|p| matches!(p, Part::Text { .. }))
                && !message.trim().is_empty())
            .then(|| turn.key.clone());
            content.on_secondary_press(move |_: &mut App, press, tx: &mut rune::Tx| {
                let mut menu =
                    rune::PopupMenu::new().item(rune::PopupItem::new("copy", "Copy message"));
                if writable {
                    menu = menu.item(rune::PopupItem::new("quote", "Quote in reply"));
                    menu = menu.item(rune::PopupItem::new("summary", "Summarize from here…"));
                }
                if rewind.is_some() {
                    menu = menu.item(rune::PopupItem::new("rewind", "Edit from here…"));
                }
                let rewind = rewind.clone();
                let anchor = anchor.clone();
                let message = message.clone();
                let key = key.clone();
                tx.popup_menu(menu, press, move |s: &mut App, picked, tx| match picked {
                    Some("copy") => tx.copy(message.clone()),
                    Some("summary") => {
                        s.select(key.clone());
                        s.inspect_context(Some(anchor.clone()), "");
                    }
                    Some("rewind") => {
                        if let Some(turn) = rewind.as_ref() {
                            s.select(key.clone());
                            s.edit_from_here(turn);
                        }
                    }
                    Some("quote") => {
                        s.select(key.clone());
                        let mut quote = message
                            .lines()
                            .map(|line| format!("> {line}\n"))
                            .collect::<String>();
                        quote.push('\n');
                        s.insert_text(&key, &quote);
                    }
                    _ => {}
                });
            })
        } else {
            content
        };
        let content = if starts_reply {
            let model = turn
                .model
                .as_deref()
                .filter(|v| !v.is_empty())
                .unwrap_or("Assistant");
            let time = turn
                .timestamp_ms
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string());
            let mut author = row().center_y().w_full().gap(7.).pb(8.).child(
                text(model.to_owned())
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted)
                    .truncate()
                    .shrink(),
            );
            if s.pairs.pair(&open.key).is_none() {
                author = author.child(super::harness_mark(open.key.harness, 13., k));
            }
            col()
                .w_full()
                .child(
                    author.children(time.map(|t| text(t).font(k.ty.small).color(k.c.text_faint))),
                )
                .child(content)
        } else {
            content
        };
        let framed = if found {
            content
                .padding(6.0)
                .radius(k.radius.md)
                .outline(1.5, 2.0, k.c.border_focus)
        } else {
            content
        };
        row()
            .w_full()
            .justify_center()
            .px(28.0)
            .child(col().w_full().max_w(COLUMN_WIDTH).child(framed))
            .transition(Transition::asymmetric(
                Transition::opacity().combined(Transition::offset(0.0, 6.0)),
                Transition::identity(),
            ))
    });
    open.reading.observe(content, &open.key, &block.key)
}

fn child_version(open: &OpenSession, transcript: &Transcript, block: &Block) -> u8 {
    let BlockKind::SubAgent(index) = block.kind else {
        return 0;
    };
    let Some(call) = transcript.turns[block.turn].parts[index].as_tool_call() else {
        return 0;
    };
    match open.children.get(&call.key) {
        None => 0,
        Some(ChildState::Loading) => 1,
        Some(ChildState::Loaded(_)) => 2,
        Some(ChildState::Failed(_)) => 3,
    }
}

pub(super) fn user_message(
    s: &App,
    open: &OpenSession,
    id: &str,
    source: String,
    body: El,
    k: &'static Kit,
) -> El {
    let body = if let Some(rows) = crate::code_review::prompt_rows(&source) {
        let session = open.key.clone();
        let toggle = format!("review-request/{id}");
        let expanded = open.toggled.contains(&toggle);
        let label = if expanded {
            "Hide request"
        } else {
            "Show request"
        };
        col()
            .gap(4.)
            .child(super::panels::action(
                k,
                format!("Code review · {rows} diff lines · {label}"),
                move |s| {
                    s.select(session.clone());
                    s.toggle_block(&toggle);
                },
            ))
            .children(expanded.then_some(body))
    } else {
        body
    };
    let bubble = row().w_full().justify_end().pt(6.0).child(
        col()
            .max_w(COLUMN_WIDTH * 0.8)
            .shrink()
            .px(14.0)
            .py(10.0)
            .radius(k.radius.lg)
            .fill(k.c.surface_raised_base)
            .border(1.0, k.c.border_weak)
            .child(body),
    );
    col()
        .w_full()
        .pb(10.)
        .child(bubble)
        .children(copy_row(s, open, id, source, k).map(El::justify_end))
}

pub(super) fn reply_message(
    s: &App,
    open: &OpenSession,
    id: &str,
    source: &str,
    k: &'static Kit,
) -> El {
    col()
        .w_full()
        .pb(8.)
        .child(
            crate::visual::reply(s, open, source, k)
                .key(format!("md/{id}"))
                .w_full(),
        )
        .children(copy_row(s, open, id, source.to_owned(), k))
}

fn copy_row(s: &App, open: &OpenSession, id: &str, source: String, k: &Kit) -> Option<El> {
    if source.trim().is_empty() {
        return None;
    }
    let session = open.key.clone();
    let message_id = id.to_owned();
    let button = CopyButton::new(source)
        .label("Copy message")
        .help("Copy message as Markdown")
        .copied_help("Copied")
        .control_size(ControlSize::Small)
        .copied(s.copied_message(&session) == Some(id))
        .on_copy(move |s: &mut App, tx| s.confirm_copy(session.clone(), message_id.clone(), tx))
        .build(k)
        .key(format!("copy-message/{id}"));
    Some(row().w_full().pt(2.).child(button))
}

/// What a block is drawn from: the Transcript it belongs to (the open one,
/// or a Child Session's), and the prefix its toggle keys carry.
struct Ctx<'a> {
    app: &'a App,
    open: &'a OpenSession,
    transcript: &'a Transcript,
    prefix: &'a str,
    depth: u8,
    k: &'static Kit,
    /// Paths under the Working directory are shown relative to it.
    cwd: Option<&'a str>,
}

impl Ctx<'_> {
    fn part(&self, block: &Block, index: usize) -> Option<&Part> {
        self.transcript.turns.get(block.turn)?.parts.get(index)
    }

    fn toggle_key(&self, key: &str) -> String {
        format!("{}{key}", self.prefix)
    }

    fn is_open(&self, key: &str, default: bool) -> bool {
        default != self.open.toggled.contains(&self.toggle_key(key))
    }

    fn block(&self, block: &Block, expanded: bool) -> El {
        let k = self.k;
        match &block.kind {
            BlockKind::User => self.user(block),
            BlockKind::Widget(index) => col().w_full().pb(14.).children(
                self.part(block, *index)
                    .and_then(Part::as_tool_call)
                    .and_then(|call| {
                        crate::visual::widget::view(
                            self.app,
                            self.open,
                            call,
                            self.toggle_key(&block.key),
                            k,
                        )
                    }),
            ),
            BlockKind::Prose(index) => match self.part(block, *index) {
                Some(Part::Text { text, .. }) => {
                    reply_message(self.app, self.open, &self.toggle_key(&block.key), text, k)
                }
                _ => el(),
            },
            BlockKind::Thinking(index) => match self.part(block, *index) {
                Some(Part::Thinking { text, .. }) => self.thinking(&block.key, text, expanded),
                _ => el(),
            },
            BlockKind::Notice(index) => match self.part(block, *index) {
                Some(Part::Notice { text: notice, .. }) => row()
                    .w_full()
                    .justify_center()
                    .py(10.0)
                    .child(text(notice.clone()).font(k.ty.small).color(k.c.text_faint)),
                _ => el(),
            },
            BlockKind::Steps(indices) => {
                let calls: Vec<&ToolCall> = indices
                    .iter()
                    .filter_map(|index| self.part(block, *index).and_then(Part::as_tool_call))
                    .collect();
                self.steps(block, &calls, expanded)
            }
            BlockKind::SubAgent(index) => {
                match self.part(block, *index).and_then(Part::as_tool_call) {
                    Some(call) => self.sub_agent(block, call, expanded),
                    None => el(),
                }
            }
        }
    }

    fn user(&self, block: &Block) -> El {
        let k = self.k;
        let turn = &self.transcript.turns[block.turn];
        let mut body = col().gap(8.).shrink();
        for part in &turn.parts {
            let value = match part {
                Part::Answer {
                    question, answer, ..
                } => {
                    body = body.child(
                        text(question.clone())
                            .font(k.ty.ui)
                            .color(k.c.text_muted)
                            .wrap_anywhere()
                            .selectable(true),
                    );
                    answer
                }
                Part::Text { text, .. } => text,
                _ => continue,
            };
            body = body.child(
                text(value.clone())
                    .font(k.ty.body)
                    .color(k.c.text_base)
                    .wrap_anywhere()
                    .selectable(true),
            );
        }
        user_message(
            self.app,
            self.open,
            &self.toggle_key(&block.key),
            crate::state::transcript_text(self.transcript, block),
            body,
            k,
        )
    }

    fn disclosure(&self, key: &str, expanded: bool, lead: El, label: El) -> El {
        self.detail_disclosure(key, expanded, lead, label, None)
    }

    fn detail_disclosure(
        &self,
        key: &str,
        expanded: bool,
        lead: El,
        label: El,
        call: Option<&ToolCall>,
    ) -> El {
        let deferred = call.filter(|c| c.deferred).cloned();
        let parent = self
            .prefix
            .strip_prefix("child/")
            .and_then(|s| s.strip_suffix('/'))
            .map(String::from);
        let k = self.k;
        let session = self.open.key.clone();
        let toggle = self.toggle_key(key);
        let chevron = icon(&icons::CHEVRON_RIGHT, 12.0)
            .color(k.c.icon_faint)
            .rotate(if expanded { 90.0 } else { 0.0 });
        row()
            .key(format!("toggle/{toggle}"))
            .w_full()
            .h(28.0)
            .gap(8.0)
            .center_y()
            .radius(k.radius.sm)
            .cursor(Cursor::Pointer)
            .hover_fill(k.c.surface_hover)
            .role("button")
            .expanded(expanded)
            .on_press(move |s: &mut App| {
                s.select(session.clone());
                s.toggle_block(&toggle);
                if let Some(call) = &deferred {
                    s.load_detail(toggle.clone(), parent.clone(), call.clone());
                }
            })
            .child(lead)
            .child(label.shrink())
            .child(chevron)
    }

    fn thinking(&self, key: &str, body: &str, expanded: bool) -> El {
        let k = self.k;
        let lead = icon(&icons::BRAIN, 14.0).color(k.c.icon_muted);
        let label = text("Thinking").font(k.ty.ui).color(k.c.text_muted);
        let mut column = col()
            .w_full()
            .pb(10.0)
            .child(self.disclosure(key, expanded, lead, label));
        if expanded {
            column = column.child(
                col().w_full().pl(22.0).pt(4.0).child(
                    text(body.to_string())
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .wrap_anywhere()
                        .selectable(true),
                ),
            );
        }
        column
    }

    fn steps(&self, block: &Block, calls: &[&ToolCall], expanded: bool) -> El {
        let k = self.k;
        let lead = status_glyph(blocks::steps_status(calls), k)
            .unwrap_or_else(|| icon(&icons::TERMINAL, 14.0).color(k.c.icon_muted));
        let label = text(blocks::steps_summary(calls))
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .truncate();
        let mut column = col()
            .w_full()
            .pb(10.0)
            .child(self.disclosure(&block.key, expanded, lead, label));
        if expanded {
            let BlockKind::Steps(indices) = &block.kind else {
                unreachable!()
            };
            let rows = indices.iter().filter_map(|i| {
                let part = self.part(block, *i)?;
                let key = format!("call/{}", part.key());
                let expanded = self.is_open(&key, false);
                match part {
                    Part::ToolCall(call) if call.kind == ToolKind::Edit => {
                        Some(self.edit(&key, call, expanded))
                    }
                    Part::ToolCall(call) => Some(self.call_row(call)),
                    Part::Thinking { text, .. } => Some(self.thinking(&key, text, expanded)),
                    _ => None,
                }
            });
            column = column.child(
                col()
                    .w_full()
                    .ml(6.0)
                    .pl(14.0)
                    .border_sides([0.0, 0.0, 0.0, 1.0], k.c.border_weak)
                    .gap(2.0)
                    .children(rows),
            );
        }
        column
    }

    fn call_row(&self, call: &ToolCall) -> El {
        let k = self.k;
        let key = format!("call/{}", call.key);
        let open = self.is_open(&key, false);
        let kind_icon = match call.kind {
            ToolKind::Read => &icons::OPEN_FILE,
            ToolKind::Search => &icons::MAGNIFYING_GLASS,
            ToolKind::Command => &icons::TERMINAL,
            ToolKind::Edit => &icons::EDIT,
            ToolKind::SubAgent => &icons::TASK,
            ToolKind::Other => &icons::DOT_GRID,
        };
        let status = if call.status == ToolStatus::Failed
            && (call.kind == ToolKind::Command || call.exit_code.is_some())
        {
            ToolStatus::Succeeded
        } else {
            call.status
        };
        let lead =
            status_glyph(status, k).unwrap_or_else(|| icon(kind_icon, 13.0).color(k.c.icon_faint));
        let target = if call.target.is_empty() {
            call.name.clone()
        } else {
            call.target.clone()
        };
        let mut label = row()
            .gap(6.0)
            .center_y()
            .child(
                text(blocks::tool_verb(call))
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
            )
            .child(
                text(first_line(&target))
                    .font(k.ty.mono)
                    .color(k.c.text_base)
                    .truncate(),
            );
        if let Some(code) = call.exit_code.filter(|code| *code != 0) {
            label = label.child(
                text(format!("exit {code}"))
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            );
        }
        if let Some(ms) = call.duration_ms {
            label = label.child(text(duration(ms)).font(k.ty.small).color(k.c.text_faint));
        }
        let mut column =
            col()
                .w_full()
                .child(self.detail_disclosure(&key, open, lead, label, Some(call)));
        if open {
            column = column.child(self.tool_detail(&key, call));
        }
        column
    }

    fn tool_detail(&self, key: &str, call: &ToolCall) -> El {
        let k = self.k;
        let call = match self.open.details.get(&self.toggle_key(key)) {
            Some(Ok(full)) => full,
            Some(Err(e)) => return text(e.clone()).font(k.ty.small).color(k.c.danger.fg),
            None if call.deferred => return Spinner::new().build(k),
            None => call,
        };
        if call.kind != ToolKind::Edit || call.edits.is_empty() {
            return self.output(call);
        }
        let diffs = self.diffs(key, call);
        if call.status == ToolStatus::Failed {
            col().child(diffs).child(self.output(call))
        } else {
            diffs
        }
    }

    fn output(&self, call: &ToolCall) -> El {
        let k = self.k;
        if let Some(preview) = crate::visual::tool_preview(self.open, call, k) {
            return preview;
        }
        let body = match call.output.as_deref().map(str::trim_end) {
            Some("") | None => "No output".to_string(),
            Some(output) => output.to_owned(),
        };
        let mut column = col().w_full().pl(22.0).pt(2.0).pb(8.0);
        if let Some(button) = crate::visual::resource::button(self.app, self.open, call, k) {
            column = column.child(button);
        }
        if let Some(command) = call
            .command()
            .or_else(|| (call.kind == ToolKind::Command).then(|| call.target.clone()))
        {
            column = column.child(
                text(format!("$ {command}"))
                    .selectable(true)
                    .font(k.ty.mono)
                    .color(k.c.text_muted)
                    .wrap_anywhere()
                    .pb(4.0),
            );
        }
        if let Some(code) = call.exit_code {
            column = column.child(
                text(format!("Exit code {code}"))
                    .font(k.ty.small)
                    .color(k.c.text_muted)
                    .pb(4.),
            );
        }
        column.child(
            col()
                .w_full()
                .px(12.0)
                .py(10.0)
                .radius(k.radius.md)
                .fill(k.c.surface_weak)
                .child(
                    text(body)
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .wrap_anywhere()
                        .selectable(true),
                ),
        )
    }

    fn edit(&self, key: &str, call: &ToolCall, expanded: bool) -> El {
        let k = self.k;
        if call.edits.is_empty() && self.cwd.and_then(crate::computers::split).is_some() {
            return self.call_row(call).pb(10.0);
        }
        let (added, removed) = call.diff_stats();
        let lead = status_glyph(call.status, k)
            .unwrap_or_else(|| icon(&icons::EDIT, 14.0).color(k.c.icon_muted));
        let verb = edit_verb(call);
        let path = edit_target(call, self.cwd);
        let label = row()
            .gap(6.0)
            .center_y()
            .child(text(verb).font(k.ty.ui).color(k.c.text_muted))
            .child(
                text(path)
                    .font(k.ty.mono)
                    .color(k.c.text_base)
                    .truncate_head(),
            )
            .child(
                text(format!("+{added}"))
                    .font(k.ty.small_medium)
                    .color(k.c.success.fg),
            )
            .child(
                text(format!("−{removed}"))
                    .font(k.ty.small_medium)
                    .color(k.c.danger.fg),
            );
        let mut column = col().w_full().pb(10.0).child(self.detail_disclosure(
            key,
            expanded,
            lead,
            label,
            Some(call),
        ));
        if expanded {
            column = column.child(self.tool_detail(key, call));
        }
        column
    }

    fn diffs(&self, key: &str, call: &ToolCall) -> El {
        let k = self.k;
        let diffs = call.edits.iter().enumerate().map(|(i, edit)| {
            Markdown::new(diff_markdown(edit, call.edits.len() > 1, self.cwd))
                .wrap_anywhere(true)
                .build(k)
                .key(format!("diff/{key}/{i}"))
                .w_full()
        });
        col().w_full().pl(22.).pt(4.).gap(8.).children(diffs)
    }

    fn sub_agent(&self, block: &Block, call: &ToolCall, expanded: bool) -> El {
        let k = self.k;
        let lead = status_glyph(call.status, k)
            .unwrap_or_else(|| icon(&icons::TASK, 14.0).color(k.c.icon_muted));
        let target = if call.target.is_empty() {
            "Sub-agent".to_string()
        } else {
            first_line(&call.target)
        };
        let label = row()
            .gap(6.0)
            .center_y()
            .child(
                text(blocks::tool_verb(call))
                    .font(k.ty.ui)
                    .color(k.c.text_muted),
            )
            .child(
                text(target)
                    .font(k.ty.ui_medium)
                    .color(k.c.text_base)
                    .truncate(),
            );
        let turn = block.turn;
        let index = match block.kind {
            BlockKind::SubAgent(index) => index,
            _ => 0,
        };
        let toggle = self.toggle_key(&block.key);
        let header = self.detail_disclosure(&block.key, expanded, lead, label, Some(call));
        let session = self.open.key.clone();
        let header = if self.depth == 0 && call.child.is_some() {
            header.on_press(move |s: &mut App| {
                s.select(session.clone());
                s.toggle_child(&toggle, turn, index)
            })
        } else {
            header
        };
        let mut column = col().w_full().pb(10.0).child(header);
        if !expanded {
            return column;
        }
        let body = match self.open.children.get(&call.key) {
            _ if self.depth > 0 || call.child.is_none() => self.tool_detail(&block.key, call),
            None | Some(ChildState::Loading) => row().py(8.0).child(Spinner::new().build(k)),
            Some(ChildState::Failed(error)) => {
                text(error.clone()).font(k.ty.small).color(k.c.text_faint)
            }
            Some(ChildState::Loaded(child)) => {
                let prefix = format!("{}child/{}/", self.prefix, call.key);
                let ctx = Ctx {
                    app: self.app,
                    open: self.open,
                    transcript: child,
                    prefix: &prefix,
                    depth: self.depth + 1,
                    k,
                    cwd: self.cwd,
                };
                let child_blocks = blocks::blocks(child);
                let rows: Vec<El> = child_blocks
                    .iter()
                    .map(|child_block| {
                        let expanded = ctx.is_open(&child_block.key, false);
                        ctx.block(child_block, expanded)
                            .key(format!("{prefix}{}", child_block.key))
                    })
                    .collect();
                col().w_full().children(rows)
            }
        };
        column = column.child(
            col()
                .w_full()
                .ml(6.0)
                .pl(16.0)
                .pt(6.0)
                .border_sides([0.0, 0.0, 0.0, 1.0], k.c.border_weak)
                .child(body),
        );
        column
    }
}

fn status_glyph(status: ToolStatus, k: &Kit) -> Option<El> {
    match status {
        ToolStatus::Running => Some(Spinner::new().build(k).size(14.0, 14.0)),
        ToolStatus::Failed => Some(icon(&icons::CIRCLE_X, 14.0).color(k.c.danger.icon)),
        ToolStatus::Stopped => Some(icon(&icons::CIRCLE_X, 14.0).color(k.c.icon_muted)),
        ToolStatus::Succeeded => None,
    }
}

fn edit_verb(call: &ToolCall) -> &'static str {
    match call.edits.first().map(|edit| &edit.change) {
        _ if call.status == ToolStatus::Running => "Editing",
        Some(EditChange::Write { .. } | EditChange::Summary { created: true, .. }) => "Wrote",
        Some(EditChange::Delete) => "Deleted",
        _ => "Edited",
    }
}

fn edit_target(call: &ToolCall, cwd: Option<&str>) -> String {
    match call.edits.as_slice() {
        [] => relative(&call.target, cwd).to_string(),
        [edit] => relative(&edit.path, cwd).to_string(),
        [first, rest @ ..] => format!("{} and {} more", relative(&first.path, cwd), rest.len()),
    }
}

/// `path` without the Working directory in front of it.
pub fn relative<'a>(path: &'a str, cwd: Option<&str>) -> &'a str {
    let Some(cwd) = cwd
        .map(|cwd| cwd.trim_end_matches('/'))
        .filter(|cwd| !cwd.is_empty())
    else {
        return path;
    };
    path.strip_prefix(cwd)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(path)
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    if text.lines().nth(1).is_some() {
        format!("{line} …")
    } else {
        line.to_string()
    }
}

fn duration(ms: i64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        format!("{}m {}s", ms / 60_000, (ms % 60_000) / 1000)
    }
}

pub fn clip_lines(text: &str, max: usize) -> String {
    let total = text.lines().count();
    if total <= max {
        return text.to_string();
    }
    let kept: Vec<&str> = text.lines().take(max).collect();
    format!("{}\n… {} more lines", kept.join("\n"), total - max)
}

/// A ```diff fence for one file edit, headed by its path when a call edits several.
pub fn diff_markdown(edit: &FileEdit, with_path: bool, cwd: Option<&str>) -> String {
    let body = match &edit.change {
        EditChange::Replace { old, new } => similar::TextDiff::from_lines(old, new)
            .unified_diff()
            .context_radius(3)
            .missing_newline_hint(false)
            .to_string()
            .lines()
            .filter(|line| !line.starts_with("--- ") && !line.starts_with("+++ "))
            .collect::<Vec<_>>()
            .join("\n"),
        EditChange::Write { content } => content
            .lines()
            .map(|line| format!("+{line}"))
            .collect::<Vec<_>>()
            .join("\n"),
        EditChange::Diff { unified } => unified.trim_end().to_string(),
        EditChange::Summary { .. } => "Loading…".to_string(),
        EditChange::Delete => "- (file deleted)".to_string(),
    };
    let body = clip_lines(&body, DIFF_LINES);
    let longest_run = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest_run.max(2) + 1);
    let heading = if with_path {
        format!("`{}`\n\n", relative(&edit.path, cwd))
    } else {
        String::new()
    };
    format!("{heading}{fence}diff\n{body}\n{fence}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_message_preserves_markdown_and_confirms_only_the_clicked_message() {
        use agent_history_lib::{Role, Turn};

        const PROMPT: &str = "Check [this link](https://example.org).";
        const REPLY: &str = "**Result**\n\n```rust\nlet n = 1;\n```\n";
        let board = rune::clipboard::memory();
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        rt.use_clipboard(&board);
        rt.update(|s, _| {
            crate::scenes::open(s, "Fix flaky webhook");
            let open = s.open.as_mut().unwrap();
            open.generation = 0;
            let mut transcript = Transcript::default();
            for (key, role, text) in [
                ("prompt", Role::User, PROMPT),
                ("reply", Role::Assistant, REPLY),
            ] {
                transcript.turns.push(Turn {
                    key: key.into(),
                    role,
                    timestamp_ms: None,
                    model: None,
                    parts: vec![Part::Text {
                        key: key.into(),
                        text: text.into(),
                    }],
                });
            }
            transcript.turns[0].parts.push(Part::Notice {
                key: "notice".into(),
                text: "Not part of the prompt".into(),
            });
            let mut preview = crate::conversation::Preview::new(&transcript, "Continue".into());
            preview.message_id = "live".into();
            preview.reply = "Still `working`".into();
            s.composers.get_mut(&open.key).unwrap().preview = Some(preview);
            open.set_transcript(transcript.into());
        });
        rt.frame(0.);
        rt.settle_all();
        rt.frame(0.);
        let confirmed = |rt: &rune::Runtime<App>| {
            rt.elements()
                .into_iter()
                .filter(|e| e.label.as_deref() == Some("Copied"))
                .filter_map(|e| e.key)
                .collect::<Vec<_>>()
        };
        for (key, expected) in [
            ("copy-message/turn/prompt", PROMPT),
            ("copy-message/part/reply", REPLY),
            ("copy-message/preview/live/prompt", "Continue"),
            ("copy-message/preview/live/reply", "Still `working`"),
        ] {
            rt.click(key);
            rt.frame(0.);
            assert_eq!(
                board.text().as_deref().map(String::as_str),
                Some(expected),
                "{key}"
            );
            assert_eq!(confirmed(&rt), [key]);
        }
        rt.frame(CopyButton::DEFAULT_DURATION + 0.1);
        assert!(confirmed(&rt).is_empty());
    }

    #[test]
    fn diff_fences_outrun_backticks_in_the_content() {
        let edit = FileEdit {
            path: "README.md".into(),
            change: EditChange::Replace {
                old: "a\n".into(),
                new: "```rust\nb\n```\n".into(),
            },
        };
        let source = diff_markdown(&edit, false, None);
        assert!(source.starts_with("````diff\n"), "{source}");
        assert!(source.contains("-a"));
        assert!(source.contains("+```rust"));
        assert!(source.ends_with("\n````"));
    }

    #[test]
    fn paths_under_the_working_directory_read_relative() {
        assert_eq!(relative("/repo/src/a.rs", Some("/repo")), "src/a.rs");
        assert_eq!(relative("/repo/src/a.rs", Some("/repo/")), "src/a.rs");
        assert_eq!(
            relative("/repository/a.rs", Some("/repo")),
            "/repository/a.rs"
        );
        assert_eq!(relative("src/a.rs", None), "src/a.rs");
    }

    #[test]
    fn long_output_is_clipped_with_a_count() {
        let output: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let clipped = clip_lines(&output, 60);
        assert!(clipped.ends_with("… 40 more lines"));
        assert_eq!(duration(2_100), "2.1s");
    }
}
