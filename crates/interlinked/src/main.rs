//! Interlinked continues existing coding sessions on macOS.
//!
//! `--demo` opens a generated fixture history instead of yours, at a fixed
//! clock, which is what the golden snapshots render.

// Each milestone records only its first occurrence, without Session content.
macro_rules! startup_trace {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            if std::env::var_os("INTERLINKED_TRACE_STARTUP").is_some() {
                eprintln!($($arg)*);
            }
        });
    }};
}

mod actions;
mod background;
mod blocks;
mod boards;
mod browser;
mod catalog;
mod code_review;
mod compose;
mod computers;
mod context;
mod conversation;
mod dashboard;
#[cfg(target_os = "macos")]
mod disk_access;
mod followup;
mod goal;
mod groups;
mod handoff;
mod ideas;
mod interruption;
mod jira;
mod lab;
mod labeling;
mod links;
mod mcp;
mod models;
mod native;
mod plan;
mod presence;
mod providers;
mod questions;
mod remote;
mod rewind;
use interlinked_host::runner;
mod pr_watch;
mod quick;
mod scenes;
mod scratch;
mod semantic;
mod service;
#[path = "terminal/shell.rs"]
mod shell;
mod shortcuts;
mod snooze;
mod source;
mod state;
mod status_menu;
mod team;
#[cfg(target_os = "macos")]
mod terminal;
#[cfg(target_os = "macos")]
mod update;
mod view;
mod visual;
mod workers;
mod workspace;

use std::time::Duration;

use agent_history_lib::fixtures::build_fixture_home;
use agent_history_lib::HistoryRoots;
use rune::{AppSpec, Chrome, Key, KeyEvent, Tx};

use crate::state::App;

/// 2026-03-12 15:00 UTC: the demo's "now", so relative times never drift.
pub const DEMO_NOW_MS: i64 = 1_773_327_600_000;

fn is_demo() -> bool {
    rune::extra_args().iter().any(|arg| arg == "--demo")
        || std::env::var_os("INTERLINKED_DEMO").is_some()
        || std::env::var_os("META_HARNESS_DEMO").is_some()
}

/// Headless tooling runs render once from synchronously loaded data.
fn is_headless_tooling() -> bool {
    std::env::args().any(|arg| {
        matches!(
            arg.as_str(),
            "--snap" | "--tree" | "--script" | "--list-scenes"
        )
    })
}

fn init() -> App {
    if is_demo() {
        demo_app(!is_headless_tooling())
    } else if is_headless_tooling() {
        let mut app = App::new(HistoryRoots::discover(), None, None, false);
        app.workers.follow = false;
        app.load_now();
        app
    } else {
        App::new(HistoryRoots::discover(), None, None, true)
    }
}

pub fn demo_app(background: bool) -> App {
    let dir = tempfile::tempdir().expect("create demo home");
    let roots = build_fixture_home(dir.path(), DEMO_NOW_MS).expect("build demo history");
    let mut app = App::new(roots, Some(dir), Some(DEMO_NOW_MS), background);
    app.load_now();
    if background {
        app.seed_demo_boards();
    }
    app
}

fn setup(s: &mut App, waker: rune::Waker) {
    startup_trace!("Window ready");
    s.workers.set_waker(waker);
    s.setup_native();
    s.restore_computers();
    s.start_remote();
}

fn poll(s: &mut App, clock: f64, tx: &mut Tx) -> bool {
    let changed = s.drain();
    status_menu::poll(s, tx);
    s.poll_system_links(tx);
    if let Some(row) = s.reveal_row.take() {
        tx.scroll_into_view(row);
    }
    let active = s.open.as_ref().is_some_and(|open| {
        s.running(&open.key) || view::progress::external_activity(s, open).is_some()
    });
    let clock_changed = active && clock.floor() != s.clock.floor();
    if active {
        tx.wake_after(Duration::from_secs(1));
    }
    if let Some(delay) = s.poll_new_folder() {
        tx.wake_after(delay);
    }
    let ticked = s.tick(clock) | s.poll_scratch(tx);
    if s.poll_source(clock) || s.watches.active {
        tx.wake_after(Duration::from_secs(5));
    }
    if let Some(delay) = s.poll_card_autosave(clock) {
        tx.wake_after(delay);
    }
    if let Some(delay) = s.poll_blocker(clock) {
        tx.wake_after(delay);
    }
    if s.catalog.needs_resort() || !s.toasts.is_empty() {
        tx.wake_after(Duration::from_millis(500));
    }
    if let Some(ms) = s.snoozes.next_wake() {
        tx.wake_after(Duration::from_millis(
            (ms - s.now_ms()).clamp(1, 60_000) as u64
        ));
    }
    changed || ticked || clock_changed
}

fn on_key(s: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    // Option can turn a shortcut letter into a layout-specific symbol.
    let normalized;
    let event = if (event.mods.cmd || event.mods.ctrl)
        && matches!(event.key, Key::Text(_) | Key::Command(_))
    {
        if let Some(ch) = tx.key_base().filter(|ch| ch.is_ascii_graphic()) {
            normalized = KeyEvent {
                key: Key::Command(ch.to_ascii_lowercase()),
                mods: event.mods,
            };
            &normalized
        } else {
            event
        }
    } else {
        event
    };
    if matches!(s.dialog, Some(crate::state::Dialog::Shortcuts)) {
        if let Some(cmd) = s.shortcuts.recording {
            s.record_key(cmd, event);
            return true;
        }
    }
    let command = s.shortcuts.command_for(event);
    if s.project_picker.is_some() {
        if event.key == Key::Escape {
            s.project_picker = None;
            return true;
        }
        return false;
    }
    if s.boards.dialog_open() && !s.jira_covers_board_dialog() {
        return s.handle_board_key(event, tx);
    }
    if s.commands.is_some() {
        if event.key == Key::Escape || command == Some(shortcuts::Command::Commands) {
            s.commands = None;
            return true;
        }
        return false;
    }
    if s.panel.is_some() && s.models.picker.is_none() {
        if event.key == Key::Escape {
            if s.source_window().is_some() {
                s.close_source();
                return true;
            }
            s.close_workspace_panel();
            return true;
        }
        return false;
    }
    if s.models.picker.is_some() {
        if event.key == Key::Escape || command == Some(shortcuts::Command::Models) {
            s.models.picker = None;
            return true;
        }
        return false;
    }
    if s.dialog.is_none()
        && s.palette.is_none()
        && s.label_picker.is_none()
        && !terminal_focused(tx)
        && ((event.key == Key::Escape && s.handle_board_key(event, tx))
            || (!tx.text_focused() && s.close_card_on_cmd_return(event)))
    {
        return true;
    }
    if command == Some(shortcuts::Command::Steer)
        && !s
            .selected
            .as_ref()
            .and_then(|k| s.composers.get(k))
            .is_some_and(|c| c.draft.focused)
    {
        return false;
    }
    if s.dialog.is_none() && s.palette.is_none() && s.label_picker.is_none() && s.tabs.len() > 1 {
        if let Some(i) = shortcuts::tab_number(event).filter(|i| *i < s.tabs.len()) {
            s.switch_tab(i, tx);
            return true;
        }
    }
    if let Some(command) = command.filter(|&command| {
        let modified = event.mods.cmd || event.mods.ctrl;
        (modified
            && command != shortcuts::Command::Undo
            && event.key != Key::Backspace
            && s.dialog.is_none()
            && s.palette.is_none()
            && s.label_picker.is_none())
            || (shortcuts::works_anywhere(command) && !matches!(event.key, Key::Text(_)))
    }) {
        return shortcuts::run(s, command, tx);
    }
    if tx.text_focused() || s.palette.is_some() || s.dialog.is_some() || s.label_picker.is_some() {
        return false;
    }
    if s.boards.active_board.is_some() && s.handle_board_key(event, tx) {
        return true;
    }
    if let Some(command) = command {
        return shortcuts::run(s, command, tx);
    }
    let forward = match &event.key {
        Key::Down => true,
        Key::Up => false,
        Key::Text(text) if text == "j" && !event.mods.cmd => true,
        Key::Text(text) if text == "k" && !event.mods.cmd => false,
        _ => return false,
    };
    s.touch_sidebar(tx.t());
    if let Some(key) = s.select_neighbour(forward) {
        tx.scroll_into_view(key.row_key());
    }
    true
}

#[cfg(target_os = "macos")]
fn terminal_focused(tx: &Tx) -> bool {
    tx.focus_within(terminal::SCREEN)
}

#[cfg(not(target_os = "macos"))]
fn terminal_focused(_: &Tx) -> bool {
    false
}

fn spec(init: fn() -> App) -> AppSpec<App> {
    AppSpec {
        min_size: Some((720.0, 480.0)),
        scenes: scenes::SCENES,
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::new("Interlinked", (1280.0, 820.0), init, view::view)
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--browser-mcp") {
        if let Err(e) = interlinked_host::browser::stdio() {
            eprintln!("{e:#}");
            std::process::exit(1)
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("--mcp") {
        if let Err(e) = remote::external::stdio() {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(result) = background::command() {
        if let Err(e) = result {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
        return;
    }
    let _desktop = if !is_headless_tooling()
        && !std::env::args().any(|a| a == "--demo")
        && std::env::var_os("INTERLINKED_DEMO").is_none()
        && std::env::var_os("META_HARNESS_DEMO").is_none()
    {
        match background::foreground() {
            Ok(lock) => Some(lock),
            Err(e) => {
                eprintln!("{e:#}");
                return;
            }
        }
    } else {
        None
    };
    if let Err(error) = rune::set_app_icon(include_bytes!("../assets/AppIcon.icns").as_slice()) {
        eprintln!("Could not set the Dock icon: {error}");
    }
    let chrome = Chrome {
        full_size_content: true,
        traffic_lights: Some((16.0, 25.0)),
        drag_regions: true,
    };
    let app = rune::App::new(spec(init));
    #[cfg(target_os = "macos")]
    let app = if _desktop.is_some() {
        update::with_menu(app)
    } else {
        app
    };
    app.chrome(chrome)
        .keep_running()
        .on_ready(native::ready)
        .on_close_request(service::close)
        .run();
    if _desktop.is_some() {
        runner::shutdown_local();
        #[cfg(target_os = "macos")]
        update::apply_staged_on_quit();
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::time::{Duration, Instant};

    use serde_json::json;

    use super::*;

    fn retry_session() -> App {
        let mut app = demo_app(false);
        scenes::open(&mut app, "Retry billing client");
        lengthen_transcript(&mut app);
        app
    }

    fn frames(rt: &mut rune::Runtime<App>, count: usize) {
        for _ in 0..count {
            rt.frame(1.0 / 60.0);
        }
    }

    fn block_keys(app: &App) -> Vec<String> {
        app.open
            .as_ref()
            .map(|open| open.blocks.iter().map(|b| b.key.clone()).collect())
            .unwrap_or_default()
    }

    pub(super) fn lengthen_transcript(app: &mut App) {
        for i in 0..18 {
            append_reply(app, &format!("Additional paragraph {i} for scrolling"));
        }
        // The original tail may still deliver a shorter snapshot after the fixture grows.
        let open = app.open.as_mut().expect("a session is open");
        open.generation = app.workers.open(false, open.meta.locator(), None);
        app.read_selected_now();
    }

    fn append_reply(app: &App, text: &str) {
        let open = app.open.as_ref().expect("a session is open");
        let line = json!({
            "type": "assistant",
            "uuid": format!("live-{text}"),
            "sessionId": open.meta.id,
            "timestamp": "2026-03-12T14:59:00Z",
            "message": {"id": format!("msg-live-{text}"), "role": "assistant", "content": [{"type": "text", "text": text}]},
        });
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&open.meta.file)
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }

    /// Waits for the tail worker to deliver the append, as `poll` would apply it.
    fn wait_for_blocks(rt: &mut rune::Runtime<App>, more_than: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while rt.state.open.as_ref().map_or(0, |open| open.blocks.len()) <= more_than {
            assert!(
                Instant::now() < deadline,
                "the tail worker never delivered the append"
            );
            std::thread::sleep(Duration::from_millis(50));
            rt.update(|s, _| {
                s.drain();
            });
        }
        frames(rt, 40);
    }

    #[cfg(unix)]
    #[test]
    fn startup_displays_the_transcript_and_indexes_while_a_git_read_is_blocked() {
        fn start() -> App {
            let home = tempfile::tempdir().unwrap();
            let roots = HistoryRoots::under_home(home.path());
            let worktree = home.path().join("checkout");
            let private = home.path().join("repo/.git/worktrees/checkout");
            std::fs::create_dir_all(&worktree).unwrap();
            std::fs::create_dir_all(&private).unwrap();
            std::fs::write(
                worktree.join(".git"),
                format!("gitdir: {}", private.display()),
            )
            .unwrap();
            assert!(std::process::Command::new("mkfifo")
                .arg(private.join("commondir"))
                .status()
                .unwrap()
                .success());
            let project = roots.claude_projects.join("checkout");
            std::fs::create_dir_all(&project).unwrap();
            let line = json!({
                "type":"user","uuid":"one","sessionId":"example","cwd":worktree,
                "timestamp":"2026-03-12T14:59:00Z",
                "message":{"role":"user","content":"Check startup"}
            });
            std::fs::write(project.join("example.jsonl"), format!("{line}\n")).unwrap();
            App::new(roots, Some(home), Some(DEMO_NOW_MS), true)
        }
        let mut rt =
            rune::App::new(spec(start)).headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            rt.update(|app, _| {
                app.drain();
            });
            if !block_keys(&rt.state).is_empty()
                && matches!(rt.state.index, state::IndexStatus::Ready)
            {
                break;
            }
            assert!(Instant::now() < deadline, "loading waited for Git metadata");
            std::thread::sleep(Duration::from_millis(25));
        }
        frames(&mut rt, 10);
        let key = rt.state.selected.clone().unwrap();
        let scroll = format!("transcript-scroll/{}", key.row_key());
        assert!(rt.scroll_offset_f64(&scroll).is_some());
        let root = rt.state.demo.as_ref().unwrap().path().to_path_buf();
        assert_eq!(
            rt.state.selected_entry().unwrap().project.path(),
            Some(root.join("checkout").as_path())
        );

        let fifo = root.join("repo/.git/worktrees/checkout/commondir");
        let mut release = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(fifo)
            .unwrap();
        release.write_all(b"../..\n").unwrap();
        drop(release);
        let repo = root.join("repo").canonicalize().unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while rt.state.selected_entry().unwrap().project.path() != Some(&repo) {
            assert!(
                Instant::now() < deadline,
                "late Git lookup did not regroup the session"
            );
            std::thread::sleep(Duration::from_millis(50));
            rt.update(|app, _| {
                app.drain();
            });
        }
        assert_eq!(rt.state.selected.as_ref(), Some(&key));
        assert!(!block_keys(&rt.state).is_empty());
    }

    #[test]
    fn switching_panes_keeps_both_scroll_views_and_inactive_live_updates() {
        let mut rt = rune::App::new(spec(retry_session))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        frames(&mut rt, 10);
        let first = rt.state.selected.clone().unwrap();
        let scroll = format!("transcript-scroll/{}", first.row_key());
        let keys = |c, shift| KeyEvent {
            key: Key::Command(c),
            mods: rune::Mods {
                cmd: true,
                shift,
                ..Default::default()
            },
        };
        rt.key(keys('\\', false));
        frames(&mut rt, 20);
        assert!(rt.state.split.other.is_some());
        rt.update(|s, _| crate::scenes::open(s, "Fix flaky webhook"));
        frames(&mut rt, 30);
        let other = rt.state.selected.clone().unwrap();
        let other_scroll = format!("transcript-scroll/{}", other.row_key());
        assert_ne!(other, first);
        assert!(rt.scroll_max_f64(&scroll).unwrap().1 > 100.);
        assert!(rt.scroll_max_f64(&other_scroll).is_some());
        rt.key(keys('j', true));
        frames(&mut rt, 20);
        assert_eq!(rt.state.selected.as_ref(), Some(&first));
        rt.scroll_to_top();
        frames(&mut rt, 90);
        let offset = rt.scroll_offset_f64(&scroll).unwrap();
        let count = block_keys(&rt.state).len();
        rt.key(keys('j', true));
        frames(&mut rt, 30);
        assert_eq!(rt.scroll_offset_f64(&scroll).unwrap(), offset);
        assert_eq!(rt.state.selected.as_ref(), Some(&other));
        rt.update(|s, _| {
            s.focus_other();
            append_reply(s, "Inactive update");
            s.focus_other();
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while rt.state.split.other.as_ref().unwrap().blocks.len() <= count {
            assert!(Instant::now() < deadline, "inactive pane stopped following");
            std::thread::sleep(Duration::from_millis(50));
            rt.update(|s, _| {
                s.drain();
            });
        }
        frames(&mut rt, 30);
        assert_eq!(rt.state.selected.as_ref(), Some(&other));
        rt.key(keys('\\', true));
        frames(&mut rt, 30);
        assert!(rt.state.split.stacked);
        assert!(rt.scroll_max_f64(&other_scroll).is_some());
    }

    #[test]
    fn a_live_append_adds_rows_without_moving_the_ones_being_read() {
        let mut rt = rune::App::new(spec(retry_session))
            .headless_runtime((1280.0, 820.0), rune::Env::new(true, 1.0));
        frames(&mut rt, 40);
        let scroll = format!(
            "transcript-scroll/{}",
            rt.state.open.as_ref().unwrap().key.row_key()
        );
        assert_eq!(
            rt.scroll_at_bottom(&scroll),
            Some(true),
            "a session opens at its latest turn"
        );

        rt.scroll_to_top();
        frames(&mut rt, 90);
        let before = block_keys(&rt.state);
        let top = before[0].clone();
        let offset = rt.scroll_offset_f64(&scroll).unwrap();
        assert!(
            rt.scroll_max_f64(&scroll).unwrap().1 > 100.0,
            "the transcript is taller than the window"
        );
        assert_eq!(
            rt.scroll_at_bottom(&scroll),
            Some(false),
            "the reader scrolled up"
        );
        let top_at = rt.presented(&top).expect("the first row is on screen").0;

        append_reply(&rt.state, "Follow-up one");
        wait_for_blocks(&mut rt, before.len());

        let after = block_keys(&rt.state);
        assert_eq!(
            &after[..before.len()],
            &before[..],
            "existing rows keep their keys"
        );
        assert_eq!(after.len(), before.len() + 1);
        assert_eq!(
            rt.scroll_offset_f64(&scroll).unwrap(),
            offset,
            "the reader's position holds"
        );
        assert_eq!(
            rt.presented(&top).unwrap().0,
            top_at,
            "the row being read does not move"
        );
    }

    fn palette_hits_for(query: &str, tool_output: bool) -> Vec<(String, Option<String>)> {
        let mut rt = rune::App::new(spec(|| demo_app(false)))
            .headless_runtime((1280.0, 820.0), rune::Env::new(true, 1.0));
        let query = query.to_string();
        rt.update(move |s, _| {
            s.workers.spawn_search();
            s.search_tool_output = tool_output;
            s.open_palette();
            s.palette.as_mut().unwrap().edit = rune::TextEdit::new(query);
            s.update_palette();
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            rt.update(|s, _| {
                s.drain();
            });
            let palette = rt.state.palette.as_ref().unwrap();
            let finished = match palette.scanned {
                Some((scanned, total)) => scanned == total,
                None => !tool_output && palette.answered == palette.edit.text,
            };
            if finished {
                break;
            }
            assert!(Instant::now() < deadline, "the search never finished");
            std::thread::sleep(Duration::from_millis(20));
        }
        let app = &rt.state;
        app.palette
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .map(|hit| {
                (
                    app.catalog.get(&hit.key).unwrap().title.clone(),
                    hit.snippet.as_ref().map(|(text, _)| text.clone()),
                )
            })
            .collect()
    }

    #[test]
    fn tool_output_is_searched_only_when_turned_on() {
        assert!(
            palette_hits_for("signature_roundtrip", false).is_empty(),
            "the index leaves tool output out"
        );

        let hits = palette_hits_for("signature_roundtrip", true);

        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].0, "Fix flaky webhook signature test");
        let snippet = hits[0].1.as_deref().unwrap();
        assert!(
            snippet.starts_with("Tool output · ") && snippet.contains("signature_roundtrip"),
            "{snippet}"
        );
    }

    #[test]
    fn a_live_append_is_followed_when_reading_the_latest_turn() {
        let mut rt = rune::App::new(spec(retry_session))
            .headless_runtime((1280.0, 820.0), rune::Env::new(true, 1.0));
        frames(&mut rt, 40);
        let scroll = format!(
            "transcript-scroll/{}",
            rt.state.open.as_ref().unwrap().key.row_key()
        );
        let before = block_keys(&rt.state).len();

        append_reply(&rt.state, "Follow-up two");
        wait_for_blocks(&mut rt, before);

        assert_eq!(
            rt.scroll_at_bottom(&scroll),
            Some(true),
            "the view follows the new turn"
        );
    }
}
