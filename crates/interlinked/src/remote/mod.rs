//! Direct T3 Code pairing. Only the UI thread owns sessions and starts turns.
mod attachments;
mod preferences;
pub(crate) mod stream;
pub(crate) use attachments::Upload;
mod bridge;
mod context;
pub(crate) mod continuity;
mod controls;
pub(crate) mod direct;
pub mod external;
mod mobile;
mod protocol;
pub(crate) mod reader;
mod review;
mod server;
mod source;
mod terminals;
mod tunnel;
mod wire;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::Command;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::state::App;
use crate::workers::{Message, Outbox};

const PORT: u16 = 3774;
fn port() -> u16 {
    std::env::var("INTERLINKED_T3_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|p| *p > 1024)
        .unwrap_or(PORT)
}
const PAIR_SECONDS: i64 = 300;
const ACCESS_SECONDS: i64 = 30 * 86400;
const FILE: &str = "t3-remote.json";

#[derive(Serialize, Deserialize)]
struct Grant {
    #[serde(default)]
    mobile: bool,
    #[serde(default)]
    manage: bool,
    #[serde(default)]
    source: bool,
    #[serde(default)]
    terminal: bool,
    digest: [u8; 32],
    expires: i64,
    session: Uuid,
}

#[derive(Serialize, Deserialize)]
struct Store {
    #[serde(skip)]
    pair_mobile: bool,
    #[serde(skip)]
    bootstrap: Option<direct::Pairing>,
    environment: Uuid,
    grant: Option<Grant>,
}

impl Store {
    fn source(&self) -> bool {
        self.grant.as_ref().is_some_and(|g| g.source)
            || self.bootstrap.as_ref().is_some_and(|p| p.source)
    }
    fn load(dir: &Path) -> Result<Self> {
        match std::fs::read(dir.join(FILE)) {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                pair_mobile: false,
                bootstrap: None,
                environment: Uuid::new_v4(),
                grant: None,
            }),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        let tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(tmp.as_file(), self)?;
        tmp.persist(dir.join(FILE))?;
        Ok(())
    }
}

#[derive(Default)]
pub struct Remote {
    pub mobile_url: Option<String>,
    pub mobile_code: Option<String>,
    pub source: bool,
    pub manage: bool,
    pub(crate) streams: stream::Tabs,
    stats: std::collections::BTreeMap<(String, String, u64), (u64, u64)>,
    checkouts: std::collections::HashMap<String, String>,
    revisions: std::collections::HashMap<(String, String), String>,
    pub terminal: bool,
    #[cfg(test)]
    pairing_url: Option<String>,
    changes: Option<tokio::sync::watch::Sender<u64>>,
    pub address: Option<SocketAddr>,
    pub qr: Option<rune::Pixels>,
    pub error: Option<String>,
    pub paired: bool,
    pub connections: usize,
    pub last_connection: Option<i64>,
    started_ms: i64,
    run: Option<Uuid>,
    _stop: Option<oneshot::Sender<()>>,
    sync: continuity::SyncState,
    commands: bridge::Commands,
    archive: Option<(std::time::Instant, Vec<crate::catalog::Entry>)>,
    controls: controls::Controls,
    previews: tunnel::Forwards,
    readers: reader::Readers,
}

pub struct Event {
    run: Uuid,
    apply: Box<dyn FnOnce(&mut App) -> bool + Send>,
}

impl Event {
    pub fn handle(self, app: &mut App) -> bool {
        Some(self.run) == app.remote.run && (self.apply)(app)
    }
}

#[derive(Clone)]
struct Desktop {
    out: Outbox,
    run: Uuid,
}

impl Desktop {
    fn post(&self, apply: impl FnOnce(&mut App) -> bool + Send + 'static) {
        self.out.send(Message::Remote(Event {
            run: self.run,
            apply: Box::new(apply),
        }));
    }

    async fn request<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut App) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.run_request(false, work).await
    }

    async fn run_request<T: Send + 'static>(
        &self,
        redraw: bool,
        work: impl FnOnce(&mut App) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (send, receive) = oneshot::channel();
        self.post(move |app| {
            if send.is_closed() {
                return false;
            }
            let result = work(app);
            let changed = redraw && result.is_ok();
            let _ = send.send(result);
            changed
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), receive).await??
    }
}

fn tailnet(ip: Ipv4Addr) -> bool {
    matches!(ip.octets(), [100, 64..=127, _, _])
}

fn tailscale_cli() -> Result<std::path::PathBuf> {
    let path = Path::new("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
    if path.is_file() {
        Ok(path.to_owned())
    } else {
        which::which("tailscale").context("Install Tailscale to use your tailnet")
    }
}

pub(crate) fn tailscale_command() -> Result<Command> {
    let mut command = Command::new(tailscale_cli()?);
    // LaunchAgents and Finder launches have no terminal. The Mac binary otherwise opens the GUI.
    command.env("TAILSCALE_BE_CLI", "1");
    Ok(command)
}

fn tailscale_ip() -> Result<Ipv4Addr> {
    let output = tailscale_command()?.args(["ip", "-4"]).output()?;
    if output.status.success() {
        if let Ok(ip) = String::from_utf8_lossy(&output.stdout).trim().parse() {
            if tailnet(ip) {
                return Ok(ip);
            }
        }
    }
    bail!("Connect this computer to Tailscale, then try again.")
}

fn qr(url: &str) -> rune::Pixels {
    let code = qrcode::QrCode::new(url).expect("fixed size pairing URL");
    let width = code.width() + 8;
    let size = width * 10;
    let mut rgba = vec![255; size * size * 4];
    for y in 0..code.width() {
        for x in 0..code.width() {
            if code[(x, y)] == qrcode::Color::Dark {
                for row in 0..10 {
                    let i = (((y + 4) * 10 + row) * size + (x + 4) * 10) * 4;
                    for p in rgba[i..i + 40].as_chunks_mut::<4>().0 {
                        p[..3].fill(0);
                    }
                }
            }
        }
    }
    let pixels = rune::Pixels::new();
    pixels.set(size as u32, size as u32, rgba);
    pixels
}

impl Remote {
    pub fn pairing_scene() -> Self {
        let address = SocketAddr::from(([100, 64, 0, 1], PORT));
        Self {
            address: Some(address),
            run: Some(Uuid::nil()),
            qr: Some(qr(&format!("http://{address}/#token={}", "0".repeat(64)))),
            ..Default::default()
        }
    }

    pub fn notify(&self, detail_only: bool) {
        if let Some(changes) = &self.changes {
            changes.send_modify(|shell| {
                if !detail_only {
                    *shell += 1;
                }
            });
        }
    }

    pub fn started(&self) -> bool {
        self.run.is_some()
    }
}

impl App {
    pub fn start_remote(&mut self, pairing: bool) {
        self.start_phone(pairing, false);
    }

    pub fn pair_mobile(&mut self) {
        self.start_phone(true, true);
    }

    fn start_phone(&mut self, pairing: bool, mobile: bool) {
        if self.demo.is_some() || self.remote.started() {
            return;
        }
        let mut store = match Store::load(&self.roots.data_dir) {
            Ok(store) => store,
            Err(e) => {
                self.remote.error = Some(format!("Cannot read pairing settings. {e}"));
                return;
            }
        };
        store.grant = store.grant.filter(|g| g.expires > Utc::now().timestamp());
        store.pair_mobile = mobile && store.grant.is_none();
        self.listen(store, pairing);
    }

    fn listen(&mut self, store: Store, pairing: bool) {
        if !pairing && store.grant.is_none() {
            self.remote.paired = false;
            return;
        }
        let desktop = Desktop {
            out: self.workers.outbox(),
            run: Uuid::new_v4(),
        };
        let (stop, stopped) = oneshot::channel();
        self.end_browser_streams();
        self.remote = Remote {
            run: Some(desktop.run),
            started_ms: self.now_ms(),
            _stop: Some(stop),
            paired: store.grant.is_some(),
            last_connection: self.remote.last_connection,
            source: store.source(),
            manage: store.grant.as_ref().is_some_and(|g| g.manage),
            terminal: store.grant.as_ref().is_some_and(|g| g.terminal)
                || store.bootstrap.as_ref().is_some_and(|b| b.terminal),
            ..Default::default()
        };
        self.refresh_models(false);
        self.load_shared_models();
        std::thread::spawn(move || {
            let start = || -> Result<()> {
                let addr = SocketAddr::from((tailscale_ip()?, port()));
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(server::serve(desktop.clone(), addr, store, stopped))
            };
            if let Err(e) = start() {
                desktop.post(move |s| {
                    s.remote = Remote {
                        error: Some(format!("{e:#}")),
                        paired: s.remote.paired,
                        last_connection: s.remote.last_connection,
                        ..Default::default()
                    };
                    true
                });
            }
        });
    }

    pub fn toggle_phone_terminal(&mut self) {
        self.change_phone_scope(|g| g.terminal = !g.terminal)
    }
    pub fn toggle_phone_source(&mut self) {
        self.change_phone_scope(|g| g.source = !g.source)
    }
    pub fn toggle_phone_manage(&mut self) {
        self.change_phone_scope(|g| g.manage = !g.manage)
    }
    fn change_phone_scope(&mut self, change: impl FnOnce(&mut Grant)) {
        if self.demo.is_some() || !self.remote.paired {
            return;
        }
        let result = Store::load(&self.roots.data_dir).and_then(|mut s| {
            let g = s.grant.as_mut().context("No paired phone")?;
            change(g);
            s.save(&self.roots.data_dir)
        });
        if let Err(e) = result {
            self.toast("Could not update phone access", Some(e.to_string()), true);
            return;
        }
        self.remote = Remote {
            paired: true,
            ..Remote::default()
        };
        self.start_remote(false);
    }

    pub fn stop_remote(&mut self) {
        self.end_browser_streams();
        let paired = self.remote.paired || self.remote.qr.is_some();
        self.remote = Remote::default();
        if !paired {
            return;
        }
        let dir = &self.roots.data_dir;
        if let Err(e) = Store::load(dir).and_then(|mut store| {
            store.grant = None;
            store.save(dir)
        }) {
            self.remote.error = Some(format!(
                "Stopped, but could not revoke the saved device. {e}"
            ));
            self.remote.paired = true;
        }
    }
}

fn digest(input: &str) -> [u8; 32] {
    Sha256::digest(input.as_bytes()).into()
}

fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

#[cfg(test)]
mod tests;
