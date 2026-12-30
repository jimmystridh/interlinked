use super::*;
use crate::{Harness, HistoryRoots};
use tempfile::TempDir;

struct Home {
    _home: TempDir,
    history: AgentHistory,
    record: PathBuf,
    live: PathBuf,
    old: PathBuf,
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

const TRANSCRIPT: &str = r#"{"type":"user","sessionId":"chat","cwd":"/repo","message":{"role":"user","content":"Hello"}}"#;

impl Home {
    fn new(legacy: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        let roots = HistoryRoots::under_home(home.path());
        let live = roots.claude_projects.join("-repo/chat.jsonl");
        let old = archive_root_dir(&roots.claude_projects).join("-repo/chat.jsonl");
        let source = if legacy { &old } else { &live };
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(source, TRANSCRIPT).unwrap();
        let history = AgentHistory::with_roots(roots);
        let record = history
            .claude_desktop()
            .code_dir()
            .join("account/org/local_chat.json");
        fs::create_dir_all(record.parent().unwrap()).unwrap();
        fs::write(&record, r#"{"recordKind":"ccd","sessionId":"local_chat","cliSessionId":"chat","isArchived":false,"nested":{"exact":1.2300000000000000000123},"title":"Important"}"#).unwrap();
        Self {
            _home: home,
            history,
            record,
            live,
            old,
        }
    }

    fn backups(&self) -> PathBuf {
        self.history.data_dir().join("backups/claude/chat")
    }

    fn detached(&self) {
        let record = json!({
            "sessionId":"local_chat", "isArchived":false, "fromCliTranscript":true,
            "cwd":"/repo", "lastAssistantCliSessionId":"chat",
            "givenUpCliSessionIds":["chat"], "cliSessionIdsLeftSinceAnswer":["chat"],
            "priorCliSessionLeftAt":{"chat":123},
            "priorErrorMark":{"category":"cli_resume_not_found"}
        });
        fs::write(&self.record, record.to_string()).unwrap();
    }
}

#[test]
fn native_archive_round_trips_without_rewriting_the_transcript() {
    let home = Home::new(false);
    let history = &home.history;
    let original = fs::read(&home.record).unwrap();
    let live = history.find_by_id("chat").unwrap();
    history.archive(&live).unwrap();
    let archived = read(&home.record);
    assert_eq!(archived["isArchived"], true);
    assert!(archived["archiveSetAtMs"].is_i64());
    assert_eq!(archived["title"], "Important");
    let text = fs::read_to_string(&home.record).unwrap();
    assert!(text.starts_with(r#"{"recordKind":"ccd","#));
    assert!(text.contains("1.2300000000000000000123"));
    assert!(!home.old.exists());
    let backup = fs::read_dir(home.backups())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(fs::read(backup.join("record.json")).unwrap(), original);
    assert!(!backup.join("transcript.jsonl").exists());
    assert!(history.archive(&live).is_err());
    let meta = history.find_archived_by_id("chat").unwrap();
    assert_eq!(history.unarchive(&meta).unwrap().file, home.live);
    let restored = read(&home.record);
    assert_eq!(restored["isArchived"], false);
    assert_eq!(restored["autoArchiveExempt"], true);
    assert_eq!(restored["unarchivedCliSessionId"], "chat");
    assert_eq!(restored["cliMarkClearedAtMs"], restored["archiveSetAtMs"]);
    assert_eq!(fs::read_to_string(home.live).unwrap(), TRANSCRIPT);
}

#[test]
fn a_terminal_mark_on_a_code_tab_session_is_cleared_on_restore() {
    let home = Home::new(false);
    let mut data = read(&home.record);
    data["archivedInTerminalAtMs"] = 100.into();
    fs::write(&home.record, data.to_string()).unwrap();
    let dir = home.live.with_extension("");
    fs::create_dir(&dir).unwrap();
    let marker = dir.join("archived.json");
    fs::write(
        &marker,
        r#"{"archived":true,"at":"2026-01-02T03:04:05.000Z","by":"cli"}"#,
    )
    .unwrap();
    let meta = home.history.find_archived_by_id("chat").unwrap();
    home.history.unarchive(&meta).unwrap();
    assert!(read(&home.record).get("archivedInTerminalAtMs").is_none());
    assert_eq!(read(&marker)["archived"], false);
    let meta = home.history.find_by_id("chat").unwrap();
    home.history.archive(&meta).unwrap();
    assert_eq!(read(&marker)["archived"], true);
}

#[test]
fn migration_previews_backs_up_and_moves_terminal_and_code_tab_transcripts_once() {
    let home = Home::new(true);
    let terminal = home.old.with_file_name("terminal.jsonl");
    fs::write(&terminal, TRANSCRIPT.replace("chat", "terminal")).unwrap();
    let mut record = read(&home.record);
    record["transcriptUnavailable"] = true.into();
    let original = record.to_string();
    fs::write(&home.record, &original).unwrap();
    let history = &home.history;
    assert_eq!(
        history.migrate_claude_archives(false).unwrap(),
        ["chat", "terminal"]
    );
    assert!(!home.backups().exists() && !home.live.exists());
    assert_eq!(fs::read_to_string(&home.record).unwrap(), original);
    assert_eq!(
        history.migrate_claude_archives(true).unwrap(),
        ["chat", "terminal"]
    );
    assert!(history.migrate_claude_archives(true).unwrap().is_empty());
    assert!(!home.old.exists() && !terminal.exists());
    assert!(terminal_archived(
        &home.live.with_file_name("terminal.jsonl")
    ));
    assert_eq!(fs::read_to_string(&home.live).unwrap(), TRANSCRIPT);
    let backup = fs::read_dir(home.backups())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(
        fs::read_to_string(backup.join("record.json")).unwrap(),
        original
    );
    assert_eq!(
        fs::read_to_string(backup.join("transcript.jsonl")).unwrap(),
        TRANSCRIPT
    );
    assert!(read(&home.record).get("transcriptUnavailable").is_none());
    assert!(history.list_sessions(Some(Harness::Claude)).is_empty());
    assert_eq!(
        history.list_archived_sessions(Some(Harness::Claude)).len(),
        2
    );
    let archived = history.find_archived_by_id("terminal").unwrap();
    let restored = history.unarchive(&archived).unwrap();
    assert!(!terminal.exists() && restored.file.exists());
    assert_eq!(
        history
            .archive(&history.find_by_id("terminal").unwrap())
            .unwrap()
            .file,
        restored.file
    );
}

#[test]
fn migration_repairs_only_a_proven_missing_resume_link() {
    let home = Home::new(true);
    home.detached();
    let mut other = read(&home.record);
    other["givenUpCliSessionIds"] = json!(["chat", "other"]);
    assert!(lost_link(&other).is_none());
    fs::write(&home.old, TRANSCRIPT.replace("chat", "other")).unwrap();
    assert!(home.history.migrate_claude_archives(true).is_err());
    assert!(home.old.exists() && !home.backups().exists());
    fs::write(&home.old, TRANSCRIPT).unwrap();
    assert_eq!(
        home.history.migrate_claude_archives(true).unwrap(),
        ["chat"]
    );
    let record = read(&home.record);
    assert_eq!(record["cliSessionId"], "chat");
    assert_eq!(record["isArchived"], true);
    assert!(record.get("givenUpCliSessionIds").is_none());
    assert!(record.get("priorErrorMark").is_none());
    assert_eq!(
        home.history.find_archived_by_id("chat").unwrap().kind,
        SessionKind::ClaudeDesktop
    );
}

#[test]
fn existing_native_state_survives_migration_and_legacy_restore_clears_it() {
    for migrate in [false, true] {
        let home = Home::new(true);
        let mut record = read(&home.record);
        record["isArchived"] = true.into();
        record["archiveSetAtMs"] = 42.into();
        fs::write(&home.record, record.to_string()).unwrap();
        if migrate {
            home.history.migrate_claude_archives(true).unwrap();
            assert_eq!(read(&home.record)["archiveSetAtMs"], 42);
            assert!(home.history.find_by_id("chat").is_none());
        }
        let archived = home.history.find_archived_by_id("chat").unwrap();
        home.history.unarchive(&archived).unwrap();
        assert!(home.history.find_by_id("chat").is_some());
        assert_eq!(read(&home.record)["isArchived"], false);
        assert!(home.live.exists() && !home.old.exists());
    }
}

#[test]
fn refuses_ambiguous_stale_changed_and_open_desktop_records() {
    let home = Home::new(false);
    let history = &home.history;
    let meta = history.find_by_id("chat").unwrap();
    let lock = File::create(history.claude_desktop().root().join("running-app.lock")).unwrap();
    lock.lock().unwrap();
    assert!(matches!(
        history.archive(&meta),
        Err(HistoryError::Unsupported(_))
    ));
    drop(lock);
    let duplicate = home.record.with_file_name("local_other.json");
    fs::copy(&home.record, &duplicate).unwrap();
    assert!(history.archive(&meta).is_err());
    fs::remove_file(duplicate).unwrap();
    let change = NativeArchive::plan(
        history,
        &meta,
        std::slice::from_ref(&home.record),
        true,
        false,
    )
    .unwrap();
    let mut invalid = read(&home.record);
    invalid["isArchived"] = "yes".into();
    fs::write(&home.record, invalid.to_string()).unwrap();
    assert!(change.apply().is_err());
    assert_eq!(read(&home.record), invalid);
    assert!(history.archive(&meta).is_err());
    fs::remove_file(&home.record).unwrap();
    assert!(history.archive(&meta).is_err());
    assert!(home.live.exists() && !home.old.exists());
}

#[test]
fn a_destination_collision_rolls_back_the_record_and_preserves_both_files() {
    let home = Home::new(true);
    let original = fs::read(&home.record).unwrap();
    let meta = home.history.find_archived_by_id("chat").unwrap();
    let change = NativeArchive::plan(
        &home.history,
        &meta,
        std::slice::from_ref(&home.record),
        true,
        false,
    )
    .unwrap();
    fs::create_dir_all(home.live.parent().unwrap()).unwrap();
    fs::write(&home.live, "different").unwrap();
    assert!(home.history.migrate_claude_archives(true).is_err());
    assert!(change.apply().is_err());
    assert_eq!(fs::read_to_string(&home.live).unwrap(), "different");
    assert_eq!(fs::read_to_string(&home.old).unwrap(), TRANSCRIPT);
    assert_eq!(fs::read(&home.record).unwrap(), original);
}

#[test]
fn terminal_archive_and_restore_only_change_the_native_marker() {
    let home = Home::new(false);
    fs::remove_file(&home.record).unwrap();
    let history = &home.history;
    let live = history.find_by_id("chat").unwrap();
    let dir = home.live.with_extension("");
    let marker = dir.join("archived.json");
    assert_eq!(history.archive(&live).unwrap().file, home.live);
    let mark = read(&marker);
    assert_eq!(mark["archived"], true);
    assert_eq!(mark["by"], "cli");
    let at = mark["at"].as_str().unwrap();
    assert!(at.ends_with('Z') && chrono::DateTime::parse_from_rfc3339(at).is_ok());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            marker.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    }
    assert!(history.archive(&live).is_err());
    assert!(history.find_by_id("chat").is_none());
    let archived = history.find_archived_by_id("chat").unwrap();
    assert_eq!(history.unarchive(&archived).unwrap().file, home.live);
    assert!(history.find_by_id("chat").is_some());
    assert!(history.find_archived_by_id("chat").is_none());
    assert_eq!(read(&marker)["archived"], false);
    assert_eq!(read(&marker)["by"], "cli");
    let backup = fs::read_dir(home.backups())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(read(&backup.join("archived.json")), mark);
    assert!(!backup.join("transcript.jsonl").exists());
    assert!(!home.old.exists());
    assert_eq!(fs::read_to_string(home.live).unwrap(), TRANSCRIPT);
}

#[test]
fn restoring_a_legacy_terminal_session_sets_a_native_restore_marker() {
    let home = Home::new(true);
    fs::remove_file(&home.record).unwrap();
    let archived = home.history.find_archived_by_id("chat").unwrap();
    home.history.unarchive(&archived).unwrap();
    assert_eq!(
        read(&home.live.with_extension("").join("archived.json"))["archived"],
        false
    );
    assert_eq!(fs::read_to_string(&home.live).unwrap(), TRANSCRIPT);
    assert!(!home.old.exists());
    assert!(home.history.find_by_id("chat").is_some());
}

#[test]
fn migration_checks_every_file_and_preserves_sessions_with_only_metadata() {
    let home = Home::new(true);
    fs::remove_file(&home.record).unwrap();
    let stub = home.old.with_file_name("stub.jsonl");
    fs::write(&stub, r#"{"type":"unknown"}"#).unwrap();
    assert!(home.history.migrate_claude_archives(true).is_err());
    assert!(home.old.exists() && !home.live.exists() && !home.backups().exists());
    let queue = r#"{"type":"queue-operation","operation":"enqueue"}"#;
    fs::write(&stub, queue).unwrap();
    let ids = home.history.migrate_claude_archives(true).unwrap();
    assert_eq!(ids, ["chat", "stub"]);
    let target = home.live.with_file_name("stub.jsonl");
    assert!(terminal_archived(&target));
    assert_eq!(fs::read_to_string(target).unwrap(), queue);
}

#[test]
fn joining_is_opt_in_and_only_for_the_same_terminal_project() {
    let home = Home::new(true);
    let history = &home.history;
    let source = TRANSCRIPT.replace(r#""type":"user""#, r#""type":"user","uuid":"first""#);
    fs::write(&home.old, &source).unwrap();
    let later = r#"{"sessionId":"chat","type":"assistant","uuid":"second","parentUuid":"first"}"#;
    fs::create_dir_all(home.live.parent().unwrap()).unwrap();
    fs::write(&home.live, later).unwrap();
    assert!(history
        .migrate_claude_archives_with_options(true, true)
        .is_err());
    fs::remove_file(&home.record).unwrap();
    assert!(history.migrate_claude_archives(true).is_err());
    let other = history.claude_projects_dir().join("-other/chat.jsonl");
    fs::create_dir_all(other.parent().unwrap()).unwrap();
    fs::rename(&home.live, &other).unwrap();
    assert!(history
        .migrate_claude_archives_with_options(true, true)
        .is_err());
    fs::rename(&other, &home.live).unwrap();
    assert_eq!(
        history
            .migrate_claude_archives_with_options(false, true)
            .unwrap(),
        ["chat"]
    );
    assert!(!home.backups().exists() && !terminal_archived(&home.live));
    assert_eq!(
        history
            .migrate_claude_archives_with_options(true, true)
            .unwrap(),
        ["chat"]
    );
    let backup = fs::read_dir(home.backups())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(
        fs::read_to_string(backup.join("transcript.jsonl")).unwrap(),
        source
    );
    assert_eq!(
        fs::read_to_string(backup.join("continuation.jsonl")).unwrap(),
        later
    );
    assert_eq!(
        fs::read_to_string(&home.live).unwrap(),
        format!("{source}\n{later}")
    );
    assert!(terminal_archived(&home.live));
    assert!(!home.old.exists() && history.find_by_id("chat").is_none());
    assert!(history.migrate_claude_archives(true).unwrap().is_empty());
}

#[test]
fn migration_never_clobbers_a_marker_created_during_preflight() {
    let home = Home::new(true);
    fs::remove_file(&home.record).unwrap();
    let archived = home.history.find_archived_by_id("chat").unwrap();
    let plan = NativeArchive::plan(&home.history, &archived, &[], true, false).unwrap();
    let dir = home.live.with_extension("");
    fs::create_dir_all(&dir).unwrap();
    let marker = dir.join("archived.json");
    fs::write(&marker, "other writer").unwrap();
    assert!(plan.apply().is_err());
    assert_eq!(fs::read_to_string(marker).unwrap(), "other writer");
    assert!(!home.live.exists() && home.old.exists());
}
