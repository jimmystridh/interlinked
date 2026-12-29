//! No listener. SSH authenticates the user and starts this process for one operation.
use std::collections::HashMap;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use agent_history_lib::{
    AgentHistory, ConversationMeta, HistoryRoots, SessionKind, SessionOperation, Settings,
};
use anyhow::{ensure, Context, Result};
use interlinked_host::{
    catalog::SessionKey,
    handoff, jobs,
    models::{Choice, PROVIDERS},
    protocol::{self, Control, Event, Message, Request, Session, Target},
    providers,
    runner::{self, Channel, Reply, RunSpec, Update},
    transfer::{self, move_session, resolve, resolve_in},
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

fn list(history: &AgentHistory, roots: &HistoryRoots) -> Event {
    Event::Catalog {
        codex_default: Choice::configured_codex(&roots.codex_home),
        transfers: true,
        jobs: true,
        lifecycle: true,
        team_turns: true,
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

fn read_history(
    history: &AgentHistory,
    key: &SessionKey,
    cwd: &str,
    archived: bool,
    child: Option<&str>,
) -> Result<agent_history_lib::Transcript> {
    let meta = resolve_in(history, key, cwd, archived)?;
    let t = handoff::clean(history.get_transcript_for(&meta.locator())?);
    let Some(call) = child else { return Ok(t) };
    let locator = t
        .tool_calls()
        .find(|c| c.key == call)
        .and_then(|c| c.child.as_ref())
        .and_then(|child| history.child_locator(&meta, child))
        .context("Child session unavailable")?;
    Ok(handoff::clean(history.get_transcript_for(&locator)?))
}

fn transcript(
    history: &AgentHistory,
    key: SessionKey,
    cwd: &str,
    before: Option<usize>,
    archived: bool,
    structured: bool,
) -> Result<Event> {
    let meta = resolve_in(history, &key, cwd, archived)?;
    let t = handoff::clean(history.get_transcript_for(&meta.locator())?);
    let busy = if before.is_none() {
        history.admission_blocker(&meta).map(Into::into)
    } else {
        None
    };
    Ok(page(&t, before, structured, busy))
}

fn page(
    t: &agent_history_lib::Transcript,
    before: Option<usize>,
    structured: bool,
    busy: Option<protocol::Busy>,
) -> Event {
    let mut end = before.unwrap_or(t.turns.len()).min(t.turns.len());
    let mut messages = vec![];
    let mut size = 0;
    while end > 0 && messages.len() < 150 && size < 1_500_000 {
        end -= 1;
        if let Some(message) = Message::from_turn(&t.turns[end], structured) {
            size += message.size();
            messages.push(message);
        }
    }
    messages.reverse();
    Event::Transcript {
        runtime: before.is_none().then(|| t.runtime.clone()),
        messages,
        older: (end > 0).then_some(end),
        busy,
    }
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
    let mut linked = Vec::new();
    let (source, target, start) = match target {
        Target::Switch {
            linked: others,
            cwd,
            source,
            destination,
        } => {
            ensure!(
                source.harness != harness,
                "Switch requires another provider"
            );
            linked = others;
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
    let (_, commands) = tokio::sync::mpsc::unbounded_channel();
    Ok(RunSpec {
        browser: None,
        linked,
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
        commands,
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
        Request::Rewind(req) => send(Event::Rewind(interlinked_host::rewind::execute(
            &history, req,
        )?)),
        Request::Start {
            id,
            job,
            live_permissions,
            live_agents,
            lifecycle,
        } => {
            if lifecycle {
                jobs::launch_session(&roots.data_dir, id, &job)?;
            } else {
                jobs::launch(&roots.data_dir, id, &job)?;
            }
            jobs::follow(
                live_permissions,
                live_agents,
                lifecycle,
                &roots.data_dir,
                id,
                input,
                send,
            )
        }
        Request::Follow {
            id,
            live_permissions,
            live_agents,
            lifecycle,
        } => jobs::follow(
            live_permissions,
            live_agents,
            lifecycle,
            &roots.data_dir,
            id,
            input,
            send,
        ),
        Request::ArchiveGroup {
            key,
            cwd,
            peers,
            archive,
        } => {
            interlinked_host::transfer::move_linked(&history, key, &cwd, peers, archive)?;
            send(Event::Archived)
        }
        Request::Archive {
            key,
            cwd,
            peer,
            archive,
        } => {
            move_session(&history, key, &cwd, peer, archive)?;
            send(Event::Archived)
        }
        Request::Detail {
            key,
            cwd,
            archived,
            call,
            child,
        } => {
            let history = read_history(&history, &key, &cwd, archived, child.as_deref())?;
            let tool = history
                .tool_calls()
                .find(|c| c.key == call)
                .context("Command unavailable")?;
            send(Event::Detail(Box::new(protocol::Detail::from_call(
                tool, true,
            ))))
        }
        Request::Child {
            key,
            cwd,
            archived,
            call,
            before,
        } => {
            let child = read_history(&history, &key, &cwd, archived, Some(&call))?;
            send(page(&child, before, true, None))
        }
        Request::ReadArchive {
            key,
            cwd,
            before,
            structured,
        } => send(transcript(&history, key, &cwd, before, true, structured)?),
        Request::Source { cwd, request } => send(Event::Source(Box::new(
            interlinked_host::source::execute(&history, &cwd, *request)?,
        ))),
        Request::ManageMcp { cwd, before, after } => {
            let settings = Settings::discover();
            interlinked_host::mcp::project_change(
                &settings,
                &cwd,
                before.map(|v| *v),
                after.map(|v| *v),
            )?;
            send(Event::ProjectTools(Box::new(
                interlinked_host::mcp::catalog::Catalog::load(&roots, &settings, Some(&cwd), None)?,
            )))
        }
        Request::ProjectTools { cwd, toggle } => send(Event::ProjectTools(Box::new(
            interlinked_host::mcp::catalog::Catalog::load(
                &roots,
                &Settings::discover(),
                Some(&cwd),
                toggle,
            )?,
        ))),
        Request::UsageReport => send(Event::UsageReport(interlinked_host::usage::collect(
            &history,
        ))),
        Request::AccountLimits => send(Event::AccountLimits(interlinked_host::usage::quotas(
            &roots,
        ))),
        Request::Visualization {
            cwd,
            key,
            file,
            archived,
        } => {
            resolve_in(&history, &key, &cwd, archived)?;
            send(Event::Visualization(
                interlinked_host::workspace::visualization(
                    &cwd,
                    &roots.codex_home,
                    &key.id,
                    &file,
                )?,
            ))
        }
        Request::Scratch(id, op) => send(Event::Scratch(interlinked_host::scratch::run(
            &history, id, op,
        )?)),
        Request::ProjectFolder { cwd, create } => send(Event::ProjectFolder(
            interlinked_host::workspace::project_folder(std::path::Path::new(&cwd), create)?,
        )),
        Request::List => send(list(&history, &roots)),
        Request::Transfer(operation) => {
            send(Event::Transfer(transfer::execute(&roots, operation)?))
        }
        Request::Presence {
            watching,
            sync,
            viewed,
        } => {
            let sync = sync.and_then(|data| {
                interlinked_host::continuity::exchange(&roots.data_dir, false, &data)
                    .ok()
                    .flatten()
            });
            let owners = history.visible_workers();
            let checked = watching
                .into_iter()
                .filter_map(|(key, cwd)| {
                    let meta = resolve(&history, &key, &cwd).ok()?;
                    if viewed.contains(&key) {
                        history.view_worker(&meta);
                    }
                    Some((key, history.admission_blocker(&meta).map(Into::into)))
                })
                .collect();
            send(Event::Presence {
                continuations: jobs::continuations(&roots.data_dir),
                owners,
                checked,
                sync,
            })
        }
        Request::Read {
            key,
            cwd,
            before,
            structured,
        } => send(transcript(&history, key, &cwd, before, false, structured)?),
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
    if std::env::args().nth(1).as_deref() == Some("--browser-mcp") {
        return interlinked_host::browser::stdio();
    }
    let mut args = std::env::args().skip(1);
    let command = args.next();
    if command.as_deref() == Some("--mcp-login") {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let raw = URL_SAFE_NO_PAD.decode(args.next().context("Missing login request")?)?;
        let (cwd, harness, name, managed): (String, agent_history_lib::Harness, String, bool) =
            serde_json::from_slice(&raw)?;
        ensure!(
            Path::new(&cwd).is_absolute() && Path::new(&cwd).is_dir(),
            "Invalid project"
        );
        let server = if managed {
            Some(
                interlinked_host::mcp::enabled(&Settings::discover(), harness, &cwd)?
                    .into_iter()
                    .find(|s| s.name == name)
                    .context("Server unavailable")?,
            )
        } else {
            None
        };
        let args = interlinked_host::mcp::auth_args(harness, &name, server.as_ref(), false)?;
        let (program, path) = interlinked_host::runner::executable(harness)?;
        let status = std::process::Command::new(program)
            .args(args)
            .current_dir(cwd)
            .env("PATH", path)
            .status()?;
        ensure!(status.success(), "Authentication failed");
        return Ok(());
    }
    if command.as_deref() == Some("--shell") {
        return shell(&args.next().context("Missing working directory")?);
    }
    if command.as_deref() == Some("--turn-worker") {
        let id = args.next().context("Missing turn ID")?.parse()?;
        let roots = HistoryRoots::discover();
        let data = roots.data_dir.clone();
        return jobs::serve(
            &data,
            id,
            move |job: protocol::Job, ticket, channel, commands, dir| {
                let history = AgentHistory::with_roots(roots.clone());
                ensure!(
                    job.compact || !job.text.trim().is_empty() || !job.files.is_empty(),
                    "Enter a message"
                );
                let mut spec = prepare(&history, job.target, job.choice, job.mode, job.text)?;
                spec.compact = job.compact;
                spec.draft.plan = job.plan;
                spec.draft.guidance = job.guidance;
                spec.usage = job.usage;
                spec.browser = job.browser;
                spec.commands = commands;
                spec.draft.files = unpack(dir, job.files)?;
                runner::run_job(&history, spec, channel, ticket)
            },
        );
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
        ensure!(total <= 32 * 1024 * 1024, "Attachments exceed 32 MiB");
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
