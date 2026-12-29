use std::collections::HashMap;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use interlinked_host::protocol::{self, Control, Event, Request};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdout, Command};
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::Route;
use crate::runner::{Channel, Update};

const SETUP: Duration = Duration::from_secs(25);

pub fn validate(destination: &str) -> Result<()> {
    ensure!(
        !destination.is_empty()
            && destination.len() <= 160
            && destination.matches('@').count() <= 1
            && destination.split('@').all(|part| !part.is_empty()
                && !part.starts_with('-')
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))),
        "Enter an SSH alias, hostname or user@hostname."
    );
    Ok(())
}

pub const OPTIONS: &[&str] = &[
    "-oBatchMode=yes",
    "-oStrictHostKeyChecking=yes",
    "-oClearAllForwardings=yes",
    "-oForwardAgent=no",
    "-oForwardX11=no",
    "-oConnectTimeout=12",
    "-oServerAliveInterval=15",
    "-oServerAliveCountMax=3",
];
fn command(destination: &str) -> Result<Command> {
    validate(destination)?;
    let mut cmd = Command::new("/usr/bin/ssh");
    cmd.arg("-T")
        .args(OPTIONS)
        .args(["--", destination, "interlinked-host --stdio"]);
    Ok(cmd)
}

async fn frame(reader: &mut BufReader<ChildStdout>) -> Result<Event> {
    let mut bytes = Vec::new();
    reader
        .take(protocol::MAX_FRAME as u64)
        .read_until(b'\n', &mut bytes)
        .await?;
    ensure!(
        bytes.last() == Some(&b'\n'),
        "SSH connection closed or oversized message"
    );
    serde_json::from_slice(&bytes).context("Unexpected output from interlinked-host")
}

async fn exchange(
    cmd: Command,
    request: Request,
    turn: Option<(&Route, &Channel)>,
) -> Result<Option<Event>> {
    let (_, mut closed) = tokio::sync::mpsc::unbounded_channel();
    transfer(cmd, request, turn.map(|(r, c)| (Some(r), c)), &mut closed).await
}

async fn transfer(
    mut cmd: Command,
    request: Request,
    turn: Option<(Option<&Route>, &Channel)>,
    commands: &mut tokio::sync::mpsc::UnboundedReceiver<crate::runner::TurnCommand>,
) -> Result<Option<Event>> {
    let durable = matches!(request, Request::Start { .. } | Request::Follow { .. });
    let lifecycle = matches!(
        request,
        Request::Follow {
            lifecycle: true,
            ..
        } | Request::Start {
            lifecycle: true,
            ..
        }
    );
    let following = matches!(request, Request::Follow { .. });
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("Start SSH")?;
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut stderr = child.stderr.take().unwrap();
    let errors = tokio::spawn(async move {
        let mut bytes = Vec::new();
        let _ = (&mut stderr).take(8192).read_to_end(&mut bytes).await;
        let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        String::from_utf8_lossy(&bytes).trim().to_owned()
    });
    let stop = async {
        if let Some((_, ui)) = turn {
            ui.stop_requested().await
        } else {
            std::future::pending().await
        }
    };
    tokio::pin!(stop);
    let hello = tokio::select! {
        biased;
        _ = &mut stop, if !following => bail!("Stopped before sending the prompt"),
        hello = timeout(SETUP, frame(&mut output)) => hello.context("SSH handshake timed out")?,
    };
    match hello {
        Ok(Event::Hello {
            version: protocol::VERSION,
        }) => {}
        Err(e) => {
            let detail = timeout(Duration::from_secs(1), errors)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            bail!("Could not start interlinked-host. Check SSH access and the remote PATH. {detail} ({e})")
        }
        _ => bail!("Incompatible helper. Install the matching interlinked-host build."),
    }
    let request = protocol::encode(&request)?;
    tokio::select! {
        biased;
        _ = &mut stop, if !following => bail!("Stopped before sending the prompt"),
        sent = input.write_all(&request) => sent?,
    }
    let mut commands_open = durable;
    let mut pending = HashMap::new();
    let mut answers = JoinSet::new();
    let mut result = None;
    let mut stopping = false;
    let limit = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(limit);
    loop {
        // Keep the frame future alive while answers or Stop are sent, including mid-line.
        let next = frame(&mut output);
        tokio::pin!(next);
        let event = loop {
            tokio::select! {
                biased;
                _ = &mut limit, if stopping => bail!("Stopped waiting for remote cancellation"),
                explicit = &mut stop, if !stopping => {
                    if durable && !explicit {
                        return Ok(Some(Event::Done(Ok(()))));
                    }
                    limit.as_mut().reset(tokio::time::Instant::now() + Duration::from_secs(8));
                    stopping = true;
                    answers.abort_all();
                    input.write_all(&protocol::encode(&Control::Stop)?).await?;
                }
                command = commands.recv(), if commands_open && !stopping => {
                    if let Some(command) = command {
                        input.write_all(&protocol::encode(&Control::Turn(command))?).await?;
                    } else {
                        commands_open = false;
                    }
                }
                ready=answers.join_next(),if !answers.is_empty()=>{
                    if let Some(Ok((id,Some(reply))))=ready{
                        if pending.remove(&id).is_some() && !stopping{
                            input.write_all(&protocol::encode(&Control::Answer{id,reply})?).await?;
                        }
                    }
                }
                event=&mut next=>break event.context("Connection interrupted. Review the remote session before retrying.")?,
            }
        };
        match event {
            Event::Done(outcome) => {
                if durable {
                    return Ok(Some(Event::Done(outcome)));
                }
                outcome.map_err(anyhow::Error::msg)?;
                return Ok(result);
            }
            data @ (Event::Presence { .. }
            | Event::Source(_)
            | Event::ProjectTools(_)
            | Event::Rewind(_)
            | Event::UsageReport(_)
            | Event::AccountLimits(_)
            | Event::Catalog { .. }
            | Event::Transcript { .. }
            | Event::Detail(_)
            | Event::Transfer(_)
            | Event::Archived
            | Event::Models(_))
                if turn.is_none() =>
            {
                ensure!(result.is_none(), "Unexpected extra SSH response");
                result = Some(data);
            }
            event => {
                let (route, ui) = turn.context("Unexpected turn event")?;
                match event {
                    Event::Replay => {
                        ui.send(Update::Replaying);
                        if lifecycle {
                            ui.send(Update::Restoring);
                        }
                    }
                    Event::CaughtUp => ui.send(Update::CaughtUp),
                    Event::Heartbeat => {}
                    Event::Usage(u) => ui.send(Update::Usage(u)),
                    Event::Permissions(report) => ui.send(Update::Permissions(report)),
                    Event::Agents(agents) => ui.send(Update::Agents(agents)),
                    Event::Settled => ui.send(Update::Settled),
                    Event::Activity(a) => ui.send(Update::Activity(a)),
                    Event::Review(r) => ui.send(Update::Review(r)),
                    Event::Plan(p) => ui.send(Update::Plan(p)),
                    Event::Steered(result) => ui.send(Update::Steered(result)),
                    Event::Compacted => ui.send(Update::Compacted),
                    Event::Bound(id) => {
                        ensure!(
                            !id.is_empty()
                                && route
                                    .and_then(|r| r.native.as_ref())
                                    .is_none_or(|key| key.id == id),
                            "Unexpected native session ID"
                        );
                        ui.send(Update::Bound(
                            route.map(|r| r.host.scope(&id)).unwrap_or(id),
                        ));
                    }
                    Event::Status(s) => ui.send(Update::Working(s)),
                    Event::Delta(text) => ui.send(Update::Delta(text)),
                    Event::Text(text) => ui.send(Update::Text(text)),
                    Event::Change {
                        item_id,
                        description,
                    } => ui.send(Update::FileChange {
                        item_id,
                        description,
                    }),
                    Event::Approval {
                        id,
                        prompt,
                        title,
                        detail,
                    } => {
                        if !stopping {
                            ensure!(!pending.contains_key(&id), "Duplicate approval");
                            let ui = ui.clone();
                            pending.insert(
                                id,
                                answers.spawn(async move {
                                    (id, ui.ask_observer(prompt, title, detail).await)
                                }),
                            );
                        }
                    }
                    Event::Withdraw(id) => {
                        if let Some(task) = pending.remove(&id) {
                            task.abort();
                        }
                    }
                    _ => bail!("Unexpected SSH response"),
                }
            }
        }
    }
}

pub fn fetch(dest: &str, request: Request) -> Result<Event> {
    let cmd = command(dest)?;
    let deadline = match &request {
        Request::UsageReport => Duration::from_secs(10 * 60),
        Request::Source { .. } => Duration::from_secs(180),
        _ => Duration::from_secs(65),
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            timeout(deadline, exchange(cmd, request, None))
                .await
                .context("Remote request timed out")??
                .context("Missing response from remote computer")
        })
}

pub fn monitor(
    route: Option<&Route>,
    id: uuid::Uuid,
    initial: Option<Request>,
    ui: &Channel,
    mut commands: tokio::sync::mpsc::UnboundedReceiver<crate::runner::TurnCommand>,
) -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut initial = initial;
            let mut backoff = 1;
            let mut cancelling = false;
            loop {
                let cmd = if let Some(route) = route {
                    command(&route.host.destination)?
                } else {
                    let mut cmd = Command::new(std::env::current_exe()?);
                    cmd.arg("--follow-turn");
                    cmd
                };
                let request = initial.take().unwrap_or(Request::Follow {
                    id,
                    live_permissions: true,
                    live_agents: true,
                    lifecycle: route.is_none_or(|r| r.lifecycle),
                });
                let connected = tokio::time::Instant::now();
                match transfer(cmd, request, Some((route, ui)), &mut commands).await {
                    Ok(Some(Event::Done(outcome))) => return outcome.map_err(anyhow::Error::msg),
                    Ok(_) => bail!("Incomplete turn response"),
                    Err(error) if cancelling => {
                        return Err(error.context(
                            "Could not confirm cancellation. Check the session on the host.",
                        ))
                    }
                    Err(error) if route.is_none() && backoff >= 8 => return Err(error),
                    Err(_) => {
                        if connected.elapsed() > Duration::from_secs(30) {
                            backoff = 1;
                        }
                        ui.send(Update::Working("Reconnecting to the same turn…".into()));
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(backoff)) => (),
                            explicit = ui.stop_requested() => {
                                if !explicit { return Ok(()); }
                                cancelling = true;
                            }
                        }
                        backoff = (backoff * 2).min(30);
                    }
                }
            }
        })
}

pub fn run(route: &Route, request: Request, channel: &Channel) -> Result<()> {
    let cmd = command(&route.host.destination)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(exchange(cmd, request, Some((route, channel))))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{Prompt, Reply};
    use agent_history_lib::Harness;
    use interlinked_host::{models::Choice, protocol::Target, workspace::Mode};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};

    fn test_route(cwd: String) -> Route {
        Route {
            host: super::super::Host {
                id: uuid::Uuid::nil(),
                destination: "pc".into(),
                enabled: true,
                shared: false,
            },
            cwd,
            native: None,
            jobs: true,
            team_turns: true,
            lifecycle: true,
            archived: false,
            pair: None,
            cache: Default::default(),
        }
    }

    fn turn(route: &Route) -> Request {
        Request::Turn {
            target: Target::New {
                cwd: route.cwd.clone(),
            },
            choice: Choice::default_for(Harness::Codex),
            mode: Mode::Supervised,
            text: "Check the project".into(),
        }
    }

    fn script(body: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-ec", body]);
        cmd
    }

    #[tokio::test]
    async fn cancellation_before_hello_and_interrupted_frames_never_retry() {
        let route = test_route("/work".into());
        let (ui, stop) = Channel::new(|_| panic!("No response expected"));
        stop.send(true).unwrap();
        let err = timeout(
            Duration::from_secs(3),
            exchange(script("read request"), turn(&route), Some((&route, &ui))),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(err.to_string().contains("Stopped before"));
        let (ui, _stop) = Channel::new(|_| panic!("No response expected"));
        let cmd = script(
            r#"echo '{"Hello":{"version":1}}'
            read request
            printf '%s' '{"Delta":"partial'"#,
        );
        let err = exchange(cmd, turn(&route), Some((&route, &ui)))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("interrupted"));
    }

    #[tokio::test]
    async fn stopping_an_active_turn_sends_the_stop_control() {
        let route = test_route("/work".into());
        let (started, mut ready) = tokio::sync::mpsc::unbounded_channel();
        let (ui, stop) = Channel::new(move |u| {
            if matches!(u, Update::Delta(_)) {
                started.send(()).unwrap();
            }
        });
        let cmd = script(
            r#"echo '{"Hello":{"version":1}}'
            read request
            echo '{"Delta":"starting"}'
            read control
            test "$control" = '"Stop"'
            echo '{"Done":{"Err":"interrupted on host"}}'"#,
        );
        let future = exchange(cmd, turn(&route), Some((&route, &ui)));
        let signal = async {
            ready.recv().await.unwrap();
            stop.send(true).unwrap();
        };
        let (result, ()) = timeout(Duration::from_secs(5), async {
            tokio::join!(future, signal)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap_err().to_string(), "interrupted on host");
    }

    #[tokio::test]
    #[ignore = "set INTERLINKED_TEST_HOST to an absolute path to the freshly built helper"]
    async fn host_round_trip_with_two_approvals() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let fixture = root.join("fixture");
        fs::write(
            &fixture,
            include_str!("../../../interlinked-host/tests/fixtures/codex.sh"),
        )
        .unwrap();
        fs::set_permissions(&fixture, fs::Permissions::from_mode(0o700)).unwrap();
        let route = test_route(root.display().to_string());
        let mut cmd = Command::new(std::env::var_os("INTERLINKED_TEST_HOST").unwrap());
        cmd.arg("--stdio")
            .current_dir(root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root)
            .env("XDG_DATA_HOME", root)
            .env("CODEX_HOME", root.join(".codex"))
            .env("CODEX_BINARY", fixture);
        // The SDK dispatches approvals independently of streamed text.
        let seen = Arc::new(Mutex::new((Vec::new(), Vec::new())));
        let log = seen.clone();
        let (ui, _stop) = Channel::new(move |update| {
            let mut log = log.lock().unwrap();
            let (events, approvals) = &mut *log;
            match update {
                Update::Approval(a) => {
                    approvals.push(a.prompt);
                    a.answer.send(Reply::Decline).unwrap();
                }
                Update::Bound(id) => events.push(id),
                Update::Delta(text) => events.push(text),
                _ => {}
            }
        });
        timeout(
            Duration::from_secs(10),
            exchange(cmd, turn(&route), Some((&route, &ui))),
        )
        .await
        .unwrap()
        .unwrap();
        let log = seen.lock().unwrap();
        let (events, approvals) = &*log;
        assert_eq!(events, &[route.host.scope("session-1"), "Hi".into()]);
        assert_eq!(
            approvals,
            &[Prompt::Command, Prompt::FileChange("edit-1".into())]
        );
        let requests = fs::read_to_string(root.join("requests")).unwrap();
        assert_eq!(requests.matches("\"decision\":\"decline\"").count(), 2);
    }

    #[test]
    fn only_a_fixed_remote_command_and_valid_ssh_destination_are_passed() {
        for dest in ["-V", "x; id", "host\nid", "a@b@c", "u@-o", "a b", ""] {
            assert!(command(dest).is_err());
        }
        let cmd = command("user@linux.tailnet.ts.net").unwrap();
        let args = cmd
            .as_std()
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            &args[args.len() - 3..],
            [
                "--",
                "user@linux.tailnet.ts.net",
                "interlinked-host --stdio"
            ]
        );
        assert!(args.contains(&"-oStrictHostKeyChecking=yes"));
    }
}
