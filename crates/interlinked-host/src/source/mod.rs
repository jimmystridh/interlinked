//! Repository operations are executed on the computer that owns the checkout.
pub mod git;
pub mod mobile;
pub mod pulls;
pub mod review;
pub mod trees;
mod wtm;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    Mobile(mobile::Call),
    Git(git::Request),
    Review(review::Request),
    Pulls(String, pulls::Request),
    Trees(trees::Request),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Mobile(serde_json::Value),
    Git(git::Response),
    Review(review::Response),
    Pulls(pulls::Response),
    Trees(trees::Response),
}

pub fn execute(
    history: &agent_history_lib::AgentHistory,
    cwd: &str,
    request: Request,
) -> Result<Response> {
    let repo = Repo::open(Path::new(cwd))?;
    Ok(match request {
        Request::Mobile(call) => {
            ensure!(
                Path::new(cwd).canonicalize()? == repo.root.canonicalize()?,
                "Use a session at the Git checkout root"
            );
            Response::Mobile(mobile::execute(&repo, call)?)
        }
        Request::Git(r) => Response::Git(git::execute(&repo, r)?),
        Request::Review(r) => Response::Review(review::execute(&repo, r)?),
        Request::Pulls(name, r) => Response::Pulls(pulls::execute(&repo, &name, r)?),
        Request::Trees(r) => Response::Trees(trees::execute(&repo, history, r)?),
    })
}

pub struct Repo {
    pub root: PathBuf,
}

impl Repo {
    pub fn open(path: &Path) -> Result<Self> {
        ensure!(
            path.is_absolute() && path.is_dir(),
            "Select an existing project folder"
        );
        let here = Self {
            root: path.to_owned(),
        };
        let root = here.git(&["rev-parse", "--show-toplevel"])?;
        let root = PathBuf::from(root.trim_end_matches(['\r', '\n']));
        ensure!(
            root.is_absolute() && root.is_dir(),
            "This folder is outside a Git working tree"
        );
        Ok(Self { root })
    }

    pub fn raw(&self, args: &[&str]) -> Result<Output> {
        run(&self.root, "git", args)
    }

    pub fn git(&self, args: &[&str]) -> Result<String> {
        checked(self.raw(args)?)
    }

    pub fn gh(&self, args: &[&str]) -> Result<String> {
        checked(run(&self.root, "gh", args)?)
    }
}

fn read_output(mut reader: impl Read, max: usize) -> std::io::Result<Vec<u8>> {
    let mut result = Vec::new();
    reader
        .by_ref()
        .take(max as u64 + 1)
        .read_to_end(&mut result)?;
    if result.len() > max {
        std::io::copy(&mut reader, &mut std::io::sink())?;
    }
    Ok(result)
}

fn run(root: &Path, binary: &str, args: &[&str]) -> Result<Output> {
    let mut dirs: Vec<_> = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|dir| dir.is_absolute())
        .collect();
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join(".local/bin"));
    }
    #[cfg(unix)]
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    let path = std::env::join_paths(dirs)?;
    let exe = which::which_in(binary, Some(&path), std::env::current_dir()?)
        .with_context(|| format!("Install {binary} on the session computer"))?;
    let mut command = Command::new(exe);
    if binary == "gh" {
        command.env("GH_HOST", "github.com");
    }
    command
        .current_dir(root)
        .args(args)
        .env("PATH", path)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_EDITOR", "true")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GH_REPO",
    ] {
        command.env_remove(name);
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("Cannot run {binary}"))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    const MAX: usize = 6 * 1024 * 1024;
    let out = thread::spawn(move || read_output(stdout, MAX));
    let err = thread::spawn(move || read_output(stderr, 32 * 1024));
    let until = Instant::now() + Duration::from_secs(50);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{binary} timed out. Check the repository before retrying.");
        }
        thread::sleep(Duration::from_millis(12));
    };
    let stdout = out
        .join()
        .map_err(|_| anyhow::anyhow!("Could not read output"))??;
    let stderr = err
        .join()
        .map_err(|_| anyhow::anyhow!("Could not read errors"))??;
    ensure!(
        stdout.len() <= MAX,
        "Too much output. Narrow your selection and retry."
    );
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

pub fn checked(output: Output) -> Result<String> {
    if !output.status.success() {
        let detail = if output.stderr.is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };
        let message = String::from_utf8_lossy(detail);
        let message = message
            .split_whitespace()
            .map(|word| {
                if word.contains("://") && word.contains('@') {
                    "[private URL]"
                } else {
                    word
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        bail!(
            "{}",
            if message.is_empty() {
                output.status.to_string()
            } else {
                message.chars().take(1200).collect()
            }
        );
    }
    String::from_utf8(output.stdout).context("The repository returned non-UTF-8 text")
}

#[cfg(test)]
mod tests;
