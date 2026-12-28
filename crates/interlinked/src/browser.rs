//! Window lifetime, preview forwarding and revocable browser access for one session.
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use interlinked_host::browser::{Access, Action};
use serde::Deserialize;
use serde_json::{json, Value};
use url::Url;
use uuid::Uuid;

use crate::catalog::SessionKey;
use crate::computers::{self, ssh};
use crate::state::App;
use crate::workers::{Message, Outbox};

#[cfg(target_os = "macos")]
mod native {
    use std::ffi::{c_char, CString};
    extern "C" {
        fn interlinked_browser_open(id: u64, location: *const c_char, script: *const c_char);
        fn interlinked_browser_command(id: u64, request: u64, body: *const c_char);
    }
    pub fn open(id: u64, location: &str) {
        let data = CString::new(location).unwrap();
        let script = CString::new(include_str!("browser.js")).unwrap();
        unsafe { interlinked_browser_open(id, data.as_ptr(), script.as_ptr()) }
    }
    pub fn command(id: u64, request: u64, body: &str) {
        let data = CString::new(body).unwrap();
        unsafe { interlinked_browser_command(id, request, data.as_ptr()) }
    }
}
#[cfg(not(target_os = "macos"))]
mod native {
    pub fn open(_: u64, _: &str) {}
    pub fn command(_: u64, _: u64, _: &str) {}
}

#[derive(Default)]
pub struct Browser {
    windows: HashMap<u64, Window>,
    replies: HashMap<u64, (u64, mpsc::Sender<String>)>,
    system_links: Vec<Url>,
    forwards: HashMap<(Uuid, u16), SystemForward>,
}

// Unlike a WebKit tab, the default browser doesn't report when a tab closes.
const FORWARD_LIFETIME: Duration = Duration::from_secs(60 * 60);
struct SystemForward {
    id: u64,
    destination: String,
    until: Instant,
    waiting: Vec<Url>,
    ready: Option<(u16, Tunnel)>,
}

struct Window {
    key: SessionKey,
    destination: Option<String>,
    tunnel: Option<Tunnel>,
    grant: Option<Grant>,
    pending: Option<Uuid>,
}
pub struct Tunnel(Child);
impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub struct Grant {
    access: Access,
    stop: Arc<AtomicBool>,
    _reverse: Option<Tunnel>,
}
impl Drop for Grant {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

type Launch = (String, Option<Tunnel>);
pub enum Event {
    Open(u64, Result<Launch>),
    Forwarded(u64, Result<(u16, Tunnel)>),
    Enabled(u64, Uuid, Result<Grant>),
    Agent {
        window: u64,
        token: Uuid,
        action: Action,
        request: u64,
        reply: mpsc::Sender<String>,
    },
    Expired(u64),
}
impl Browser {
    /// Returns a request ID only when this computer and port need a new forward.
    fn queue_forward(&mut self, host: &computers::Host, port: u16, url: Url) -> Option<u64> {
        let target = (host.id, port);
        let now = Instant::now();
        let until = now + FORWARD_LIFETIME;
        if let Some(fwd) = self.forwards.get_mut(&target) {
            if fwd.destination == host.destination
                && now < fwd.until
                && fwd
                    .ready
                    .as_mut()
                    .is_none_or(|(_, tunnel)| matches!(tunnel.0.try_wait(), Ok(None)))
            {
                fwd.until = until;
                fwd.waiting.push(url);
                return None;
            }
        }
        let id = crate::native::id();
        self.forwards.insert(
            target,
            SystemForward {
                id,
                destination: host.destination.clone(),
                until,
                waiting: vec![url],
                ready: None,
            },
        );
        Some(id)
    }

    pub fn access(&self, key: &SessionKey) -> Option<Access> {
        self.windows.values().find_map(|w| {
            w.grant
                .as_ref()
                .filter(|_| &w.key == key)
                .map(|g| g.access.clone())
        })
    }
    pub fn rebind(&mut self, old: &SessionKey, new: &SessionKey) {
        for w in self.windows.values_mut().filter(|w| &w.key == old) {
            w.key = new.clone();
        }
    }
    fn revoke(&mut self, id: u64) {
        if let Some(w) = self.windows.get_mut(&id) {
            w.grant = None;
            w.pending = None;
        }
        self.replies.retain(|_, (window, _)| *window != id);
    }
}

fn parse_address(address: &str) -> Result<Url> {
    let s = address.trim();
    let s = if s.is_empty() {
        "http://localhost:3000"
    } else {
        s
    };
    let url = if s.contains("://") {
        Url::parse(s)
    } else {
        Url::parse(&format!("http://{s}"))
    }?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.port() != Some(0),
        "Choose an HTTP or HTTPS address without credentials"
    );
    Ok(url)
}
pub fn loopback_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
    })
}
fn listen() -> Result<TcpListener> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?)
}
fn forward(destination: &str, reverse: bool, port: u16, to: u16) -> Result<Tunnel> {
    ssh::validate(destination)?;
    let mut child = Tunnel(
        Command::new("/usr/bin/ssh")
            .args([
                "-NT",
                "-S",
                "none",
                "-oExitOnForwardFailure=yes",
                "-oGatewayPorts=no",
            ])
            .args(
                ssh::OPTIONS
                    .iter()
                    .filter(|s| !s.contains("ClearAllForwardings")),
            )
            .arg(if reverse { "-R" } else { "-L" })
            .arg(format!("127.0.0.1:{port}:127.0.0.1:{to}"))
            .args(["--", destination])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let start = Instant::now();
    loop {
        thread::sleep(Duration::from_millis(80));
        ensure!(
            child.0.try_wait()?.is_none(),
            "SSH could not forward port {port}. Check the computer and its SSH forwarding policy."
        );
        if reverse {
            if start.elapsed() > Duration::from_secs(2) {
                break;
            }
        } else if TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok() {
            break;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(18),
            "SSH preview timed out"
        );
    }
    Ok(child)
}
fn preview_forward(destination: &str, remote_port: u16) -> Result<(u16, Tunnel)> {
    let port = listen()?.local_addr()?.port();
    Ok((port, forward(destination, false, port, remote_port)?))
}

fn forwarded_url(mut url: Url, port: u16) -> Result<Url> {
    url.set_host(Some("127.0.0.1"))?;
    url.set_port(Some(port))
        .map_err(|_| anyhow::anyhow!("Invalid preview port"))?;
    Ok(url)
}

fn launch(address: &str, dest: Option<&str>) -> Result<Launch> {
    let mut url = parse_address(address)?;
    let mut tunnel = None;
    let original = url.to_string();
    if let Some(dest) = dest.filter(|_| loopback_url(&original)) {
        let (port, child) = preview_forward(dest, url.port_or_known_default().unwrap())?;
        tunnel = Some(child);
        url = forwarded_url(url, port)?;
    }
    let spec =
        json!({"url":url.as_str(),"original":original,"remote":dest,"tunnel":tunnel.is_some()});
    Ok((spec.to_string(), tunnel))
}

fn post(out: &Outbox, event: Event) -> bool {
    out.send(Message::Browser(Box::new(event)))
}

fn invoke(mut socket: TcpStream, window: u64, token: Uuid, out: &Outbox) -> Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    socket.set_write_timeout(Some(Duration::from_secs(6)))?;
    let mut input = String::new();
    BufReader::new(&socket).take(65536).read_line(&mut input)?;
    let (provided, action): (Uuid, Action) = serde_json::from_str(&input)?;
    ensure!(provided == token, "Browser unavailable");
    let (reply, rx) = mpsc::channel();
    let request = crate::native::id();
    ensure!(
        post(
            out,
            Event::Agent {
                window,
                token,
                action,
                request,
                reply
            }
        ),
        "Browser closed"
    );
    let result = rx
        .recv_timeout(Duration::from_secs(11))
        .unwrap_or_else(|_| {
            post(out, Event::Expired(request));
            json!({"error":"Browser closed or did not respond"}).to_string()
        });
    socket.write_all(result.as_bytes())?;
    Ok(())
}

fn enable(window: u64, dest: Option<&str>, out: Outbox) -> Result<Grant> {
    let listener = listen()?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let token = Uuid::new_v4();
    let reverse = dest.map(|d| forward(d, true, port, port)).transpose()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    thread::spawn(move || {
        while !stopping.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((socket, _)) => {
                    let _ = invoke(socket, window, token, &out);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(60))
                }
                Err(_) => break,
            }
        }
    });
    Ok(Grant {
        stop,
        access: Access { port, token },
        _reverse: reverse,
    })
}

#[derive(Deserialize)]
struct Capture {
    text: String,
    #[serde(default)]
    file: String,
    #[serde(default)]
    recording: bool,
}

impl App {
    pub fn open_remote_link(&mut self, key: &SessionKey, address: &str) {
        if let Err(e) = self.queue_remote_link(key, address) {
            self.toast("Couldn't open the remote link", Some(e.to_string()), true);
        }
    }

    fn queue_remote_link(&mut self, key: &SessionKey, address: &str) -> Result<()> {
        ensure!(
            self.demo.is_none(),
            "Remote previews are disabled in demo mode"
        );
        let url = parse_address(address)?;
        ensure!(loopback_url(url.as_str()), "Expected a loopback URL");
        let host = self
            .session_route(key)?
            .context("Remote session unavailable")?
            .host;
        let port = url.port_or_known_default().context("Missing port")?;
        if let Some(id) = self.browser.queue_forward(&host, port, url) {
            let out = self.workers.outbox();
            thread::spawn(move || {
                post(
                    &out,
                    Event::Forwarded(id, preview_forward(&host.destination, port)),
                );
            });
        }
        Ok(())
    }

    pub fn poll_system_links(&mut self, tx: &mut rune::Tx) {
        let now = Instant::now();
        let browser = &mut self.browser;
        browser.forwards.retain(|(host, _), fwd| {
            if now >= fwd.until
                || !self
                    .computers
                    .hosts
                    .get(&fwd.destination)
                    .is_some_and(|c| c.host.id == *host && c.online())
            {
                return false;
            }
            tx.wake_after(fwd.until - now);
            if let Some((port, _)) = fwd.ready {
                browser.system_links.extend(
                    fwd.waiting
                        .drain(..)
                        .filter_map(|url| forwarded_url(url, port).ok()),
                );
            }
            true
        });
        for url in std::mem::take(&mut browser.system_links) {
            if let Err(error) = tx.open_url(url.as_str()) {
                self.toast("Couldn't open the link", Some(error.to_string()), true);
            }
        }
    }

    pub fn end_browser_streams(&mut self) {
        for id in self.remote.streams.ids() {
            native::command(id, 0, r#"{"stopPhone":true}"#);
        }
        self.remote.streams = Default::default();
    }
    pub fn stream_frame(&mut self, id: u64, width: u64) -> (u64, mpsc::Receiver<String>) {
        let request = crate::native::id();
        let (tx, rx) = mpsc::channel();
        self.browser.replies.insert(request, (id, tx));
        native::command(id, request, &json!({"phoneFrame":width}).to_string());
        (request, rx)
    }
    pub fn open_browser(&mut self, address: &str) {
        if self.demo.is_some() || !cfg!(target_os = "macos") {
            self.toast("Open the browser in a live Mac session", None, true);
            return;
        }
        let Some(key) = self.selected.clone() else {
            self.toast("Select a session first", None, true);
            return;
        };
        if let Err(e) = self.session_route(&key) {
            self.toast("Session unavailable", Some(e.to_string()), true);
            return;
        }
        if address.is_empty() {
            if let Some((&id, _)) = self.browser.windows.iter().find(|(_, w)| w.key == key) {
                native::command(id, 0, "{\"show\":true}");
                return;
            }
        }
        if self.browser.windows.len() >= 8 {
            self.toast("Close a browser window first", None, true);
            return;
        }
        let destination = self
            .selected_entry()
            .and_then(|e| computers::split(e.meta.path.as_deref()?))
            .map(|(d, _)| d.to_owned());
        self.browser_tab(key, destination, address, None, "");
    }
    fn browser_tab(
        &mut self,
        key: SessionKey,
        destination: Option<String>,
        address: &str,
        parent: Option<u64>,
        profile: &str,
    ) {
        let account = self.providers.active.id.clone();
        let profile = profile.to_owned();
        let id = crate::native::id();
        self.browser.windows.insert(
            id,
            Window {
                key,
                destination: destination.clone(),
                tunnel: None,
                grant: None,
                pending: None,
            },
        );
        let out = self.workers.outbox();
        let address = address.to_string();
        thread::spawn(move || {
            post(
                &out,
                Event::Open(
                    id,
                    launch(&address, destination.as_deref()).and_then(|(spec, tunnel)| {
                        let mut spec: Value = serde_json::from_str(&spec)?;
                        spec["parent"] = json!(parent.unwrap_or_default());
                        spec["account"] = json!(account);
                        spec["profile"] = json!(profile);
                        Ok((spec.to_string(), tunnel))
                    }),
                ),
            );
        });
    }

    pub fn browser_event(&mut self, event: Event) {
        match event {
            Event::Forwarded(id, result) => {
                let Some((&target, fwd)) =
                    self.browser.forwards.iter_mut().find(|(_, f)| f.id == id)
                else {
                    return;
                };
                match result {
                    Ok(ready) => fwd.ready = Some(ready),
                    Err(error) => {
                        self.browser.forwards.remove(&target);
                        self.toast(
                            "Couldn't open the remote link",
                            Some(error.to_string()),
                            true,
                        );
                    }
                }
            }
            Event::Open(id, result) => {
                let Some(w) = self.browser.windows.get_mut(&id) else {
                    return;
                };
                match result {
                    Ok((location, tunnel)) => {
                        w.tunnel = tunnel;
                        native::open(id, &location);
                    }
                    Err(e) => {
                        self.browser.windows.remove(&id);
                        self.toast("Could not open browser", Some(e.to_string()), true);
                    }
                }
            }
            Event::Enabled(id, pending, result) => {
                let Some(w) = self
                    .browser
                    .windows
                    .get_mut(&id)
                    .filter(|w| w.pending == Some(pending))
                else {
                    return;
                };
                w.pending = None;
                match result {
                    Ok(grant) => {
                        w.grant = Some(grant);
                        native::command(id, 0, "{\"enabled\":true}");
                    }
                    Err(e) => {
                        native::command(id, 0, "{\"enabled\":false}");
                        self.toast("Cannot enable browser tools", Some(e.to_string()), true);
                    }
                }
            }
            Event::Agent {
                window,
                token,
                action,
                request,
                reply,
            } => {
                if self
                    .browser
                    .windows
                    .get(&window)
                    .and_then(|w| w.grant.as_ref())
                    .is_none_or(|g| g.access.token != token)
                {
                    let _ = reply.send(json!({"error":"Browser access revoked"}).to_string());
                    return;
                }
                self.browser.replies.insert(request, (window, reply));
                native::command(window, request, &serde_json::to_string(&action).unwrap());
            }
            Event::Expired(request) => {
                self.browser.replies.remove(&request);
            }
        }
    }

    pub fn browser_native(&mut self, id: u64, kind: &str, value: &str) {
        if kind == "browser-result" {
            if let Some((_, tx)) = self.browser.replies.remove(&id) {
                let _ = tx.send(value.into());
            }
            return;
        }
        let Some(w) = self.browser.windows.get(&id) else {
            return;
        };
        let key = w.key.clone();
        let destination = w.destination.clone();
        match kind {
            "browser-external" => {
                if let Some(address) = serde_json::from_str::<Value>(value)
                    .ok()
                    .and_then(|v| parse_address(v["url"].as_str()?).ok())
                {
                    if destination.is_some() && loopback_url(address.as_str()) {
                        self.open_remote_link(&key, address.as_str());
                    } else {
                        self.browser.system_links.push(address);
                    }
                }
            }
            "browser-phone" => {
                let url = serde_json::from_str::<Value>(value).unwrap_or_default()["url"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                if let Err(e) = self.set_phone_tab(id, key, url) {
                    native::command(id, 0, r#"{"stopPhone":true}"#);
                    self.toast("Cannot share tab", Some(e.to_string()), true);
                }
            }
            "browser-tab" => {
                if self.browser.windows.len() >= 8 {
                    self.toast("Close a browser tab first", None, true);
                    return;
                }
                if let Ok(spec) = serde_json::from_str::<Value>(value) {
                    if let Some(address) = spec["url"].as_str() {
                        self.browser_tab(
                            key,
                            destination,
                            address,
                            Some(id),
                            spec["profile"].as_str().unwrap_or(""),
                        );
                    }
                }
            }
            "browser-close" | "browser-revoke" => {
                self.browser.revoke(id);
                if kind == "browser-close" {
                    self.browser.windows.remove(&id);
                    let _ = self.set_phone_tab(id, key, String::new());
                }
            }
            "browser-enable" => {
                if self.demo.is_some() {
                    return;
                }
                let others = self
                    .browser
                    .windows
                    .iter()
                    .filter(|(other, w)| **other != id && w.key == key)
                    .map(|(&id, _)| id)
                    .collect::<Vec<_>>();
                for other in others {
                    self.browser.revoke(other);
                    native::command(other, 0, "{\"enabled\":false}");
                }
                let pending = Uuid::new_v4();
                self.browser.windows.get_mut(&id).unwrap().pending = Some(pending);
                let out = self.workers.outbox();
                thread::spawn(move || {
                    let result = enable(id, destination.as_deref(), out.clone());
                    post(&out, Event::Enabled(id, pending, result));
                });
            }
            "browser-attach" => {
                if !self.composers.contains_key(&key) {
                    self.toast(
                        "Reopen the original session to attach browser feedback",
                        None,
                        true,
                    );
                    return;
                }
                let Ok(capture) = serde_json::from_str::<Capture>(value) else {
                    return;
                };
                self.insert_text(&key, &format!("\n{}\n", capture.text));
                if !capture.file.is_empty() {
                    let root = self.roots.data_dir.join("workspace/images");
                    let out = self.workers.outbox();
                    let remote = self.is_ssh(&key);
                    thread::spawn(move || {
                        let result = save_capture(&root, &capture, remote);
                        out.send(match result {
                            Ok(file) => Message::Attached { key, file },
                            Err(e) => Message::StorageError(e.to_string()),
                        });
                    });
                }
                self.toast("Added browser feedback to the draft", None, false);
            }
            _ => {}
        }
    }
}

fn save_capture(root: &std::path::Path, c: &Capture, remote: bool) -> Result<std::path::PathBuf> {
    let bytes = STANDARD.decode(&c.file)?;
    if remote && bytes.len() > 8 * 1024 * 1024 {
        bail!("Recording exceeds the remote attachment limit. Record a shorter clip.")
    }
    let (ext, magic): (&str, &[u8]) = if c.recording {
        ("gif", b"GIF8")
    } else {
        ("png", b"\x89PNG")
    };
    ensure!(bytes.starts_with(magic), "Unexpected image type");
    let file = root.join(format!("{}.{ext}", Uuid::new_v4()));
    crate::workspace::private_dir().create(root)?;
    std::fs::write(&file, bytes).context("Write browser capture")?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_click_in_webkit_opens_only_the_requested_web_address() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        rt.update(|s, tx| {
            crate::scenes::open(s, "Fix flaky webhook");
            let key = s.selected.clone().unwrap();
            s.browser.windows.insert(
                42,
                Window {
                    key,
                    destination: None,
                    tunnel: None,
                    grant: None,
                    pending: None,
                },
            );
            for url in [
                "file:///tmp/file",
                "https://user@example.com",
                "https://example.com/doc?id=3#name",
            ] {
                s.browser_native(42, "browser-external", &json!({"url":url}).to_string());
            }
            s.poll_system_links(tx);
            s.poll_system_links(tx);
        });
        assert_eq!(
            rt.take_url_requests(),
            ["https://example.com/doc?id=3#name"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn external_links_reuse_only_the_correct_live_forward_and_stop_on_disconnect() {
        let mut rt = rune::App::new(crate::spec(|| crate::demo_app(false)))
            .headless_runtime((1280., 820.), rune::Env::new(true, 1.));
        rt.update(|s, tx| {
            computers::demo(s);
            let linux = &s.computers.hosts["dev-linux"].host;
            let windows = &s.computers.hosts["office-pc"].host;
            let url = Url::parse("http://localhost:3000/a?q=b%20c#x").unwrap();
            let id = s.browser.queue_forward(linux, 3000, url.clone()).unwrap();
            assert!(s
                .browser
                .queue_forward(linux, 3000, url.join("/b").unwrap())
                .is_none());
            let other = s.browser.queue_forward(windows, 3000, url.clone()).unwrap();
            assert_ne!(id, other);
            s.poll_system_links(tx);
            // Stand in for a live SSH process without contacting a computer.
            let child = Command::new("/bin/sleep").arg("60").spawn().unwrap();
            s.browser_event(Event::Forwarded(id, Ok((41001, Tunnel(child)))));
            s.browser_event(Event::Forwarded(other, Err(anyhow::anyhow!("offline"))));
            let linux = &s.computers.hosts["dev-linux"].host;
            assert!(s
                .browser
                .queue_forward(linux, 3000, url.join("/c").unwrap())
                .is_none());
            s.poll_system_links(tx);
            assert_eq!(s.browser.forwards.len(), 1);
            s.computers.hosts.get_mut("dev-linux").unwrap().connected = false;
            s.poll_system_links(tx);
            assert!(s.browser.forwards.is_empty());
        });
        assert_eq!(
            rt.take_url_requests(),
            [
                "http://127.0.0.1:41001/a?q=b%20c#x",
                "http://127.0.0.1:41001/b",
                "http://127.0.0.1:41001/c",
            ]
        );
    }

    #[test]
    fn only_session_local_addresses_are_tunnelled() {
        for value in [
            "http://localhost:8080/a",
            "http://127.0.0.1:5002",
            "https://[::1]",
        ] {
            assert!(loopback_url(value));
        }
        for value in [
            "https://localhost.example.org",
            "file:///tmp/x",
            "javascript:alert(1)",
            "http://localhost@other.com/",
        ] {
            assert!(!loopback_url(value));
        }
        assert!(parse_address("file:///etc/hosts").is_err());
        assert!(parse_address("http://admin@localhost").is_err());
        assert_eq!(
            parse_address("localhost:6000/foo").unwrap().port(),
            Some(6000)
        );
    }
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "Uses a configured Interlinked SSH peer for a loopback-only round trip"]
    fn remote_preview_and_agent_tunnels_exchange_data() {
        let destination = std::env::var("INTERLINKED_PREVIEW_PEER").unwrap();
        let listener = listen().unwrap();
        let port = listener.local_addr().unwrap().port();
        let _back = forward(&destination, true, port, port).unwrap();
        let (spec, _preview) =
            launch(&format!("http://localhost:{port}/app"), Some(&destination)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&spec).unwrap();
        assert_eq!(v["tunnel"], true);
        let url = Url::parse(v["url"].as_str().unwrap()).unwrap();
        assert_eq!(url.path(), "/app");
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, url.port().unwrap())).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        client.write_all(b"test").unwrap();
        listener.set_nonblocking(true).unwrap();
        let limit = Instant::now() + Duration::from_secs(10);
        let mut buf = [0; 4];
        loop {
            assert!(Instant::now() < limit, "SSH forwarding failed");
            if let Ok((mut stream, _)) = listener.accept() {
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                if stream.read_exact(&mut buf).is_ok() {
                    assert_eq!(&buf, b"test");
                    stream.write_all(b"done").unwrap();
                    break;
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
        client.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"done");
    }

    #[test]
    fn agent_eligibility_is_scoped_to_the_window_and_revocable() {
        let mut s = crate::demo_app(false);
        crate::scenes::open(&mut s, "Retry billing client");
        let key = s.selected.clone().unwrap();
        let grant = enable(1, None, s.workers.outbox()).unwrap();
        let token = grant.access.token;
        s.browser.windows.insert(
            1,
            Window {
                key: key.clone(),
                destination: None,
                tunnel: None,
                grant: Some(grant),
                pending: None,
            },
        );
        let new = SessionKey {
            harness: key.harness,
            id: "different".into(),
        };
        assert!(s.browser.access(&new).is_none());
        s.browser.rebind(&key, &new);
        assert_eq!(s.browser.access(&new).unwrap().token, token);
        s.browser_native(1, "browser-close", "");
        assert!(s.browser.access(&new).is_none());
    }
}
