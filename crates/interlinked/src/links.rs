//! Following links in Transcripts: web links open in the browser, links to
//! local files and folders (as Codex and Claude Code write them, often with a
//! `:line` or `#L12` suffix) open in their default app.

use std::path::{Path, PathBuf};

use rune::{PointerPress, PopupItem, PopupMenu, Tx};

use crate::catalog::SessionKey;
use crate::state::App;

/// Extensions macOS runs or installs rather than shows: these are revealed in
/// Finder instead of opened, so a link in a Transcript never runs anything.
const RUNNABLE: &[&str] = &[
    "app",
    "action",
    "applescript",
    "bundle",
    "command",
    "dmg",
    "jar",
    "kext",
    "mpkg",
    "pkg",
    "prefpane",
    "scpt",
    "scptd",
    "sh",
    "terminal",
    "tool",
    "workflow",
];

#[derive(Debug, PartialEq, Eq)]
pub enum LinkTarget {
    Web(String),
    /// A local file or folder that exists.
    Open(PathBuf),
    /// A local file that would run if opened.
    Reveal(PathBuf),
    /// A local path that is no longer there.
    Missing(PathBuf),
    /// Something else, such as an app's own `plugin:` scheme.
    Unsupported,
}

/// Where `link` leads, with relative paths taken from `cwd`.
pub fn resolve(link: &str, cwd: Option<&Path>) -> LinkTarget {
    let link = link.trim();
    if ["http://", "https://", "mailto:"].iter().any(|scheme| {
        link.get(..scheme.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(scheme))
    }) {
        return LinkTarget::Web(link.to_string());
    }
    let Some(path) = local_path(link, cwd) else {
        return LinkTarget::Unsupported;
    };
    let Some(path) = without_position(&path) else {
        return LinkTarget::Missing(path);
    };
    if path.is_file() && is_runnable(&path) {
        LinkTarget::Reveal(path)
    } else {
        LinkTarget::Open(path)
    }
}

fn local_path(link: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    if let Some(rest) = link.strip_prefix("file://") {
        return Some(PathBuf::from(percent_decode(
            rest.strip_prefix("localhost").unwrap_or(rest),
        )));
    }
    if let Some(rest) = link.strip_prefix("~/") {
        return dirs::home_dir().map(|home| home.join(rest));
    }
    if link.starts_with('/') {
        return Some(PathBuf::from(link));
    }
    let has_scheme = link.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphabetic()) && scheme.len() > 1
    });
    if has_scheme || link.starts_with('#') || link.is_empty() {
        return None;
    }
    cwd.map(|cwd| cwd.join(link))
}

/// `path` as it exists on disk, trying it without a trailing `#L12`,
/// `#L12-L20`, `:12` or `:12:3` position.
fn without_position(path: &Path) -> Option<PathBuf> {
    if path.exists() {
        return Some(path.to_path_buf());
    }
    let text = path.to_str()?;
    let anchorless = text.split_once('#').map_or(text, |(before, _)| before);
    let mut candidate = anchorless;
    for _ in 0..2 {
        if Path::new(candidate).exists() {
            return Some(PathBuf::from(candidate));
        }
        match candidate.rsplit_once(':') {
            Some((before, after))
                if !after.is_empty() && after.chars().all(|c| c.is_ascii_digit() || c == '-') =>
            {
                candidate = before;
            }
            _ => break,
        }
    }
    Path::new(candidate)
        .exists()
        .then(|| PathBuf::from(candidate))
}

fn is_runnable(path: &Path) -> bool {
    let by_extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            RUNNABLE
                .iter()
                .any(|runnable| ext.eq_ignore_ascii_case(runnable))
        });
    by_extension || is_executable(path)
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(_: &Path) -> bool {
    false
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The message menu takes precedence over Rune's default link menu.
pub fn open_link_menu(key: &SessionKey, link: &str, press: PointerPress, tx: &mut Tx) {
    let menu = PopupMenu::new()
        .item(PopupItem::new("open-link", "Open Link"))
        .item(PopupItem::new("copy-link", "Copy Link"));
    let key = key.clone();
    let link = link.to_owned();
    tx.popup_menu(menu, press, move |s: &mut App, picked, tx| match picked {
        Some("open-link") => {
            s.select(key);
            s.follow_link(&link, tx);
        }
        Some("copy-link") => tx.copy(link),
        _ => {}
    });
}

impl App {
    /// Follows a link clicked in the open Transcript.
    pub fn follow_link(&mut self, link: &str, tx: &mut Tx) {
        let link = link.trim();
        let remote = self.selected.as_ref().filter(|key| self.is_ssh(key));
        if crate::browser::loopback_url(link) {
            if !tx.mods().cmd {
                self.open_browser(link);
                return;
            }
            if let Some(key) = remote.cloned() {
                self.open_remote_link(&key, link);
                return;
            }
        }
        if remote.is_some() && !(link.starts_with("https://") || link.starts_with("http://")) {
            self.toast("Open this path on the remote computer", None, true);
            return;
        }
        let cwd = self
            .selected_entry()
            .and_then(|entry| entry.meta.path.clone())
            .map(PathBuf::from);
        let opened = match resolve(link, cwd.as_deref()) {
            LinkTarget::Web(url) => tx.open_url(&url).map_err(|error| error.to_string()),
            LinkTarget::Open(path) => tx.open_path(&path).map_err(|error| error.to_string()),
            LinkTarget::Reveal(path) => tx.reveal_path(&path).map_err(|error| error.to_string()),
            LinkTarget::Missing(path) => {
                self.toast(
                    "That file is no longer there",
                    Some(path.display().to_string()),
                    true,
                );
                return;
            }
            LinkTarget::Unsupported => Err(format!("{link} isn't a web or file link")),
        };
        if let Err(error) = opened {
            self.toast("Couldn't open the link", Some(error), true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_links_go_to_the_browser() {
        assert_eq!(
            resolve("https://example.com/a?b=1", None),
            LinkTarget::Web("https://example.com/a?b=1".into())
        );
        assert_eq!(
            resolve("mailto:me@example.com", None),
            LinkTarget::Web("mailto:me@example.com".into())
        );
        assert_eq!(
            resolve("plugin://{{plugin_id}}", None),
            LinkTarget::Unsupported
        );
        assert_eq!(resolve("#section", None), LinkTarget::Unsupported);
    }

    #[test]
    fn file_links_open_without_their_position() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("app.py");
        std::fs::write(&file, "print()").unwrap();
        let shown = file.display().to_string();

        for link in [
            shown.clone(),
            format!("{shown}:12"),
            format!("{shown}:12:3"),
            format!("{shown}#L12-L20"),
            format!("file://{}", shown.replace(' ', "%20")),
        ] {
            assert_eq!(
                resolve(&link, None),
                LinkTarget::Open(file.clone()),
                "{link}"
            );
        }
        assert_eq!(
            resolve("app.py:7", Some(dir.path())),
            LinkTarget::Open(file.clone()),
            "relative to the Session's directory"
        );
        assert_eq!(
            resolve("app.py", None),
            LinkTarget::Unsupported,
            "no directory"
        );
        assert_eq!(
            resolve(&format!("{shown}.gone:3"), None),
            LinkTarget::Missing(PathBuf::from(format!("{shown}.gone:3")))
        );
        assert_eq!(
            resolve(&dir.path().display().to_string(), None),
            LinkTarget::Open(dir.path().to_path_buf()),
            "folders open in Finder"
        );
    }

    #[test]
    fn runnable_files_are_revealed_instead_of_opened() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("deploy.command");
        std::fs::write(&script, "echo hi").unwrap();
        assert_eq!(
            resolve(&script.display().to_string(), None),
            LinkTarget::Reveal(script)
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let binary = dir.path().join("tool");
            std::fs::write(&binary, "").unwrap();
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(
                resolve(&binary.display().to_string(), None),
                LinkTarget::Reveal(binary)
            );
        }
    }

    fn transcript_with_reply(text: String) -> rune::Runtime<App> {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        rt.update(move |s, _| {
            crate::scenes::open(s, "Fix flaky webhook");
            let open = s.open.as_mut().unwrap();
            open.generation = 0;
            let mut t = agent_history_lib::Transcript::default();
            t.turns.push(agent_history_lib::Turn {
                key: "web".into(),
                role: agent_history_lib::Role::Assistant,
                model: None,
                timestamp_ms: None,
                parts: vec![agent_history_lib::Part::Text {
                    key: "link".into(),
                    text,
                }],
            });
            open.set_transcript(t.into());
        });
        rt.frame(0.);
        rt
    }

    #[test]
    fn right_click_copies_the_link_destination_or_the_message_outside_links() {
        const WEB: &str = "https://example.org/details?q=one%20two&n=2#status";
        const DOC: &str = "https://docs.google.com/document/d/fixture_A123/edit?usp=drivesdk";
        let reply = format!(
            "Read [the notes]({WEB})\n\n:codex-file-citation{{path=\"{DOC}\" purpose=\"output\"}}"
        );
        let board = rune::clipboard::memory();
        let mut rt = transcript_with_reply(reply.clone());
        rt.use_clipboard(&board);
        rt.settle_all();
        rt.frame(0.);
        let pick = |rt: &mut rune::Runtime<App>, x, y, item| {
            rt.secondary_down(x, y);
            rt.secondary_up(x, y);
            rt.frame(0.);
            rt.resolve_popup(Some(item)).unwrap();
            rt.frame(0.);
        };
        for url in [WEB, DOC] {
            let (x, y) = rt.find(url).unwrap();
            pick(&mut rt, x, y, "copy-link");
            assert_eq!(board.text().as_deref().map(String::as_str), Some(url));
        }
        let link = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(WEB))
            .unwrap();
        pick(
            &mut rt,
            link.rect[0] - 12.,
            link.rect[1] + link.rect[3] / 2.,
            "copy",
        );
        assert_eq!(board.text().as_deref(), Some(&reply));
        assert!(rt.take_url_requests().is_empty());
    }

    #[test]
    fn command_click_on_a_transcript_link_bypasses_the_session_browser() {
        const URL: &str = "http://localhost:5173/details?q=one%20two#status";
        for cmd in [true, false] {
            let mut rt = transcript_with_reply(format!("[View details]({URL})"));
            rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods {
                cmd,
                logo: cmd,
                ..Default::default()
            }));
            for _ in 0..15 {
                rt.frame(1. / 60.);
            }
            let (x, y) = rt.find(URL).unwrap();
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1. / 60.);
            if cmd {
                assert_eq!(rt.take_url_requests(), [URL]);
            } else {
                assert!(rt.take_url_requests().is_empty());
                assert_eq!(
                    rt.state.toasts.last().unwrap().title,
                    "Open the browser in a live Mac session"
                );
            }
        }
    }

    #[test]
    fn clicking_a_link_in_a_transcript_opens_it() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280.0, 820.0), rune::Env::new(true, 1.0));
        rt.update(|s, tx| s.follow_link("https://example.com/docs", tx));
        assert_eq!(rt.take_url_requests(), ["https://example.com/docs"]);

        let file = tempfile::NamedTempFile::new().unwrap();
        let link = format!("{}:4", file.path().display());
        rt.update(move |s, tx| s.follow_link(&link, tx));
        let paths: Vec<PathBuf> = rt
            .take_path_requests()
            .into_iter()
            .map(|r| r.path)
            .collect();
        assert_eq!(paths, [file.path().to_path_buf()]);

        rt.update(|s, tx| s.follow_link("/no/such/file.rs:3", tx));
        let toast = rt.state.toasts.last().expect("says why nothing opened");
        assert!(toast.failed);
        assert_eq!(toast.title, "That file is no longer there");
    }
}
