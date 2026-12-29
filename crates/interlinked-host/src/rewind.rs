//! Checkpoints belong to the computer that runs the turn. Only a file list
//! and a digest of the proposed change go over SSH.
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use agent_history_lib::{AgentHistory, ConversationMeta, Harness, Part, Role};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::catalog::SessionKey;

const MAX_FILES: usize = 8192;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const RETAIN: usize = 20;
const UNAVAILABLE: &str = "File restore needs a checkpoint from an isolated Git worktree.";
const CHANGED: &str = "The worktree changed outside this session. Keep the current files.";
const IN_USE: &str = "Another session or turn uses this worktree. Keep the current files.";

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Request {
    pub key: SessionKey,
    pub cwd: String,
    pub turn: String,
    pub confirm: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Preview {
    pub revision: String,
    pub files: Vec<String>,
    pub backup: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Blob {
    mode: u32,
    data: String,
}

type Files = BTreeMap<String, Blob>;
type Changes = BTreeMap<String, Option<Blob>>;

#[derive(Debug, Serialize, Deserialize)]
struct Checkpoint {
    key: SessionKey,
    turn: String,
    before: String,
    after: String,
    restore: Changes,
}

struct HeldLock(File);

impl Drop for HeldLock {
    fn drop(&mut self) {
        // A concurrent fork can keep a descriptor alive past the end of a preview.
        let _ = self.0.unlock();
    }
}

struct Worktree {
    root: PathBuf,
    storage: PathBuf,
    _lock: HeldLock,
}

pub(crate) struct Recording {
    tree: Worktree,
    before: Option<Snapshot>,
    previous: Option<String>,
}

struct Snapshot {
    index: Vec<u8>,
    files: Files,
}

fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl Snapshot {
    fn revision(&self) -> String {
        let mut h = Sha256::new();
        h.update(Sha256::digest(&self.index));
        for (path, blob) in &self.files {
            h.update((path.len() as u64).to_le_bytes());
            h.update(path);
            h.update(blob.mode.to_le_bytes());
            h.update((blob.data.len() as u64).to_le_bytes());
            h.update(&blob.data);
        }
        format!("{:x}", h.finalize())
    }

    fn reverse(&self, after: &Snapshot) -> Changes {
        self.files
            .keys()
            .chain(after.files.keys())
            .filter(|p| self.files.get(*p) != after.files.get(*p))
            .map(|p| (p.clone(), self.files.get(p).cloned()))
            .collect()
    }
}

fn protected(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == ".git"
        || name == ".env"
        || name.starts_with(".env.")
        || name == ".npmrc"
        || name == ".netrc"
        || name == ".ssh"
        || name == "credentials"
        || name == "credentials.json"
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || [".pem", ".key", ".p12", ".pfx"]
            .iter()
            .any(|ext| name.ends_with(ext))
}

/// Lexical checks for repository paths, including paths in a remote diff.
/// Filesystem access additionally requires the symlink checks in checked_path.
pub fn supported_path(relative: &str) -> bool {
    !relative.is_empty()
        && !relative.contains(['\\', ':'])
        && !relative.chars().any(char::is_control)
        && relative.split('/').all(|piece| {
            !protected(piece)
                && !piece.ends_with(['.', ' '])
                && matches!(
                    Path::new(piece).components().next(),
                    Some(Component::Normal(_))
                )
        })
}

pub(crate) fn checked_path(root: &Path, relative: &str) -> Result<PathBuf> {
    ensure!(supported_path(relative), "Unsupported file path");
    let mut path = root.to_owned();
    for piece in relative.split('/') {
        path.push(piece);
        match path.symlink_metadata() {
            Ok(meta) => {
                ensure!(!meta.is_symlink(), "Can't restore through a symbolic link");
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    ensure!(
                        meta.file_attributes() & 0x400 == 0,
                        "Can't restore through a reparse point"
                    );
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(path)
}

fn read_file(path: &Path, remaining: &mut usize) -> Result<Option<Blob>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        meta.is_file() && meta.len() <= *remaining as u64,
        "Unsupported or oversized file"
    );
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::MetadataExt;
        ensure!(meta.nlink() == 1, "Hard-linked files can't be restored");
        meta.mode() & 0o777
    };
    #[cfg(not(unix))]
    let mode = u32::from(meta.permissions().readonly());
    let mut bytes = Vec::new();
    File::open(path)?
        .take(*remaining as u64 + 1)
        .read_to_end(&mut bytes)?;
    *remaining = remaining
        .checked_sub(bytes.len())
        .context("Worktree is too large")?;
    Ok(Some(Blob {
        mode,
        data: STANDARD.encode(bytes),
    }))
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["-c", "core.fsmonitor=false", "-c", "core.hooksPath="])
        .args(args)
        .output()?;
    ensure!(output.status.success(), UNAVAILABLE);
    Ok(output.stdout)
}

impl Worktree {
    fn open(data: &Path, cwd: &Path, restore: bool) -> Result<Self> {
        let root = cwd.canonicalize()?;
        ensure!(
            root.join(".git")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file()),
            UNAVAILABLE
        );
        let id = digest(root.as_os_str().as_encoded_bytes());
        let storage = data.join("checkpoints").join(id);
        ensure!(!storage.starts_with(&root), UNAVAILABLE);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(&storage)?;
        let lock = File::options()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(storage.join("lock"))?;
        if restore {
            lock.try_lock().map_err(|_| anyhow::anyhow!(IN_USE))?;
        } else {
            lock.try_lock_shared().map_err(|_| {
                anyhow::anyhow!("A file restore is in progress. Try again when it finishes.")
            })?;
        }
        Ok(Self {
            root,
            storage,
            _lock: HeldLock(lock),
        })
    }

    fn index(&self) -> Result<Vec<u8>> {
        let mut info = git(
            &self.root,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-dir",
                "--git-common-dir",
                "--show-toplevel",
                "HEAD",
            ],
        )?;
        let paths = std::str::from_utf8(&info)?.lines().collect::<Vec<_>>();
        ensure!(paths.len() == 4, UNAVAILABLE);
        let git_dir = Path::new(paths[0]).canonicalize()?;
        let common = Path::new(paths[1]).canonicalize()?;
        ensure!(
            git_dir.parent() == Some(common.join("worktrees").as_path())
                && Path::new(paths[2]).canonicalize()? == self.root,
            UNAVAILABLE
        );
        let pointer = fs::read_to_string(git_dir.join("gitdir"))?;
        ensure!(
            Path::new(pointer.trim_end()).canonicalize()? == self.root.join(".git"),
            UNAVAILABLE
        );
        info.extend(git(&self.root, &["ls-files", "--stage", "-z"])?);
        Ok(info)
    }

    fn snapshot(&self) -> Result<Snapshot> {
        let index = self.index()?;
        let list = git(
            &self.root,
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        )?;
        let mut files = Files::new();
        let mut remaining = MAX_BYTES;
        for entry in list.split(|b| *b == 0).filter(|e| !e.is_empty()) {
            let name = std::str::from_utf8(entry)?;
            if name.split('/').any(protected) {
                continue;
            }
            ensure!(files.len() < MAX_FILES, "Too many files to restore");
            let path = checked_path(&self.root, name)?;
            if let Some(blob) = read_file(&path, &mut remaining)? {
                files.insert(name.to_owned(), blob);
            }
        }
        Ok(Snapshot { index, files })
    }

    fn records(&self) -> Result<Vec<PathBuf>> {
        let mut paths = Vec::new();
        for entry in self.storage.read_dir()? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with("turn-")
                && entry.file_type()?.is_file()
            {
                paths.push(entry.path());
            }
        }
        paths.sort_unstable();
        Ok(paths)
    }

    fn save(&self, prefix: &str, value: &impl Serialize) -> Result<PathBuf> {
        let path = self.storage.join(format!(
            "{prefix}-{}-{}.json",
            chrono::Utc::now().timestamp_micros(),
            uuid::Uuid::new_v4()
        ));
        let mut temp = NamedTempFile::new_in(&self.storage)?;
        serde_json::to_writer(&mut temp, value)?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(&path)?;
        Ok(path)
    }

    fn plan(&self, req: &Request, current: &Snapshot) -> Result<Changes> {
        let mut desired = Snapshot {
            index: current.index.clone(),
            files: current.files.clone(),
        };
        for path in self.records()?.iter().rev().take(RETAIN) {
            let point: Checkpoint = serde_json::from_slice(&fs::read(path)?)?;
            ensure!(
                point.key == req.key && point.after == desired.revision(),
                CHANGED
            );
            for (p, blob) in point.restore {
                match blob {
                    Some(blob) => {
                        desired.files.insert(p, blob);
                    }
                    None => {
                        desired.files.remove(&p);
                    }
                }
            }
            ensure!(point.before == desired.revision(), CHANGED);
            if point.turn == req.turn {
                return Ok(desired.reverse(current));
            }
        }
        bail!(UNAVAILABLE)
    }
}

fn prompt_key(history: &AgentHistory, meta: &ConversationMeta) -> Result<Option<(String, String)>> {
    let transcript = crate::handoff::clean(history.get_transcript_for(&meta.locator())?);
    Ok(transcript
        .turns
        .into_iter()
        .rev()
        .find(|t| t.role == Role::User)
        .map(|t| {
            let text = t
                .parts
                .into_iter()
                .filter_map(|p| match p {
                    Part::Text { text, .. } => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            (t.key, text)
        }))
}

impl Recording {
    pub(crate) fn begin(
        history: &AgentHistory,
        cwd: &Path,
        target: Option<&ConversationMeta>,
    ) -> Result<Option<Self>> {
        if !cwd
            .join(".git")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
        {
            return Ok(None);
        }
        let tree = Worktree::open(history.data_dir(), cwd, false)?;
        let mut before = tree.snapshot().ok();
        let previous = if let (Some(meta), Some(_)) = (target, &before) {
            match prompt_key(history, meta) {
                Ok(previous) => previous.map(|p| p.0),
                Err(_) => {
                    before = None;
                    None
                }
            }
        } else {
            None
        };
        Ok(Some(Self {
            tree,
            before,
            previous,
        }))
    }

    pub(crate) fn finish(
        self,
        history: &AgentHistory,
        harness: Harness,
        id: &str,
        cwd: &str,
        prompt: &str,
    ) -> Result<()> {
        let Some(before) = self.before else {
            return Ok(());
        };
        let key = SessionKey {
            harness,
            id: id.to_owned(),
        };
        let meta = crate::transfer::resolve(history, &key, cwd)?;
        let (turn, text) = prompt_key(history, &meta)?.context("No recorded prompt")?;
        ensure!(
            self.previous.as_ref() != Some(&turn)
                && !prompt.trim().is_empty()
                && text.trim() == prompt.trim(),
            "Cannot identify recorded prompt"
        );
        let after = self.tree.snapshot()?;
        ensure!(before.index == after.index, CHANGED);
        let point = Checkpoint {
            key,
            turn,
            before: before.revision(),
            after: after.revision(),
            restore: before.reverse(&after),
        };
        self.tree.save("turn", &point)?;
        for path in self.tree.records()?.into_iter().rev().skip(RETAIN) {
            let _ = fs::remove_file(path);
        }
        Ok(())
    }
}

fn check_file(root: &Path, path: &str, expected: Option<&Blob>) -> Result<PathBuf> {
    let dest = checked_path(root, path)?;
    let mut remaining = MAX_BYTES;
    ensure!(
        read_file(&dest, &mut remaining)?.as_ref() == expected,
        CHANGED
    );
    Ok(dest)
}

fn replace(root: &Path, name: &str, expected: Option<&Blob>, desired: Option<&Blob>) -> Result<()> {
    let path = check_file(root, name, expected)?;
    if let Some(value) = desired {
        let parent = path.parent().context("Missing parent folder")?;
        fs::create_dir_all(parent)?;
        let mut temp = NamedTempFile::new_in(parent)?;
        temp.write_all(&STANDARD.decode(&value.data)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            temp.as_file()
                .set_permissions(fs::Permissions::from_mode(value.mode & 0o777))?;
        }
        #[cfg(not(unix))]
        {
            let mut perms = temp.as_file().metadata()?.permissions();
            perms.set_readonly(value.mode != 0);
            temp.as_file().set_permissions(perms)?;
        }
        temp.as_file().sync_all()?;
        check_file(root, name, expected)?;
        if expected.is_some() {
            temp.persist(path)?;
        } else {
            temp.persist_noclobber(path)?;
        }
    } else {
        ensure!(expected.is_some(), CHANGED);
        fs::remove_file(path)?;
    }
    Ok(())
}

impl Worktree {
    fn apply(&self, current: &Snapshot, changes: &Changes) -> Result<PathBuf> {
        let mut backup = Changes::new();
        for name in changes.keys() {
            let expected = current.files.get(name);
            check_file(&self.root, name, expected)?;
            backup.insert(name.clone(), expected.cloned());
        }
        let saved = self.save("backup", &backup)?;
        let mut done = Vec::new();
        let result = (|| -> Result<()> {
            for (name, value) in changes {
                replace(&self.root, name, backup[name].as_ref(), value.as_ref())?;
                done.push(name);
                check_file(&self.root, name, value.as_ref())?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            let mut failed = Vec::new();
            for name in done.into_iter().rev() {
                if replace(
                    &self.root,
                    name,
                    changes[name].as_ref(),
                    backup[name].as_ref(),
                )
                .is_err()
                {
                    failed.push(name.clone());
                }
            }
            if !failed.is_empty() {
                bail!(
                    "Restore interrupted. Check {}. Backup at {}",
                    failed.join(", "),
                    saved.display()
                );
            }
            return Err(e);
        }
        Ok(saved)
    }

    fn preview(&self, req: &Request, current: &Snapshot) -> Result<Preview> {
        let changes = self.plan(req, current)?;
        let revision = digest(serde_json::to_vec(&(
            &req.key,
            &req.turn,
            current.revision(),
            &changes,
        ))?);
        let mut files = Vec::new();
        for (name, value) in &changes {
            check_file(&self.root, name, current.files.get(name))?;
            let label = match (current.files.contains_key(name), value) {
                (_, None) => "Remove",
                (true, Some(_)) => "Restore",
                (false, Some(_)) => "Recreate",
            };
            files.push(format!("{label}  {name}"));
        }
        let backup = if let Some(token) = &req.confirm {
            ensure!(
                !files.is_empty() && *token == revision,
                "Review the updated list of files first."
            );
            Some(self.apply(current, &changes)?)
        } else {
            None
        };
        Ok(Preview {
            revision,
            files,
            backup,
        })
    }
}

pub fn execute(history: &AgentHistory, req: Request) -> Result<Preview> {
    let meta = crate::transfer::resolve(history, &req.key, &req.cwd)?;
    history.release_worker(&meta)?;
    ensure!(history.blocker(&meta).is_none(), IN_USE);
    let _guard = HeldLock(history.lock_turn(&meta)?);
    let tree = Worktree::open(history.data_dir(), Path::new(&req.cwd), true)?;
    ensure!(!tree.records()?.is_empty(), UNAVAILABLE);
    for other in history.list_sessions(None) {
        if SessionKey::of(&other) != req.key
            && other.path.as_ref().is_some_and(|p| {
                Path::new(p)
                    .canonicalize()
                    .is_ok_and(|dir| dir.starts_with(&tree.root))
            })
        {
            bail!(IN_USE);
        }
    }
    let snapshot = tree.snapshot()?;
    tree.preview(&req, &snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::{tempdir, TempDir};

    fn test_tree() -> (TempDir, Worktree, Request) {
        let dir = tempdir().unwrap();
        let root = dir.path().join("src");
        fs::create_dir(&root).unwrap();
        fs::write(root.join(".git"), "fixture").unwrap();
        let tree = Worktree::open(dir.path(), &root, true).unwrap();
        let req = Request {
            key: SessionKey {
                harness: Harness::Codex,
                id: "one".into(),
            },
            cwd: root.display().to_string(),
            turn: "prompt-1".into(),
            confirm: None,
        };
        (dir, tree, req)
    }

    fn state(tree: &Worktree) -> Snapshot {
        let mut files = Files::new();
        let mut limit = MAX_BYTES;
        for name in ["a", "b", "c"] {
            if let Some(value) = read_file(&tree.root.join(name), &mut limit).unwrap() {
                files.insert(name.into(), value);
            }
        }
        Snapshot {
            files,
            index: vec![0, 1, 2],
        }
    }

    fn point(tree: &Worktree, req: &Request, before: &Snapshot, after: &Snapshot) {
        tree.save(
            "turn",
            &Checkpoint {
                key: req.key.clone(),
                turn: req.turn.clone(),
                before: before.revision(),
                after: after.revision(),
                restore: before.reverse(after),
            },
        )
        .unwrap();
    }

    #[test]
    fn files_require_a_matching_preview_and_are_backed_up_before_multi_turn_restore() {
        let (_dir, tree, mut req) = test_tree();
        fs::write(tree.root.join("a"), b"before").unwrap();
        fs::write(tree.root.join("b"), b"original").unwrap();
        let before = state(&tree);
        fs::write(tree.root.join("a"), b"during").unwrap();
        fs::remove_file(tree.root.join("b")).unwrap();
        let mid = state(&tree);
        point(&tree, &req, &before, &mid);
        fs::write(tree.root.join("c"), b"new").unwrap();
        fs::write(tree.root.join("a"), b"after").unwrap();
        let after = state(&tree);
        point(
            &tree,
            &Request {
                turn: "prompt-2".into(),
                ..req.clone()
            },
            &mid,
            &after,
        );
        let preview = tree.preview(&req, &after).unwrap();
        assert_eq!(preview.files, ["Restore  a", "Recreate  b", "Remove  c"]);
        assert!(preview.backup.is_none());
        assert_eq!(state(&tree).revision(), after.revision());
        req.confirm = Some("stale".into());
        assert!(tree.preview(&req, &after).is_err());
        assert_eq!(state(&tree).revision(), after.revision());
        req.confirm = Some(preview.revision);
        fs::write(tree.root.join("a"), b"manual").unwrap();
        assert!(tree.preview(&req, &after).is_err());
        assert!(tree.preview(&req, &state(&tree)).is_err());
        assert_eq!(fs::read(tree.root.join("a")).unwrap(), b"manual");
        fs::write(tree.root.join("a"), b"after").unwrap();
        let restored = tree.preview(&req, &after).unwrap();
        let backup: Changes =
            serde_json::from_slice(&fs::read(restored.backup.unwrap()).unwrap()).unwrap();
        assert_eq!(backup, after.reverse(&before));
        assert_eq!(state(&tree).revision(), before.revision());
    }

    #[test]
    fn refuses_another_session_or_a_changed_git_index_and_rolls_back_partial_writes() {
        let (_dir, tree, mut req) = test_tree();
        let before = state(&tree);
        for name in ["a", "b"] {
            fs::write(tree.root.join(name), name).unwrap();
        }
        let mut after = state(&tree);
        point(&tree, &req, &before, &after);
        let mut broken = before.reverse(&after);
        broken.insert(
            "b".into(),
            Some(Blob {
                mode: 0,
                data: "%".into(),
            }),
        );
        assert!(tree.apply(&after, &broken).is_err());
        assert_eq!(state(&tree).revision(), after.revision());
        after.index.push(5);
        assert!(tree.preview(&req, &after).is_err());
        req.key.id = "other".into();
        assert!(tree.preview(&req, &state(&tree)).is_err());
    }

    #[test]
    fn refuses_unsafe_paths_and_excludes_an_active_turn() {
        let (dir, tree, _req) = test_tree();
        for path in [
            "../secret",
            "a/../data",
            "/tmp/file",
            "C:\\file",
            "a//b",
            ".git/index",
            ".env.local",
            "dir/identity.key",
        ] {
            assert!(checked_path(&tree.root, path).is_err(), "{path}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path(), tree.root.join("external")).unwrap();
            assert!(checked_path(&tree.root, "external/host").is_err());
        }
        assert!(Worktree::open(dir.path(), &tree.root, false).is_err());
        let root = tree.root.clone();
        #[cfg(unix)]
        let _inherited = tree._lock.0.try_clone().unwrap();
        drop(tree);
        let preview = Worktree::open(dir.path(), &root, true).unwrap();
        drop(preview);
        let _turn = Worktree::open(dir.path(), &root, false).unwrap();
        assert!(Worktree::open(dir.path(), &root, true).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn fixture_records_its_first_prompt_on_the_worktree_host() {
        let dir = tempdir().unwrap();
        let roots =
            agent_history_lib::fixtures::build_fixture_home(dir.path(), 1_773_327_600_000).unwrap();
        let history = AgentHistory::with_roots(roots);
        let root = dir.path().join("code/acme-api-worktrees/retry-backoff");
        let git_dir = dir.path().join("code/acme-api/.git");
        let private = git_dir.join("worktrees/retry-backoff");
        // Complete the fixture's worktree pointers for read-only rev-parse and ls-files.
        fs::create_dir(git_dir.join("refs")).unwrap();
        fs::create_dir(git_dir.join("objects")).unwrap();
        fs::write(private.join("HEAD"), format!("{}\n", "1".repeat(40))).unwrap();
        fs::write(
            private.join("gitdir"),
            format!("{}\n", root.join(".git").display()),
        )
        .unwrap();
        let cwd = root.display().to_string();
        let meta = history
            .list_sessions(Some(Harness::Claude))
            .into_iter()
            .find(|m| m.path.as_deref() == Some(&cwd))
            .unwrap();
        let (turn, text) = prompt_key(&history, &meta).unwrap().unwrap();
        let mut req = Request {
            key: SessionKey::of(&meta),
            turn,
            cwd,
            confirm: None,
        };
        let rec = Recording::begin(&history, &root, None).unwrap().unwrap();
        assert!(rec.before.is_some(), "{:?}", rec.tree.index());
        fs::write(root.join("added.txt"), "result").unwrap();
        fs::write(root.join(".env"), "excluded").unwrap();
        rec.finish(&history, meta.harness, &meta.id, &req.cwd, &text)
            .unwrap();
        let preview = execute(&history, req.clone()).unwrap();
        assert_eq!(preview.files, ["Remove  added.txt"]);
        req.confirm = Some(preview.revision);
        assert!(execute(&history, req).unwrap().backup.is_some());
        assert!(!root.join("added.txt").exists());
        assert!(root.join(".env").exists());
    }
}
