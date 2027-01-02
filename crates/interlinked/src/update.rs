//! Staged macOS `.app` bundle updates applied automatically on quit.
//!
//! `bundle.sh --install` invokes `--install-bundle <source.app> <target.app>`.
//! If the target app is not running, it swaps immediately; if it is running, it
//! stages a verified copy under `<data_dir>/updates/<Name>.app`. When the
//! running app later exits cleanly, [`apply_staged_on_quit`] spawns a short-lived
//! detached shell helper that waits for the process to exit and atomically swaps
//! the staged bundle into place.

mod local;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, ensure, Context, Result};
use uuid::Uuid;

extern "C" {
    fn interlinked_updates_supported() -> bool;
    fn interlinked_check_for_updates();
}

pub fn with_menu(app: rune::App<crate::state::App>) -> rune::App<crate::state::App> {
    if !unsafe { interlinked_updates_supported() } {
        return app;
    }
    app.menu_item(
        rune::MenuItem::new("Check for Updates…", |_, _| unsafe {
            interlinked_check_for_updates();
        })
        .id("check-for-updates"),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Installed,
    Staged(PathBuf),
    UpToDate,
}

/// Where a staged update for `bundle_name` (e.g. `Interlinked.app`) lives.
pub fn staged_bundle(data_dir: &Path, bundle_name: &OsStr) -> PathBuf {
    data_dir.join("updates").join(bundle_name)
}

/// Returns `<dir>/<Name>.app` if `exe` is `<dir>/<Name>.app/Contents/MacOS/<bin>`.
pub fn bundle_from_exe(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    if macos.file_name() != Some(OsStr::new("MacOS")) {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name() != Some(OsStr::new("Contents")) {
        return None;
    }
    let bundle = contents.parent()?;
    (bundle.extension() == Some(OsStr::new("app"))).then(|| bundle.to_path_buf())
}

pub fn stage_or_install(data_dir: &Path, source: &Path, target: &Path) -> Result<Outcome> {
    verify_replacement(source, target)?;
    let name = target
        .file_name()
        .filter(|n| !n.is_empty())
        .context("Invalid target bundle path")?;
    let staged = staged_bundle(data_dir, name);
    if target.exists() && executables_match(source, target) {
        let _ = fs::remove_dir_all(&staged);
        return Ok(Outcome::UpToDate);
    }
    if target.exists() && target_running(target)? {
        stage_bundle(source, &staged)?;
        Ok(Outcome::Staged(staged))
    } else {
        swap_bundle(source, target)?;
        let _ = fs::remove_dir_all(&staged);
        Ok(Outcome::Installed)
    }
}

/// Called as the final step of `main()` after local workers shut down.
pub fn apply_staged_on_quit() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(target) = bundle_from_exe(&exe) else {
        return;
    };
    let Some(name) = target.file_name() else {
        return;
    };
    let staged = staged_bundle(&agent_history_lib::paths::data_dir(), name);
    if !staged.is_dir() {
        return;
    }
    if executables_match(&staged, &target) {
        let _ = fs::remove_dir_all(&staged);
        return;
    }
    if verify_replacement(&staged, &target).is_err() {
        return;
    }
    let _ = spawn_swap_on_exit(std::process::id(), &staged, &target);
}

fn spawn_swap_on_exit(pid: u32, staged: &Path, target: &Path) -> Result<()> {
    let script = r#"
set -eu
pid="$1"
staged="$2"
target="$3"
exe="$target/Contents/MacOS/interlinked"
parent="$(dirname "$target")"
name="$(basename "$target")"
incoming="$parent/.${name}.incoming-$$"
previous="$parent/.${name}.previous-$$"

# Wait for the quitting app and any remaining bundle workers (up to 30s).
i=0
while [ "$i" -lt 150 ]; do
  if ! kill -0 "$pid" 2>/dev/null && ! pgrep -f "$exe" >/dev/null 2>&1; then
    break
  fi
  sleep 0.2
  i=$((i + 1))
done
if kill -0 "$pid" 2>/dev/null || pgrep -f "$exe" >/dev/null 2>&1; then
  exit 0
fi
[ -d "$staged" ] || exit 0

rm -rf "$incoming" "$previous"
ditto "$staged" "$incoming"
if ! codesign --verify --deep --strict "$incoming" >/dev/null 2>&1; then
  rm -rf "$incoming"
  exit 1
fi
if [ -e "$target" ]; then
  if ! /usr/bin/codesign -dv "$target" 2>&1 | grep -q '^Signature=adhoc$'; then
    requirement=$(/usr/bin/codesign -d -r- "$target" 2>&1 | sed -n 's/^designated => //p')
    [ -n "$requirement" ] && /usr/bin/codesign --verify --deep --strict -R="$requirement" "$incoming" || {
      rm -rf "$incoming"
      exit 1
    }
  fi
  mv "$target" "$previous"
fi
if ! mv "$incoming" "$target"; then
  if [ -e "$previous" ] && [ ! -e "$target" ]; then
    mv "$previous" "$target" || true
  fi
  rm -rf "$incoming"
  exit 1
fi
rm -rf "$previous" "$staged"
touch "$target"
"#;

    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(script)
        .arg("interlinked-update")
        .arg(pid.to_string())
        .arg(staged)
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    cmd.spawn().context("Could not launch update helper")?;
    Ok(())
}

fn target_running(target: &Path) -> Result<bool> {
    let exe = target.join("Contents/MacOS/interlinked");
    let processes = Command::new("/bin/ps")
        .args(["-axww", "-o", "comm="])
        .output()
        .context("Cannot check running applications")?;
    ensure!(
        processes.status.success() && !processes.stdout.is_empty(),
        "Cannot check running applications"
    );
    if executable_listed(&processes.stdout, &exe) {
        return Ok(true);
    }
    // Script launchers can have the interpreter as their executable.
    let status = Command::new("/usr/bin/pgrep")
        .arg("-f")
        .arg(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!("Cannot check for running Interlinked workers"),
    }
}

fn executable_listed(processes: &[u8], exe: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    processes
        .split(|b| *b == b'\n')
        .any(|line| line.trim_ascii() == exe.as_os_str().as_bytes())
}

fn stage_bundle(source: &Path, staged: &Path) -> Result<()> {
    let dir = staged.parent().context("Invalid staged path")?;
    fs::create_dir_all(dir)?;
    let name = staged
        .file_name()
        .and_then(OsStr::to_str)
        .context("Invalid staged bundle name")?;
    let temp = dir.join(format!(".{name}.staging-{}", Uuid::new_v4().simple()));
    ditto(source, &temp)?;
    if let Err(err) = verify_replacement(&temp, source) {
        let _ = fs::remove_dir_all(&temp);
        return Err(err);
    }
    let old = dir.join(format!(".{name}.old-{}", Uuid::new_v4().simple()));
    if staged.exists() {
        fs::rename(staged, &old)?;
    }
    if let Err(err) = fs::rename(&temp, staged) {
        if old.exists() && !staged.exists() {
            let _ = fs::rename(&old, staged);
        }
        let _ = fs::remove_dir_all(&temp);
        return Err(err.into());
    }
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

fn swap_bundle(source: &Path, target: &Path) -> Result<()> {
    let parent = target.parent().context("Invalid target directory")?;
    fs::create_dir_all(parent)?;
    let name = target
        .file_name()
        .and_then(OsStr::to_str)
        .context("Invalid target bundle name")?;
    let token = Uuid::new_v4().simple().to_string();
    let incoming = parent.join(format!(".{name}.incoming-{token}"));
    let previous = parent.join(format!(".{name}.previous-{token}"));
    ditto(source, &incoming)?;
    if let Err(err) = verify_replacement(&incoming, target) {
        let _ = fs::remove_dir_all(&incoming);
        return Err(err);
    }
    if target.exists() {
        fs::rename(target, &previous)?;
    }
    if let Err(err) = fs::rename(&incoming, target) {
        if previous.exists() && !target.exists() {
            let _ = fs::rename(&previous, target);
        }
        let _ = fs::remove_dir_all(&incoming);
        return Err(err.into());
    }
    let _ = fs::remove_dir_all(&previous);
    let _ = Command::new("/usr/bin/touch").arg(target).status();
    Ok(())
}

fn ditto(source: &Path, dest: &Path) -> Result<()> {
    let status = Command::new("/usr/bin/ditto")
        .arg(source)
        .arg(dest)
        .status()
        .context("Could not run ditto")?;
    ensure!(status.success(), "ditto failed with {status}");
    Ok(())
}

fn verify_replacement(source: &Path, target: &Path) -> Result<()> {
    ensure!(
        source.is_dir() && source.join("Contents/MacOS/interlinked").is_file(),
        "Source is not a valid Interlinked app bundle: {}",
        source.display()
    );
    verify_signature(source)?;
    if target.is_dir() {
        let source_id = bundle_identifier(source)?;
        let target_id = bundle_identifier(target)?;
        ensure!(
            source_id == target_id,
            "Bundle identifier mismatch: source is {source_id}, installed is {target_id}"
        );
        if !is_adhoc_signed(target)? {
            if is_adhoc_signed(source)? {
                bail!("Refusing to replace a signed release with an ad-hoc build");
            }
            let output = Command::new("/usr/bin/codesign")
                .args(["-d", "-r-"])
                .arg(target)
                .output()?;
            ensure!(
                output.status.success(),
                "Cannot inspect the installed signing identity"
            );
            let report = String::from_utf8_lossy(&output.stdout);
            let requirement = report
                .lines()
                .find_map(|line| line.strip_prefix("designated => "))
                .filter(|r| !r.is_empty())
                .context("Missing installed signing requirement")?;
            let status = Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(format!("-R={requirement}"))
                .arg(source)
                .status()?;
            ensure!(
                status.success(),
                "Update does not match the installed signing identity"
            );
        }
    }
    Ok(())
}

fn verify_signature(bundle: &Path) -> Result<()> {
    let out = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(bundle)
        .output()
        .context("Could not run codesign")?;
    ensure!(
        out.status.success(),
        "Code signature verification failed for {}: {}",
        bundle.display(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}

fn is_adhoc_signed(bundle: &Path) -> Result<bool> {
    let out = Command::new("/usr/bin/codesign")
        .args(["-dv"])
        .arg(bundle)
        .output()
        .context("Could not inspect codesign identity")?;
    ensure!(
        out.status.success(),
        "Could not inspect signature of {}",
        bundle.display()
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    Ok(stderr.lines().any(|line| line.trim() == "Signature=adhoc"))
}

fn bundle_identifier(bundle: &Path) -> Result<String> {
    let plist = bundle.join("Contents/Info.plist");
    if let Ok(text) = fs::read_to_string(&plist) {
        if let Some(id) = extract_plist_string(&text, "CFBundleIdentifier") {
            return Ok(id);
        }
    }
    let out = Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"])
        .arg(&plist)
        .output()
        .context("Could not read CFBundleIdentifier")?;
    ensure!(
        out.status.success(),
        "Missing CFBundleIdentifier in {}",
        plist.display()
    );
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    ensure!(!id.is_empty(), "Empty CFBundleIdentifier");
    Ok(id)
}

fn extract_plist_string(plist: &str, key: &str) -> Option<String> {
    let needle = format!("<key>{key}</key>");
    let (_, after) = plist.split_once(&needle)?;
    let (_, start) = after.split_once("<string>")?;
    let (value, _) = start.split_once("</string>")?;
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn executables_match(a: &Path, b: &Path) -> bool {
    let path_a = a.join("Contents/MacOS/interlinked");
    let path_b = b.join("Contents/MacOS/interlinked");
    let (Ok(meta_a), Ok(meta_b)) = (fs::metadata(&path_a), fs::metadata(&path_b)) else {
        return false;
    };
    if meta_a.len() != meta_b.len() {
        return false;
    }
    match (fs::read(&path_a), fs::read(&path_b)) {
        (Ok(bytes_a), Ok(bytes_b)) => bytes_a == bytes_b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn make_bundle(root: &Path, name: &str, id: &str, payload: &str) -> PathBuf {
        let app = root.join(name);
        let macos = app.join("Contents/MacOS");
        fs::create_dir_all(&macos).unwrap();
        let exe = macos.join("interlinked");
        fs::write(&exe, format!("#!/bin/sh\necho {payload}\n")).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            app.join("Contents/Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>CFBundleExecutable</key><string>interlinked</string>
  <key>CFBundleIdentifier</key><string>{id}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
"#
            ),
        )
        .unwrap();
        let status = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&app)
            .status()
            .unwrap();
        assert!(status.success());
        app
    }

    #[test]
    fn bundle_from_exe_recognizes_only_app_bundles() {
        assert_eq!(
            bundle_from_exe(Path::new(
                "/Applications/Interlinked.app/Contents/MacOS/interlinked"
            )),
            Some(PathBuf::from("/Applications/Interlinked.app"))
        );
        assert_eq!(
            bundle_from_exe(Path::new("/repo/target/release/interlinked")),
            None
        );
    }

    #[test]
    fn installs_immediately_when_idle_and_skips_identical_builds() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let build = tmp.path().join("build");
        let apps = tmp.path().join("apps");
        let source = make_bundle(&build, "Interlinked.app", "dev.interlinked.desktop", "v2");
        let target = make_bundle(&apps, "Interlinked.app", "dev.interlinked.desktop", "v1");

        assert_eq!(
            stage_or_install(&data, &source, &target).unwrap(),
            Outcome::Installed
        );
        assert!(
            fs::read_to_string(target.join("Contents/MacOS/interlinked"))
                .unwrap()
                .contains("v2")
        );
        assert_eq!(
            stage_or_install(&data, &source, &target).unwrap(),
            Outcome::UpToDate
        );
    }

    #[test]
    #[ignore = "requires a locally signed release bundle"]
    fn signed_release_matches_its_own_requirement_and_rejects_adhoc() {
        let path = std::env::var_os("INTERLINKED_SIGNED_FIXTURE").unwrap();
        let signed = Path::new(&path);
        verify_replacement(signed, signed).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let adhoc = make_bundle(
            tmp.path(),
            "Interlinked.app",
            "dev.interlinked.desktop",
            "development",
        );
        let err = verify_replacement(&adhoc, signed).unwrap_err();
        assert!(err.to_string().contains("ad-hoc"));
    }

    #[test]
    fn refuses_mismatched_bundle_identifier() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let build = tmp.path().join("build");
        let apps = tmp.path().join("apps");
        let source = make_bundle(
            &build,
            "Interlinked.app",
            "dev.interlinked.desktop.preview",
            "v2",
        );
        let target = make_bundle(&apps, "Interlinked.app", "dev.interlinked.desktop", "v1");

        let err = stage_or_install(&data, &source, &target).unwrap_err();
        assert!(err.to_string().contains("Bundle identifier mismatch"));
        assert!(
            fs::read_to_string(target.join("Contents/MacOS/interlinked"))
                .unwrap()
                .contains("v1")
        );
    }

    #[test]
    fn process_paths_distinguish_the_installed_app_from_other_bundles() {
        let listing = b"/bin/launchd\n  /Applications/Interlinked.app/Contents/MacOS/interlinked\n";
        assert!(executable_listed(
            listing,
            Path::new("/Applications/Interlinked.app/Contents/MacOS/interlinked")
        ));
        assert!(!executable_listed(
            listing,
            Path::new("/Applications/Interlinked Debug.app/Contents/MacOS/interlinked")
        ));
    }

    #[test]
    fn stages_when_target_is_running_and_applies_on_exit() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let build = tmp.path().join("build");
        let apps = tmp.path().join("apps");
        let source = make_bundle(&build, "Interlinked.app", "dev.interlinked.desktop", "v2");
        let target = make_bundle(&apps, "Interlinked.app", "dev.interlinked.desktop", "v1");
        let exe = target.join("Contents/MacOS/interlinked");
        fs::write(&exe, "#!/bin/sh\nsleep 30\n").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&target)
            .status()
            .unwrap()
            .success());

        let mut running = Command::new(&exe).spawn().unwrap();
        let outcome = stage_or_install(&data, &source, &target).unwrap();
        let Outcome::Staged(staged) = outcome else {
            panic!("expected staged outcome, got {outcome:?}");
        };
        assert!(staged.is_dir());

        spawn_swap_on_exit(running.id(), &staged, &target).unwrap();
        let _ = running.kill();
        let _ = running.wait();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !fs::read_to_string(target.join("Contents/MacOS/interlinked"))
            .unwrap_or_default()
            .contains("v2")
            || staged.exists()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "staged bundle did not finish swapping in after process exit"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(!staged.exists());
    }
}
