use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::thread;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use rune::Waker;

pub enum Input {
    Write(Vec<u8>),
    Resize((u16, u16)),
}
pub enum Output {
    Bytes(Vec<u8>),
    Exited(String),
}

pub struct Shell {
    input: Sender<Input>,
    output: Receiver<Output>,
    #[cfg(target_os = "macos")]
    wake: Option<Waker>,
}

#[derive(Clone)]
struct Sink {
    tx: SyncSender<Output>,
    wake: Option<Waker>,
}
impl Sink {
    fn send(&self, event: Output) -> bool {
        if self.tx.send(event).is_err() {
            return false;
        }
        if let Some(wake) = &self.wake {
            wake();
        }
        true
    }
}

#[cfg(target_os = "macos")]
use crate::terminal::{HEIGHT, INITIAL, WIDTH};
#[cfg(not(target_os = "macos"))]
const WIDTH: f32 = 8.;
#[cfg(not(target_os = "macos"))]
const HEIGHT: f32 = 17.;
#[cfg(not(target_os = "macos"))]
const INITIAL: (u16, u16) = (100, 24);
fn size((cols, rows): (u16, u16)) -> PtySize {
    PtySize {
        cols,
        rows,
        pixel_width: cols * WIDTH.round() as u16,
        pixel_height: rows * HEIGHT as u16,
    }
}

pub(crate) fn remote(route: &crate::computers::Route) -> Result<CommandBuilder> {
    use crate::computers::ssh;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let destination = &route.host.destination;
    ssh::validate(destination)?;
    ensure!(
        route.jobs,
        "Update interlinked-host to use remote terminals"
    );
    let mut cmd = CommandBuilder::new("/usr/bin/ssh");
    cmd.arg("-tt");
    for flag in ssh::OPTIONS {
        cmd.arg(*flag);
    }
    cmd.arg("--");
    cmd.arg(destination);
    cmd.arg(format!(
        "interlinked-host --shell {}",
        URL_SAFE_NO_PAD.encode(route.cwd.as_bytes())
    ));
    Ok(cmd)
}

impl Shell {
    pub fn login(cwd: String, wake: Option<Waker>) -> Self {
        Self::spawn(wake, move || {
            ensure!(
                std::path::Path::new(&cwd).is_dir(),
                "Working directory unavailable: {cwd}"
            );
            #[cfg(windows)]
            let mut command = CommandBuilder::new("powershell.exe");
            #[cfg(not(windows))]
            let mut command = {
                let program = std::env::var_os("SHELL")
                    .filter(|p| std::path::Path::new(p).is_absolute())
                    .unwrap_or_else(|| {
                        if cfg!(target_os = "macos") {
                            "/bin/zsh".into()
                        } else {
                            "/bin/sh".into()
                        }
                    });
                let mut command = CommandBuilder::new(program);
                command.arg("-l");
                command
            };
            command.cwd(cwd);
            Ok(command)
        })
    }

    pub(crate) fn spawn(
        wake: Option<Waker>,
        build: impl FnOnce() -> Result<CommandBuilder> + Send + 'static,
    ) -> Self {
        let (input, rx) = mpsc::channel();
        let (tx, output) = mpsc::sync_channel(8);
        let sink = Sink {
            tx,
            wake: wake.clone(),
        };
        thread::spawn(move || {
            let result = build().and_then(|cmd| run(cmd, rx, sink.clone()));
            sink.send(Output::Exited(match result {
                Ok(status) => status,
                Err(e) => format!("{e:#}"),
            }));
        });
        Self {
            input,
            output,
            #[cfg(target_os = "macos")]
            wake,
        }
    }

    pub fn send(&self, input: Input) {
        let _ = self.input.send(input);
    }
    pub fn read(&self) -> Option<Output> {
        self.output.try_recv().ok()
    }
    #[cfg(target_os = "macos")]
    pub fn reschedule(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}

fn run(mut command: CommandBuilder, input: Receiver<Input>, sink: Sink) -> Result<String> {
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    command.env("TERM_PROGRAM", "Interlinked");
    let pair = native_pty_system().openpty(size(INITIAL))?;
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let mut child = pair
        .slave
        .spawn_command(command)
        .context("Couldn't start shell")?;
    drop(pair.slave);
    thread::spawn(move || {
        let mut bytes = [0; 16384];
        loop {
            match reader.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => {
                    if !sink.send(Output::Bytes(bytes[..n].to_vec())) {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    thread::spawn(move || {
        while let Ok(bytes) = rx.recv() {
            if writer
                .write_all(&bytes)
                .and_then(|_| writer.flush())
                .is_err()
            {
                break;
            }
        }
    });
    loop {
        if let Some(exit) = child.try_wait()? {
            return Ok(format!("Exited · {exit}"));
        }
        match input.recv_timeout(Duration::from_millis(150)) {
            Ok(Input::Write(bytes)) => {
                if tx.send(bytes).is_err() {
                    break;
                }
            }
            Ok(Input::Resize(dimensions)) => {
                let _ = pair.master.resize(size(dimensions));
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
    let _ = child.kill();
    child.wait()?;
    Ok("Closed".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shell_runs_in_its_own_directory_and_tracks_window_size() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let cwd = root.clone();
        let shell = Shell::spawn(None, move || {
            let mut cmd = CommandBuilder::new("/bin/sh");
            cmd.env_clear();
            cmd.env("HOME", &cwd);
            cmd.env("PATH", "/usr/bin:/bin");
            cmd.cwd(cwd);
            Ok(cmd)
        });
        shell.send(Input::Resize((92, 17)));
        shell.send(Input::Write(
            b"pwd; stty size; printf '\\033[32mready\\033[0m\\n'; exit\r".to_vec(),
        ));
        let mut output = String::new();
        let stop = std::time::Instant::now() + Duration::from_secs(8);
        let mut exited = false;
        while std::time::Instant::now() < stop {
            match shell.output.recv_timeout(Duration::from_millis(200)) {
                Ok(Output::Bytes(bytes)) => output.push_str(&String::from_utf8_lossy(&bytes)),
                Ok(Output::Exited(status)) => {
                    assert!(status.starts_with("Exited"), "{status}");
                    exited = true;
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        assert!(
            exited
                && output.contains(root.to_str().unwrap())
                && output.contains("17 92")
                && output.contains("\x1b[32mready"),
            "{output}"
        );
    }
}
