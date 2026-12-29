//! Interlinked on a phone, served over Tailscale. Only the UI thread owns sessions and starts turns.
mod assets;
mod attachments;
mod preferences;
pub(crate) mod stream;
pub(crate) use attachments::Upload;
mod bridge;
mod context;
pub(crate) mod continuity;
pub(crate) mod direct;
pub mod external;
mod phones;
mod protocol;
pub(crate) mod reader;
mod review;
mod rewind;
mod server;
mod site;
mod source;
mod terminals;
mod wire;

pub use phones::{Access, Phone, Phones};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::state::App;
use crate::workers::{Message, Outbox};

const PORT: u16 = 3774;
pub(crate) fn port() -> u16 {
    std::env::var("INTERLINKED_PHONE_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|p| *p > 1024)
        .unwrap_or(PORT)
}

#[derive(Default)]
pub struct Remote {
    pub phones: Option<Arc<Phones>>,
    /// Where phones open Interlinked. Set once Tailscale serves it.
    pub url: Option<String>,
    pub code: Option<String>,
    pub qr: Option<rune::Pixels>,
    pub error: Option<String>,
    pub paired: bool,
    /// What any paired phone may do, or the calling phone while its request runs.
    pub source: bool,
    pub manage: bool,
    pub terminal: bool,
    pub(crate) streams: stream::Tabs,
    changes: Option<tokio::sync::watch::Sender<u64>>,
    run: Option<Uuid>,
    _stop: Option<oneshot::Sender<()>>,
    sync: continuity::SyncState,
    commands: bridge::Commands,
    archive: Option<(std::time::Instant, Vec<crate::catalog::Entry>)>,
    rewinds: rewind::Rewinds,
}

pub struct Event {
    run: Uuid,
    access: Option<Access>,
    apply: Box<dyn FnOnce(&mut App) -> bool + Send>,
}

impl Event {
    pub fn handle(self, app: &mut App) -> bool {
        if Some(self.run) != app.remote.run {
            return false;
        }
        let Some(access) = self.access else {
            return (self.apply)(app);
        };
        let shared = app.remote.access();
        app.remote.grant(access);
        let changed = (self.apply)(app);
        app.remote.grant(shared);
        changed
    }
}

#[derive(Clone)]
struct Desktop {
    out: Outbox,
    run: Uuid,
    /// Limits everything this handle asks for to one phone's permissions.
    access: Option<Access>,
}

impl Desktop {
    fn post(&self, apply: impl FnOnce(&mut App) -> bool + Send + 'static) {
        self.out.send(Message::Remote(Event {
            run: self.run,
            access: self.access,
            apply: Box::new(apply),
        }));
    }

    async fn request<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut App) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (send, receive) = oneshot::channel();
        self.post(move |app| {
            if send.is_closed() {
                return false;
            }
            let _ = send.send(work(app));
            false
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), receive).await??
    }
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
        let mut remote = Self::phones_scene(0);
        remote.code = Some("482917305614".into());
        remote.show_code();
        remote
    }

    pub fn phones_scene(now: i64) -> Self {
        let all = Access {
            terminal: true,
            source: true,
            manage: false,
        };
        Self {
            phones: Some(Phones::scene(&[
                ("iPhone", all, true, now),
                ("iPad", Access::default(), false, now - 3 * 3_600_000),
            ])),
            url: Some(format!("https://studio.example.ts.net:{PORT}")),
            run: Some(Uuid::nil()),
            paired: true,
            ..Default::default()
        }
    }

    fn access(&self) -> Access {
        Access {
            terminal: self.terminal,
            source: self.source,
            manage: self.manage,
        }
    }

    fn grant(&mut self, access: Access) {
        self.terminal = access.terminal;
        self.source = access.source;
        self.manage = access.manage;
    }

    fn show_code(&mut self) {
        self.qr = self
            .url
            .as_ref()
            .zip(self.code.as_ref())
            .map(|(url, code)| qr(&site::pairing_link(url, code)));
    }

    fn hide_code(&mut self) {
        self.code = None;
        self.qr = None;
    }

    fn follow_phones(&mut self) {
        if let Some(phones) = self.phones.clone() {
            self.paired = !phones.is_empty();
            self.grant(phones.access());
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
    /// Serves the phones that are already paired. Does nothing without any.
    pub fn start_remote(&mut self) {
        if self.demo.is_some() || self.remote.started() {
            return;
        }
        let Some(phones) = self.load_phones() else {
            return;
        };
        self.remote.follow_phones();
        if self.remote.paired || phones.is_pairing() {
            self.listen(phones);
        }
    }

    fn load_phones(&mut self) -> Option<Arc<Phones>> {
        if self.remote.phones.is_none() {
            match Phones::load(&self.roots.data_dir) {
                Ok(phones) => self.remote.phones = Some(phones),
                Err(e) => self.remote.error = Some(format!("Cannot read paired phones. {e}")),
            }
        }
        self.remote.phones.clone()
    }

    pub fn pair_phone(&mut self) {
        if self.demo.is_some() {
            return;
        }
        let Some(phones) = self.load_phones() else {
            return;
        };
        let code = phones.open_pairing();
        self.start_remote();
        self.remote.code = Some(code);
        self.remote.show_code();
    }

    pub fn cancel_pairing(&mut self) {
        if let Some(phones) = &self.remote.phones {
            phones.close_pairing();
        }
        self.remote.hide_code();
        if !self.remote.paired {
            self.stop_remote();
        }
    }

    fn listen(&mut self, phones: Arc<Phones>) {
        let desktop = Desktop {
            out: self.workers.outbox(),
            run: Uuid::new_v4(),
            access: None,
        };
        let (stop, stopped) = oneshot::channel();
        self.end_browser_streams();
        self.remote = Remote {
            phones: Some(phones.clone()),
            run: Some(desktop.run),
            _stop: Some(stop),
            ..Default::default()
        };
        self.remote.follow_phones();
        self.refresh_models(false);
        self.load_shared_models();
        std::thread::spawn(move || {
            let start = || -> Result<()> {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(server::serve(desktop.clone(), phones, None, stopped))
            };
            if let Err(e) = start() {
                desktop.post(move |s| {
                    let phones = s.remote.phones.take();
                    if let Some(phones) = &phones {
                        phones.close_pairing();
                    }
                    s.remote = Remote {
                        phones,
                        error: Some(format!("{e:#}")),
                        ..Default::default()
                    };
                    s.remote.follow_phones();
                    true
                });
            }
        });
    }

    pub fn change_phone(&mut self, id: Uuid, change: impl FnOnce(&mut Access)) {
        let Some(phones) = self.remote.phones.clone().filter(|_| self.demo.is_none()) else {
            return;
        };
        let Some(mut access) = phones.access_of(id) else {
            return;
        };
        change(&mut access);
        if let Err(e) = phones.set_access(id, access) {
            self.toast("Could not update phone access", Some(e.to_string()), true);
        }
        self.remote.follow_phones();
    }

    pub fn forget_phone(&mut self, id: Uuid) {
        let Some(phones) = self.remote.phones.clone().filter(|_| self.demo.is_none()) else {
            return;
        };
        if let Err(e) = phones.forget(id) {
            self.toast(
                "Phone disconnected, but it may return after a restart",
                Some(e.to_string()),
                true,
            );
        }
        self.remote.follow_phones();
        if !self.remote.paired && !phones.is_pairing() {
            self.stop_remote();
        }
    }

    pub(crate) fn stop_remote(&mut self) {
        self.end_browser_streams();
        self.remote = Remote {
            phones: self.remote.phones.take(),
            ..Default::default()
        };
        self.remote.follow_phones();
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
