//! An explicitly trusted checkout supplies committed source on development Macs.
use super::{
    bundle_from_exe, extract_plist_string, stage_bundle, staged_bundle, verify_replacement,
};
use anyhow::{bail, ensure, Context, Result};
use std::ffi::{CStr, CString};
use std::fs;
use std::os::raw::c_char;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn valid_revision(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|c| c.is_ascii_hexdigit())
}

fn revision(bundle: &Path) -> Result<String> {
    let plist = fs::read_to_string(bundle.join("Contents/Info.plist"))?;
    extract_plist_string(&plist, "InterlinkedRevision")
        .filter(|s| valid_revision(s))
        .context(
            "This build has no source revision. Install a release built from a clean checkout.",
        )
}

fn git(repo: &Path) -> Command {
    let mut command = Command::new("/usr/bin/git");
    command
        .current_dir(repo)
        .args(["--no-replace-objects", "-c", "core.fsmonitor=false"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null());
    command
}

fn read_git(repo: &Path, args: &[&str]) -> Result<String> {
    let out = git(repo)
        .args(args)
        .output()
        .context("Cannot open the local update repository")?;
    ensure!(
        out.status.success(),
        "Cannot read local main. {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn ancestor(repo: &Path, old: &str, new: &str) -> Result<bool> {
    let result = git(repo)
        .args(["merge-base", "--is-ancestor", old, new])
        .output()?;
    match result.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!("Cannot compare the installed build with local main. Check the repository and its history."),
    }
}

fn candidate(repo: &Path, installed: &str) -> Result<Option<String>> {
    ensure!(
        repo.is_absolute() && repo.join(".git").exists(),
        "Choose the root of a trusted local Interlinked checkout."
    );
    let latest = read_git(repo, &["rev-parse", "--verify", "refs/heads/main^{commit}"])?;
    ensure!(
        valid_revision(&latest) && valid_revision(installed),
        "Invalid source revision"
    );
    newer(repo, installed, latest)
}

fn newer(repo: &Path, installed: &str, latest: String) -> Result<Option<String>> {
    if latest == installed || ancestor(repo, &latest, installed)? {
        return Ok(None);
    }
    ensure!(
        ancestor(repo, installed, &latest)?,
        "Local main and this build have diverged. No update was installed."
    );
    Ok(Some(latest))
}

fn build(repo: &Path, sha: &str, target: &Path, staged: &Path) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let archive = temp.path().join("source.tar");
    let source = temp.path().join("source");
    fs::create_dir(&source)?;
    let result = git(repo)
        .args(["archive", "--format=tar", sha])
        .stdout(fs::File::create(&archive)?)
        .status()?;
    ensure!(result.success(), "Could not export the approved revision");
    let result = Command::new("/usr/bin/tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(&source)
        .status()?;
    ensure!(result.success(), "Could not unpack the approved revision");
    let home = dirs::home_dir().context("Missing home directory")?;
    let log_dir = dirs::cache_dir()
        .context("Missing cache directory")?
        .join("dev.interlinked.desktop");
    fs::create_dir_all(&log_dir)?;
    let log_path = log_dir.join("update-build.log");
    let log = fs::File::create(&log_path)?;
    let status = Command::new("/bin/bash")
        .arg("crates/interlinked/bundle.sh")
        .current_dir(&source)
        .env(
            "PATH",
            std::env::join_paths([
                home.join(".cargo/bin"),
                "/opt/homebrew/bin".into(),
                "/usr/local/bin".into(),
                "/usr/bin".into(),
                "/bin".into(),
                "/usr/sbin".into(),
                "/sbin".into(),
            ])?,
        )
        .env("CARGO_TARGET_DIR", log_dir.join("build"))
        .env("INTERLINKED_BUNDLE_DIR", temp.path())
        .env("INTERLINKED_BUILD_REVISION", sha)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .status()?;
    ensure!(status.success(), "Build failed. See {}", log_path.display());
    let app = temp.path().join("Interlinked.app");
    verify_replacement(&app, target)?;
    ensure!(revision(&app)? == sha, "Build revision changed");
    ensure!(
        !staged.exists(),
        "Another update is already waiting for quit."
    );
    stage_bundle(&app, staged)
}

fn run(repo: &Path, approved: &str) -> Result<(String, String)> {
    let target = bundle_from_exe(&std::env::current_exe()?)
        .context("Open the installed app to check for updates.")?;
    let staged = staged_bundle(
        &agent_history_lib::paths::data_dir(),
        target.file_name().unwrap(),
    );
    if staged.exists() {
        verify_replacement(&staged, &target)?;
        return Ok((
            String::new(),
            "An update is ready. Quit Interlinked with ⌘Q to install it.".into(),
        ));
    }
    let installed = revision(&target)?;
    let Some(sha) = candidate(repo, &installed)? else {
        return Ok((
            String::new(),
            format!(
                "This build ({}) already includes local main.",
                &installed[..10]
            ),
        ));
    };
    if approved.is_empty() {
        let subject = read_git(
            repo,
            &["show", "-s", "--no-show-signature", "--format=%s", &sha],
        )?;
        let summary = subject.chars().take(240).collect::<String>();
        let message = format!(
            "Local main · {} → {}\n{summary}\n\nBuild and run code from {}? The signed update will install when you quit Interlinked.",
            &installed[..10], &sha[..10], repo.display()
        );
        return Ok((sha, message));
    }
    ensure!(
        approved == sha,
        "Local main changed. Check again to review the new version."
    );
    build(repo, &sha, &target, &staged)?;
    Ok((
        String::new(),
        "Update ready. Finish your work, quit with ⌘Q, then reopen Interlinked.".into(),
    ))
}

extern "C" {
    fn interlinked_update_result(revision: *const c_char, message: *const c_char, failed: bool);
}

#[no_mangle]
unsafe extern "C" fn interlinked_local_update(repo: *const c_char, approved: *const c_char) {
    let repo = PathBuf::from(CStr::from_ptr(repo).to_string_lossy().as_ref());
    let approved = CStr::from_ptr(approved).to_string_lossy().into_owned();
    std::thread::spawn(move || {
        let result = run(&repo, &approved);
        let failed = result.is_err();
        let (sha, message) = result.unwrap_or_else(|e| (String::new(), format!("{e:#}")));
        let sha = CString::new(sha).unwrap();
        let message = CString::new(message.replace('\0', "")).unwrap();
        unsafe { interlinked_update_result(sha.as_ptr(), message.as_ptr(), failed) };
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_full_object_ids_are_accepted() {
        assert!(valid_revision(&"a".repeat(40)));
        assert!(valid_revision(&"b".repeat(64)));
        for bad in ["main", "--help", "deadbeef", &"z".repeat(40)] {
            assert!(!valid_revision(bad));
        }
    }

    #[test]
    #[ignore = "requires a checkout with at least two commits"]
    fn only_a_strict_descendant_can_be_offered() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let head = read_git(&repo, &["rev-parse", "HEAD"]).unwrap();
        let parent = read_git(&repo, &["rev-parse", "HEAD^"]).unwrap();
        assert_eq!(
            newer(&repo, &parent, head.clone()).unwrap(),
            Some(head.clone())
        );
        assert_eq!(newer(&repo, &head, parent).unwrap(), None);
        assert_eq!(newer(&repo, &head, head.clone()).unwrap(), None);
        assert!(newer(&repo, &"0".repeat(40), head).is_err());
    }

    #[test]
    fn unrelated_paths_are_not_update_sources() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(candidate(tmp.path(), &"a".repeat(40)).is_err());
        assert!(candidate(Path::new("."), &"a".repeat(40)).is_err());
    }
}
