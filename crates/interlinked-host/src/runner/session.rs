//! An owner is either checked out by a job, parked here, or shutting down.
//! The native guard moves with it. An idle file alone grants no authority.
use std::fs::{self, File};
use std::path::Path;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Mutex,
};
use std::time::Instant;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::*;

const IDLE: Duration = Duration::from_secs(120);
const VIEWED: Duration = Duration::from_secs(480);

pub(super) fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .expect("Session runtime")
    })
}

enum Engine {
    Antigravity(Box<antigravity::Acp>),
    Claude(Box<ClaudeTurn>),
    Codex(Box<codex::Connection>),
}

struct Binding {
    data: PathBuf,
    native: String,
    job: Uuid,
    mode: Mode,
}

struct Owner {
    binding: Option<Binding>,
    engine: Engine,
    guard: File,
    runtime: Uuid,
    config: [u8; 32],
    uses: u64,
    process: Option<(u32, u64)>,
    antigravity: Option<(PathBuf, String)>,
}

struct Parked {
    owner: Owner,
    since: Instant,
    check: Instant,
    generation: Uuid,
    _lease: File,
}

type Registry = Mutex<HashMap<PathBuf, Parked>>;
static CLOSING: AtomicUsize = AtomicUsize::new(0);
fn registry() -> &'static Registry {
    static IDLE_OWNERS: OnceLock<Registry> = OnceLock::new();
    IDLE_OWNERS.get_or_init(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_millis(250));
            sweep(Instant::now(), None);
        });
        Registry::default()
    })
}

pub fn has_workers() -> bool {
    !registry().lock().unwrap().is_empty() || CLOSING.load(Ordering::Acquire) > 0
}

fn status(path: &Path, owner: &Owner, generation: Uuid, reason: &str) {
    let _ = (|| -> Result<()> {
        let file = tempfile::NamedTempFile::new_in(path)?;
        serde_json::to_writer(
            &file,
            &serde_json::json!({"version":1,"runtime":owner.runtime,"generation":generation,"jobs":owner.uses,"state":reason}),
        )?;
        file.persist(path.join("state"))?;
        Ok(())
    })();
}

impl Owner {
    async fn close_after_job(self) {
        if self.binding.is_none() || !matches!(self.engine, Engine::Codex(_)) {
            return self.close().await;
        }
        // A shared server can outlive a stopped job. Finish the job promptly
        // while the same close future keeps the writer guard until safe release.
        let mut close = Box::pin(self.close());
        if timeout(codex::STOP_GRACE, &mut close).await.is_err() {
            CLOSING.fetch_add(1, Ordering::Release);
            tokio::spawn(async move {
                close.await;
                CLOSING.fetch_sub(1, Ordering::Release);
            });
        }
    }

    async fn close(self) {
        let _ = self.disconnect().await.unlock();
    }
    async fn disconnect(self) -> File {
        match self.engine {
            Engine::Claude(mut c) => {
                let _ = timeout(INTERRUPT_WAIT, c.query.stop()).await;
            }
            Engine::Antigravity(c) => c.close().await,
            Engine::Codex(c) => c.close().await,
        }
        self.guard
    }

    fn alive(&self) -> bool {
        match &self.engine {
            Engine::Claude(c) => !c.invalid && !c.messages.is_closed(),
            Engine::Antigravity(c) => c.alive(),
            Engine::Codex(c) => c.alive(),
        }
    }

    fn awakened(&mut self) -> bool {
        if self.binding.is_none() {
            return false;
        }
        match &mut self.engine {
            Engine::Claude(c) => c.awakened(),
            Engine::Antigravity(c) => c.awakened(),
            Engine::Codex(c) => c.awakened(),
        }
    }

    fn observe(mut self, path: PathBuf) {
        let Some(binding) = self.binding.as_mut() else {
            return;
        };
        let next = Uuid::new_v4();
        let previous = std::mem::replace(&mut binding.job, next);
        let id = binding.native.clone();
        let data = binding.data.clone();
        let mode = binding.mode;
        let mut retain = false;
        self.uses += 1;
        status(&path, &self, next, "native activity");
        let saved = crate::jobs::continuation(&data, previous, next, |ui, mut commands| {
            let ui = ui.tracked(next, self.runtime);
            let result = runtime().block_on(async {
                match &mut self.engine {
                    Engine::Claude(c) => c.run(&id, None, false, &mut commands, &ui).await,
                    Engine::Antigravity(c) => c.execute(None, &ui, &mut commands).await,
                    Engine::Codex(c) => c.resume_activity(&ui, commands).await,
                }
            });
            retain = result.is_ok()
                && !*ui.stop.borrow()
                && self.alive()
                && match &self.engine {
                    Engine::Claude(c) => *c.policy.borrow() == mode,
                    _ => true,
                };
            result
        });
        if saved.is_ok() && retain {
            self.park(path)
        } else {
            runtime().block_on(self.close());
        }
    }

    fn park(self, path: PathBuf) {
        let generation = Uuid::new_v4();
        let lease = (|| -> Result<File> {
            fs::create_dir_all(&path)?;
            fs::write(path.join("generation"), generation.simple().to_string())?;
            let lease = File::create(path.join("idle"))?;
            lease.try_lock()?;
            Ok(lease)
        })();
        let Ok(lease) = lease else {
            runtime().block_on(self.close());
            return;
        };
        status(&path, &self, generation, "idle");
        let since = Instant::now();
        registry().lock().unwrap().insert(
            path,
            Parked {
                owner: self,
                since,
                check: since,
                generation,
                _lease: lease,
            },
        );
    }
}

fn process_start(pid: u32) -> Option<u64> {
    use sysinfo::*;
    let id = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[id]),
        true,
        ProcessRefreshKind::nothing(),
    );
    let process = system.process(id)?;
    (process.parent()?.as_u32() == std::process::id()).then(|| process.start_time())
}

// Only descendants of this exact SDK process can defer release.
fn listening(process: Option<(u32, u64)>) -> Option<bool> {
    use sysinfo::*;
    let Some((pid, start)) = process else {
        return Some(false);
    };
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let root = Pid::from_u32(pid);
    if system.process(root).is_none_or(|p| p.start_time() != start) {
        return Some(false);
    }
    let mut children = vec![root];
    let mut i = 0;
    while i < children.len() {
        let parent = children[i];
        for (id, p) in system.processes() {
            if p.parent() == Some(parent) && p.start_time() >= start && !children.contains(id) {
                children.push(*id);
            }
        }
        i += 1;
    }
    if children.len() == 1 {
        return Some(false);
    }
    let ids = children[1..]
        .iter()
        .map(|p| p.as_u32().to_string())
        .collect::<Vec<_>>()
        .join(",");
    #[cfg(unix)]
    {
        let (lsof, flags) = if cfg!(target_os = "macos") {
            // A TCP query needs no mount metadata. Skip blocking stat calls
            // and their warnings, including those from Time Machine volumes.
            ("/usr/sbin/lsof", "-nPbw")
        } else {
            ("lsof", "-nP")
        };
        let out = std::process::Command::new(lsof)
            .args([flags, "-a", "-p", &ids, "-iTCP", "-sTCP:LISTEN", "-Fp"])
            .output()
            .ok()?;
        if out.status.success() {
            return Some(true);
        }
        if out.status.code() == Some(1) && out.stdout.is_empty() && out.stderr.is_empty() {
            return Some(false);
        }
        None
    }
    #[cfg(not(unix))]
    {
        let out = std::process::Command::new("netstat")
            .args(["-ano", "-p", "tcp"])
            .output()
            .ok()?;
        out.status.success().then(|| {
            String::from_utf8_lossy(&out.stdout).lines().any(|line| {
                line.contains("LISTENING")
                    && ids
                        .split(',')
                        .any(|p| line.split_whitespace().last() == Some(p))
            })
        })
    }
}

fn due(elapsed: Duration, viewed: bool) -> bool {
    elapsed >= if viewed { VIEWED } else { IDLE }
}

pub(super) fn sweep(now: Instant, only: Option<&Path>) {
    let ready = {
        let mut map = registry().lock().unwrap();
        let ids: Vec<_> = map
            .iter_mut()
            .filter(|(k, _)| only.is_none_or(|p| p == k.as_path()))
            .filter_map(|(k, p)| p.owner.awakened().then(|| k.clone()))
            .collect();
        ids.into_iter()
            .map(|k| {
                CLOSING.fetch_add(1, Ordering::Release);
                let p = map.remove(&k).unwrap();
                (k, p.owner)
            })
            .collect::<Vec<_>>()
    };
    for (path, owner) in ready {
        std::thread::spawn(move || {
            owner.observe(path);
            CLOSING.fetch_sub(1, Ordering::Release);
        });
    }
    let candidates: Vec<_> = registry()
        .lock()
        .unwrap()
        .iter()
        .filter(|(path, _)| only.is_none_or(|target| target == path.as_path()))
        .map(|(path, p)| {
            (
                path.clone(),
                p.generation,
                p.since,
                p.check,
                p.owner.process,
                p.owner.antigravity.clone(),
                p.owner.alive(),
            )
        })
        .collect();
    for (path, generation, since, check, process, antigravity, alive) in candidates {
        let release = path.join(format!("release-{}", generation.simple()));
        let forced = release.exists();
        if alive
            && !forced
            && (check > now
                || !due(
                    now.saturating_duration_since(since),
                    path.join("view")
                        .metadata()
                        .and_then(|m| m.modified())
                        .is_ok_and(|t| t.elapsed().is_ok_and(|d| d < Duration::from_secs(20))),
                ))
        {
            continue;
        }
        let native_busy = alive
            && antigravity.is_some_and(|(home, id)| {
                agent_history_lib::AntigravityReader::with_home(home).not_fully_idle(&id)
            });
        let listener = if alive {
            listening(process)
        } else {
            Some(false)
        };
        let mut map = registry().lock().unwrap();
        let Some(p) = map.get_mut(&path).filter(|p| p.generation == generation) else {
            continue;
        };
        if p.owner.awakened() {
            continue;
        }
        if native_busy || listener != Some(false) {
            p.check = now + Duration::from_secs(30);
            let runtime = p.owner.runtime;
            drop(map);
            let _ = fs::remove_file(release);
            let _ = fs::write(
                path.join("retained"),
                format!(
                    "{runtime} {}",
                    if native_busy {
                        "Antigravity background work"
                    } else if listener.is_some() {
                        "listening"
                    } else {
                        "probe unavailable"
                    }
                ),
            );
            continue;
        }
        let parked = map.remove(&path).unwrap();
        CLOSING.fetch_add(1, Ordering::Release);
        drop(map);
        let _ = fs::remove_file(release);
        let _ = fs::remove_file(path.join("retained"));
        status(
            &path,
            &parked.owner,
            generation,
            if forced { "release" } else { "expired" },
        );
        runtime().spawn(async move {
            parked.owner.close().await;
            drop(parked._lease);
            CLOSING.fetch_sub(1, Ordering::Release);
        });
    }
}

pub fn shutdown_local() {
    let parked: Vec<_> = registry().lock().unwrap().drain().map(|(_, p)| p).collect();
    runtime().block_on(async {
        let mut tasks = tokio::task::JoinSet::new();
        for p in parked {
            tasks.spawn(async move {
                p.owner.close().await;
                drop(p._lease);
            });
        }
        while tasks.join_next().await.is_some() {}
    });
}

pub fn release_all(data: &Path) -> Result<()> {
    let root = data.join("workers-v1/owners");
    let mut paths = Vec::new();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        if let Ok(generation) = fs::read_to_string(path.join("generation")) {
            if let Ok(generation) = Uuid::parse_str(&generation) {
                if File::open(path.join("idle"))
                    .is_ok_and(|f| matches!(f.try_lock_shared(), Err(fs::TryLockError::WouldBlock)))
                {
                    File::create(path.join(format!("release-{}", generation.simple())))?;
                    paths.push(path);
                }
            }
        }
    }
    for _ in 0..100 {
        if paths
            .iter()
            .all(|p| File::open(p.join("idle")).is_ok_and(|f| f.try_lock_shared().is_ok()))
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    bail!("A Session still has dependent work. Wait for it before changing accounts.")
}

fn fingerprint(history: &AgentHistory, req: &Request) -> Result<[u8; 32]> {
    let mut h = Sha256::new();
    let canonical = |p: &Path| {
        for ancestor in p.ancestors() {
            if let Ok(base) = ancestor.canonicalize() {
                return if ancestor == p {
                    base
                } else {
                    base.join(p.strip_prefix(ancestor).unwrap())
                };
            }
        }
        p.to_owned()
    };
    let binary = req.binary.metadata()?;
    for path in [
        history.data_dir(),
        &req.home,
        &req.binary,
        Path::new(&req.cwd),
    ] {
        let p = canonical(path);
        h.update(p.as_os_str().as_encoded_bytes());
        h.update([0]);
    }
    h.update(req.path.as_encoded_bytes());
    for name in [
        "config.toml",
        "settings.json",
        "settings.local.json",
        "auth.json",
        ".credentials.json",
    ] {
        let file = req.home.join(name);
        if let Ok(meta) = file.metadata() {
            h.update(serde_json::to_vec(&(name, meta.modified()?, meta.len()))?);
        }
    }
    let fixed_settings =
        (req.choice.id.harness != Harness::Codex).then_some((&req.choice, req.mode));
    h.update(serde_json::to_vec(&(
        binary.modified()?,
        binary.len(),
        &req.servers,
        &req.hidden_skills,
        fixed_settings,
    ))?);
    Ok(h.finalize().into())
}

pub(super) struct Claim {
    owner: Option<Owner>,
    guard: Option<File>,
    path: PathBuf,
    retain: bool,
    config: [u8; 32],
}

fn acquire(history: &AgentHistory, native: &ConversationMeta) -> Result<File> {
    if let Some(b) = history.blocker(native) {
        bail!("{}", b.reason("continue here"))
    }
    Ok(history.lock_turn(native)?)
}

pub(super) fn claim(
    history: &AgentHistory,
    native: &ConversationMeta,
    req: &Request,
    reuse: bool,
) -> Result<Claim> {
    let path = history.worker_path(native.harness, &native.id);
    let config = fingerprint(history, req)?;
    let retain = reuse && !req.compact && std::env::var_os("INTERLINKED_NO_REUSE").is_none();
    let mut owner = if req.new_session {
        None
    } else {
        let mut map = registry().lock().unwrap();
        ensure!(
            !map.get_mut(&path).is_some_and(|p| p.owner.awakened()),
            "Native work just started. Wait for the Session to reconnect."
        );
        map.remove(&path).map(|p| p.owner)
    };
    let mut guard = None;
    if owner
        .as_ref()
        .is_some_and(|o| !retain || o.config != config || !o.alive())
    {
        let old = owner.take().unwrap();
        if old.alive()
            && (listening(old.process) != Some(false)
                || (native.harness == Harness::Antigravity
                    && history.antigravity_reader().not_fully_idle(&native.id)))
        {
            old.park(path);
            bail!("A dependent process is still running. Wait before changing settings.")
        }
        guard = Some(runtime().block_on(old.disconnect()));
        if let Some(b) = history.native_blocker(native) {
            bail!("{}", b.reason("continue here"))
        }
    }
    if owner.is_none()
        && guard.is_none()
        && !(req.new_session && matches!(native.harness, Harness::Codex | Harness::Antigravity))
    {
        if !req.new_session {
            history.release_worker(native)?;
        }
        guard = Some(acquire(history, native)?);
    }
    Ok(Claim {
        owner,
        guard,
        path,
        retain,
        config,
    })
}

impl Claim {
    pub(super) async fn execute(
        &mut self,
        history: &AgentHistory,
        mut native: ConversationMeta,
        mut req: Request,
        ui: Channel,
        job: Option<Uuid>,
        browser: bool,
    ) -> Result<()> {
        self.retain &= !browser;
        let harness = native.harness;

        if *ui.stop.borrow() {
            self.retain = false;
            return Ok(());
        }
        if self.owner.is_none() {
            let (engine, runtime) = match harness {
                Harness::Antigravity => {
                    let acp = antigravity::Acp::open(
                        &req,
                        &ui,
                        Some(history.antigravity_reader().home().to_owned()),
                    )
                    .await?;
                    if req.new_session {
                        native.id = acp.id().to_owned();
                        self.path = history.worker_path(harness, &native.id);
                        self.guard = Some(history.lock_turn(&native)?);
                    }
                    (Engine::Antigravity(Box::new(acp)), Uuid::new_v4())
                }
                Harness::Claude => (
                    Engine::Claude(Box::new(open_claude(&req, &ui).await?)),
                    Uuid::new_v4(),
                ),
                Harness::Codex => {
                    let pool = (self.retain
                        && req.servers.is_empty()
                        && std::env::var_os("INTERLINKED_NO_SHARING").is_none())
                    .then_some(self.config);
                    let conn = codex::Connection::open(&req, pool).await?;
                    if req.new_session {
                        native.id = conn.id().to_owned();
                        self.path = history.worker_path(harness, &native.id);
                        match history.lock_turn(&native) {
                            Ok(lock) => self.guard = Some(lock),
                            Err(error) => {
                                conn.close().await;
                                return Err(error.into());
                            }
                        }
                    }
                    let id = conn.runtime();
                    (Engine::Codex(Box::new(conn)), id)
                }
                _ => bail!("Unsupported harness"),
            };
            self.owner = Some(Owner {
                binding: None,
                engine,
                runtime,
                guard: self.guard.take().unwrap(),
                config: self.config,
                uses: 0,
                process: None,
                antigravity: (harness == Harness::Antigravity).then(|| {
                    (
                        history.antigravity_reader().home().to_owned(),
                        native.id.clone(),
                    )
                }),
            });
        }
        let o = self.owner.as_mut().unwrap();
        o.uses += 1;
        if let Some(job) = job {
            o.binding = Some(Binding {
                data: history.data_dir().into(),
                native: native.id.clone(),
                mode: req.mode,
                job,
            });
            let _ = fs::create_dir_all(&self.path);
            status(&self.path, o, job, "running");
        }
        let ui = if let Some(job) = job {
            ui.tracked(job, o.runtime)
        } else {
            ui
        };
        let result = match &mut o.engine {
            Engine::Claude(c) => {
                let result = c.execute(&mut req, &ui).await;
                self.retain &= *c.policy.borrow() == req.mode;
                if o.process.is_none() {
                    o.process = history
                        .claude_session_pid(&native.id)
                        .and_then(|pid| Some((pid, process_start(pid)?)));
                }
                result
            }
            Engine::Antigravity(c) => c.execute(Some(&req.prompt), &ui, &mut req.commands).await,
            Engine::Codex(c) => {
                if o.process.is_none() {
                    o.process = c.pid().and_then(|pid| Some((pid, process_start(pid)?)));
                }
                c.execute(&mut req, &ui).await
            }
        };
        self.retain &= !*ui.stop.borrow() && o.alive();
        result
    }

    pub(super) fn finish(mut self, success: bool) {
        if let Some(o) = self.owner.take() {
            if success && self.retain {
                o.park(self.path.clone())
            } else {
                runtime().block_on(o.close_after_job());
            }
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Some(o) = self.owner.take() {
            o.park(self.path.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    #[test]
    fn descendant_listener_is_verified_by_pid_and_start_time() {
        fn wait_for(path: &Path) {
            let deadline = Instant::now() + Duration::from_secs(8);
            while !path.exists() {
                assert!(Instant::now() < deadline, "Missing {}", path.display());
                std::thread::sleep(Duration::from_millis(25));
            }
        }

        if std::env::var_os("INTERLINKED_LISTENER_FIXTURE").is_some() {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            fs::write("ready", listener.local_addr().unwrap().to_string()).unwrap();
            wait_for(Path::new("close"));
            drop(listener);
            fs::write("closed", "").unwrap();
            wait_for(Path::new("finish"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut child = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                r#""$1" descendant_listener_is_verified_by_pid_and_start_time >/dev/null; exit $?"#,
                "sh",
            ])
            .arg(std::env::current_exe().unwrap())
            .env("INTERLINKED_LISTENER_FIXTURE", "1")
            .current_dir(dir.path())
            .spawn()
            .unwrap();
        wait_for(&dir.path().join("ready"));
        let pid = child.id();
        let start = process_start(pid).unwrap();
        assert_eq!(listening(Some((pid, start))), Some(true));
        assert_eq!(listening(Some((pid, start + 1))), Some(false));
        fs::write(dir.path().join("close"), "").unwrap();
        wait_for(&dir.path().join("closed"));
        let after_close = listening(Some((pid, start)));
        fs::write(dir.path().join("finish"), "").unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(after_close, Some(false));
        assert_eq!(listening(Some((pid, start))), Some(false));
        drop(other);
    }
    #[test]
    fn idle_deadlines_are_measured_from_settlement() {
        assert!(!due(IDLE - Duration::from_secs(1), false));
        assert!(due(IDLE, false));
        assert!(!due(IDLE, true));
        assert!(due(VIEWED, true));
    }
}
