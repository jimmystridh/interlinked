//! Golden screenshots of the demo history: every scene, light and dark.
//!
//! Renders with the app's own headless `--snap` and compares against
//! `tests/golden/*.png`. `RUNE_BLESS=1 cargo test -p interlinked --test
//! goldens` writes new goldens. macOS only: font smoothing differs elsewhere.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::process::Command;

/// A pixel differs when a channel moves by more than this.
const CHANNEL_TOLERANCE: u8 = 24;
/// A scene fails when more than this share of its pixels differ.
const PIXEL_TOLERANCE: f64 = 0.002;

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn snap(scene: &str, theme: &str, out: &Path) {
    let status = Command::new(env!("CARGO_BIN_EXE_interlinked"))
        .args([
            "--snap",
            out.to_str().unwrap(),
            "--scene",
            scene,
            "--settle",
            "--size",
            "1280x820",
        ])
        .args(["--scale", "1", "--theme", theme, "--demo"])
        .env("TZ", "UTC")
        .status()
        .expect("run interlinked");
    assert!(
        status.success(),
        "snapshot of {scene} ({theme}) failed: {status}"
    );
}

fn pixels(path: &Path) -> (u32, u32, Vec<u8>) {
    let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buffer).unwrap();
    buffer.truncate(info.buffer_size());
    let channels = info.color_type.samples();
    let rgba = buffer
        .chunks(channels)
        .flat_map(|px| [px[0], px[1 % channels], px[2 % channels], 255])
        .collect();
    (info.width, info.height, rgba)
}

/// The share of pixels that differ beyond the channel tolerance.
fn difference(a: &Path, b: &Path) -> f64 {
    if std::fs::read(a).unwrap() == std::fs::read(b).unwrap() {
        return 0.0;
    }
    let (wa, ha, pa) = pixels(a);
    let (wb, hb, pb) = pixels(b);
    if (wa, ha) != (wb, hb) {
        return 1.0;
    }
    let differing = pa
        .chunks(4)
        .zip(pb.chunks(4))
        .filter(|(x, y)| {
            x.iter()
                .zip(y.iter())
                .any(|(p, q)| p.abs_diff(*q) > CHANNEL_TOLERANCE)
        })
        .count();
    differing as f64 / (wa * ha) as f64
}

fn check_scene(scene: &str) {
    let bless = std::env::var_os("RUNE_BLESS").is_some();
    let out = tempfile::tempdir().unwrap();
    let mut failures = Vec::new();
    for theme in ["light", "dark"] {
        let name = format!("{scene}-{theme}.png");
        let actual = out.path().join(&name);
        snap(scene, theme, &actual);
        let golden = golden_dir().join(&name);
        if bless {
            std::fs::copy(&actual, &golden).unwrap();
            continue;
        }
        if !golden.exists() {
            failures.push(format!("{name}: no golden (run with RUNE_BLESS=1)"));
            continue;
        }
        let share = difference(&actual, &golden);
        if share > PIXEL_TOLERANCE {
            let kept =
                Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("golden-mismatch-{name}"));
            std::fs::copy(&actual, &kept).unwrap();
            failures.push(format!(
                "{name}: {:.2}% of pixels differ (actual at {})",
                share * 100.0,
                kept.display()
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "golden mismatches:\n{}",
        failures.join("\n")
    );
}

mod scenes_match_their_goldens {
    macro_rules! scene {
        ($name:ident, $scene:literal) => {
            #[test]
            fn $name() {
                super::check_scene($scene);
            }
        };
    }

    scene!(projects, "projects");
    scene!(boards, "boards");
    scene!(board_inspector, "board-inspector");
    scene!(board_inspector_side, "board-inspector-side");
    scene!(board_session, "board-session");
    scene!(board_session_card, "board-session-card");
    scene!(board_session_card_side, "board-session-card-side");
    scene!(board_new, "board-new");
    scene!(board_jira_link, "board-jira-link");
    scene!(board_jira_import, "board-jira-import");
    scene!(board_jira_card, "board-jira-card");
    scene!(board_capture, "board-capture");
    scene!(board_link_session, "board-link-session");
    scene!(command_palette, "command-palette");
    scene!(session_tabs, "session-tabs");
    scene!(recent, "recent");
    scene!(recent_working, "recent-working");
    scene!(recent_created, "recent-created");
    scene!(transcript, "transcript");
    scene!(steps, "steps");
    scene!(subagent, "subagent");
    scene!(mcp, "mcp");
    scene!(source_control, "source-control");
    scene!(code_review, "code-review");
    scene!(terminal, "terminal");
    scene!(split, "split");
    scene!(codex, "codex");
    scene!(session_in_use, "session-in-use");
    scene!(follow_up, "follow-up");
    scene!(suggested_prompt, "suggested-prompt");
    scene!(interrupted, "interrupted");
    scene!(worker_waiting, "worker-waiting");
    scene!(running_subagents, "running-subagents");
    scene!(worker_approval, "worker-approval");
    scene!(worker_reconnect, "worker-reconnect");
    scene!(streaming, "streaming");
    scene!(scratch, "scratch");
    scene!(new_session, "new-session");
    scene!(new_lab, "new-lab");
    scene!(permissions, "permissions");
    scene!(related, "related");
    scene!(manage, "manage");
    scene!(queue, "queue");
    scene!(accounts, "accounts");
    scene!(context, "context");
    scene!(plan, "plan");
    scene!(choices, "choices");
    scene!(team, "team");
    scene!(memory, "memory");
    scene!(commands, "commands");
    scene!(models, "models");
    scene!(visual_reply, "visual-reply");
    scene!(claude_widget, "claude-widget");
    scene!(goal, "goal");
    scene!(computers, "computers");
    scene!(move_computer, "move-computer");
    scene!(remote_session, "remote-session");
    scene!(jira, "jira");
    scene!(voice, "voice");
    scene!(activity, "activity");
    scene!(usage, "usage");
    scene!(handoff, "handoff");
    scene!(approval, "approval");
    scene!(saved_prompt, "saved-prompt");
    scene!(question, "question");
    scene!(needs_input, "needs-input");
    scene!(project_filter, "project-filter");
    scene!(snoozed, "snoozed");
    scene!(antigravity, "antigravity");
    scene!(palette, "palette");
    scene!(settings, "settings");
    scene!(disk_access, "disk-access");
    scene!(phones, "phones");
    scene!(remote_pairing, "remote-pairing");
    scene!(shortcuts, "shortcuts");
    scene!(archive, "archive");
    scene!(find, "find");
    scene!(starred, "starred");
    scene!(labels, "labels");
    scene!(label_filter, "label-filter");
    scene!(label_picker, "label-picker");
    scene!(label_settings, "label-settings");
    scene!(label_search, "label-search");
    scene!(semantic_offer, "semantic-offer");
    scene!(semantic_search, "semantic-search");
    scene!(similar, "similar");
}
