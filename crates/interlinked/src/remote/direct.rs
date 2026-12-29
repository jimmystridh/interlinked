//! Phones on a computer that runs `interlinked --serve` without a window. The local commands send
//! the service only a digest of a pairing code, never the code itself.
use super::{digest, phones::Pairing, qr, site, Access, App, Message, Phones};
use agent_history_lib::HistoryRoots;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, thread};
use uuid::Uuid;

pub struct Card {
    pub access: Access,
    pub name: String,
    pub message: String,
    pub busy: bool,
    pub code: Option<String>,
    pub qr: Option<rune::Pixels>,
}

#[derive(Serialize, Deserialize)]
enum Request {
    Pair(Pairing),
    Forget(Uuid),
}

const REQUEST: &str = "phone-request.json";
const REPLY: &str = "phone-reply.json";
const START_FIRST: &str = "Start interlinked --serve first";

fn put(dir: &Path, name: &str, value: &impl Serialize, replace: bool) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut tmp, value)?;
    tmp.flush()?;
    if replace {
        tmp.persist(dir.join(name))?;
    } else {
        tmp.persist_noclobber(dir.join(name))
            .context("Another phone command is running")?;
    }
    Ok(())
}

/// Hands a request to the service and returns the address phones use.
fn submit(dir: &Path, request: &Request) -> Result<String> {
    let guard = fs::File::open(dir.join("direct.lock")).context(START_FIRST)?;
    ensure!(
        matches!(guard.try_lock(), Err(fs::TryLockError::WouldBlock)),
        START_FIRST
    );
    let reply = dir.join(REPLY);
    let _ = fs::remove_file(&reply);
    put(dir, REQUEST, request, false)?;
    for _ in 0..300 {
        thread::sleep(Duration::from_millis(100));
        if !dir.join(REQUEST).try_exists()? {
            let answer: Result<String, String> = serde_json::from_slice(&fs::read(&reply)?)?;
            let _ = fs::remove_file(reply);
            return answer.map_err(anyhow::Error::msg);
        }
    }
    let _ = fs::remove_file(dir.join(REQUEST));
    bail!("No response from the host service")
}

pub fn pair(access: Access, raw: bool) -> Result<()> {
    let dir = HistoryRoots::discover().data_dir;
    let code = Phones::new_code();
    let url = submit(&dir, &Request::Pair(Pairing::new(digest(&code), access)))?;
    let link = site::pairing_link(&url, &code);
    if raw {
        println!("{link}");
        return Ok(());
    }
    use qrcode::render::unicode::Dense1x2;
    let picture = qrcode::QrCode::new(&link)?
        .render::<Dense1x2>()
        .dark_color(Dense1x2::Light)
        .light_color(Dense1x2::Dark)
        .build();
    println!("{picture}\nScan with the phone's camera, or open {url} and enter {code}.\nThe code works once, for ten minutes.");
    Ok(())
}

/// Lists the paired phones, or forgets the named one. A name is optional with a single phone.
pub fn forget(name: Option<&str>) -> Result<()> {
    let dir = HistoryRoots::discover().data_dir;
    let phones = Phones::load(&dir)?.list();
    let names = || {
        phones
            .iter()
            .map(|(p, _)| p.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let phone = match (name, phones.as_slice()) {
        (_, []) => bail!("No phones are paired."),
        (None, [(only, _)]) => only,
        (None, _) => bail!("Name the phone to forget: {}", names()),
        (Some(name), _) => phones
            .iter()
            .map(|(p, _)| p)
            .find(|p| p.name.eq_ignore_ascii_case(name))
            .with_context(|| format!("No phone has that name. Paired: {}", names()))?,
    };
    submit(&dir, &Request::Forget(phone.id))?;
    println!("Forgot {}.", phone.name);
    Ok(())
}

/// Answers a pending request, once there is an address to answer with.
fn answer(app: &mut App, dir: &Path, waiting: &mut bool) -> Result<()> {
    let path = dir.join(REQUEST);
    if !*waiting {
        if !path.is_file() {
            return Ok(());
        }
        let phones = app.load_phones().context("Cannot read paired phones")?;
        match serde_json::from_slice(&fs::read(&path)?) {
            Ok(Request::Pair(pairing)) => {
                phones.offer(pairing);
                app.start_remote();
                *waiting = true;
                return Ok(());
            }
            Ok(Request::Forget(id)) => {
                app.forget_phone(id);
                put(dir, REPLY, &Ok::<_, String>(String::new()), true)?;
            }
            Err(e) => put(dir, REPLY, &Err::<String, _>(e.to_string()), true)?,
        }
    } else if let Some(url) = &app.remote.url {
        put(dir, REPLY, &Ok::<_, String>(url), true)?;
    } else if !app.remote.started() {
        let error = app.remote.error.clone();
        let error = error.unwrap_or_else(|| "Could not start Tailscale Serve".into());
        put(dir, REPLY, &Err::<String, _>(error), true)?;
    } else {
        return Ok(());
    }
    *waiting = false;
    fs::remove_file(&path)?;
    Ok(())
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
    app.start_remote();
    let start = Instant::now();
    let mut waiting = false;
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
        answer(&mut app, &dir, &mut waiting)?;
        thread::sleep(Duration::from_millis(100));
    }
}

/// Accepts only the exact link this version prints, before showing it as a QR code.
fn checked_link(input: &str) -> Result<(String, String)> {
    let (url, code) = input
        .split_once("/#pair=")
        .context("Update Interlinked on this computer")?;
    let host = url
        .strip_prefix("https://")
        .and_then(|rest| rest.strip_suffix(&format!(":{}", super::PORT)))
        .context("Unexpected pairing address")?;
    ensure!(
        site::valid_name(host) && code.len() == 12 && code.bytes().all(|b| b.is_ascii_digit()),
        "Unexpected pairing address"
    );
    Ok((input.into(), code.into()))
}

fn request(name: &str, access: Access) -> Result<(String, String)> {
    use crate::computers::ssh;
    ssh::validate(name)?;
    let mut cmd = String::from("interlinked --pair-url");
    if access.terminal {
        cmd.push_str(" --terminal");
    }
    if access.source {
        cmd.push_str(" --source-control");
    }
    let output = std::process::Command::new("/usr/bin/ssh")
        .arg("-T")
        .args(ssh::OPTIONS)
        .args(["--", name, &cmd])
        .output()?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        let reason = error.lines().next_back().unwrap_or(START_FIRST);
        bail!("{}", crate::catalog::single_line(reason, 200));
    }
    checked_link(std::str::from_utf8(&output.stdout)?.trim())
}

impl App {
    pub fn prepare_direct(&mut self, name: &str) {
        self.computers.direct = Some(Card {
            name: name.into(),
            access: Access::default(),
            message: "Pair a phone with this computer itself, so it works while the Mac sleeps."
                .into(),
            busy: false,
            code: None,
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
        let access = card.access;
        card.busy = true;
        card.message = "Requesting a pairing code…".into();
        let name = name.to_owned();
        let out = self.workers.outbox();
        thread::spawn(move || {
            let result = request(&name, access).map_err(|e| e.to_string());
            out.send(Message::DirectPair(name, result));
        });
    }
    pub fn show_direct(&mut self, name: String, result: Result<(String, String), String>) {
        if let Some(card) = self.computers.direct.as_mut().filter(|v| v.name == name) {
            card.busy = false;
            match result {
                Ok((link, code)) => {
                    card.qr = Some(qr(&link));
                    card.code = Some(code);
                    card.message = "Scan with the phone’s camera within ten minutes. \
                        Stop sharing this computer through the Mac if Sessions show up twice."
                        .into();
                }
                Err(e) => card.message = e,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_tailscale_link_from_another_computer_becomes_a_qr_code() {
        let link = "https://linux.example.ts.net:3774/#pair=012345678901";
        assert_eq!(checked_link(link).unwrap().1, "012345678901");
        for bad in [
            "http://linux.example.ts.net:3774/#pair=012345678901",
            "https://linux.example.com:3774/#pair=012345678901",
            "https://linux.example.ts.net:443/#pair=012345678901",
            "https://user@linux.example.ts.net:3774/#pair=012345678901",
            "https://linux.example.ts.net:3774/#pair=01234567890a",
            "https://linux.example.ts.net:3774/#pair=1",
        ] {
            assert!(checked_link(bad).is_err(), "{bad}");
        }
    }
}
