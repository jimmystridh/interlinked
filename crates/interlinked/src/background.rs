//! The foreground window and launch agent take turns owning the same profile.
//! Worker processes hold the native sessions across that handover.
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use agent_history_lib::{AgentHistory, ConversationMeta, HistoryRoots, Settings};
use anyhow::{bail, ensure, Context, Result};
use interlinked_host::jobs;
use interlinked_host::protocol::{self, Event, Request};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::models::Choice;
use crate::runner::{self, Channel, RunSpec};
use crate::state::App;
use crate::workspace::{ContextUsage, Draft, Mode, Start};

const LABEL: &str = "dev.interlinked.background";

#[derive(Serialize, Deserialize)]
struct LocalTurn {
    #[serde(default)]
    browser: Option<interlinked_host::browser::Access>,
    #[serde(default)]
    linked: Vec<crate::catalog::SessionKey>,
    profile: PathBuf,
    source: ConversationMeta,
    target: Option<ConversationMeta>,
    choice: Choice,
    draft: Draft,
    mode: Mode,
    start: Option<Start>,
    usage: Option<ContextUsage>,
    compact: bool,
}

fn profile() -> (HistoryRoots, Settings) {
    let mut roots = HistoryRoots::discover();
    let (_, settings) = crate::providers::Providers::load(Settings::discover(), &mut roots);
    (roots, settings)
}

pub fn launch(history: &AgentHistory, id: Uuid, spec: RunSpec, channel: Channel) -> Result<()> {
    let data = history.data_dir();
    let task = LocalTurn {
        browser: spec.browser,
        linked: spec.linked,
        profile: data.into(),
        source: spec.source,
        target: spec.target,
        choice: spec.choice,
        draft: spec.draft,
        mode: spec.mode,
        start: spec.start,
        usage: spec.usage,
        compact: spec.compact,
    };
    jobs::launch_session(data, id, &task)?;
    crate::computers::ssh::monitor(None, id, None, &channel, spec.commands)
}

fn worker(id: Uuid) -> Result<()> {
    let (roots, _) = profile();
    jobs::serve(
        &roots.data_dir,
        id,
        |task: LocalTurn, ticket, channel, commands, _dir| {
            let (roots, settings) = profile();
            let history = AgentHistory::with_roots(roots);
            ensure!(
                task.profile == history.data_dir(),
                "Profile changed before the turn started"
            );
            runner::run_job(
                &history,
                RunSpec {
                    browser: task.browser,
                    linked: task.linked,
                    settings,
                    source: task.source,
                    target: task.target,
                    choice: task.choice,
                    draft: task.draft,
                    mode: task.mode,
                    start: task.start,
                    usage: task.usage,
                    compact: task.compact,
                    commands,
                },
                channel,
                ticket,
            )
        },
    )
}

fn follow() -> Result<()> {
    let send = |event: Event| protocol::write(io::stdout().lock(), &event);
    send(Event::Hello {
        version: protocol::VERSION,
    })?;
    let mut input = BufReader::new(io::stdin());
    let Request::Follow {
        id,
        live_permissions,
        live_agents,
        lifecycle,
    } = protocol::read(&mut input)?
    else {
        bail!("Expected a turn ID")
    };
    let (roots, _) = profile();
    let result = jobs::follow(
        live_permissions,
        live_agents,
        lifecycle,
        &roots.data_dir,
        id,
        input,
        send,
    );
    send(Event::Done(result.map_err(|e| format!("{e:#}"))))
}

fn lock(dir: &Path, name: &str) -> Result<File> {
    fs::create_dir_all(dir)?;
    Ok(File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(name))?)
}

fn active(file: &File) -> Result<bool> {
    match file.try_lock() {
        Ok(()) => {
            file.unlock()?;
            Ok(false)
        }
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

pub fn foreground() -> Result<File> {
    let data = HistoryRoots::discover().data_dir;
    let ui = lock(&data, "desktop.lock")?;
    ui.try_lock().context("Interlinked is already open")?;
    let daemon = lock(&data, "background.lock")?;
    daemon.lock()?;
    Ok(ui)
}

fn serve() -> Result<()> {
    let roots = HistoryRoots::discover();
    let ui = lock(&roots.data_dir, "desktop.lock")?;
    while active(&ui)? {
        std::thread::sleep(Duration::from_millis(400));
    }
    let daemon = lock(&roots.data_dir, "background.lock")?;
    daemon.try_lock()?;
    if active(&ui)? {
        return Ok(());
    }
    let (_, settings) = profile();
    if !crate::service::Service::load(&settings).background {
        drop(daemon);
        while !active(&ui)? {
            std::thread::sleep(Duration::from_secs(2));
        }
        return Ok(());
    }
    let mut app = App::new(roots, None, None, true);
    app.restore_computers();
    app.start_remote();
    let quit = crate::status_menu::agent(&mut app, || active(&ui))?;
    app.remote = Default::default();
    app.work.flush()?;
    if quit {
        settings.update_section("service", |v| {
            v.insert("background".into(), false.into());
        })?;
        configure(false)?;
    }
    Ok(())
}

pub fn command() -> Option<Result<()>> {
    let mut args = std::env::args().skip(1);
    match args.next()?.as_str() {
        #[cfg(target_os = "macos")]
        "--install-bundle" => Some((|| {
            ensure!(!crate::is_demo(), "Bundle install is disabled in demo mode");
            let source = args.next().context("Missing source .app bundle")?;
            let target = args.next().context("Missing target .app bundle")?;
            match crate::update::stage_or_install(
                &agent_history_lib::paths::data_dir(),
                Path::new(&source),
                Path::new(&target),
            )? {
                crate::update::Outcome::Installed => {
                    println!("Installed {target}");
                }
                crate::update::Outcome::Staged(staged) => {
                    println!(
                        "Staged update at {} (will install automatically when Interlinked quits)",
                        staged.display()
                    );
                }
                crate::update::Outcome::UpToDate => {
                    println!("{target} is already up to date");
                }
            }
            Ok(())
        })()),
        #[cfg(target_os = "macos")]
        "--check-project-folder" => Some((|| {
            ensure!(!crate::is_demo(), "Folder checks are disabled in demo mode");
            let folder = args.next().context("Missing project folder")?;
            runner::check_project_folder(Path::new(&folder))?;
            println!("Project folder opened successfully.");
            Ok(())
        })()),
        "--turn-worker" => Some(
            args.next()
                .context("Missing turn ID")
                .and_then(|s| worker(s.parse()?)),
        ),
        "--follow-turn" => Some(follow()),
        "--background-service" => Some(serve()),
        "--serve" => Some(crate::remote::direct::serve()),
        mode @ ("--pair" | "--pair-url") => {
            let flags: Vec<_> = args.collect();
            let access = crate::remote::Access {
                terminal: flags.iter().any(|a| a == "--terminal"),
                source: flags.iter().any(|a| a == "--source-control"),
                manage: false,
            };
            Some(crate::remote::direct::pair(access, mode == "--pair-url"))
        }
        "--forget-phone" => Some(crate::remote::direct::forget(args.next().as_deref())),
        _ => None,
    }
}

fn plist(exe: &Path) -> Result<String> {
    let exe = exe
        .to_str()
        .context("Invalid path")?
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key><array><string>{exe}</string><string>--background-service</string></array>
<key>KeepAlive</key><true/>
<key>RunAtLoad</key><true/>
<key>ThrottleInterval</key><integer>3</integer>
</dict></plist>"#
    ))
}

pub fn configure(enabled: bool) -> Result<()> {
    let dir = dirs::home_dir()
        .context("No home folder")?
        .join("Library/LaunchAgents");
    let path = dir.join(format!("{LABEL}.plist"));
    let uid = Command::new("/usr/bin/id").arg("-u").output()?;
    ensure!(uid.status.success(), "Could not determine account");
    let domain = format!("gui/{}", String::from_utf8(uid.stdout)?.trim());
    let target = format!("{domain}/{LABEL}");
    let launch = || Command::new("/bin/launchctl");
    let loaded = launch().args(["print", &target]).output()?.status.success();
    if !enabled {
        // Booting out our own LaunchAgent can terminate this process immediately.
        if path.exists() {
            fs::remove_file(path)?;
        }
        if loaded {
            ensure!(
                launch().args(["bootout", &target]).status()?.success(),
                "Could not stop background service"
            );
        }
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    ensure!(
        exe.ends_with("Interlinked.app/Contents/MacOS/interlinked"),
        "Install Interlinked.app before enabling the service"
    );
    fs::create_dir_all(&dir)?;
    let source = plist(&exe)?;
    if fs::read_to_string(&path).ok().as_ref() != Some(&source) {
        let temp = tempfile::NamedTempFile::new_in(&dir)?;
        fs::write(temp.path(), source)?;
        temp.persist(&path)?;
        if loaded {
            ensure!(
                launch().args(["bootout", &target]).status()?.success(),
                "Could not reload background service"
            );
        }
    } else if loaded {
        return Ok(());
    }
    let output = launch().args(["bootstrap", &domain]).arg(path).output()?;
    ensure!(
        output.status.success(),
        "Could not start background service: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_and_service_yield_the_same_profile_before_handoff() {
        let root = tempfile::tempdir().unwrap();
        let first = lock(root.path(), "desktop.lock").unwrap();
        let second = lock(root.path(), "desktop.lock").unwrap();
        assert!(!active(&second).unwrap());
        first.try_lock().unwrap();
        assert!(active(&second).unwrap());
        drop(first);
        assert!(!active(&second).unwrap());
    }

    #[test]
    fn launch_agent_uses_an_escaped_absolute_program_argument() {
        let result = plist(Path::new(
            "/Applications/A & B/Interlinked.app/Contents/MacOS/interlinked",
        ))
        .unwrap();
        assert!(result.contains("A &amp; B"));
        assert!(result.contains("<string>--background-service</string>"));
    }
}
