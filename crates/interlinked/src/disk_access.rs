//! macOS access is process-specific. Test the project separately from broad disk access.
use agent_history_lib::HistoryRoots;
use rune::DragItem;
use std::path::{Path, PathBuf};

use crate::state::App;
use crate::workers::Message;
use crate::workspace::Panel;

extern "C" {
    fn interlinked_disk_probe() -> i32;
    fn interlinked_folder_access() -> bool;
    fn interlinked_open_privacy() -> bool;
    fn interlinked_show_bundle();
    fn interlinked_choose_project(id: u64, folder: *const std::ffi::c_char);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Likely,
    Limited,
    Unknown,
    Unbundled,
}

impl Status {
    fn from_probe(result: i32) -> Self {
        match result {
            1 => Self::Likely,
            0 => Self::Limited,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Likely => "Appears enabled",
            Self::Limited => "Limited access",
            Self::Unknown => "Couldn’t verify",
            Self::Unbundled => "Run Interlinked.app",
        }
    }
}

pub struct Report {
    pub status: Status,
    pub bundle: Option<PathBuf>,
    pub folder_choice: bool,
    pub blocked: Vec<PathBuf>,
}

#[derive(Default)]
pub struct Access {
    pub report: Option<Report>,
    pub pending: Option<u64>,
    pub denied_folder: Option<String>,
}

pub fn denied(error: &anyhow::Error) -> bool {
    use agent_history_lib::HistoryError;
    use std::io::{Error, ErrorKind};
    match error.downcast_ref::<HistoryError>() {
        Some(HistoryError::Io(e)) => e.kind() == ErrorKind::PermissionDenied,
        _ => error
            .downcast_ref::<Error>()
            .is_some_and(|e| e.kind() == ErrorKind::PermissionDenied),
    }
}

fn app_bundle(executable: &Path) -> Option<PathBuf> {
    if !executable.is_absolute() || !executable.ends_with("Contents/MacOS/interlinked") {
        return None;
    }
    let app = executable.ancestors().nth(3)?;
    (app.extension()? == "app").then(|| app.to_owned())
}

fn drag_item(bundle: &Path) -> DragItem {
    DragItem::new().file(bundle)
}

fn denied_roots(
    roots: &HistoryRoots,
    probe: impl Fn(&Path) -> std::io::Result<()>,
) -> Vec<PathBuf> {
    let codex = roots.codex_home.join("sessions");
    [
        Some(roots.claude_projects.as_path()),
        Some(&codex),
        Some(&roots.claude_desktop),
        Some(&roots.factory_home),
        roots.opencode_db.parent(),
        Some(&roots.gemini_home),
    ]
    .into_iter()
    .flatten()
    .filter(|path| probe(path).is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied))
    .map(Path::to_owned)
    .collect()
}

fn probe(roots: &HistoryRoots) -> Report {
    let bundle = std::env::current_exe().ok().as_deref().and_then(app_bundle);
    let status = if bundle.is_some() {
        Status::from_probe(unsafe { interlinked_disk_probe() })
    } else {
        Status::Unbundled
    };
    Report {
        status,
        bundle,
        folder_choice: unsafe { interlinked_folder_access() },
        blocked: denied_roots(roots, |path| std::fs::read_dir(path).map(drop)),
    }
}

// Run in a fresh process like the turn worker. If macOS is waiting for
// consent the directory open may stay blocked even after the check expires.
fn check_as_worker(folder: &str) -> anyhow::Result<()> {
    let output = std::process::Command::new(std::env::current_exe()?)
        .args(["--check-project-folder", folder])
        .output()?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        anyhow::ensure!(
            !detail.trim().is_empty(),
            "The folder check stopped unexpectedly."
        );
        anyhow::bail!("{}", detail.trim());
    }
    Ok(())
}

impl App {
    pub fn local_project_folder(&self) -> Option<&str> {
        let folder = self.open.as_ref()?.meta.path.as_deref()?;
        (self.demo.is_none()
            && crate::computers::split(folder).is_none()
            && Path::new(folder).is_absolute())
        .then_some(folder)
    }

    pub fn open_project_access(&mut self) {
        if let Some(folder) = self.local_project_folder().map(str::to_owned) {
            self.commit_label_names();
            self.dialog = None;
            self.probe_project(folder);
        }
    }

    pub fn review_project_access(&mut self, message: &str) {
        if let Some(folder) = self.local_project_folder() {
            self.panel = Some(Panel::ProjectAccess {
                folder: folder.to_owned(),
                id: crate::native::id(),
                result: Some(Err(message.to_owned())),
            });
        }
    }

    fn probe_project(&mut self, folder: String) {
        let id = crate::native::id();
        self.panel = Some(Panel::ProjectAccess {
            folder: folder.clone(),
            id,
            result: None,
        });
        let outbox = self.workers.outbox();
        std::thread::spawn(move || {
            let result = check_as_worker(&folder).map_err(|e| e.to_string());
            outbox.send(Message::ProjectAccess(id, result));
        });
    }

    pub fn apply_project_access(&mut self, token: u64, check: Result<(), String>) -> bool {
        let Some(Panel::ProjectAccess { id, result, .. }) = &mut self.panel else {
            return false;
        };
        if token != *id {
            return false;
        }
        *result = Some(check);
        true
    }

    pub fn choose_project_access(&self) {
        if let Some(Panel::ProjectAccess { folder, id, .. }) = &self.panel {
            if self.demo.is_none() {
                if let Ok(path) = std::ffi::CString::new(folder.as_str()) {
                    unsafe { interlinked_choose_project(*id, path.as_ptr()) };
                }
            }
        }
    }

    pub fn recheck_project_access(&mut self) {
        if let Some(Panel::ProjectAccess { folder, .. }) = &self.panel {
            if self.demo.is_none() {
                self.probe_project(folder.clone());
            }
        }
    }

    pub fn open_disk_access(&mut self) {
        self.commit_label_names();
        self.dialog = None;
        let previous = self
            .panel
            .take()
            .filter(|p| matches!(p, Panel::New { .. }))
            .map(Box::new);
        self.panel = Some(Panel::DiskAccess(previous));
        self.check_disk_access();
    }

    pub fn check_disk_access(&mut self) {
        if self.demo.is_some() || !matches!(self.panel, Some(Panel::DiskAccess(_))) {
            return;
        }
        let id = crate::native::id();
        self.disk_access.pending = Some(id);
        let roots = self.roots.clone();
        let outbox = self.workers.outbox();
        std::thread::spawn(move || {
            outbox.send(Message::DiskAccess(id, probe(&roots)));
        });
    }

    pub fn apply_disk_access(&mut self, id: u64, report: Report) -> bool {
        if self.disk_access.pending != Some(id) {
            return false;
        }
        self.disk_access.pending = None;
        if !matches!(self.panel, Some(Panel::DiskAccess(_))) {
            return false;
        }
        if let Some(previous) = &self.disk_access.report {
            if (previous.status != Status::Likely && report.status == Status::Likely)
                || previous
                    .blocked
                    .iter()
                    .any(|path| !report.blocked.contains(path))
            {
                self.workers.refresh_catalog(self.scope);
            }
        }
        self.disk_access.report = Some(report);
        true
    }

    pub fn drag_bundle(&self) -> Option<DragItem> {
        if self.demo.is_some() {
            return None;
        }
        let path = self.disk_access.report.as_ref()?.bundle.as_ref()?;
        Some(drag_item(path))
    }

    pub fn show_bundle(&mut self) {
        if self.demo.is_none()
            && self
                .disk_access
                .report
                .as_ref()
                .is_some_and(|r| r.bundle.is_some())
        {
            unsafe { interlinked_show_bundle() }
        }
    }

    pub fn open_privacy(&mut self) {
        if self.demo.is_none() && !unsafe { interlinked_open_privacy() } {
            self.toast(
                "Open System Settings manually",
                Some("Privacy & Security → Full Disk Access".into()),
                true,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_history_lib::{Harness, HistoryError};
    use std::io::{Error, ErrorKind};

    #[test]
    fn only_a_policy_denial_suggests_limited_access() {
        assert_eq!(Status::from_probe(1), Status::Likely);
        assert_eq!(Status::from_probe(0), Status::Limited);
        assert_eq!(Status::from_probe(-1), Status::Unknown);
        let error = HistoryError::Io(Error::from(ErrorKind::PermissionDenied));
        assert!(denied(
            &anyhow::Error::new(error).context("open transcript")
        ));
        assert!(!denied(&Error::from(ErrorKind::NotFound).into()));
        assert!(!denied(&anyhow::anyhow!("Permission denied")));
    }

    #[test]
    fn drag_offers_the_running_bundle_without_moving_it() {
        let path = Path::new("/My Apps/Interlinked.app/Contents/MacOS/interlinked");
        let item = drag_item(&app_bundle(path).unwrap());
        assert_eq!(item.paths(), [PathBuf::from("/My Apps/Interlinked.app")]);
        assert!(!item.allows_move());
        assert!(app_bundle(Path::new("/target/debug/interlinked")).is_none());
        assert!(app_bundle(Path::new("/tmp/Contents/MacOS/interlinked")).is_none());
    }

    #[test]
    fn session_check_ignores_absent_harnesses_and_accessible_roots() {
        let home = tempfile::tempdir().unwrap();
        let roots = HistoryRoots::under_home(home.path());
        let blocked = roots.codex_home.join("sessions");
        let result = denied_roots(&roots, |path| {
            if path == blocked {
                Err(ErrorKind::PermissionDenied.into())
            } else if path == roots.claude_projects {
                Ok(())
            } else {
                Err(ErrorKind::NotFound.into())
            }
        });
        assert_eq!(result, [blocked]);
    }

    #[test]
    fn only_local_folder_denials_offer_guidance_and_preserve_the_draft() {
        let mut s = crate::demo_app(false);
        let folder = "/Example/Local Project";
        for local in [false, true] {
            s.panel = Some(Panel::CheckFolder {
                path: folder.into(),
                harness: Harness::Codex,
                dest: (!local).then(|| "linux".into()),
                id: 12,
                missing: false,
            });
            s.checked_folder(12, Err(Error::from(ErrorKind::PermissionDenied).into()));
            assert_eq!(
                s.disk_access.denied_folder.as_deref(),
                local.then_some(folder)
            );
        }
        s.open_disk_access();
        s.close_workspace_panel();
        let Some(Panel::New {
            path,
            harness: Harness::Codex,
        }) = &s.panel
        else {
            panic!("expected the new session draft");
        };
        assert_eq!(path.text, folder);
        assert!(path.focused);
    }

    #[test]
    fn checking_access_never_redirects_or_sends_the_session_draft() {
        let mut s = crate::demo_app(false);
        crate::scenes::open(&mut s, "Fix flaky webhook");
        let key = s.selected.clone().unwrap();
        let folder = s.open.as_ref().unwrap().meta.path.clone().unwrap();
        s.composers.get_mut(&key).unwrap().draft = rune::TextEdit::new("continue");
        s.open_project_access();
        assert!(s.panel.is_none(), "demo never launches a probe");
        s.panel = Some(Panel::ProjectAccess {
            folder: folder.clone(),
            id: 8,
            result: None,
        });
        assert!(!s.apply_project_access(7, Ok(())));
        s.native_event(crate::native::Event {
            token: 8,
            kind: "project-chosen".into(),
            value: "/Different".into(),
        });
        assert!(
            matches!(&s.panel, Some(Panel::ProjectAccess {folder: original, result: Some(Err(_)), ..}) if original == &folder)
        );
        assert!(s.apply_project_access(8, Ok(())));
        s.close_workspace_panel();
        assert!(!s.apply_project_access(8, Err("late".into())));
        assert_eq!(s.open.as_ref().unwrap().meta.path.as_ref(), Some(&folder));
        assert_eq!(s.composers[&key].draft.text, "continue");
        assert!(!s.composers[&key].running());
    }

    #[test]
    fn demo_skips_native_actions_and_late_checks_cannot_replace_the_latest_result() {
        let mut s = crate::demo_app(false);
        s.open_disk_access();
        s.native_event(crate::native::Event {
            token: 0,
            kind: "mac-active".into(),
            value: String::new(),
        });
        assert!(s.disk_access.pending.is_none());
        let report = || Report {
            status: Status::Limited,
            bundle: Some("/Test.app".into()),
            folder_choice: true,
            blocked: vec![],
        };
        s.disk_access.pending = Some(2);
        assert!(!s.apply_disk_access(1, report()));
        assert!(s.disk_access.report.is_none());
        assert!(s.apply_disk_access(2, report()));
        assert!(s.drag_bundle().is_none());
        s.disk_access.pending = Some(3);
        s.close_workspace_panel();
        assert!(!s.apply_disk_access(3, report()));
    }

    fn click(rt: &mut rune::Runtime<App>, key: &str) {
        for _ in 0..6 {
            rt.frame(1. / 60.);
        }
        rt.settle_all();
        rt.frame(1. / 60.);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..6 {
            rt.frame(1. / 60.);
        }
    }

    #[test]
    fn settings_opens_the_guide_and_a_failed_transcript_can_be_retried() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        rt.update(|s, _| s.open_settings());
        click(&mut rt, "settings-disk-access");
        assert!(rt.presented("disk-access-app").is_some());
        click(&mut rt, "disk-access-done");
        assert!(rt.state.panel.is_none());
        rt.update(|s, _| {
            crate::scenes::open(s, "Fix flaky webhook");
            let open = s.open.as_mut().unwrap();
            open.generation = 0;
            open.transcript = None;
            open.error = Some(HistoryError::Io(Error::from(ErrorKind::PermissionDenied)).into());
        });
        let selected = rt.state.selected.clone();
        click(&mut rt, "review-session-access");
        click(&mut rt, "disk-access-done");
        click(&mut rt, "retry-session");
        let open = rt.state.open.as_ref().unwrap();
        assert!(open.error.is_none());
        assert_ne!(open.generation, 0);
        assert_eq!(rt.state.selected, selected);
    }
}
