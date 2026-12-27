//! Each machine accepts one independent phone grant. The local pairing command
//! sends only a digest to the service, never a bearer token in an argument or log.
use super::{digest, qr, secret, tailscale_ip, App, Message, Store, PAIR_SECONDS, PORT};
use agent_history_lib::HistoryRoots;
use anyhow::{bail, ensure, Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::time::{Duration, Instant};
use std::{fs, thread};

pub struct Card {
    pub source: bool,
    pub terminal: bool,
    pub name: String,
    pub message: String,
    pub busy: bool,
    pub qr: Option<rune::Pixels>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Pairing {
    #[serde(default)]
    pub source: bool,
    pub digest: [u8; 32],
    pub until: i64,
    pub terminal: bool,
}

const CONTROL: &str = "phone-request.json";

fn submit(request: Option<Pairing>) -> Result<()> {
    let dir = HistoryRoots::discover().data_dir;
    let guard =
        fs::File::open(dir.join("direct.lock")).context("Start interlinked --serve first")?;
    ensure!(
        matches!(guard.try_lock(), Err(fs::TryLockError::WouldBlock)),
        "Start interlinked --serve first"
    );
    let path = dir.join(CONTROL);
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(&mut tmp, &request)?;
    tmp.flush()?;
    tmp.persist_noclobber(&path)?;
    for _ in 0..100 {
        thread::sleep(Duration::from_millis(100));
        if !path.try_exists()? {
            if let Some(sent) = &request {
                let failed = path.with_extension("failed");
                if fs::read(&failed)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Pairing>(&bytes).ok())
                    .is_some_and(|pair| pair.digest == sent.digest)
                {
                    let _ = fs::remove_file(failed);
                    bail!("Cannot listen on the Tailscale address. Check the connection and port.");
                }
            }
            let store = Store::load(&dir)?;
            ensure!(
                store
                    .grant
                    .as_ref()
                    .is_none_or(|g| g.expires <= Utc::now().timestamp()),
                "Already paired. Use interlinked --forget-phone before pairing another device."
            );
            return Ok(());
        }
    }
    bail!("No response from the host service")
}

pub fn pair(terminal: bool, source: bool, raw: bool) -> Result<()> {
    let ip = tailscale_ip()?;
    let token = secret();
    submit(Some(Pairing {
        source,
        digest: digest(&token),
        until: Utc::now().timestamp() + PAIR_SECONDS,
        terminal,
    }))?;
    let url = format!("http://{ip}:{}/#token={token}", super::port());
    if !raw {
        let code = qrcode::QrCode::new(&url)?;
        use qrcode::render::unicode::Dense1x2;
        let qr = code
            .render::<Dense1x2>()
            .dark_color(Dense1x2::Light)
            .light_color(Dense1x2::Dark)
            .build();
        println!("T3 Code → Add environment → Scan QR code. Expires in five minutes. Terminal access {terminal}\n{qr}");
    }
    println!("{url}");
    Ok(())
}

pub fn revoke() -> Result<()> {
    submit(None)
}

pub fn serve() -> Result<()> {
    let roots = HistoryRoots::discover();
    let dir = roots.data_dir.clone();
    crate::workspace::private_dir().create(&dir)?;
    let guard = fs::File::create(dir.join("direct.lock"))?;
    guard
        .try_lock()
        .context("Interlinked host is already running")?;
    let _desktop = crate::background::foreground()?;
    let mut app = App::new(roots, None, None, true);
    ensure!(
        app.roots.data_dir == dir,
        "Select the default account profile before hosting directly"
    );
    app.service.background = true;
    app.start_remote(false);
    let start = Instant::now();
    let path = dir.join(CONTROL);
    let mut ack = false;
    let mut next_sync = 0.;
    let mut sharing = true;
    loop {
        let clock = start.elapsed().as_secs_f64();
        app.drain();
        app.tick(clock);
        app.poll_blocker(clock);
        if sharing && !app.remote.paired {
            interlinked_host::continuity::clear(&dir);
        }
        sharing = app.remote.paired;
        if clock >= next_sync {
            next_sync = clock + 1.;
            if let Some(data) = super::continuity::snapshot(&app, None) {
                let incoming = interlinked_host::continuity::exchange(&dir, true, &data)
                    .ok()
                    .flatten();
                super::continuity::receive(&mut app, None, incoming);
            }
        }
        if ack {
            if app.remote.address.is_some() || !app.remote.started() {
                if app.remote.address.is_some() {
                    fs::remove_file(&path)?;
                } else {
                    fs::rename(&path, path.with_extension("failed"))?;
                }
                ack = false;
            }
        } else if path.is_file() {
            let req: Option<Pairing> = serde_json::from_slice(&fs::read(&path)?)?;
            let mut store = Store::load(&dir)?;
            let now = Utc::now().timestamp();
            store.grant = store.grant.filter(|g| g.expires > now);
            if let Some(pair) = req {
                if store.grant.is_none() && (now + 1..=now + PAIR_SECONDS).contains(&pair.until) {
                    app.remote = Default::default();
                    store.bootstrap = Some(pair);
                    // Releasing the old Tailscale socket is asynchronous.
                    thread::sleep(Duration::from_millis(150));
                    app.listen(store, true);
                    ack = true;
                }
            } else {
                app.remote = Default::default();
                store.grant = None;
                store.save(&dir)?;
            }
            if !ack {
                fs::remove_file(&path)?;
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn request(name: &str, terminal: bool, source: bool) -> Result<String> {
    use crate::computers::ssh;
    ssh::validate(name)?;
    let cmd = match (terminal, source) {
        (false, false) => "interlinked --pair-url",
        (true, false) => "interlinked --pair-url --terminal",
        (false, true) => "interlinked --pair-url --source-control",
        (true, true) => "interlinked --pair-url --terminal --source-control",
    };
    let output = std::process::Command::new("/usr/bin/ssh")
        .arg("-T")
        .args(ssh::OPTIONS)
        .args(["--", name, cmd])
        .output()?;
    ensure!(output.status.success(),"Start interlinked --serve on this host. If already paired, use interlinked --forget-phone on the host first.");
    let input = std::str::from_utf8(&output.stdout)?.trim();
    let url = url::Url::parse(input)?;
    let ip = url
        .host_str()
        .context("Missing Tailscale address")?
        .parse::<std::net::Ipv4Addr>()?;
    let token = url
        .fragment()
        .and_then(|f| f.strip_prefix("token="))
        .context("Invalid pairing response")?;
    ensure!(
        super::tailnet(ip)
            && token.len() == 64
            && token.bytes().all(|c| c.is_ascii_hexdigit())
            && input == format!("http://{ip}:{PORT}/#token={token}"),
        "Unexpected pairing address"
    );
    Ok(input.into())
}

impl App {
    pub fn prepare_direct(&mut self, name: &str) {
        self.computers.direct = Some(Card {
            name: name.into(),
            source: false,
            terminal: false,
            message: concat!(
                "Pair T3 Code with this computer so it works while the Mac sleeps. ",
                "A paired phone can send prompts and approve actions. ",
                "Files and Git lets the phone edit code and publish changes. ",
                "Terminal access lets it run unrestricted shell commands."
            )
            .into(),
            busy: false,
            qr: None,
        });
    }
    pub fn request_direct(&mut self, name: &str) {
        if self.demo.is_some() {
            return;
        }
        let Some(card) = self
            .computers
            .direct
            .as_mut()
            .filter(|v| v.name == name && !v.busy)
        else {
            return;
        };
        let (terminal, source) = (card.terminal, card.source);
        card.busy = true;
        card.message = "Requesting a pairing code…".into();
        let name = name.to_owned();
        let out = self.workers.outbox();
        thread::spawn(move || {
            let result = request(&name, terminal, source).map_err(|e| e.to_string());
            out.send(Message::DirectPair(name, result));
        });
    }
    pub fn show_direct(&mut self, name: String, result: Result<String, String>) {
        if let Some(card) = self.computers.direct.as_mut().filter(|v| v.name == name) {
            card.busy = false;
            match result {
                Ok(url) => {
                    card.qr = Some(qr(&url));
                    card.message = concat!(
                        "In T3 Code, add an environment and scan this code within five minutes. ",
                        "Turn off sharing through the Mac if you see duplicate sessions."
                    )
                    .into();
                }
                Err(e) => card.message = e,
            }
        }
    }
}
