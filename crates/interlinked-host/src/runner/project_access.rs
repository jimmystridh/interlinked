use std::io;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};

use super::Channel;

const DENIED: &str = "Access denied to the project folder";
const STALLED: &str = "Timed out opening the project folder";
const INTERRUPTED: &str = "The system interrupted access to the project folder";
pub(super) const CLAUDE_INTERRUPTED: &str = "Claude Code reported an interrupted system call (EINTR). Check project folder access and try again.";
pub(super) const CLAUDE_DENIED: &str = "Claude Code reported a file access error. Check permissions for the project and Claude configuration folders.";
const LIMIT: Duration = Duration::from_secs(12);

pub fn is_project_access_error(message: &str) -> bool {
    [
        DENIED,
        STALLED,
        INTERRUPTED,
        CLAUDE_DENIED,
        CLAUDE_INTERRUPTED,
    ]
    .iter()
    .any(|prefix| message.starts_with(prefix))
}

pub fn check_project_folder(dir: &Path) -> Result<()> {
    check(dir, None, LIMIT, open_folder)
}

pub(super) fn before_launch(dir: &Path, ui: &Channel) -> Result<()> {
    check(dir, Some(ui), LIMIT, open_folder)
}

fn open_folder(dir: &Path) -> io::Result<()> {
    // macOS may allow stat but block opening the directory for enumeration.
    std::fs::read_dir(dir).map(drop)
}

fn check(
    dir: &Path,
    ui: Option<&Channel>,
    limit: Duration,
    mut open: impl FnMut(&Path) -> io::Result<()> + Send + 'static,
) -> Result<()> {
    ensure!(dir.is_absolute(), "Expected an absolute project folder");
    let path = dir.to_owned();
    let (send, receive) = mpsc::channel();
    // Only the read-only probe can outlive the deadline. The caller owns the
    // prompt and is the only thread allowed to start the CLI.
    std::thread::Builder::new().spawn(move || {
        let result = open(&path).or_else(|error| {
            if error.kind() == io::ErrorKind::Interrupted {
                open(&path)
            } else {
                Err(error)
            }
        });
        let _ = send.send(result);
    })?;
    let deadline = Instant::now() + limit;
    let mut waiting = false;
    loop {
        ensure!(!ui.is_some_and(|ui| *ui.stop.borrow()), "Turn stopped");
        let remaining = deadline.saturating_duration_since(Instant::now());
        match receive.recv_timeout(remaining.min(Duration::from_millis(300))) {
            Ok(Ok(())) => {
                ensure!(!ui.is_some_and(|ui| *ui.stop.borrow()), "Turn stopped");
                return Ok(());
            }
            Ok(Err(error)) if error.kind() == io::ErrorKind::Interrupted => {
                bail!(
                    "{INTERRUPTED} {} twice (EINTR). Check folder permissions and try again.",
                    dir.display()
                )
            }
            Ok(Err(error)) if error.kind() == io::ErrorKind::PermissionDenied => {
                bail!(
                    "{DENIED} {}. Allow access to this folder and try again.",
                    dir.display()
                )
            }
            Ok(Err(error)) => {
                return Err(error).with_context(|| {
                    format!("Working directory is unavailable: {}", dir.display())
                })
            }
            Err(RecvTimeoutError::Disconnected) => bail!("Project folder check failed"),
            Err(RecvTimeoutError::Timeout) if Instant::now() >= deadline => {
                bail!("{STALLED} {}. Check that the folder is available and respond to any file access prompt before retrying.", dir.display())
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(ui) = ui.filter(|_| !waiting) {
                    ui.working("Waiting for project folder access…");
                    waiting = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_project_is_never_created_or_reported_as_denied() {
        let root = tempfile::tempdir().unwrap();
        check_project_folder(root.path()).unwrap();
        let missing = root.path().join("missing");
        let error = check_project_folder(&missing).unwrap_err();
        assert!(!missing.exists());
        assert!(!is_project_access_error(&error.to_string()));
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn interrupted_opens_retry_once_without_retrying_a_turn() {
        let root = tempfile::tempdir().unwrap();
        let mut interrupted = true;
        check(root.path(), None, LIMIT, move |path| {
            if std::mem::take(&mut interrupted) {
                Err(io::ErrorKind::Interrupted.into())
            } else {
                open_folder(path)
            }
        })
        .unwrap();
        let mut attempts = 0;
        let error = check(root.path(), None, LIMIT, move |_| {
            attempts += 1;
            assert!(attempts <= 2);
            Err(io::ErrorKind::Interrupted.into())
        })
        .unwrap_err()
        .to_string();
        assert!(is_project_access_error(&error));
        assert!(error.contains("EINTR"));
    }

    #[test]
    fn a_denial_and_a_stalled_open_offer_distinct_folder_guidance() {
        let root = tempfile::tempdir().unwrap();
        let denied = check(root.path(), None, LIMIT, |_| {
            Err(io::ErrorKind::PermissionDenied.into())
        })
        .unwrap_err()
        .to_string();
        let (release, wait) = mpsc::channel();
        let timeout = check(root.path(), None, Duration::from_millis(20), move |_| {
            let _ = wait.recv();
            Ok(())
        })
        .unwrap_err()
        .to_string();
        let _ = release.send(());
        assert!(denied.starts_with(DENIED));
        assert!(timeout.starts_with(STALLED));
        for error in [denied, timeout] {
            assert!(is_project_access_error(&error));
            assert!(error.contains(&root.path().display().to_string()));
        }
    }
}
