//! A private, file-backed mailbox per Profile and executable build. Requests
//! are single-use bounded frames. The lock, never a saved PID, proves liveness.
use sha2::{Digest, Sha256};
use std::io::Write;

use super::*;

struct Mailbox {
    root: PathBuf,
    live: File,
    admission: File,
}

pub(super) fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(path)?;
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_dir(), "Invalid worker directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let probe = tempfile::NamedTempFile::new_in(path)?;
        ensure!(
            meta.mode() & 0o077 == 0 && meta.uid() == probe.as_file().metadata()?.uid(),
            "Worker directory must be private"
        );
    }
    Ok(())
}

impl Mailbox {
    fn new(data: &Path) -> Result<Self> {
        let exe = std::env::current_exe()?;
        let mut h = Sha256::new();
        h.update(exe.as_os_str().as_encoded_bytes());
        h.update(serde_json::to_vec(&exe.metadata()?.modified()?)?);
        for var in [
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "CODEX_BINARY",
            "CLAUDE_BINARY",
            "PATH",
            "INTERLINKED_NO_SHARING",
            "INTERLINKED_NO_REUSE",
        ] {
            h.update([0]);
            h.update(std::env::var_os(var).unwrap_or_default().as_encoded_bytes());
        }
        let root = data.join("workers-v1").join(format!("{:x}", h.finalize()));
        private_dir(&root)?;
        let open = |name: &str| {
            File::options()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(root.join(name))
        };
        Ok(Self {
            live: open("live")?,
            admission: open("admission")?,
            root,
        })
    }

    fn inbox(&self, id: Uuid) -> PathBuf {
        self.root.join(id.simple().to_string())
    }
    fn current(&self) -> Result<Uuid> {
        Ok(fs::read_to_string(self.root.join("incarnation"))?.parse()?)
    }
    fn register(&self, id: Uuid) -> Result<()> {
        private_dir(&self.inbox(id))?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.root)?;
        write!(tmp, "{id}")?;
        tmp.persist(self.root.join("incarnation"))?;
        Ok(())
    }
}

pub fn launch_session(data: &Path, id: Uuid, input: &impl serde::Serialize) -> Result<()> {
    let encoded = protocol::encode(input)?;
    let mailbox = Mailbox::new(data)?;
    let dir = directory(data, id);
    let start = Instant::now();
    loop {
        match mailbox.admission.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(15) => {
                thread::sleep(POLL)
            }
            Err(e) => return Err(e.into()),
        }
    }
    let root = dir.parent().unwrap();
    private_dir(root)?;
    if !dir.exists() {
        prune(root);
        fs::create_dir(&dir)?;
        File::create_new(dir.join("lifecycle"))?;
        match mailbox.live.try_lock() {
            Ok(()) => {
                mailbox.live.unlock()?;
                spawn_worker(&dir, id, encoded)?;
            }
            Err(fs::TryLockError::WouldBlock) => {
                let incarnation = mailbox.current()?;
                let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
                tmp.write_all(&encoded)?;
                tmp.persist_noclobber(dir.join("request"))?;
                File::create_new(mailbox.inbox(incarnation).join(id.to_string()))?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    while !dir.join("events").is_file() {
        ensure!(start.elapsed()<Duration::from_secs(15),"Submission unconfirmed. Follow the saved job and check the transcript before sending again.");
        thread::sleep(POLL);
    }
    Ok(())
}

type Commands = tokio::sync::mpsc::UnboundedReceiver<crate::runner::TurnCommand>;
pub fn serve<T: serde::de::DeserializeOwned>(
    data: &Path,
    first: Uuid,
    run: impl Fn(T, Option<Uuid>, Channel, Commands, &Path) -> Result<()> + Send + Sync + 'static,
) -> Result<()> {
    let lifecycle = directory(data, first).join("lifecycle").is_file();
    let profile = data;
    let data = data.to_owned();
    let dispatch = move |id, initial| {
        worker(&data, id, |ui, commands, dir| {
            let task = if initial && !cfg!(windows) {
                protocol::read(&mut std::io::stdin().lock())?
            } else {
                let path = dir.join("request");
                ensure!(path.symlink_metadata()?.is_file(), "Invalid job request");
                let input = protocol::read(&mut BufReader::new(File::open(&path)?));
                fs::remove_file(path)?;
                input?
            };
            run(task, lifecycle.then_some(id), ui, commands, dir)
        })
    };
    if !lifecycle {
        return dispatch(first, true);
    }
    let mailbox = Mailbox::new(profile)?;
    mailbox.live.try_lock()?;
    let incarnation = Uuid::new_v4();
    mailbox.register(incarnation)?;
    let inbox = mailbox.inbox(incarnation);
    let dispatch = Arc::new(dispatch);
    let start = |id, initial| {
        let run = dispatch.clone();
        thread::spawn(move || run(id, initial))
    };
    let mut jobs = vec![start(first, true)];
    loop {
        jobs.retain(|job| !job.is_finished());
        for entry in fs::read_dir(&inbox)?.flatten() {
            if !entry.file_type()?.is_file() {
                continue;
            }
            let Ok(id) = Uuid::parse_str(&entry.file_name().to_string_lossy()) else {
                continue;
            };
            fs::remove_file(entry.path())?;
            jobs.push(start(id, false));
        }
        if jobs.is_empty() && !crate::runner::has_workers() && mailbox.admission.try_lock().is_ok()
        {
            if fs::read_dir(&inbox)?.next().is_none() {
                let _ = fs::remove_dir(inbox);
                return Ok(());
            }
            mailbox.admission.unlock()?;
        }
        thread::sleep(POLL);
    }
}
