//! A turn outlives its observer. Only the worker invokes the harness. Reconnecting
//! reads its journal and cannot create another worker or replay a prompt.
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::protocol::{self, Control, Event};
use crate::runner::{Channel, Reply, Update};

const POLL: Duration = Duration::from_millis(100);
const KEEP: Duration = Duration::from_secs(86400);

fn directory(data: &Path, id: Uuid) -> PathBuf {
    data.join("turns").join(id.to_string())
}

fn prune(root: &Path) {
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        if Uuid::parse_str(&entry.file_name().to_string_lossy()).is_err()
            || !entry.file_type().is_ok_and(|t| t.is_dir())
            || !fs::metadata(path.join("finished"))
                .or_else(|_| fs::metadata(&path))
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|d| d > KEEP))
        {
            continue;
        }
        if let Ok(worker) = File::open(path.join("worker")) {
            if worker.try_lock().is_err() {
                continue;
            }
        }
        let _ = fs::remove_dir_all(path);
    }
}

pub fn launch(data: &Path, id: Uuid, input: &impl serde::Serialize) -> Result<()> {
    let encoded = protocol::encode(input)?;
    let dir = directory(data, id);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    let root = dir.parent().unwrap();
    builder.recursive(true).create(root)?;
    prune(root);
    builder
        .recursive(false)
        .create(&dir)
        .context("Turn already submitted or job storage unavailable")?;
    let result = spawn_worker(&dir, id, encoded);
    if result.is_err() {
        let _ = File::create(dir.join("finished"));
    }
    result
}

#[cfg(windows)]
fn spawn_worker(dir: &Path, id: Uuid, encoded: Vec<u8>) -> Result<()> {
    // Windows OpenSSH ends the whole process tree on disconnect. Ask the local
    // process provider to start the same executable under the current account.
    let path = dir.join("request");
    let mut input = File::create_new(&path)?;
    std::io::Write::write_all(&mut input, &encoded)?;
    drop(input);
    let status = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", r#"
            $ErrorActionPreference = 'Stop'
            $ProgressPreference = 'SilentlyContinue'
            $line = '"' + $env:INTERLINKED_WORKER + '" --turn-worker ' + $env:INTERLINKED_TURN
            $result = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{CommandLine = $line}
            exit $result.ReturnValue
        "#])
        .env("INTERLINKED_WORKER", std::env::current_exe()?)
        .env("INTERLINKED_TURN", id.to_string())
        .stdin(Stdio::null()).stdout(Stdio::null()).status();
    if !matches!(&status, Ok(s) if s.success()) {
        let _ = fs::remove_file(path);
        bail!("Could not launch the Windows turn worker: {:?}", status?);
    }
    Ok(())
}

#[cfg(not(windows))]
fn spawn_worker(_dir: &Path, id: Uuid, encoded: Vec<u8>) -> Result<()> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("--turn-worker")
        .arg(id.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    thread::spawn(move || {
        let _ = child.wait();
    });
    std::io::Write::write_all(&mut stdin, &encoded)?;
    Ok(())
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Reply>>>>;

fn convert(update: Update, pending: &Pending) -> Option<Event> {
    Some(match update {
        Update::Bound(id) => Event::Bound(id),
        Update::Working(status) => Event::Status(status),
        Update::Delta(text) => Event::Delta(text),
        Update::Text(text) => Event::Text(text),
        Update::Usage(usage) => Event::Usage(usage),
        Update::Compacted => Event::Compacted,
        Update::Permissions(report) => Event::Permissions(report),
        Update::Agents(agents) => Event::Agents(agents),
        Update::Steered(result) => Event::Steered(result),
        Update::FileChange {
            item_id,
            description,
        } => Event::Change {
            item_id,
            description,
        },
        Update::Approval(a) => {
            pending.lock().unwrap().insert(a.id, a.answer);
            Event::Approval {
                id: a.id,
                title: a.title,
                detail: a.detail,
                prompt: a.prompt,
            }
        }
        Update::Withdraw(id) => {
            pending.lock().unwrap().remove(&id);
            Event::Withdraw(id)
        }
        Update::Finished(_) | Update::Replaying => return None,
    })
}

pub fn worker(
    data: &Path,
    id: Uuid,
    run: impl FnOnce(
        Channel,
        tokio::sync::mpsc::UnboundedReceiver<crate::runner::TurnCommand>,
        &Path,
    ) -> Result<()>,
) -> Result<()> {
    let dir = directory(data, id);
    let guard = File::create_new(dir.join("worker"))?;
    guard.try_lock()?;
    let journal = Arc::new(Mutex::new(File::create_new(dir.join("events"))?));
    let pending = Pending::default();
    let (send_command, commands) = tokio::sync::mpsc::unbounded_channel();
    let (channel, stop) = Channel::new({
        let pending = pending.clone();
        let log = journal.clone();
        let dir = dir.clone();
        move |update| {
            let mut file = log.lock().unwrap();
            if let Some(event) = convert(update, &pending) {
                if let Event::Withdraw(id) = event {
                    let _ = File::create(dir.join(format!("closed-{id}")));
                }
                if protocol::write(&mut *file, &event).is_err() {
                    pending.lock().unwrap().clear();
                }
            }
        }
    });
    let (end, done) = std::sync::mpsc::channel::<()>();
    let controls = dir.clone();
    let receiver = thread::spawn(move || {
        while done
            .recv_timeout(POLL)
            .is_err_and(|e| e == std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            for entry in fs::read_dir(&controls).into_iter().flatten().flatten() {
                if !entry.file_name().to_string_lossy().starts_with("input-") {
                    continue;
                }
                let path = entry.path();
                let control = File::open(&path)
                    .ok()
                    .and_then(|f| protocol::read(&mut BufReader::new(f)).ok());
                let _ = fs::remove_file(path);
                match control {
                    Some(Control::Answer { id, reply }) => {
                        if let Some(answer) = pending.lock().unwrap().remove(&id) {
                            let _ = answer.send(reply);
                        }
                    }
                    Some(Control::Stop) => {
                        pending.lock().unwrap().clear();
                        let _ = stop.send(true);
                    }
                    Some(Control::Turn(command)) => {
                        let _ = send_command.send(command);
                    }
                    None => {}
                }
            }
        }
    });
    let result = run(channel, commands, &dir);
    drop(end);
    let _ = receiver.join();
    protocol::write(
        &mut *journal.lock().unwrap(),
        &Event::Done(result.map_err(|e| format!("{e:#}"))),
    )?;
    File::create(dir.join("finished"))?;
    for entry in fs::read_dir(&dir)?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("input-") {
            let _ = fs::remove_file(entry.path());
        } else if name.starts_with("attachment-") {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

pub fn follow(
    live_permissions: bool,
    live_agents: bool,
    data: &Path,
    id: Uuid,
    mut input: impl BufRead + Send + 'static,
    mut send: impl FnMut(Event) -> Result<()>,
) -> Result<()> {
    let dir = directory(data, id);
    ensure!(
        dir.is_dir(),
        "No running or saved turn. Check the transcript before sending again."
    );
    let controls = dir.clone();
    thread::spawn(move || {
        while let Ok(control) = protocol::read::<Control>(&mut input) {
            if controls.join("finished").exists() {
                break;
            }
            let Ok(mut tmp) = tempfile::NamedTempFile::new_in(&controls) else {
                break;
            };
            if protocol::write(&mut tmp, &control).is_err()
                || tmp
                    .persist(controls.join(format!("input-{}", Uuid::new_v4())))
                    .is_err()
            {
                break;
            }
        }
    });
    let start = Instant::now();
    let mut reader = loop {
        if let Ok(file) = File::open(dir.join("events")) {
            break BufReader::new(file);
        }
        ensure!(
            start.elapsed() < Duration::from_secs(15),
            "Turn did not start. Check the transcript before retrying."
        );
        thread::sleep(POLL);
    };
    send(Event::Replay)?;
    let mut partial = Vec::new();
    let mut unlocked = false;
    let mut heartbeat = Instant::now();
    loop {
        reader.read_until(b'\n', &mut partial)?;
        if partial.last() == Some(&b'\n') {
            let event: Event = serde_json::from_slice(&partial)?;
            partial.clear();
            match event {
                Event::Permissions(_) if !live_permissions => continue,
                Event::Agents(_) if !live_agents => continue,
                Event::Done(outcome) => return outcome.map_err(anyhow::Error::msg),
                Event::Approval { id, .. } if dir.join(format!("closed-{id}")).exists() => continue,
                _ => send(event)?,
            }
            heartbeat = Instant::now();
            continue;
        }
        if unlocked {
            bail!("The worker exited unexpectedly. Check the transcript before retrying.");
        }
        unlocked = match File::open(dir.join("worker"))?.try_lock() {
            Ok(()) => true,
            Err(std::fs::TryLockError::WouldBlock) => false,
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        };
        if heartbeat.elapsed() > Duration::from_secs(8) {
            send(Event::Heartbeat)?;
            heartbeat = Instant::now();
        }
        thread::sleep(POLL);
    }
}
