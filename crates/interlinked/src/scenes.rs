//! Named states for `--snap --scene NAME --demo`: the golden screenshots.

use agent_history_lib::semantic::{self, Meaning, SearchMode, SemanticIndex, WordHashEmbedder};
use agent_history_lib::{SearchIndex, SessionScope};

use crate::blocks::BlockKind;
use crate::catalog::{RecentOrder, SidebarMode};
use crate::semantic::SemanticView;
use crate::state::{App, ChildState, IndexStatus};

type Scene = (&'static str, fn(&mut App));

fn load_card_thumbnails(s: &mut App) {
    let images = s
        .boards
        .inspector
        .as_ref()
        .and_then(|inspector| s.boards.find_card(&inspector.card_id))
        .map(|(_, card)| card.images.clone());
    s.boards.thumbnails.load_now(&images.unwrap_or_default());
}

pub const SCENES: &[Scene] = &[
    ("projects", |_| {}),
    ("boards", |s| {
        s.seed_demo_boards();
        if let Some(key) = s
            .catalog
            .live()
            .entries()
            .find(|e| e.title.contains("Fix flaky webhook"))
            .map(|e| e.key())
        {
            s.live.owners.insert(
                key,
                crate::presence::Owner {
                    activity: agent_history_lib::Activity::Working,
                    attach: false,
                },
            );
        }
        if let Some(key) = s
            .catalog
            .live()
            .entries()
            .find(|e| e.title.contains("Retry billing client"))
            .map(|e| e.key())
        {
            s.live.owners.insert(
                key,
                crate::presence::Owner {
                    activity: agent_history_lib::Activity::Waiting,
                    attach: false,
                },
            );
        }
        if let Some(id) = s.boards.list.first().map(|b| b.id.clone()) {
            s.open_board(id);
        }
    }),
    ("board-inspector", |s| {
        s.seed_demo_boards();
        if let Some(board) = s.boards.list.first().cloned() {
            s.open_board(board.id.clone());
            if let Some(card) = board.cards.first() {
                s.open_card_inspector(&card.id, true);
            }
        }
    }),
    ("board-inspector-side", |s| {
        s.seed_demo_boards();
        s.boards.inspector_layout = crate::boards::InspectorLayout::Side;
        let board = &s.boards.list[0];
        let (board_id, last_column) = (board.id.clone(), board.columns.last().unwrap().id.clone());
        let card_id = board.cards_in_column(&last_column)[0].id.clone();
        s.open_board(board_id);
        s.open_card_inspector(&card_id, false);
    }),
    ("board-session", |s| {
        s.seed_demo_boards();
        open(s, "Fix flaky webhook");
    }),
    ("board-session-card", |s| {
        s.seed_demo_boards();
        open(s, "Fix flaky webhook");
        s.show_or_move_card_drawer();
        load_card_thumbnails(s);
    }),
    ("board-session-card-side", |s| {
        s.seed_demo_boards();
        s.boards.inspector_layout = crate::boards::InspectorLayout::Side;
        open(s, "Fix flaky webhook");
        s.show_or_move_card_drawer();
        load_card_thumbnails(s);
    }),
    ("board-new", |s| {
        s.seed_demo_boards();
        s.open_board_editor(None);
    }),
    ("board-jira-link", |s| {
        if s.demo.is_none() {
            return;
        }
        s.seed_demo_boards();
        s.open_board_editor(None);
        crate::jira::board::demo_projects(s);
    }),
    ("board-jira-import", |s| {
        if s.demo.is_none() {
            return;
        }
        s.seed_demo_boards();
        crate::jira::board::demo_import(s);
    }),
    ("board-jira-card", |s| {
        if s.demo.is_none() {
            return;
        }
        s.seed_demo_boards();
        let card_id = crate::jira::board::demo_import(s);
        s.boards.import = None;
        s.open_card_inspector(&card_id, false);
    }),
    ("board-capture", |s| {
        s.seed_demo_boards();
        s.open_quick_capture(None);
    }),
    ("board-link-session", |s| {
        s.seed_demo_boards();
        open(s, "Retry billing client");
        let key = s.selected.clone().unwrap();
        s.open_link_session_picker(key);
    }),
    ("source-control", source_control),
    ("code-review", crate::code_review::demo),
    ("command-palette", |s| {
        open(s, "Retry billing client");
        s.show_commands();
    }),
    ("session-tabs", |s| {
        open(s, "Retry billing client");
        s.keep_tab();
        let k = s.selected.clone().unwrap();
        s.live.owners.insert(
            k,
            crate::presence::Owner {
                activity: agent_history_lib::Activity::Working,
                attach: false,
            },
        );
        open(s, "Fix flaky webhook");
        s.compact = true;
        let key = s.selected.clone().unwrap();
        s.live.owners.insert(
            key,
            crate::presence::Owner {
                activity: agent_history_lib::Activity::Idle,
                attach: true,
            },
        );
    }),
    ("recent", |s| s.set_mode(SidebarMode::ByDate)),
    ("recent-working", |s| {
        s.set_mode(SidebarMode::ByDate);
        for (title, activity) in [
            ("Retry billing client", agent_history_lib::Activity::Working),
            ("Fix flaky webhook", agent_history_lib::Activity::Waiting),
            ("Audit every icon", agent_history_lib::Activity::Idle),
        ] {
            let key = s
                .catalog
                .entries()
                .find(|entry| entry.title.contains(title))
                .unwrap()
                .key();
            s.live.owners.insert(
                key,
                crate::presence::Owner {
                    activity,
                    attach: false,
                },
            );
        }
    }),
    ("recent-created", |s| {
        s.set_mode(SidebarMode::ByDate);
        s.set_recent_order(RecentOrder::Created);
    }),
    ("transcript", |s| open(s, "Retry billing client")),
    ("steps", steps),
    ("subagent", subagent),
    ("mcp", |s| {
        open(s, "Fix flaky webhook");
        s.show_mcp();
        s.update_mcp(|m, _| {
            m.begin(None);
            let e = m.edit.as_mut().unwrap();
            e.name = rune::TextEdit::new("docs");
            e.http = true;
            e.target = rune::TextEdit::new("https://docs.example.com/mcp");
            e.folder = None;
            Ok(())
        });
    }),
    #[cfg(target_os = "macos")]
    ("terminal", |s| {
        open(s, "Fix flaky webhook");
        if s.demo.is_some() {
            s.new_terminal().expect("demo terminal");
        }
    }),
    ("split", |s| {
        open(s, "Retry billing client");
        s.toggle_split(false);
        open(s, "Fix flaky webhook");
    }),
    ("codex", |s| {
        open(s, "Fix flaky webhook");
        let session = s.open.as_mut().unwrap();
        session.generation = 0;
        let transcript = std::sync::Arc::make_mut(session.transcript.as_mut().unwrap());
        if let Some(turn) = transcript.turns.iter_mut().rfind(|t| t.model.is_some()) {
            turn.model = Some("gpt-6.3-astra".into());
        }
        let runtime = &mut transcript.runtime;
        runtime.model = Some("gpt-6.3-astra".into());
        runtime.effort = Some("xhigh".into());
        runtime.context_tokens = Some(61_341);
        runtime.context_window = Some(258_400);
        runtime.duration_ms = Some(392_303);
    }),
    ("session-in-use", |s| {
        open(s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        s.blockers.insert(
            key.clone(),
            Some(agent_history_lib::Blocker::OpenIn("Codex")),
        );
        s.composers.get_mut(&key).unwrap().draft = rune::TextEdit::new("Check the retry logic.");
    }),
    ("follow-up", |s| {
        open(s, "Fix flaky webhook");
        if let Some(c) = s.selected.as_ref().and_then(|key| s.composers.get_mut(key)) {
            c.draft =
                rune::TextEdit::new("Add a regression test for duplicate webhook deliveries.");
        }
    }),
    ("suggested-prompt", |s| {
        open(s, "Fix flaky webhook");
        if let Some(c) = s.selected.as_ref().and_then(|key| s.composers.get_mut(key)) {
            c.follow_up = crate::followup::FollowUp::Ready(
                uuid::Uuid::nil(),
                "Add a regression test for duplicate webhook deliveries.".into(),
            );
        }
    }),
    ("models", |s| {
        if s.demo.is_none() {
            return;
        }
        open(s, "Fix flaky webhook");
        s.open_models();
        let choice = crate::models::ModelId {
            harness: agent_history_lib::Harness::Claude,
            slug: "opus".into(),
        };
        s.toggle_model_favorite(choice.clone());
        s.models.highlight(choice);
        s.models.picker.as_mut().unwrap().effort = Some("high".into());
    }),
    ("visual-reply", visual_reply),
    ("claude-widget", claude_widget),
    ("goal", |s| {
        open(s, "Fix flaky webhook");
        s.edit_goal("Stabilize webhook delivery and verify the retry tests");
    }),
    ("computers", |s| {
        open(s, "Fix flaky webhook");
        crate::computers::demo(s);
        s.show_computers();
    }),
    ("move-computer", |s| {
        if s.demo.is_none() {
            return;
        }
        crate::computers::demo(s);
        let key = s
            .catalog
            .entries()
            .find(|e| e.title == "Windows invoicing tests")
            .unwrap()
            .key();
        s.open_transfer(&key, true);
        s.choose_destination(1);
    }),
    ("remote-session", |s| {
        if s.demo.is_none() {
            return;
        }
        crate::computers::demo(s);
        let Some(entry) = s
            .catalog
            .entries()
            .find(|e| e.title == "Windows invoicing tests")
            .cloned()
        else {
            return;
        };
        let transcript = s
            .computers
            .route(&entry, false)
            .unwrap()
            .unwrap()
            .read()
            .unwrap();
        s.select(entry.key());
        if let Some(o) = s.open.as_mut() {
            o.blocks = crate::blocks::blocks(&transcript);
            o.transcript = Some(transcript);
        }
    }),
    ("jira", |s| {
        if s.demo.is_none() {
            return;
        }
        open(s, "Fix flaky webhook");
        s.show_jira("");
        s.jira.editing = false;
        s.jira.issues.push(crate::jira::Issue {
            key:"API-142".into(),
            url:"https://team.atlassian.net/browse/API-142".into(),
            summary:"Retry webhook deliveries after transient errors".into(),
            status:"In Progress".into(),
            assignee:"Sam".into(),
            description:"Retry failed deliveries with exponential backoff. Verify that repeated attempts preserve the original event ID.".into(),
        });
        s.jira.select(Some(0));
    }),
    ("voice", |s| {
        open(s, "Fix flaky webhook");
        s.show_voice();
    }),
    ("activity", |s| {
        open(s, "Fix flaky webhook");
        s.service.background = true;
        if let Some(c) = s.selected.as_ref().and_then(|k| s.composers.get_mut(k)) {
            c.record.goal = Some(crate::goal::Goal {
                objective: "Verify the webhook retry tests".into(),
                status: crate::goal::Status::Blocked,
                used: 2,
                limit: 5,
            });
        }
        s.panel = Some(crate::workspace::Panel::Activity);
    }),
    ("usage", |s| {
        use agent_history_lib::{Harness, TokenUsage};
        open(s, "Fix flaky webhook");
        s.panel = Some(crate::workspace::Panel::Usage);
        s.dashboard.days = 7;
        let when = s.now_ms();
        for (harness, input, output, cached) in [
            (Harness::Codex, 40200, 18100, 124000),
            (Harness::Claude, 38400, 6700, 80200),
            (Harness::Antigravity, 19600, 7000, 3100),
        ] {
            s.dashboard.custom.insert(
                format!("{}-demo", harness.badge()),
                crate::dashboard::Rates {
                    input: 2.,
                    output: 10.,
                    cached: 0.2,
                },
            );
            s.dashboard
                .samples
                .entry("This Mac".into())
                .or_default()
                .push(interlinked_host::usage::Sample {
                    model: Some(format!("{}-demo", harness.badge())),
                    when,
                    harness,
                    project: "api".into(),
                    tokens: Some(TokenUsage {
                        input,
                        output,
                        cached,
                    }),
                });
        }
    }),
    ("handoff", |s| {
        use agent_history_lib::{Harness, Part, Role, Transcript, Turn};
        if s.demo.is_none() {
            return;
        }
        open(s, "Retry billing client");
        let root = s.selected.clone().unwrap();
        let peer = crate::catalog::SessionKey {
            harness: Harness::Codex,
            id: "demo-handoff".into(),
        };
        s.pairs.activate(&s.settings, &root, peer).unwrap();
        s.rebuild_items();
        let mut reply = Transcript::default();
        let answer = "It could. The server might process the first request before returning \
            a 503. Reuse one idempotency key across all five attempts and add a test for a lost response.";
        for (role, text) in [
            (Role::User, "Can a retry charge the same invoice twice?"),
            (Role::Assistant, answer),
        ] {
            let key = format!("{role:?}");
            reply.turns.push(Turn {
                key: key.clone(),
                role,
                timestamp_ms: Some(crate::DEMO_NOW_MS),
                model: (role == Role::Assistant).then(|| "gpt-5.5".into()),
                parts: vec![Part::Text {
                    key,
                    text: text.into(),
                }],
            });
        }
        let open = s.open.as_mut().unwrap();
        let combined = crate::handoff::merge(
            s.pairs.pair(&root).unwrap(),
            open.transcript.as_ref().unwrap(),
            &reply,
        );
        open.generation = 0;
        open.blocks = crate::blocks::blocks(&combined);
        open.transcript = Some(std::sync::Arc::new(combined));
        s.open_models();
        s.models.highlight(crate::models::ModelId {
            harness: agent_history_lib::Harness::Codex,
            slug: "gpt-5.5".into(),
        });
        s.models.picker.as_mut().unwrap().effort = Some("high".into());
        s.choose_model(false);
    }),
    ("scratch", |s| {
        open(s, "Fix flaky webhook");
        s.mark_scratch("/Users/demo/code/api".into(), None);
        s.manage_scratch();
    }),
    ("new-session", |s| {
        open(s, "Fix flaky webhook");
        s.open_new();
        if let Some(crate::workspace::Panel::New { path, .. }) = &mut s.panel {
            *path = rune::TextEdit::new("/Users/demo/code/api");
        }
    }),
    ("new-lab", |s| {
        open(s, "Fix flaky webhook");
        s.open_new();
        s.name_lab();
        if let Some(crate::workspace::Panel::New {
            lab: Some(name), ..
        }) = &mut s.panel
        {
            **name = rune::TextEdit::new("webhook replay");
        }
    }),
    ("permissions", |s| {
        open(s, "Fix flaky webhook");
        s.panel = Some(crate::workspace::Panel::Permissions(false));
    }),
    ("related", |s| {
        open(s, "Retry billing client");
        s.panel = Some(crate::workspace::Panel::Related);
    }),
    ("manage", |s| {
        open(s, "Fix flaky webhook");
        s.panel = Some(crate::workspace::Panel::Manage(
            agent_history_lib::Harness::Codex,
        ));
    }),
    ("context", |s| {
        open(s, "Fix flaky webhook");
        let key = s.selected.as_ref().unwrap();
        s.composers.get_mut(key).unwrap().record.usage.insert(
            key.harness,
            crate::workspace::ContextUsage {
                used: 46_200,
                limit: Some(128_000),
            },
        );
        s.inspect_context(None, "");
    }),
    ("plan", |s| {
        open(s, "Fix flaky webhook");
        let key = s.selected.as_ref().unwrap();
        s.composers.get_mut(key).unwrap().record.plan.update(crate::runner::PlanUpdate::Proposal(
            "Make webhook retries deterministic\n\n1. Reproduce the intermittent failure.\n2. Replace the wall clock in the test.\n3. Run the webhook suite twice.".into()));
        s.open_plan();
    }),
    ("choices", |s| {
        open(s, "Fix flaky webhook");
        let key = s.selected.as_ref().unwrap();
        s.composers.get_mut(key).unwrap().record.question = Some(crate::questions::Question {
            question: "Which cases should the retry tests cover?".into(),
            multiple: true,
            options: vec![
                "Connection timeouts".into(),
                "Rate limits".into(),
                "Invalid signatures".into(),
            ],
            selected: vec![0, 1],
        });
        s.panel = Some(crate::workspace::Panel::Question);
    }),
    ("team", |s| {
        open(s, "Fix flaky webhook");
        s.show_team("Check retry behavior when a webhook times out");
        if let Some(b) = s.team_mut() {
            b.name = rune::TextEdit::new("Reviewer");
            b.instructions =
                rune::TextEdit::new("Check edge cases and report gaps in test coverage.");
        }
    }),
    ("memory", |s| {
        open(s, "Fix flaky webhook");
        s.show_memory("Run the webhook tests after changing retry behavior.");
    }),
    ("accounts", |s| {
        if s.demo.is_none() {
            return;
        }
        open(s, "Fix flaky webhook");
        s.show_providers();
        s.providers.checks.insert(
            agent_history_lib::Harness::Codex,
            Ok(crate::providers::Health {
                account: "demo@example.invalid".into(),
                ready: true,
                version: "0.180.0".into(),
                limits: vec![
                    crate::providers::Limit {
                        label: "5 hours".into(),
                        used: 32.,
                        reset: None,
                    },
                    crate::providers::Limit {
                        label: "Weekly".into(),
                        used: 18.,
                        reset: None,
                    },
                ],
                ..Default::default()
            }),
        );
    }),
    ("commands", |s| {
        open(s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        s.insert_text(&key, "/");
    }),
    ("queue", |s| {
        open(s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        let c = s.composers.get_mut(&key).unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        c.cancel = Some(tokio::sync::watch::channel(false).0);
        c.turn_commands = Some(sender);
        let generation = c.generation;
        let outbox = s.workers.outbox();
        std::thread::spawn(move || {
            while receiver.blocking_recv().is_some() {
                if !outbox.send(crate::workers::Message::Turn {
                    key: key.clone(),
                    generation,
                    update: crate::runner::Update::Steered(Ok(())),
                }) {
                    break;
                }
            }
        });
        for message in [
            "Check the idempotency key before retrying.",
            "Focus on the failing signature test first.",
        ] {
            c.record.queue.push_back(crate::workspace::Draft {
                text: message.into(),
                ..Default::default()
            });
        }
        c.record.stashes.push(crate::workspace::Draft {
            text: "Document how to replay a webhook locally.".into(),
            ..Default::default()
        });
        s.panel = Some(crate::workspace::Panel::Queue);
    }),
    ("interrupted", |s| {
        open(s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        let c = s.composers.get_mut(&key).unwrap();
        c.paused = true;
        c.record.interrupted = Some(crate::workspace::Draft {
            text: "Run the webhook suite twice and fix whatever still fails.".into(),
            ..Default::default()
        });
        c.record.queue.push_back(crate::workspace::Draft {
            text: "Then open a pull request.".into(),
            ..Default::default()
        });
    }),
    ("worker-waiting", |s| worker(s, false, false)),
    ("running-subagents", |s| {
        s.agent_pane.set_open(true);
        worker(s, false, false);
        let key = s.selected.clone().unwrap();
        let c = s.composers.get_mut(&key).unwrap();
        let generation = c.generation;
        let token = uuid::Uuid::new_v4();
        c.agents.as_mut().unwrap().running[0].stop = Some(crate::runner::AgentStop::Ready(token));
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        c.turn_commands = Some(sender);
        let outbox = s.workers.outbox();
        std::thread::spawn(move || {
            if receiver.blocking_recv() == Some(crate::runner::TurnCommand::StopAgent(token)) {
                outbox.send(crate::workers::Message::Turn {
                    key,
                    generation,
                    update: crate::runner::Update::Finished(Ok(())),
                });
            }
        });
        open(s, "Fix flaky webhook");
        s.live.children.insert(
            s.selected.clone().unwrap(),
            [
                ("checks".into(), "test_runner".into()),
                ("retries".into(), "webhook_review".into()),
            ]
            .into(),
        );
    }),
    ("worker-approval", |s| worker(s, true, false)),
    ("worker-reconnect", |s| worker(s, false, true)),
    ("streaming", |s| {
        open(s, "Retry billing client");
        let session = s.open.as_ref().unwrap();
        let mut preview = crate::conversation::Preview::new(
            session.transcript.as_ref().unwrap(),
            "How should we handle a 429 response?".into(),
        );
        preview.reply = "I'll check whether the client respects the `Retry-After` header.".into();
        preview.started_ms = s.now_ms() - 73_000;
        let c = s.composers.get_mut(&session.key).unwrap();
        c.steps
            .push_back((preview.started_ms + 1_000, "Thinking".into()));
        c.steps
            .push_back((preview.started_ms + 10_000, "Reading client.rs".into()));
        c.preview = Some(preview);
        c.status = "Running · cargo test retry_after".into();
        c.steps.push_back((
            c.preview.as_ref().unwrap().started_ms + 52_000,
            c.status.clone(),
        ));
        c.cancel = Some(tokio::sync::watch::channel(false).0);
    }),
    ("snoozed", |s| {
        open(s, "Retry billing client");
        let key = s.selected.clone().unwrap();
        s.set_snooze(&key, Some(s.now_ms() + 3_600_000));
        s.toggle_snoozed();
        open(s, "Retry billing client");
        s.toasts.clear();
    }),
    ("project-filter", |s| {
        crate::computers::demo(s);
        open(s, "Fix flaky webhook");
        s.filter_project(Some(s.selected_entry().unwrap().project_key().into_owned()));
    }),
    ("question", |s| {
        open(s, "Fix flaky webhook");
        example_answer(s);
        if let Some(c) = s.selected.as_ref().and_then(|key| s.composers.get_mut(key)) {
            c.cancel = Some(tokio::sync::watch::channel(false).0);
            c.approvals.push_back(crate::runner::Approval {
                id: 1,
                title: "Test coverage".into(),
                detail: "Which tests should I run before submitting the fix?".into(),
                prompt: crate::runner::Prompt::Question {
                    multi: false,
                    secret: false,
                    id: "tests".into(),
                    options: vec![
                        crate::runner::QuestionOption {
                            label: "Webhook tests".into(),
                            description: "Check signatures and event delivery.".into(),
                        },
                        crate::runner::QuestionOption {
                            label: "Full suite".into(),
                            description: "Include the integration tests.".into(),
                        },
                    ],
                },
                answer: tokio::sync::oneshot::channel().0,
            });
        }
    }),
    ("needs-input", |s| {
        s.compact = true;
        for (id, title, prompt) in [
            (1, "Fix flaky webhook", crate::runner::Prompt::Command),
            (
                2,
                "Retry billing client",
                crate::runner::Prompt::Question {
                    multi: false,
                    secret: false,
                    id: "retry".into(),
                    options: vec![],
                },
            ),
        ] {
            open(s, title);
            let c = s.composers.get_mut(s.selected.as_ref().unwrap()).unwrap();
            c.cancel = Some(tokio::sync::watch::channel(false).0);
            c.approvals.push_back(crate::runner::Approval {
                id,
                title: prompt.notice().into(),
                detail: String::new(),
                prompt,
                answer: tokio::sync::oneshot::channel().0,
            });
        }
        open(s, "Fix flaky retry test");
        s.composers
            .get_mut(s.selected.as_ref().unwrap())
            .unwrap()
            .cancel = Some(tokio::sync::watch::channel(false).0);
    }),
    ("saved-prompt", |s| {
        open(s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        s.insert_text(
            &key,
            "Add a regression test for duplicate webhook deliveries.",
        );
        s.buffer_draft(&key);
        s.insert_text(&key, "First, check the last failed run.");
        let now = s.now_ms();
        let c = s.composers.get_mut(&key).unwrap();
        c.cancel = Some(tokio::sync::watch::channel(false).0);
        c.folded_approval = true;
        c.show_steps = true;
        c.steps.push_back((
            now - 12_000,
            "Thinking · Checking which tests depend on the clock.".into(),
        ));
        c.steps
            .push_back((now - 4_000, "Running · cargo test webhook_signature".into()));
        c.approvals.push_back(crate::runner::Approval {
            id: 1,
            title: "Allow Codex to run this action?".into(),
            detail: "cargo test webhook_signature".into(),
            prompt: crate::runner::Prompt::Command,
            answer: tokio::sync::oneshot::channel().0,
        });
    }),
    ("approval", |s| {
        open(s, "Fix flaky webhook");
        if let Some(c) = s.selected.as_ref().and_then(|key| s.composers.get_mut(key)) {
            c.cancel = Some(tokio::sync::watch::channel(false).0);
            c.approvals.push_back(crate::runner::Approval {
                id: 1,
                title: "Allow Codex to run this action?".into(),
                detail: "cargo test webhook_signature\n\nRun the webhook regression test.".into(),
                prompt: crate::runner::Prompt::Command,
                answer: tokio::sync::oneshot::channel().0,
            });
        }
    }),
    ("antigravity", |s| open(s, "Fix flaky retry test")),
    ("palette", palette),
    ("phones", |s| {
        s.remote = crate::remote::Remote::phones_scene(s.now_ms());
        s.panel = Some(crate::workspace::Panel::Remote);
    }),
    ("remote-pairing", |s| {
        if s.demo.is_some() {
            s.remote = crate::remote::Remote::pairing_scene();
            s.panel = Some(crate::workspace::Panel::Remote);
        }
    }),
    ("settings", |s| {
        semantic_demo(s);
        s.open_settings();
    }),
    #[cfg(target_os = "macos")]
    ("disk-access", |s| {
        open(s, "Fix flaky webhook");
        s.open_disk_access();
    }),
    ("shortcuts", |s| {
        open(s, "Retry billing client");
        s.dialog = Some(crate::state::Dialog::Shortcuts);
    }),
    ("archive", archive),
    ("find", find),
    ("starred", starred),
    ("labels", |s| {
        label_demo(s);
        open(s, "Fix flaky webhook");
    }),
    ("label-filter", |s| {
        label_demo(s);
        s.toggle_label_filter("bug");
        open(s, "Retry billing client");
    }),
    ("label-picker", |s| {
        label_demo(s);
        open(s, "Fix flaky webhook");
        if let Some(key) = s.selected.clone() {
            s.open_label_picker(&key);
        }
    }),
    ("label-settings", |s| {
        label_demo(s);
        s.open_settings();
    }),
    ("semantic-offer", |s| {
        s.semantic = SemanticView::Off;
        s.semantic_prompt = true;
    }),
    ("semantic-search", semantic_search),
    ("similar", similar),
    ("label-search", |s| {
        label_demo(s);
        s.open_palette();
        if let Some(palette) = &mut s.palette {
            palette.edit = rune::TextEdit::new("label:bug retry label:f");
            palette.edit.focused = true;
        }
        s.update_palette();
    }),
];

/// Labels on a few Sessions, as someone using them would have.
fn worker(s: &mut App, approval: bool, disconnected: bool) {
    open(s, "Retry billing client");
    let session = s.open.as_ref().unwrap();
    let mut preview = crate::conversation::Preview::new(
        session.transcript.as_ref().unwrap(),
        "Review the retry logic in the background.".into(),
    );
    preview.reply = "The review is running. You can keep working here.".into();
    preview.started_ms = s.now_ms() - 73_000;
    let c = s.composers.get_mut(&session.key).unwrap();
    c.cancel = Some(tokio::sync::watch::channel(false).0);
    c.preview = Some(preview);
    c.record.parent_replied = true;
    c.disconnected = disconnected;
    c.status = if disconnected {
        "Reconnecting…"
    } else {
        "Reviewing retries"
    }
    .into();
    if !disconnected {
        c.agents = Some(crate::runner::AgentActivity {
            waiting: true,
            running: vec![crate::runner::BackgroundAgent {
                id: "child".into(),
                description: "Retry logic".into(),
                detail: "Checking backoff limits".into(),
                ..Default::default()
            }],
        });
    }
    if approval {
        c.approvals.push_back(crate::runner::Approval {
            id: 1,
            title: "Allow the reviewer to run this command?".into(),
            detail: "cargo test retry_after".into(),
            prompt: crate::runner::Prompt::Command,
            answer: tokio::sync::oneshot::channel().0,
        });
    }
}

fn label_demo(s: &mut App) {
    let labelled = [
        ("Fix flaky webhook", &["bug", "ci"][..]),
        ("Retry billing client", &["bug", "follow-up"][..]),
        ("Fix flaky retry test", &["ci"][..]),
        ("Document the public API", &["docs"][..]),
        ("Typed routes migration", &["refactor", "follow-up"][..]),
    ];
    for (needle, names) in labelled {
        let key = s
            .catalog
            .entries()
            .find(|entry| entry.title.contains(needle))
            .map(|entry| entry.key());
        if let Some(key) = key {
            for name in names {
                s.set_label(&key, name, true);
            }
        }
    }
}

/// Two Sessions starred, the second one open.
fn starred(s: &mut App) {
    for needle in ["Retry billing client", "Fix flaky webhook"] {
        let key = s
            .catalog
            .entries()
            .find(|entry| entry.title.contains(needle))
            .map(|entry| entry.key());
        if let Some(key) = key {
            s.toggle_star(&key);
        }
    }
    open(s, "Fix flaky webhook");
}

/// Selects the first Session whose title contains `needle` and reads its
/// Transcript on this thread.
pub fn open(s: &mut App, needle: &str) {
    let Some(key) = s
        .catalog
        .entries()
        .find(|entry| entry.title.contains(needle))
        .map(|entry| entry.key())
    else {
        return;
    };
    s.select(key);
    s.read_selected_now();
}

pub fn example_answer(s: &mut App) {
    let Some(open) = s.open.as_mut() else {
        return;
    };
    let Some(transcript) = open.transcript.as_mut() else {
        return;
    };
    open.generation = 0;
    let transcript = std::sync::Arc::make_mut(transcript);
    transcript.turns.push(agent_history_lib::Turn {
        key: "question-example".into(),
        role: agent_history_lib::Role::User,
        timestamp_ms: None,
        model: None,
        parts: vec![agent_history_lib::Part::Answer {
            key: "answer-example".into(),
            question: "Can you wake the Linux machine for testing?".into(),
            answer: "I’ll wake it".into(),
        }],
    });
    open.blocks = crate::blocks::blocks(transcript);
}

fn expand_first(
    s: &mut App,
    matches: impl Fn(&BlockKind) -> bool,
) -> Option<(String, usize, usize)> {
    let open = s.open.as_ref()?;
    let block = open.blocks.iter().find(|block| matches(&block.kind))?;
    let index = match block.kind {
        BlockKind::SubAgent(index) => index,
        _ => 0,
    };
    let found = (block.key.clone(), block.turn, index);
    s.toggle_block(&found.0);
    Some(found)
}

fn steps(s: &mut App) {
    open(s, "Retry billing client");
    expand_first(
        s,
        |kind| matches!(kind, BlockKind::Steps(calls) if calls.len() > 1),
    );
}

fn subagent(s: &mut App) {
    open(s, "Retry billing client");
    let Some((_, turn, index)) = expand_first(s, |kind| matches!(kind, BlockKind::SubAgent(_)))
    else {
        return;
    };
    let history = s.workers.history.clone();
    let Some(open) = &mut s.open else { return };
    let call = open
        .transcript
        .as_ref()
        .and_then(|t| t.turns[turn].parts[index].as_tool_call())
        .cloned();
    if let Some(call) = call {
        let state = call
            .child
            .as_ref()
            .and_then(|child| history.child_locator(&open.meta, child))
            .and_then(|locator| history.get_transcript_for(&locator).ok())
            .map(|transcript| ChildState::Loaded(std::sync::Arc::new(transcript)))
            .unwrap_or(ChildState::Failed("Sub-agent not found".into()));
        open.children.insert(call.key.clone(), state);
    }
}

fn palette(s: &mut App) {
    s.open_palette();
    if let Some(palette) = &mut s.palette {
        palette.edit = rune::TextEdit::new("signature");
        palette.edit.focused = true;
    }
    s.update_palette();
    let history = s.workers.history.clone();
    let Ok(index) = SearchIndex::open_for(&history) else {
        return;
    };
    let mut sessions = history.list_sessions(None);
    sessions.extend(history.list_archived_sessions(None));
    if index.sync(&history, &sessions, |_| {}).is_ok() {
        s.index = IndexStatus::Ready;
        if let Ok(hits) = index.search("signature", 20) {
            s.apply_search_results("signature".into(), hits);
        }
    }
}

fn archive(s: &mut App) {
    s.set_scope(SessionScope::Archive);
    s.load_now();
}

fn find(s: &mut App) {
    open(s, "Retry billing client");
    s.open_find();
    if let Some(find) = &mut s.find {
        find.edit = rune::TextEdit::new("backoff");
    }
    s.refresh_find();
}

/// The demo history embedded with the stand-in model, as if semantic search
/// had been on for a while.
fn semantic_demo(s: &mut App) -> Option<SemanticIndex> {
    let history = s.workers.history.clone();
    let index = s.semantic_search.open_index().ok()?;
    let mut sessions = history.list_sessions(None);
    sessions.extend(history.list_archived_sessions(None));
    index
        .sync(
            &history,
            &sessions,
            &mut WordHashEmbedder,
            |_| {},
            &Default::default(),
        )
        .ok()?;
    s.semantic = SemanticView::Ready {
        sessions: index.stats().ok()?.sessions,
    };
    Some(index)
}

/// A search whose words only some sessions have all of: the rest are found
/// by meaning and tagged Similar.
fn semantic_search(s: &mut App) {
    const QUERY: &str = "flaky test";
    let Some(semantic_index) = semantic_demo(s) else {
        return;
    };
    s.open_palette();
    if let Some(palette) = &mut s.palette {
        palette.edit = rune::TextEdit::new(QUERY);
        palette.edit.focused = true;
    }
    s.update_palette();
    let history = s.workers.history.clone();
    let Ok(words) = SearchIndex::open_for(&history) else {
        return;
    };
    let mut sessions = history.list_sessions(None);
    sessions.extend(history.list_archived_sessions(None));
    if words.sync(&history, &sessions, |_| {}).is_err() {
        return;
    }
    s.index = IndexStatus::Ready;
    let meaning = Meaning {
        index: &semantic_index,
        embedder: &mut WordHashEmbedder,
    };
    if let Ok(hits) =
        semantic::hybrid::search(&words, Some(meaning), QUERY, SearchMode::Both, 20, None)
    {
        s.apply_search_results(QUERY.into(), hits);
    }
}

/// "Find similar sessions" on an open session.
fn similar(s: &mut App) {
    let Some(index) = semantic_demo(s) else {
        return;
    };
    open(s, "Fix flaky webhook");
    let Some(key) = s.selected.clone() else {
        return;
    };
    s.find_similar(&key);
    if let Ok(hits) = index.similar(key.harness, &key.id, 20) {
        s.apply_similar_results(key, semantic::hybrid::meaning_hits(hits));
    }
}
fn claude_widget(s: &mut App) {
    use agent_history_lib::{Part, Role, ToolCall, Transcript, Turn};
    open(s, "Retry billing client");
    let Some(open) = s.open.as_mut() else { return };
    let mut chart = ToolCall::new(
        "chart",
        "mcp__visualize__show_widget",
        serde_json::json!({
            "title":"retries_by_cause",
            "widget_code":r#"<svg width="100%" viewBox="0 0 680 168" role="img" xmlns="http://www.w3.org/2000/svg">
<title>Retries by cause</title><desc>Service unavailable 48, timeout 24, rate limit 12</desc>
<g class="c-blue"><rect x="176" y="18" width="432" height="28" rx="4" stroke-width="0.5"/>
<rect x="176" y="70" width="216" height="28" rx="4" stroke-width="0.5"/>
<rect x="176" y="122" width="108" height="28" rx="4" stroke-width="0.5"/></g>
<text class="th" x="160" y="32" text-anchor="end" dominant-baseline="central">Service unavailable</text>
<text class="th" x="160" y="84" text-anchor="end" dominant-baseline="central">Timeout</text>
<text class="th" x="160" y="136" text-anchor="end" dominant-baseline="central">Rate limit</text>
<text class="ts" x="618" y="32" dominant-baseline="central">48</text>
<text class="ts" x="402" y="84" dominant-baseline="central">24</text>
<text class="ts" x="294" y="136" dominant-baseline="central">12</text></svg>"#
        }),
    );
    chart.finish(Some("Added to the conversation.".into()), false);
    let mut transcript = Transcript::default();
    transcript.turns.push(Turn {
        key: "retry-breakdown".into(),
        role: Role::Assistant,
        model: Some("Claude".into()),
        timestamp_ms: Some(crate::DEMO_NOW_MS),
        parts: vec![
            Part::Text {
                key: "intro".into(),
                text: "I found 84 retries in the billing logs.".into(),
            },
            Part::ToolCall(chart),
            Part::Text {
                key: "summary".into(),
                text: "More than half came from HTTP 503 responses.".into(),
            },
        ],
    });
    open.generation = 0;
    open.set_transcript(transcript.into());
}

fn visual_reply(s: &mut App) {
    use agent_history_lib::{Part, Role, Transcript, Turn};
    open(s, "Fix flaky webhook");
    let Some(open) = s.open.as_mut() else {
        return;
    };
    let mut t = Transcript::default();
    for (role, body) in [
        (
            Role::User,
            "Show me the delivery path and compare test durations.",
        ),
        (
            Role::Assistant,
            r#"Each event is verified before it reaches the queue.

```mermaid
flowchart LR
Webhook --> Verify --> Queue --> Deliver
```

```visual
{"title":"Test duration · milliseconds","bars":[["Before",840],["Fixed clock",260],["Parallel",145]]}
```

The fixed clock removed the longest wait."#,
        ),
    ] {
        let key = format!("visual-{role:?}");
        t.turns.push(Turn {
            key: key.clone(),
            role,
            timestamp_ms: Some(crate::DEMO_NOW_MS),
            model: None,
            parts: vec![Part::Text {
                key,
                text: body.to_string(),
            }],
        });
    }
    open.generation = 0;
    open.blocks = crate::blocks::blocks(&t);
    open.transcript = Some(std::sync::Arc::new(t));
}

fn source_control(s: &mut App) {
    use crate::source::{Tab, Window};
    use interlinked_host::source::{git, review};
    open(s, "Retry billing client");
    let key = s.selected.clone().unwrap();
    let mut w = Window::new(
        Some(key.clone()),
        "~/code/billing".into(),
        s.choice(&key),
        Tab::Changes,
    );
    w.status = Some(git::Status {
        branch: "fix/retry-delay".into(),
        upstream: "origin/fix/retry-delay".into(),
        ahead: 1,
        remotes: vec!["origin".into()],
        changes: vec![
            git::Change {
                path: "src/retry.ts".into(),
                staged: ' ',
                unstaged: 'M',
                conflict: false,
            },
            git::Change {
                path: "tests/client.test.ts".into(),
                staged: 'M',
                unstaged: ' ',
                conflict: false,
            },
        ],
        ..Default::default()
    });
    w.patch="diff --git a/src/retry.ts b/src/retry.ts\n--- a/src/retry.ts\n+++ b/src/retry.ts\n@@ -8,4 +8,5 @@\n export function delay(attempt: number) {\n-  const wait = attempt * 100;\n+  const backoff = 100 * 2 ** attempt;\n+  const wait = Math.min(backoff, MAX_DELAY);\n   return wait;\n }\n".into();
    w.path = Some("src/retry.ts".into());
    w.source = Some(review::Diff::Unstaged);
    w.line = Some((
        "src/retry.ts:10".into(),
        "+  const wait = Math.min(backoff, MAX_DELAY);".into(),
    ));
    w.set(
        crate::source::Field::Comment,
        "Add a test for the maximum delay.",
    );
    s.panel = Some(crate::workspace::Panel::Source(Box::new(w)));
}
