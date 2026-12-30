use super::*;
use tempfile::TempDir;

const ORIGINAL: &str =
    r#"{"type":"user","uuid":"first","sessionId":"chat","cost":1.2300000000000000123}"#;
const CONTINUATION: &str =
    r#"{"type":"system","uuid":"second","parentUuid":"first","sessionId":"chat"}"#;

struct Pair {
    _home: TempDir,
    source: PathBuf,
    transcript: PathBuf,
    backup: PathBuf,
}

impl Pair {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let source = home.path().join("archive/chat.jsonl");
        let transcript = home.path().join("live/chat.jsonl");
        let backup = home.path().join("backup");
        fs::create_dir(source.parent().unwrap()).unwrap();
        fs::create_dir(transcript.parent().unwrap()).unwrap();
        fs::write(&source, ORIGINAL).unwrap();
        fs::write(&transcript, CONTINUATION).unwrap();
        Self {
            _home: home,
            source,
            transcript,
            backup,
        }
    }

    fn plan(&self) -> Result<Transfer> {
        Transfer::plan(&self.source, &self.transcript, true)
    }
}

#[test]
fn joins_through_a_system_parent_and_preserves_every_original_byte() {
    for ending in ["", "\n", "\r\n"] {
        let pair = Pair::new();
        let source = format!("{ORIGINAL}{ending}");
        fs::write(&pair.source, &source).unwrap();
        let transfer = pair.plan().unwrap();
        transfer.backup(&pair.backup).unwrap();
        transfer.apply(&pair.backup).unwrap();
        assert_eq!(
            fs::read_to_string(pair.backup.join("transcript.jsonl")).unwrap(),
            source
        );
        assert_eq!(
            fs::read_to_string(pair.backup.join("continuation.jsonl")).unwrap(),
            CONTINUATION
        );
        let separator = if ending.is_empty() { "\n" } else { "" };
        assert_eq!(
            fs::read_to_string(&pair.transcript).unwrap(),
            format!("{source}{separator}{CONTINUATION}")
        );
        assert!(!pair.source.exists());
    }
}

#[test]
fn accepts_only_proven_continuations_or_session_specific_settings() {
    let pair = Pair::new();
    let settings = r#"{"type":"last-prompt","sessionId":"chat"}
{"type":"mode","sessionId":"chat"}
{"type":"permission-mode","sessionId":"chat"}"#;
    fs::write(&pair.transcript, settings).unwrap();
    pair.plan().unwrap();
    for suffix in [
        String::new(),
        r#"{"type":"mode"}"#.into(),
        format!("{settings}\n{{\"type\":\"mode\",\"sessionId\":\"other\"}}"),
        format!("{settings}\n{{\"type\":\"user\",\"sessionId\":\"chat\"}}"),
        CONTINUATION.replace("second", "first"),
        CONTINUATION.replace("first", "unrelated"),
        CONTINUATION.replace("chat", "other"),
        format!("{CONTINUATION}\n{{\"type\":\"user\",\"uuid\":\"first\"}}"),
    ] {
        fs::write(&pair.transcript, &suffix).unwrap();
        assert!(pair.plan().is_err(), "{suffix}");
    }
    fs::write(&pair.transcript, CONTINUATION).unwrap();
    fs::write(&pair.source, ORIGINAL.replace("chat", "other")).unwrap();
    assert!(pair.plan().is_err());
}

#[test]
fn rejects_a_racing_destination_or_changes_to_either_input() {
    for join in [true, false] {
        let pair = Pair::new();
        if !join {
            fs::remove_file(&pair.transcript).unwrap();
        }
        let transfer = Transfer::plan(&pair.source, &pair.transcript, join).unwrap();
        transfer.backup(&pair.backup).unwrap();
        fs::write(&pair.transcript, "new data").unwrap();
        assert!(transfer.apply(&pair.backup).is_err());
        assert_eq!(fs::read_to_string(&pair.transcript).unwrap(), "new data");
        assert_eq!(fs::read_to_string(&pair.source).unwrap(), ORIGINAL);
    }
    let pair = Pair::new();
    let transfer = pair.plan().unwrap();
    transfer.backup(&pair.backup).unwrap();
    fs::write(&pair.source, "new data").unwrap();
    assert!(transfer.apply(&pair.backup).is_err());
    assert_eq!(fs::read_to_string(&pair.transcript).unwrap(), CONTINUATION);
}

#[test]
fn restores_the_continuation_if_the_source_changes_after_install() {
    let pair = Pair::new();
    let transfer = pair.plan().unwrap();
    transfer.backup(&pair.backup).unwrap();
    fs::write(&pair.transcript, format!("{ORIGINAL}\n{CONTINUATION}")).unwrap();
    let installed = Stamp::read(&pair.transcript).unwrap();
    fs::write(&pair.source, "concurrent edit").unwrap();
    assert!(transfer
        .finish(installed, pair.transcript.parent().unwrap(), &pair.backup)
        .is_err());
    assert_eq!(fs::read_to_string(&pair.transcript).unwrap(), CONTINUATION);
    assert_eq!(fs::read_to_string(&pair.source).unwrap(), "concurrent edit");
}
