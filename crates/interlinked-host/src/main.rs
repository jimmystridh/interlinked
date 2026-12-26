//! No listener. SSH authenticates the user and starts this process for one operation.
use std::collections::HashMap;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use agent_history_lib::{
    AgentHistory, ConversationMeta, HistoryRoots, Part, Role, SessionKind, SessionOperation,
    Settings,
};
use anyhow::{ensure, Context, Result};
use interlinked_host::{
    catalog::SessionKey,
    handoff, jobs,
    models::{Choice, PROVIDERS},
    protocol::{self, Control, Event, Message, Request, Session, Target},
    providers,
    runner::{self, Channel, Reply, RunSpec, Update},
    workspace::{Draft, Mode, Start},
};
use tokio::sync::{oneshot, watch};

fn send(event: Event) -> Result<()> {
    protocol::write(io::stdout().lock(), &event)
}

fn sessions(history: &AgentHistory, archived: bool) -> Vec<Session> {
    let sessions: Vec<_> = PROVIDERS
        .into_iter()
        .flat_map(|h| {
            if archived {
                history.list_archived_sessions(Some(h))
            } else {
                history.list_sessions(Some(h))
            }
        })
        .filter(|m| {
            history.supports(
                m,
                if archived {
                    SessionOperation::Unarchive
                } else {
                    SessionOperation::Continue
                },
            ) && m.path.is_some()
        })
        .collect();
    let previews = history.previews(&sessions.iter().collect::<Vec<_>>());
    let mut sessions: Vec<_> = sessions
        .into_iter()
        .zip(previews)
        .map(|(m, p)| {
            let title = m
                .custom_title
                .as_deref()
                .or(p.title.as_deref())
                .or(m.title())
                .or(p.first_prompt.as_deref())
                .unwrap_or(&m.id)
                .lines()
                .next()
                .unwrap_or(&m.id)
                .chars()
                .take(140)
                .collect();
            Session {
                key: SessionKey::of(&m),
                cwd: m.path.unwrap_or_default(),
                title,
                updated: p
                    .last_activity_ms
                    .or(m.updated_at)
                    .or(m.created_at)
                    .unwrap_or_default(),
            }
        })
        .collect();
    sessions.sort_by_key(|s| std::cmp::Reverse(s.updated));
    sessions
}

fn list(history: &AgentHistory) -> Event {
    Event::Catalog {
        jobs: true,
        archived: sessions(history, true),
        presence: true,
        os: std::env::consts::OS.into(),
        home: dirs::home_dir().unwrap_or_default().display().to_string(),
        available: PROVIDERS
            .into_iter()
            .filter(|h| runner::executable(*h).is_ok())
            .collect(),
        sessions: sessions(history, false),
    }
}

fn resolve(history: &AgentHistory, key: &SessionKey, cwd: &str) -> Result<ConversationMeta> {
    resolve_in(history, key, cwd, false)
}

fn resolve_in(
    history: &AgentHistory,
    key: &SessionKey,
    cwd: &str,
    archived: bool,
) -> Result<ConversationMeta> {
    ensure!(PROVIDERS.contains(&key.harness), "Unsupported provider");
    let list = if archived {
        history.list_archived_sessions(Some(key.harness))
    } else {
        history.list_sessions(Some(key.harness))
    };
    let mut matches = list.into_iter().filter(|m| {
        m.id == key.id
            && m.harness == key.harness
            && m.path.as_deref() == Some(cwd)
            && history.supports(
                m,
                if archived {
                    SessionOperation::Unarchive
                } else {
                    SessionOperation::Continue
                },
            )
    });
    let meta = matches
        .next()
        .context("Session missing, moved or archived. Refresh this computer before continuing.")?;
    ensure!(
        matches.next().is_none(),
        "Multiple matching native sessions. Refusing to guess."
    );
    Ok(meta)
}

fn transcript(
    history: &AgentHistory,
    key: SessionKey,
    cwd: &str,
    before: Option<usize>,
    archived: bool,
) -> Result<Event> {
    let meta = resolve_in(history, &key, cwd, archived)?;
    let t = handoff::clean(history.get_transcript_for(&meta.locator())?);
    let mut end = before.unwrap_or(t.turns.len()).min(t.turns.len());
    let mut messages = vec![];
    let mut size = 0;
    while end > 0 && messages.len() < 150 && size < 1_500_000 {
        end -= 1;
        let turn = &t.turns[end];
        let mut body = String::new();
        for part in &turn.parts {
            let text = match part {
                Part::Text { text, .. } | Part::Notice { text, .. } => text.as_str(),
                Part::ToolCall(call) => {
                    body.push_str(&format!(
                        "\n\n{} · {} · {:?}\n\n",
                        call.name, call.target, call.status
                    ));
                    continue;
                }
                Part::Thinking { .. } => continue,
            };
            if !body.is_empty() {
                body.push_str("\n\n");
            }
            body.push_str(text);
        }
        if body.trim().is_empty() {
            continue;
        }
        if body.len() > 256_000 {
            body.truncate(body.floor_char_boundary(256_000));
            body.push_str("\n\n[Truncated on the remote computer]");
        }
        size += body.len();
        messages.push(Message {
            key: turn.key.clone(),
            at: turn.timestamp_ms,
            assistant: turn.role == Role::Assistant,
            body,
        });
    }
    messages.reverse();
    Ok(Event::Transcript {
        messages,
        older: (end > 0).then_some(end),
        busy: if before.is_none() {
            history.blocker(&meta).map(Into::into)
        } else {
            None
        },
    })
}

fn prepare(
    history: &AgentHistory,
    target: Target,
    choice: Choice,
    mode: Mode,
    text: String,
) -> Result<RunSpec> {
    let harness = choice.id.harness;
    ensure!(PROVIDERS.contains(&harness), "Unsupported provider");
    let (source, target, start) = match target {
        Target::Switch {
            cwd,
            source,
            destination,
        } => {
            ensure!(
                source.harness != harness,
                "Switch requires another provider"
            );
            let source = resolve(history, &source, &cwd)?;
            let target = destination
                .map(|key| {
                    ensure!(key.harness == harness, "Mismatched destination provider");
                    resolve(history, &key, &cwd)
                })
                .transpose()?;
            (source, target, None)
        }
        Target::Branch { cwd, seed, fork } => {
            if let Some(key) = &fork {
                ensure!(key.harness == harness, "Cannot fork across providers");
                resolve(history, key, &cwd)?;
            }
            let mut spec = prepare(history, Target::New { cwd }, choice, mode, text)?;
            let start = spec.start.as_mut().unwrap();
            start.seed = seed;
            start.fork = fork;
            return Ok(spec);
        }
        Target::Resume { key, cwd } => {
            ensure!(
                key.harness == harness,
                "Cannot switch provider while resuming a native session"
            );
            let meta = resolve(history, &key, &cwd)?;
            (meta.clone(), Some(meta), None)
        }
        Target::New { cwd } => {
            let dir = Path::new(&cwd);
            ensure!(
                dir.is_absolute() && dir.is_dir(),
                "Choose an existing absolute folder on this computer"
            );
            let key = SessionKey {
                harness,
                id: format!("draft-{}", uuid::Uuid::new_v4()),
            };
            let created = chrono::Utc::now().timestamp_millis();
            let meta = ConversationMeta {
                id: key.id.clone(),
                harness,
                path: Some(cwd.clone()),
                created_at: Some(created),
                updated_at: Some(created),
                file: PathBuf::new(),
                kind: SessionKind::File,
                summary: None,
                custom_title: None,
                git_branch: None,
                model: None,
                archived: false,
            };
            (
                meta,
                None,
                Some(Start {
                    key,
                    cwd,
                    created,
                    seed: None,
                    fork: None,
                    bound: None,
                }),
            )
        }
    };
    let (_, steering) = tokio::sync::mpsc::unbounded_channel();
    Ok(RunSpec {
        settings: Settings::discover(),
        source,
        target,
        choice,
        draft: Draft {
            text,
            ..Default::default()
        },
        mode,
        start,
        usage: None,
        steering,
        compact: false,
    })
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Reply>>>>;

fn controls(mut reader: impl io::BufRead, pending: Pending, stop: watch::Sender<bool>) {
    while let Ok(Control::Answer { id, reply }) = protocol::read(&mut reader) {
        if let Some(answer) = pending.lock().unwrap().remove(&id) {
            let _ = answer.send(reply);
        }
    }
    pending.lock().unwrap().clear();
    let _ = stop.send(true);
}

fn run_turn(history: &AgentHistory, spec: RunSpec, reader: BufReader<io::Stdin>) -> Result<()> {
    let pending = Pending::default();
    let replies = pending.clone();
    let (channel, stop) = Channel::new(move |update| {
        let event = match update {
            Update::Bound(id) => Event::Bound(id),
            Update::Working(status) => Event::Status(status),
            Update::Delta(text) => Event::Delta(text),
            Update::Text(text) => Event::Text(text),
            Update::FileChange {
                item_id,
                description,
            } => Event::Change {
                item_id,
                description,
            },
            Update::Approval(a) => {
                replies.lock().unwrap().insert(a.id, a.answer);
                Event::Approval {
                    id: a.id,
                    title: a.title,
                    detail: a.detail,
                    prompt: a.prompt,
                }
            }
            Update::Withdraw(id) => {
                replies.lock().unwrap().remove(&id);
                Event::Withdraw(id)
            }
            _ => return,
        };
        if send(event).is_err() {
            replies.lock().unwrap().clear();
        }
    });
    let stopped = stop.subscribe();
    thread::spawn(move || controls(reader, pending, stop));
    let result = runner::run(history, spec, channel);
    ensure!(
        !*stopped.borrow(),
        "Turn interrupted. Review the remote transcript before retrying."
    );
    result
}

fn serve() -> Result<()> {
    send(Event::Hello {
        version: protocol::VERSION,
    })?;
    let mut input = BufReader::new(io::stdin());
    let request = protocol::read(&mut input)?;
    let roots = HistoryRoots::discover();
    let history = AgentHistory::with_roots(roots.clone());
    match request {
        Request::Start { id, job } => {
            jobs::launch(&roots.data_dir, id, &job)?;
            jobs::follow(&roots.data_dir, id, input, send)
        }
        Request::Follow { id } => jobs::follow(&roots.data_dir, id, input, send),
        Request::Archive {
            key,
            cwd,
            peer,
            archive,
        } => {
            move_session(&history, key, &cwd, peer, archive)?;
            send(Event::Archived)
        }
        Request::ReadArchive { key, cwd, before } => {
            send(transcript(&history, key, &cwd, before, true)?)
        }
        Request::List => send(list(&history)),
        Request::Presence { watching } => {
            let owners = history.live_sessions();
            let checked = watching
                .into_iter()
                .filter_map(|(key, cwd)| {
                    let meta = resolve(&history, &key, &cwd).ok()?;
                    Some((key, history.blocker(&meta).map(Into::into)))
                })
                .collect();
            send(Event::Presence { owners, checked })
        }
        Request::Read { key, cwd, before } => send(transcript(&history, key, &cwd, before, false)?),
        Request::Models(h) => {
            ensure!(PROVIDERS.contains(&h), "Unsupported provider");
            send(Event::Models(runner::list_models(
                h,
                providers::home(&roots, h),
            )?))
        }
        Request::Turn {
            target,
            choice,
            mode,
            text,
        } => {
            ensure!(!text.trim().is_empty(), "Enter a message");
            run_turn(
                &history,
                prepare(&history, target, choice, mode, text)?,
                input,
            )
        }
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let command = args.next();
    if command.as_deref() == Some("--shell") {
        return shell(&args.next().context("Missing working directory")?);
    }
    if command.as_deref() == Some("--turn-worker") {
        let id = args.next().context("Missing turn ID")?.parse()?;
        let roots = HistoryRoots::discover();
        return jobs::worker(&roots.data_dir, id, |channel, steering, dir| {
            #[cfg(not(windows))]
            let job: protocol::Job = protocol::read(&mut io::stdin().lock())?;
            #[cfg(windows)]
            let job: protocol::Job = {
                let path = dir.join("request");
                let input = protocol::read(&mut BufReader::new(std::fs::File::open(&path)?));
                std::fs::remove_file(path)?;
                input?
            };
            let history = AgentHistory::with_roots(roots.clone());
            ensure!(
                job.compact || !job.text.trim().is_empty() || !job.files.is_empty(),
                "Enter a message"
            );
            let mut spec = prepare(&history, job.target, job.choice, job.mode, job.text)?;
            spec.compact = job.compact;
            spec.usage = job.usage;
            spec.steering = steering;
            spec.draft.files = unpack(dir, job.files)?;
            runner::run(&history, spec, channel)
        });
    }
    if command.as_deref() != Some("--stdio") {
        println!(
            "Interlinked host {} · protocol {}. Use interlinked-host --stdio over SSH.",
            env!("CARGO_PKG_VERSION"),
            protocol::VERSION
        );
        return Ok(());
    }
    send(Event::Done(serve().map_err(|e| format!("{e:#}"))))
}

fn move_session(
    history: &AgentHistory,
    key: SessionKey,
    cwd: &str,
    peer: Option<SessionKey>,
    archive: bool,
) -> Result<()> {
    let root = resolve_in(history, &key, cwd, !archive)?;
    ensure!(
        peer.as_ref().is_none_or(|p| p.harness != key.harness),
        "Invalid linked session"
    );
    let other = peer
        .map(|p| resolve_in(history, &p, cwd, !archive))
        .transpose()?;
    for meta in std::iter::once(&root).chain(other.iter()) {
        if let Some(b) = history.blocker(meta) {
            anyhow::bail!("{}", b.reason("move this session"));
        }
    }
    let change = |meta: &ConversationMeta, archive: bool| {
        if archive {
            history.archive(meta)
        } else {
            history.unarchive(meta)
        }
    };
    let moved = other.as_ref().map(|m| change(m, archive)).transpose()?;
    if let Err(e) = change(&root, archive) {
        if let (Some(peer), Some(outcome)) = (other, moved) {
            change(
                &ConversationMeta {
                    file: outcome.file,
                    archived: archive,
                    ..peer
                },
                !archive,
            )
            .with_context(|| format!("{e}. Cannot roll back linked session"))?;
        }
        return Err(e.into());
    }
    Ok(())
}

fn unpack(dir: &Path, files: Vec<protocol::Attachment>) -> Result<Vec<PathBuf>> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    ensure!(files.len() <= 16, "Attach up to 16 files");
    let mut total = 0;
    let mut paths = Vec::new();
    for (i, file) in files.into_iter().enumerate() {
        let name = file.name;
        ensure!(
            !name.trim().is_empty()
                && !matches!(name.as_str(), "." | "..")
                && !name.contains(['/', '\\', ':'])
                && !name.chars().any(char::is_control)
                && !name.ends_with(['.', ' ']),
            "Invalid attachment name"
        );
        let bytes = STANDARD.decode(&file.base64)?;
        total += bytes.len();
        ensure!(total <= 8 * 1024 * 1024, "Attachments exceed 8 MiB");
        let folder = dir.join(format!("attachment-{i}"));
        std::fs::create_dir(&folder)?;
        let path = folder.join(name);
        std::io::Write::write_all(&mut std::fs::File::create_new(&path)?, &bytes)?;
        paths.push(path);
    }
    Ok(paths)
}

fn shell(encoded: &str) -> Result<()> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let path = PathBuf::from(String::from_utf8(URL_SAFE_NO_PAD.decode(encoded)?)?);
    ensure!(
        path.is_absolute() && path.is_dir(),
        "Working directory unavailable: {}",
        path.display()
    );
    #[cfg(windows)]
    let mut command = {
        let mut cmd = std::process::Command::new(
            which::which("pwsh.exe").or_else(|_| which::which("powershell.exe"))?,
        );
        cmd.arg("-NoLogo");
        cmd
    };
    #[cfg(not(windows))]
    let mut command = {
        let exe = std::env::var_os("SHELL")
            .filter(|p| Path::new(p).is_absolute())
            .unwrap_or_else(|| "/bin/sh".into());
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("-i");
        cmd
    };
    let status = command
        .current_dir(&path)
        .env("TERM", "xterm-256color")
        .status()?;
    ensure!(status.success(), "Shell exited with {status}");
    Ok(())
}
