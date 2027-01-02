//! A turn outlives its observer. Only the worker invokes the harness. Reconnecting
//! reads its journal and cannot create another worker or replay a prompt.
mod broker;
pub use broker::{launch_session, serve};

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
const WORKER_LOST: &str = "The worker exited unexpectedly";

/// A worker that died with its turn, as opposed to one that reported a failure.
pub fn worker_lost(error: &str) -> bool {
    error.contains(WORKER_LOST)
}

pub fn continuations(data: &Path) -> Vec<(Uuid, Uuid)> {
    fs::read_dir(data.join("workers-v1/continuations"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let previous = entry.file_name().to_str()?.parse().ok()?;
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            let next = fs::read_to_string(entry.path()).ok()?.parse().ok()?;
            if !directory(data, next).join("events").is_file() {
                return None;
            }
            Some((previous, next))
        })
        .collect()
}

/// Only a native event on an already-owned connection can create a successor.
pub(crate) fn continuation(
    data: &Path,
    previous: Uuid,
    next: Uuid,
    run: impl FnOnce(
        Channel,
        tokio::sync::mpsc::UnboundedReceiver<crate::runner::TurnCommand>,
    ) -> Result<()>,
) -> Result<()> {
    let root = data.join("workers-v1/continuations");
    broker::private_dir(&root)?;
    broker::private_dir(&data.join("turns"))?;
    let dir = directory(data, next);
    fs::create_dir(&dir)?;
    File::create_new(dir.join("lifecycle"))?;
    worker(data, next, |ui, commands, _| {
        let mut link = tempfile::NamedTempFile::new_in(&root)?;
        std::io::Write::write_all(&mut link, next.to_string().as_bytes())?;
        link.persist_noclobber(root.join(previous.to_string()))?;
        run(ui, commands)
    })
}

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
        if fs::remove_dir_all(path).is_ok() {
            if let Some(data) = root.parent() {
                let _ = fs::remove_file(
                    data.join("workers-v1/continuations")
                        .join(entry.file_name()),
                );
            }
        }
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

fn write_control(dir: &Path, control: &Control) -> Result<()> {
    use std::io::{Seek, Write};
    let mut sequence = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("sequence"))?;
    sequence.lock()?;
    if dir.join("finished").exists() {
        return Ok(());
    }
    let mut value = String::new();
    std::io::Read::read_to_string(&mut sequence, &mut value)?;
    let next = if value.is_empty() {
        1
    } else {
        value
            .parse::<u64>()?
            .checked_add(1)
            .context("Control sequence exhausted")?
    };
    sequence.rewind()?;
    write!(sequence, "{next}")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    protocol::write(&mut tmp, control)?;
    tmp.persist_noclobber(dir.join(format!("input-{next:020}")))?;
    Ok(())
}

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
        Update::Settled => Event::Settled,
        Update::Activity(a) => Event::Activity(a),
        Update::Review(r) => Event::Review(r),
        Update::Plan(p) => Event::Plan(p),
        Update::Foreground(_) | Update::Awaiting(_) => return None,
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
        Update::Finished(_) | Update::Replaying | Update::Restoring | Update::CaughtUp => {
            return None
        }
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
    let journal = Arc::new(Mutex::new(Some(File::create_new(dir.join("events"))?)));
    let pending = Pending::default();
    let (send_command, commands) = tokio::sync::mpsc::unbounded_channel();
    let failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (channel, stop) = Channel::new({
        let failed = failed.clone();
        let pending = pending.clone();
        let log = journal.clone();
        let dir = dir.clone();
        move |update| {
            let mut lock = log.lock().unwrap();
            let Some(file) = lock.as_mut() else { return };
            if let Some(event) = convert(update, &pending) {
                if let Event::Withdraw(id) = event {
                    let _ = File::create(dir.join(format!("closed-{id}")));
                }
                if protocol::write(&mut *file, &event).is_err() {
                    failed.store(true, std::sync::atomic::Ordering::Release);
                }
            }
        }
    });
    let (end, done) = std::sync::mpsc::channel::<()>();
    let controls = dir.clone();
    let controls_failed = failed.clone();
    let cleanup = pending.clone();
    let receiver = thread::spawn(move || {
        while done
            .recv_timeout(POLL)
            .is_err_and(|e| e == std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            if controls_failed.load(std::sync::atomic::Ordering::Acquire) {
                let _ = stop.send(true);
                break;
            }
            let mut inputs = fs::read_dir(&controls)
                .into_iter()
                .flatten()
                .flatten()
                .collect::<Vec<_>>();
            inputs.sort_by_key(|e| e.file_name());
            for entry in inputs {
                if !entry.file_name().to_string_lossy().starts_with("input-") {
                    continue;
                }
                let path = entry.path();
                let control = File::open(&path)
                    .ok()
                    .and_then(|f| protocol::read(&mut BufReader::new(f)).ok());
                let _ = fs::remove_file(path);
                if *stop.borrow() {
                    continue;
                }
                match control {
                    Some(Control::Answer { id, reply }) => {
                        if let Some(answer) = pending.lock().unwrap().remove(&id) {
                            let _ = File::create(controls.join(format!("closed-{id}")));
                            let _ = answer.send(reply);
                        }
                    }
                    Some(Control::Stop) => {
                        let _ = stop.send(true);
                        for id in pending.lock().unwrap().keys() {
                            let _ = File::create(controls.join(format!("closed-{id}")));
                        }
                    }
                    Some(Control::Turn(command)) => {
                        let _ = send_command.send(command);
                    }
                    None => {}
                }
            }
        }
    });
    let stopped = channel.stop_receiver();
    let result = run(channel, commands, &dir);
    drop(end);
    let _ = receiver.join();
    let mut file = journal.lock().unwrap().take().unwrap();
    for (id, _) in cleanup.lock().unwrap().drain() {
        File::create(dir.join(format!("closed-{id}")))?;
        protocol::write(&mut file, &Event::Withdraw(id))?;
    }
    let result = if failed.load(std::sync::atomic::Ordering::Acquire) {
        Err(anyhow::anyhow!(
            "Could not save an event. Check the native transcript before sending again."
        ))
    } else if *stopped.borrow() {
        Err(anyhow::anyhow!(
            "Stopped. Check the transcript before sending again."
        ))
    } else {
        result
    };
    protocol::write(
        &mut file,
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

fn alive(dir: &Path) -> bool {
    File::open(dir.join("worker"))
        .is_ok_and(|f| matches!(f.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)))
}

pub fn follow(
    live_permissions: bool,
    live_agents: bool,
    lifecycle: bool,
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
            if let Control::Answer { id, .. } = &control {
                if controls.join(format!("closed-{id}")).exists() {
                    continue;
                }
            }
            if write_control(&controls, &control).is_err() {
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
    let mut replay = if lifecycle {
        reader.get_ref().metadata()?.len()
    } else {
        0
    };
    if lifecycle && replay == 0 {
        send(Event::CaughtUp)?;
    }
    let mut partial = Vec::new();
    let mut unlocked = false;
    let mut heartbeat = Instant::now();
    loop {
        reader.read_until(b'\n', &mut partial)?;
        if partial.last() == Some(&b'\n') {
            let event: Event = serde_json::from_slice(&partial)?;
            let frame = partial.len();
            partial.clear();
            let caught_up = replay > 0 && replay <= frame as u64;
            replay = replay.saturating_sub(frame as u64);
            match event {
                Event::Permissions(_) if !live_permissions => (),
                Event::Agents(_) if !live_agents => (),
                Event::Settled | Event::Activity(_) | Event::Review(_) | Event::Plan(_)
                    if !lifecycle => {}
                Event::Done(outcome) => return outcome.map_err(anyhow::Error::msg),
                Event::Approval { id, .. }
                    if !alive(&dir) || dir.join(format!("closed-{id}")).exists() => {}
                _ => send(event)?,
            }
            if caught_up {
                send(Event::CaughtUp)?;
            }
            heartbeat = Instant::now();
            continue;
        }
        if unlocked {
            bail!("{WORKER_LOST}. Check the transcript before retrying.");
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
