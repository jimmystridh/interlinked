//! Ship Git objects and both layers of edits into a separate managed worktree.
use super::{export, install, revision, Snapshot, Source};
use crate::catalog::SessionKey;
use crate::rewind::checked_path;
use crate::source::{git, trees, Repo};
use agent_history_lib::{AgentHistory, HistoryRoots};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const BLOCK: usize = 4 * 1024 * 1024;
const MAX: u64 = 256 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    Base(String),
    Prepare {
        source: Source,
        base: String,
    },
    Read {
        ticket: Uuid,
        offset: u64,
    },
    Write {
        ticket: Uuid,
        offset: u64,
        data: String,
    },
    Discard(Uuid),
    Import {
        ticket: Uuid,
        digest: String,
        cwd: String,
        sessions: Vec<Snapshot>,
        #[serde(default)]
        layout: trees::Layout,
    },
    Archive {
        source: Source,
        history: String,
        workspace: String,
    },
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Base(String),
    Prepared {
        ticket: Uuid,
        total: u64,
        digest: String,
        workspace: String,
    },
    Data(String),
    Ok,
    Imported {
        keys: Vec<SessionKey>,
        cwd: String,
    },
}
#[derive(Serialize, Deserialize)]
struct Changes {
    head: String,
    subfolder: String,
    staged: String,
    unstaged: String,
    files: Vec<(String, String, bool)>,
}
#[derive(Serialize, Deserialize)]
struct Package {
    destination: String,
    base: String,
    bundle: String,
    changes: Changes,
}
fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn oid(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|c| c.is_ascii_hexdigit())
}
fn file_bytes(path: &Path, remaining: &mut u64) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= *remaining,
        "Only regular files within the 256 MiB transfer limit can be moved"
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(*remaining + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= *remaining, "Transfer exceeds 256 MiB");
    *remaining -= bytes.len() as u64;
    Ok(bytes)
}
fn diff(repo: &Repo, staged: bool, remaining: &mut u64) -> Result<String> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("changes.patch");
    let out = format!("--output={}", path.display());
    let mut args = vec![
        "diff",
        "--binary",
        "--full-index",
        "--no-color",
        "--no-textconv",
        "--no-ext-diff",
        "--no-renames",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        &out,
    ];
    if staged {
        args.extend(["--cached", "HEAD"]);
    }
    args.push("--");
    repo.git(&args)?;
    Ok(STANDARD.encode(file_bytes(&path, remaining)?))
}
fn snapshot(cwd: &str) -> Result<(Repo, Changes)> {
    let path = Path::new(cwd);
    let repo = Repo::open(path)?;
    let st = git::status(&repo)?;
    ensure!(
        !st.merging && !st.changes.iter().any(|c| c.conflict),
        "Finish resolving the merge before transferring code"
    );
    ensure!(
        oid(&st.head),
        "Commit at least once before transferring code"
    );
    let subfolder = path
        .canonicalize()?
        .strip_prefix(repo.root.canonicalize()?)?
        .to_str()
        .context("Unsupported working directory")?
        .replace('\\', "/");
    let mut files = vec![];
    let mut remaining = MAX;
    let tracked = repo.git(&["ls-files", "-s", "-z"])?;
    ensure!(
        !tracked
            .split_terminator('\0')
            .any(|entry| entry.starts_with("160000 ")),
        "Use history-only transfer for submodule projects"
    );
    for change in st.changes {
        let path = checked_path(&repo.root, &change.path).with_context(|| {
            format!(
                "Cannot transfer {}. Check for private files or links.",
                change.path
            )
        })?;
        if change.staged == '?' {
            let bytes = file_bytes(&path, &mut remaining)?;
            #[cfg(unix)]
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                path.metadata()?.permissions().mode() & 0o111 != 0
            };
            #[cfg(not(unix))]
            let executable = false;
            files.push((change.path, STANDARD.encode(bytes), executable));
        }
    }
    let changes = Changes {
        head: st.head,
        subfolder,
        staged: diff(&repo, true, &mut remaining)?,
        unstaged: diff(&repo, false, &mut remaining)?,
        files,
    };
    Ok((repo, changes))
}

fn recent(repo: &Repo) -> Result<String> {
    repo.git(&["rev-list", "--max-count=8192", "HEAD"])
}

fn pack(cwd: &str, revisions: String) -> Result<(Vec<u8>, String)> {
    let destination = revisions
        .lines()
        .next()
        .context("Commit at least once on the destination")?
        .to_owned();
    ensure!(revisions.lines().all(oid), "Invalid destination revision");
    let (repo, changes) = snapshot(cwd)?;
    let workspace = sha(&serde_json::to_vec(&changes)?);
    let base = if repo
        .raw(&["merge-base", "--is-ancestor", &destination, &changes.head])?
        .status
        .success()
    {
        destination.clone()
    } else {
        let known = recent(&repo)?;
        let known = known.lines().collect::<std::collections::HashSet<_>>();
        revisions.lines().find(|candidate|known.contains(candidate)).context("No common commit found. Fetch the source branch in the destination checkout, then try again.")?.to_owned()
    };
    let bundle = if base == changes.head {
        String::new()
    } else {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("objects.bundle");
        repo.git(&[
            "bundle",
            "create",
            path.to_str().context("Invalid temporary folder")?,
            "HEAD",
            &format!("^{base}"),
        ])?;
        ensure!(
            git::head(&repo)? == changes.head,
            "The branch changed. Retry the transfer."
        );
        STANDARD.encode(file_bytes(&path, &mut { MAX })?)
    };
    let bytes = serde_json::to_vec(&Package {
        destination,
        base,
        changes,
        bundle,
    })?;
    ensure!(bytes.len() as u64 <= MAX * 2, "Transfer is too large");
    let data = zstd::encode_all(bytes.as_slice(), 3)?;
    ensure!(data.len() as u64 <= MAX, "Transfer exceeds 256 MiB");
    Ok((data, workspace))
}

fn apply(repo: &Repo, encoded: &str, index: bool) -> Result<()> {
    if encoded.is_empty() {
        return Ok(());
    }
    let mut patch = tempfile::NamedTempFile::new()?;
    patch.write_all(&STANDARD.decode(encoded)?)?;
    let path = patch.path().to_str().context("Invalid patch path")?;
    let mut args = vec!["apply", "--binary", "--whitespace=nowarn"];
    if index {
        args.push("--index");
    }
    args.extend(["--", path]);
    repo.git(&args)?;
    Ok(())
}
fn unpack(
    history: &AgentHistory,
    cwd: &str,
    data: Vec<u8>,
    layout: trees::Layout,
) -> Result<String> {
    let repo = Repo::open(Path::new(cwd))?;
    let decoder = zstd::Decoder::new(data.as_slice())?;
    let Package {
        destination,
        base,
        bundle,
        changes,
    } = serde_json::from_reader(decoder.take(MAX * 2))?;
    ensure!(
        oid(&base)
            && oid(&changes.head)
            && git::head(&repo)? == destination
            && repo
                .raw(&["merge-base", "--is-ancestor", &base, &destination])?
                .status
                .success(),
        "Destination changed during the transfer"
    );
    if base != changes.head {
        let mut file = tempfile::NamedTempFile::new()?;
        file.write_all(&STANDARD.decode(bundle)?)?;
        let path = file.path().to_str().context("Invalid bundle path")?;
        repo.git(&["bundle", "verify", path])?;
        ensure!(
            repo.git(&["bundle", "list-heads", path, "HEAD"])?.trim()
                == format!("{} HEAD", changes.head),
            "Transfer revision mismatch"
        );
        repo.git(&["bundle", "unbundle", path])?;
        ensure!(
            repo.raw(&["merge-base", "--is-ancestor", &base, &changes.head])?
                .status
                .success(),
            "Unrelated project history"
        );
    }
    let branch = format!(
        "session/import-{}",
        &Uuid::new_v4().simple().to_string()[..12]
    );
    let trees::Response::Created(tree) = trees::execute(
        &repo,
        history,
        trees::Request::Create {
            branch: branch.clone(),
            base: changes.head,
            cleanup: false,
            layout,
        },
    )?
    else {
        bail!("Worktree not created")
    };
    let restore = || -> Result<String> {
        let target = Repo::open(Path::new(&tree.path))?;
        ensure!(
            git::status(&target)?.changes.is_empty(),
            "New checkout has local edits"
        );
        apply(&target, &changes.staged, true)?;
        apply(&target, &changes.unstaged, false)?;
        for (name, encoded, executable) in changes.files {
            let path = checked_path(&target.root, &name)?;
            fs::create_dir_all(path.parent().context("Missing parent")?)?;
            let mut f = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(path)?;
            f.write_all(&STANDARD.decode(encoded)?)?;
            #[cfg(unix)]
            if executable {
                use std::os::unix::fs::PermissionsExt;
                f.set_permissions(fs::Permissions::from_mode(0o755))?;
            }
            #[cfg(not(unix))]
            let _ = executable;
        }
        let folder = if changes.subfolder.is_empty() {
            target.root
        } else {
            checked_path(&target.root, &changes.subfolder)?
        };
        ensure!(
            folder.is_dir(),
            "Session subfolder was not present in the new checkout"
        );
        Ok(folder.display().to_string())
    };
    restore().with_context(|| {
        format!(
            "The source is safe. Inspect the new checkout {branch} at {}",
            tree.path
        )
    })
}

fn spool(history: &AgentHistory, ticket: Uuid) -> Result<PathBuf> {
    let root = history.data_dir().join("workspace/migrations");
    let mut dir = fs::DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.create(&root)?;
    Ok(root.join(format!("{ticket}.bin")))
}

pub(super) fn execute(
    roots: &HistoryRoots,
    history: &AgentHistory,
    op: Request,
) -> Result<Response> {
    Ok(match op {
        Request::Base(cwd) => Response::Base(recent(&Repo::open(Path::new(&cwd))?)?),
        Request::Prepare { source, base } => {
            export(history, &source)?;
            let (bytes, workspace) = pack(&source.cwd, base)?;
            let ticket = Uuid::new_v4();
            let path = spool(history, ticket)?;
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(path)?
                .write_all(&bytes)?;
            Response::Prepared {
                ticket,
                total: bytes.len() as u64,
                digest: sha(&bytes),
                workspace,
            }
        }
        Request::Read { ticket, offset } => {
            let mut f = fs::File::open(spool(history, ticket)?)?;
            f.seek(SeekFrom::Start(offset))?;
            let mut bytes = Vec::new();
            f.take(BLOCK as u64).read_to_end(&mut bytes)?;
            Response::Data(STANDARD.encode(bytes))
        }
        Request::Write {
            ticket,
            offset,
            data,
        } => {
            let bytes = STANDARD.decode(data)?;
            ensure!(
                !bytes.is_empty() && bytes.len() <= BLOCK && offset <= MAX - bytes.len() as u64,
                "Invalid transfer chunk"
            );
            let mut f = fs::OpenOptions::new()
                .append(true)
                .create_new(offset == 0)
                .open(spool(history, ticket)?)?;
            ensure!(f.metadata()?.len() == offset, "Out-of-order transfer chunk");
            f.write_all(&bytes)?;
            Response::Ok
        }
        Request::Discard(ticket) => {
            let _ = fs::remove_file(spool(history, ticket)?);
            Response::Ok
        }
        Request::Import {
            ticket,
            digest,
            cwd,
            sessions,
            layout,
        } => {
            for s in &sessions {
                crate::runner::executable(s.key.harness)?;
            }
            let path = spool(history, ticket)?;
            let bytes = file_bytes(&path, &mut { MAX })?;
            ensure!(sha(&bytes) == digest, "Transfer verification failed");
            let cwd = unpack(history, &cwd, bytes, layout)?;
            let keys = install(history, roots, &cwd, sessions).with_context(|| {
                format!("Kept the original session. Code was restored at {cwd}")
            })?;
            Response::Imported { keys, cwd }
        }
        Request::Archive {
            source,
            history: previous,
            workspace,
        } => {
            let sessions = export(history, &source)?;
            ensure!(
                revision(&sessions) == previous
                    && sha(&serde_json::to_vec(&snapshot(&source.cwd)?.1)?) == workspace,
                "Session or code changed. Kept the original."
            );
            super::move_session(history, source.key, &source.cwd, source.peer, true)?;
            Response::Ok
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migrate_an_unpushed_commit_index_worktree_and_binary_without_changing_either_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let data = HistoryRoots::under_home(dir.path());
        let history = AgentHistory::with_roots(data);
        let source = dir.path().join("source");
        fs::create_dir(&source).unwrap();
        let s = Repo {
            root: source.clone(),
        };
        s.git(&["init", "--initial-branch=trunk"]).unwrap();
        for (k, v) in [
            ("user.email", "test@example.invalid"),
            ("user.name", "Test"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", "disabled-hooks"),
            ("core.autocrlf", "false"),
        ] {
            s.git(&["config", k, v]).unwrap();
        }
        fs::write(source.join(".gitignore"), "ignored\n").unwrap();
        fs::write(source.join("readme"), "base\n").unwrap();
        s.git(&["add", "."]).unwrap();
        s.git(&["commit", "-m", "base"]).unwrap();
        let dest = dir.path().join("other project");
        s.git(&["clone", "--no-local", ".", dest.to_str().unwrap()])
            .unwrap();
        let target = Repo::open(&dest).unwrap();
        target.git(&["config", "core.autocrlf", "false"]).unwrap();
        let before = recent(&target).unwrap();
        target
            .git(&[
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=disabled-hooks",
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "independent work",
            ])
            .unwrap();
        let base = recent(&target).unwrap();
        fs::write(dest.join("readme"), "do not replace\n").unwrap();
        fs::write(source.join("readme"), "commit\n").unwrap();
        s.git(&["commit", "-am", "local only"]).unwrap();
        fs::write(source.join("readme"), "index\n").unwrap();
        s.git(&["add", "readme"]).unwrap();
        fs::write(source.join("readme"), "working\n").unwrap();
        fs::write(source.join("ignored"), "do not send").unwrap();
        fs::write(source.join("new.bin"), [1, 2, 0, 255]).unwrap();
        let (stale, _) = pack(source.to_str().unwrap(), before).unwrap();
        assert!(unpack(
            &history,
            dest.to_str().unwrap(),
            stale,
            trees::Layout::default()
        )
        .is_err());
        let (package, revision) = pack(source.to_str().unwrap(), base.clone()).unwrap();
        let path = unpack(
            &history,
            dest.to_str().unwrap(),
            package,
            trees::Layout::default(),
        )
        .unwrap();
        let new = Repo::open(Path::new(&path)).unwrap();
        assert_eq!(git::head(&new).unwrap(), git::head(&s).unwrap());
        assert_eq!(new.git(&["show", ":readme"]).unwrap(), "index\n");
        assert_eq!(
            fs::read_to_string(new.root.join("readme")).unwrap(),
            "working\n"
        );
        assert_eq!(fs::read(new.root.join("new.bin")).unwrap(), [1, 2, 0, 255]);
        assert!(!new.root.join("ignored").exists());
        assert_eq!(
            fs::read_to_string(dest.join("readme")).unwrap(),
            "do not replace\n"
        );
        assert_eq!(recent(&target).unwrap(), base);
        fs::write(source.join("readme"), "later\n").unwrap();
        assert_ne!(
            sha(&serde_json::to_vec(&snapshot(source.to_str().unwrap()).unwrap().1).unwrap()),
            revision
        );
        fs::write(source.join(".env"), "sensitive").unwrap();
        assert!(pack(source.to_str().unwrap(), base).is_err());
    }
}
