use super::Repo;
use crate::rewind::checked_path;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};

const MAX_FILE: usize = 512 * 1024;
const PAGE: usize = 200;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    Files {
        query: String,
        offset: usize,
    },
    Read(String),
    Save {
        path: String,
        revision: String,
        text: String,
    },
    History,
    Diff {
        source: Diff,
        path: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Diff {
    Unstaged,
    Staged,
    Branch(String),
    Commit(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Document {
    pub path: String,
    pub text: String,
    pub revision: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Files {
        paths: Vec<String>,
        total: usize,
    },
    Document(Document),
    Saved(Document),
    History(Vec<(String, String)>),
    Patch {
        source: Diff,
        path: Option<String>,
        text: String,
    },
}

pub(super) fn document(repo: &Repo, path: &str) -> Result<Document> {
    let file = checked_path(&repo.root, path)?;
    ensure!(file.is_file(), "Select a regular file");
    let mut bytes = Vec::new();
    fs::File::open(file)?
        .take((MAX_FILE + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_FILE,
        "Files over 512 KiB must be edited externally"
    );
    ensure!(!bytes.contains(&0), "Binary file");
    let revision = format!("{:x}", Sha256::digest(&bytes));
    let text = String::from_utf8(bytes).context("This editor supports UTF-8 text files")?;
    Ok(Document {
        path: path.into(),
        text,
        revision,
    })
}

pub(super) fn save(repo: &Repo, path: &str, revision: String, text: String) -> Result<Document> {
    ensure!(
        text.len() <= MAX_FILE && !text.contains('\0'),
        "Only UTF-8 text up to 512 KiB can be saved"
    );
    let file = checked_path(&repo.root, path)?;
    let permissions = file.metadata()?.permissions();
    ensure!(!permissions.readonly(), "This file is read-only");
    let mut temp = tempfile::NamedTempFile::new_in(file.parent().context("Missing parent")?)?;
    temp.write_all(text.as_bytes())?;
    temp.as_file().set_permissions(permissions)?;
    temp.as_file().sync_all()?;
    ensure!(
        document(repo, path)?.revision == revision,
        "File changed on disk. Copy your edits before reloading."
    );
    temp.persist(&file)?;
    document(repo, path)
}

fn patch(repo: &Repo, source: &Diff, path: Option<&str>) -> Result<String> {
    let mut args = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
    ];
    let range;
    match source {
        Diff::Unstaged => {}
        Diff::Staged => args.push("--cached"),
        Diff::Branch(name) => {
            let base = repo.git(&[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{name}^{{commit}}"),
            ])?;
            range = format!("{}...HEAD", base.trim());
            args.push(&range);
        }
        Diff::Commit(id) => {
            ensure!(
                matches!(id.len(), 40 | 64) && id.bytes().all(|c| c.is_ascii_hexdigit()),
                "Invalid commit"
            );
            args[0] = "show";
            args.extend(["--format=", "--first-parent", id]);
        }
    }
    args.push("--");
    if let Some(path) = path {
        checked_path(&repo.root, path)?;
        args.push(path);
    }
    let text = repo.git(&args)?;
    if text.is_empty() && *source == Diff::Unstaged {
        if let Some(path) = path {
            if !repo
                .git(&[
                    "ls-files",
                    "--others",
                    "--exclude-standard",
                    "-z",
                    "--",
                    path,
                ])?
                .is_empty()
            {
                let doc = document(repo, path)?;
                let lines = doc
                    .text
                    .lines()
                    .map(|line| format!("+{line}\n"))
                    .collect::<String>();
                return Ok(format!(
                    "--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n{lines}",
                    doc.text.lines().count()
                ));
            }
        }
    }
    ensure!(
        text.len() <= 1024 * 1024,
        "Patch exceeds 1 MiB. Select one file."
    );
    Ok(text)
}

pub fn execute(repo: &Repo, request: Request) -> Result<Response> {
    Ok(match request {
        Request::Files { query, offset } => {
            let names = repo.git(&[
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
            ])?;
            let query = query.to_lowercase();
            let paths = names
                .split_terminator('\0')
                .filter(|p| p.to_lowercase().contains(&query))
                .collect::<std::collections::BTreeSet<_>>();
            let total = paths.len();
            Response::Files {
                paths: paths
                    .into_iter()
                    .skip(offset)
                    .take(PAGE)
                    .map(String::from)
                    .collect(),
                total,
            }
        }
        Request::Read(path) => Response::Document(document(repo, &path)?),
        Request::Save {
            path,
            revision,
            text,
        } => Response::Saved(save(repo, &path, revision, text)?),
        Request::History => {
            let log = repo.git(&["log", "-100", "--format=%H%x09%s", "--"])?;
            Response::History(
                log.lines()
                    .filter_map(|s| s.split_once('\t'))
                    .map(|(h, s)| (h.into(), s.into()))
                    .collect(),
            )
        }
        Request::Diff { source, path } => {
            let text = patch(repo, &source, path.as_deref())?;
            Response::Patch { source, path, text }
        }
    })
}
