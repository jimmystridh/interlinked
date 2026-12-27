//! PTY I/O runs off the window thread. Each tab owns its Ghostty state and
//! bounded output queue so one noisy shell cannot fill the app inbox.
mod attach;
use crate::shell;
pub use attach::loaded_threads;

use std::cell::RefCell;

use anyhow::{ensure, Context, Result};
use ghostty_vt::{
    key::{Action, Encoder, Event as KeyPress, Key as Code, Mods},
    paste,
    render::{CellIterator, RenderState, RowIterator},
    screen::CellWide,
    style::RgbColor,
    terminal::{Event, Mode, Options, ScrollViewport, Terminal},
};
use rune::{Key, KeyEvent, Tx};

use crate::{catalog::SessionKey, state::App};
use shell::{Input, Output, Shell};

pub const WIDTH: f32 = 7.8;
pub const HEIGHT: f32 = 17.;
pub const SCREEN: &str = "terminal-screen";
pub(crate) const INITIAL: (u16, u16) = (100, 12);

#[derive(Default)]
pub struct Terminals {
    pub tabs: Vec<Tab>,
    pub visible: Option<u64>,
    pub height: f32,
    pub max_height: f32,
    sequence: u64,
}

pub struct Tab {
    pub id: u64,
    pub session: SessionKey,
    pub cwd: String,
    pub status: Option<String>,
    pub revision: u64,
    pub size: (u16, u16),
    pub pending_paste: Option<Vec<u8>>,
    shell: Option<Shell>,
    attachment: Option<SessionKey>,
    vt: Terminal,
    render: RefCell<RenderState>,
    wheel: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Ink {
    pub fg: RgbColor,
    pub bg: RgbColor,
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub underline: bool,
}

pub struct Span {
    pub ink: Ink,
    pub text: String,
    pub width: usize,
}

pub const BACKGROUND: RgbColor = RgbColor {
    r: 22,
    g: 23,
    b: 26,
};
const TEXT: RgbColor = RgbColor {
    r: 226,
    g: 228,
    b: 232,
};

impl Tab {
    fn new(id: u64, session: SessionKey, cwd: String) -> Result<Self> {
        let mut vt = Terminal::new(Options {
            cols: INITIAL.0,
            rows: INITIAL.1,
            max_scrollback: 4_000_000,
        })?;
        vt.set_default_fg_color(Some(TEXT))?
            .set_default_bg_color(Some(BACKGROUND))?;
        vt.set_size_reports(true);
        Ok(Self {
            id,
            session,
            cwd,
            status: None,
            revision: 0,
            size: INITIAL,
            pending_paste: None,
            shell: None,
            attachment: None,
            vt,
            render: RefCell::new(RenderState::new()?),
            wheel: 0.,
        })
    }

    fn send(&self, input: Input) {
        if let Some(shell) = &self.shell {
            shell.send(input);
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.vt.vt_write(bytes);
        for event in self.vt.events() {
            if let (Event::PtyWrite(bytes), Some(shell)) = (event, &self.shell) {
                shell.send(Input::Write(bytes));
            }
        }
        self.revision += 1;
    }

    fn drain(&mut self) -> bool {
        let mut changed = false;
        for _ in 0..16 {
            let Some(message) = self.shell.as_ref().and_then(Shell::read) else {
                return changed;
            };
            changed = true;
            match message {
                Output::Bytes(bytes) => self.feed(&bytes),
                Output::Exited(status) => self.status = Some(status),
            }
        }
        if let Some(shell) = &self.shell {
            shell.reschedule();
        }
        changed
    }

    pub fn resize(&mut self, w: f32, h: f32) {
        let size = (
            ((w / WIDTH) as u16).clamp(2, 600),
            ((h / HEIGHT) as u16).clamp(1, 250),
        );
        if size != self.size
            && self
                .vt
                .resize(size.0, size.1, WIDTH.round() as u32, HEIGHT as u32)
                .is_ok()
        {
            self.size = size;
            self.revision += 1;
            self.send(Input::Resize(size));
        }
    }

    pub fn scroll(&mut self, dy: f32) {
        self.wheel -= dy / HEIGHT;
        let lines = self.wheel.trunc() as isize;
        if lines != 0 {
            self.wheel -= lines as f32;
            self.vt.scroll_viewport(ScrollViewport::Delta(lines));
            self.revision += 1;
        }
    }

    pub fn write(&mut self, bytes: Vec<u8>) {
        self.vt.scroll_viewport(ScrollViewport::Bottom);
        self.revision += 1;
        self.send(Input::Write(bytes));
    }

    fn paste(&mut self, text: &str) -> Result<()> {
        ensure!(text.len() <= 1024 * 1024, "Paste at most 1 MiB at a time");
        let mut output = vec![0; text.len() + 16];
        let count = paste::encode(
            &mut text.as_bytes().to_vec(),
            self.vt.mode(Mode::BRACKETED_PASTE)?,
            &mut output,
        )?;
        output.truncate(count);
        if paste::is_safe(text) {
            self.write(output)
        } else {
            self.pending_paste = Some(output);
        }
        Ok(())
    }

    fn encode(&self, event: &KeyEvent) -> Result<Vec<u8>> {
        let mut press = KeyPress::new()?;
        let mut mods = Mods::empty();
        mods.set(Mods::CTRL, event.mods.ctrl);
        mods.set(Mods::ALT, event.mods.alt);
        mods.set(Mods::SHIFT, event.mods.shift);
        let code = match &event.key {
            Key::Text(s) => {
                let Some(c) = s.chars().next() else {
                    return Ok(vec![]);
                };
                let base = c.to_ascii_lowercase();
                press
                    .set_unshifted_codepoint(base)
                    .set_utf8(Some(s.as_str()));
                match base {
                    'a'..='z' => Code::try_from(Code::A as i32 + (base as i32 - 'a' as i32))
                        .unwrap_or(Code::Unidentified),
                    ' ' => Code::Space,
                    _ => Code::Unidentified,
                }
            }
            Key::Enter => Code::Enter,
            Key::Escape => Code::Escape,
            Key::Backspace => Code::Backspace,
            Key::Delete => Code::Delete,
            Key::Tab => Code::Tab,
            Key::Home => Code::Home,
            Key::End => Code::End,
            Key::Up => Code::ArrowUp,
            Key::Down => Code::ArrowDown,
            Key::Left => Code::ArrowLeft,
            Key::Right => Code::ArrowRight,
            Key::PageUp => Code::PageUp,
            Key::PageDown => Code::PageDown,
            Key::Insert => Code::Insert,
            Key::Function(n @ 1..=24) => {
                Code::try_from(Code::F1 as i32 + i32::from(*n) - 1).unwrap_or(Code::Unidentified)
            }
            _ => return Ok(vec![]),
        };
        press.set_key(code).set_action(Action::Press).set_mods(mods);
        let mut bytes = Vec::new();
        Encoder::new()?
            .set_options_from_terminal(&self.vt)
            .encode_to_vec(&press, &mut bytes)?;
        Ok(bytes)
    }

    pub fn lines(&self) -> Result<Vec<Vec<Span>>> {
        let mut state = self.render.borrow_mut();
        let screen = state.update(&self.vt)?;
        let cursor = screen
            .cursor_viewport()?
            .filter(|_| screen.cursor_visible().unwrap_or(false));
        let fg = self.vt.fg_color()?.unwrap_or(TEXT);
        let bg = self.vt.bg_color()?.unwrap_or(BACKGROUND);
        let mut rows = RowIterator::new()?;
        let mut cells = CellIterator::new()?;
        let mut rows = rows.update(&screen)?;
        let mut lines = Vec::new();
        while let Some(row) = rows.next() {
            let mut line: Vec<Span> = vec![];
            let mut cells = cells.update(row)?;
            let mut x = 0;
            while let Some(cell) = cells.next() {
                let at_cursor = cursor.is_some_and(|c| c.y as usize == lines.len() && c.x == x);
                x += 1;
                let width = match cell.raw_cell()?.wide()? {
                    CellWide::Wide => 2,
                    CellWide::SpacerTail => continue,
                    _ => 1,
                };
                let style = cell.style()?;
                let mut ink = Ink {
                    fg: cell.fg_color()?.unwrap_or(fg),
                    bg: cell.bg_color()?.unwrap_or(bg),
                    bold: style.bold,
                    italic: style.italic,
                    faint: style.faint,
                    underline: style.underline != ghostty_vt::style::Underline::None,
                };
                if style.inverse ^ at_cursor {
                    std::mem::swap(&mut ink.fg, &mut ink.bg);
                }
                if style.invisible {
                    ink.fg = ink.bg;
                }
                if line.last().is_none_or(|s| s.ink != ink) {
                    line.push(Span {
                        ink,
                        width: 0,
                        text: String::new(),
                    });
                }
                let span = line.last_mut().unwrap();
                let before = span.text.len();
                cell.graphemes_utf8(&mut span.text)?;
                if span.text.len() == before {
                    span.text.push(' ');
                }
                span.width += width;
            }
            if let Some(last) = line.last_mut().filter(|s| s.ink.bg == BACKGROUND) {
                last.text.truncate(last.text.trim_end_matches(' ').len());
            }
            lines.push(line);
        }
        screen.clean()?;
        Ok(lines)
    }
}

impl Terminals {
    pub fn current(&self) -> Option<&Tab> {
        self.tabs.iter().find(|t| Some(t.id) == self.visible)
    }
    pub fn current_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| Some(t.id) == self.visible)
    }

    pub fn drain(&mut self) -> bool {
        let mut changed = false;
        for tab in &mut self.tabs {
            changed |= tab.drain() && Some(tab.id) == self.visible;
        }
        changed
    }

    pub fn follow(&mut self, session: &SessionKey) {
        if self.visible.is_some() {
            self.visible = self
                .tabs
                .iter()
                .rev()
                .find(|t| &t.session == session)
                .map(|t| t.id);
        }
    }

    pub fn close(&mut self) {
        self.tabs.retain(|t| Some(t.id) != self.visible);
        self.visible = self.tabs.last().map(|t| t.id);
    }

    pub fn cycle(&mut self) {
        if let Some(i) = self.tabs.iter().position(|t| Some(t.id) == self.visible) {
            self.visible = Some(self.tabs[(i + 1) % self.tabs.len()].id);
        }
    }
}

impl App {
    pub fn attach_runtime(&mut self, key: &SessionKey, tx: &mut Tx) {
        if self.demo.is_some()
            || self.is_ssh(key)
            || !self.live.owners.get(key).is_some_and(|o| o.attach)
            || self.selected.as_ref() != Some(self.pairs.root(key))
        {
            return;
        }
        if let Some(tab) = self
            .terminals
            .tabs
            .iter()
            .find(|t| t.attachment.as_ref() == Some(key) && t.status.is_none())
        {
            self.terminals.visible = Some(tab.id);
        } else if let Err(e) = self.open_terminal(Some(key.clone())) {
            self.toast("Couldn’t attach", Some(e.to_string()), true);
            return;
        }
        self.focus_terminal(tx);
    }

    pub fn auth_terminal(
        &mut self,
        cwd: String,
        build: impl FnOnce() -> Result<portable_pty::CommandBuilder> + Send + 'static,
    ) -> Result<()> {
        let key = self
            .open
            .as_ref()
            .context("Select a session to sign in")?
            .key
            .clone();
        self.terminals.sequence += 1;
        let id = self.terminals.sequence;
        let mut tab = Tab::new(id, key, cwd)?;
        tab.shell = Some(Shell::spawn(self.workers.waker(), build));
        self.terminals.tabs.push(tab);
        self.terminals.visible = Some(id);
        self.panel = None;
        Ok(())
    }

    pub fn new_terminal(&mut self) -> Result<()> {
        self.open_terminal(None)
    }

    fn open_terminal(&mut self, attachment: Option<SessionKey>) -> Result<()> {
        let open = self.open.as_ref().context("Select a session first")?;
        let remote = self.session_route(&open.key)?;
        ensure!(
            remote.is_none() || attachment.is_none(),
            "Attach is only available on the Mac"
        );
        let meta = attachment
            .as_ref()
            .and_then(|k| self.catalog.get(k))
            .map(|e| &e.meta)
            .unwrap_or(&open.meta);
        let path = meta
            .path
            .clone()
            .context("Session has no working directory")?;
        ensure!(
            remote.is_some() || std::path::Path::new(&path).is_absolute(),
            "Session needs an absolute working directory"
        );
        self.terminals.sequence += 1;
        let id = self.terminals.sequence;
        let mut tab = Tab::new(id, open.key.clone(), path)?;
        if self.demo.is_some() {
            tab.status = Some("Demo · offline".into());
            tab.feed(b"\x1b[1;36macme-api\x1b[0m \x1b[35mgit:(fix/webhook-flake)\x1b[0m $ cargo test webhook\r\n\r\nrunning 1 test\r\ntest webhooks::verify_signature ... \x1b[32mok\x1b[0m\r\n\r\ntest result: \x1b[32mok\x1b[0m. 1 passed; 0 failed\r\n\r\n\x1b[1;36macme-api\x1b[0m $ ");
        } else {
            tab.attachment = attachment.clone();
            tab.shell = Some(if let Some(key) = attachment {
                let cwd = tab.cwd.clone();
                let history = self.workers.history.clone();
                Shell::spawn(self.workers.waker(), move || {
                    attach::command(history, key, cwd)
                })
            } else if let Some(route) = remote {
                Shell::spawn(self.workers.waker(), move || shell::remote(&route))
            } else {
                Shell::login(tab.cwd.clone(), self.workers.waker())
            });
        }
        self.terminals.tabs.push(tab);
        self.terminals.visible = Some(id);
        Ok(())
    }

    pub fn toggle_terminal(&mut self, tx: &mut Tx) {
        if self.terminals.visible.take().is_some() {
            tx.blur();
            return;
        }
        self.terminals.visible = self
            .terminals
            .tabs
            .iter()
            .rev()
            .find(|t| Some(&t.session) == self.selected.as_ref())
            .map(|t| t.id);
        if self.terminals.visible.is_none()
            && self
                .open
                .as_ref()
                .and_then(|o| o.meta.path.as_ref())
                .is_none()
        {
            self.terminals.visible = self.terminals.tabs.last().map(|t| t.id);
        }
        if self.terminals.visible.is_none() {
            if let Err(e) = self.new_terminal() {
                self.toast("Couldn't open terminal", Some(e.to_string()), true);
                return;
            }
        }
        self.focus_terminal(tx);
    }

    pub fn focus_terminal(&mut self, tx: &mut Tx) {
        self.blur_composer();
        tx.focus_when_shown(SCREEN, false);
    }

    pub fn terminal_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(tab) = self.terminals.current_mut() else {
            return false;
        };
        if self.demo.is_some() && event.is_command('v') {
            return true;
        }
        if event.is_command('v') {
            let id = tab.id;
            tx.read_clipboard(move |s: &mut App, data, _| {
                if let Some(tab) = s.terminals.current_mut().filter(|t| t.id == id) {
                    if let Err(error) = tab.paste(data.text()) {
                        s.toast("Couldn't paste", Some(error.to_string()), true);
                    }
                }
            });
            return true;
        }
        if event.mods.cmd {
            return false;
        }
        if tab.pending_paste.is_some() {
            if event.key == Key::Escape {
                tab.pending_paste = None;
            }
            return true;
        }
        match tab.encode(event) {
            Ok(bytes) if !bytes.is_empty() => tab.write(bytes),
            Ok(_) => {}
            Err(error) => self.toast("Terminal input failed", Some(error.to_string()), true),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    fn session() -> App {
        let mut s = crate::demo_app(false);
        crate::scenes::open(&mut s, "Fix flaky webhook");
        s
    }
    fn event(key: Key) -> KeyEvent {
        KeyEvent {
            key,
            mods: Mods::default(),
        }
    }
    #[test]
    fn ghostty_interprets_screen_edits_colors_and_application_keys() {
        let mut s = session();
        s.new_terminal().unwrap();
        let tab = s.terminals.current_mut().unwrap();
        assert!(tab.shell.is_none());
        tab.feed(b"\x1bc\x1b[38;2;90;60;30mabc\rZ\x1b[0m\x1b[?25l");
        let lines = tab.lines().unwrap();
        assert_eq!(lines[0][0].text, "Zbc");
        assert_eq!(
            lines[0][0].ink.fg,
            RgbColor {
                r: 90,
                g: 60,
                b: 30
            }
        );
        assert_eq!(
            tab.encode(&event(Key::Text("Ö".into()))).unwrap(),
            "Ö".as_bytes()
        );
        assert_eq!(tab.encode(&event(Key::Enter)).unwrap(), b"\r");
        let mut ctrl = event(Key::Text("c".into()));
        ctrl.mods.ctrl = true;
        assert_eq!(tab.encode(&ctrl).unwrap(), b"\x03");
        assert_eq!(tab.encode(&event(Key::Up)).unwrap(), b"\x1b[A");
        tab.feed(b"\x1b[?1h\x1b[?2004h");
        assert_eq!(tab.encode(&event(Key::Up)).unwrap(), b"\x1bOA");
        tab.paste("one\ntwo").unwrap();
        assert_eq!(
            tab.pending_paste.take().unwrap_or_default(),
            b"\x1b[200~one\ntwo\x1b[201~"
        );
    }

    #[test]
    fn terminals_follow_their_session_and_keep_independent_screen_state() {
        let mut s = session();
        let first = s.selected.clone().unwrap();
        s.new_terminal().unwrap();
        let id = s.terminals.current().unwrap().id;
        crate::scenes::open(&mut s, "Retry billing client");
        assert!(s.terminals.current().is_none());
        s.new_terminal().unwrap();
        let other = s.terminals.current().unwrap().id;
        assert_ne!(id, other);
        s.select(first);
        assert_eq!(s.terminals.current().unwrap().id, id);
        s.terminals.cycle();
        assert_eq!(s.terminals.current().unwrap().id, other);
        s.terminals.close();
        assert_eq!(s.terminals.current().unwrap().id, id);
        s.terminals.close();
        assert!(s.terminals.current().is_none());
    }

    #[test]
    fn keyboard_focus_prevents_session_shortcuts_from_consuming_shell_input() {
        let mut rt = rune::App::new(crate::spec(session))
            .headless_runtime((1120., 760.), rune::Env::new(true, 1.));
        let key = rt.state.selected.clone().unwrap();
        rt.frame(0.);
        let toggle = || KeyEvent {
            key: Key::Command('j'),
            mods: Mods {
                cmd: true,
                ..Default::default()
            },
        };
        rt.key(toggle());
        for _ in 0..5 {
            rt.frame(1. / 60.);
        }
        let tab = rt.state.terminals.current().unwrap();
        let id = tab.id;
        assert_ne!(
            tab.size, INITIAL,
            "the drawer must resize the PTY to match its content area"
        );
        let revision = tab.revision;
        for key in [Key::Text("j".into()), Key::Up, Key::Enter] {
            rt.key(event(key));
            rt.frame(1. / 60.);
        }
        assert_eq!(rt.state.selected.as_ref(), Some(&key));
        assert!(!rt.state.composers[&key].draft.focused);
        assert!(rt.state.terminals.current().unwrap().revision >= revision + 3);
        rt.key(toggle());
        rt.frame(1. / 60.);
        assert!(rt.state.terminals.current().is_none());
        rt.key(toggle());
        rt.frame(1. / 60.);
        assert_eq!(rt.state.terminals.current().unwrap().id, id);
    }
}
