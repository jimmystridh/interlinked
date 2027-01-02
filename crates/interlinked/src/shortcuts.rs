//! The keyboard shortcuts: one table that the key handler, the menu hints,
//! the tooltips and the shortcut sheet all read, so they never disagree.
//! Single letters match the TUI's keys.

use agent_history_lib::{SessionOperation, SessionScope};
use rune::{Key, KeyEvent, Shortcut, Tx};

use crate::actions;
use crate::state::{App, Dialog};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Command {
    Commands,
    Approve,
    ApproveSession,
    DeclineApproval,
    Buffer,
    Steer,
    ToggleSidebar,
    Projects,
    QuickCapture,
    CaptureAnywhere,
    BackToBoard,
    CardDrawer,
    Attention,
    Tab,
    NextTab,
    PreviousTab,
    CloseTab,
    Activity,
    Computers,
    Remote,
    Mcp,
    Browser,
    Source,
    Usage,
    Voice,
    Jira,
    Sidebar,

    New,
    Scratch,
    QuickPrompt,
    Providers,
    Permissions,
    Stash,
    Models,
    Compose,
    Search,
    Find,
    Settings,
    Shortcuts,
    Archive,
    Terminal,
    Split,
    Stack,
    NextPane,
    Snooze,
    Star,
    Labels,
    Resume,
    CopyResume,
    Rename,
    Repath,
    CopyTo,
    Export,
    Reveal,
    SessionMenu,
    Undo,
    ToggleArchived,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keys {
    Modified(char, u8),
    CtrlTab(bool),
    Cmd(char),
    ShiftCmd(char),
    CmdBackspace,
    Return,
    /// A character typed with no modifier but Shift: `"a"`, `"A"`, `"?"`.
    Typed(&'static str),
}

pub struct Binding {
    pub command: Command,
    pub description: &'static str,
    pub keys: &'static [Keys],
}

const ENTER: char = '\r';
const CMD: u8 = 1;
const CTRL: u8 = 2;
const ALT: u8 = 4;
const SHIFT: u8 = 8;

pub const GROUPS: &[(&str, &[Binding])] = &[
    (
        "Session",
        &[
            Binding {
                command: Command::Approve,
                description: "Allow pending approval",
                keys: &[Keys::Cmd('y')],
            },
            Binding {
                command: Command::ApproveSession,
                description: "Allow pending approval for session",
                keys: &[Keys::ShiftCmd('y')],
            },
            Binding {
                command: Command::DeclineApproval,
                description: "Decline pending approval",
                keys: &[Keys::ShiftCmd('d')],
            },
            Binding {
                command: Command::Steer,
                description: "Steer the running turn",
                keys: &[Keys::Modified(ENTER, CTRL), Keys::Modified(ENTER, CMD)],
            },
            Binding {
                command: Command::Buffer,
                description: "Save prompt until the next reply",
                keys: &[Keys::Modified('s', CTRL)],
            },
            Binding {
                command: Command::Attention,
                description: "Next session needing input",
                keys: &[Keys::Modified('a', CMD | ALT)],
            },
            Binding {
                command: Command::Projects,
                description: "Filter by project",
                keys: &[Keys::Modified('o', CMD | ALT | SHIFT)],
            },
            Binding {
                command: Command::QuickCapture,
                description: "Capture idea to board backlog",
                keys: &[Keys::Modified('i', CMD | ALT)],
            },
            Binding {
                command: Command::CaptureAnywhere,
                description: "Capture idea (global)",
                keys: &[Keys::Modified('i', CTRL | ALT)],
            },
            Binding {
                command: Command::BackToBoard,
                description: "Open or return to board",
                keys: &[Keys::Modified('b', CMD | ALT)],
            },
            Binding {
                command: Command::CardDrawer,
                description: "Show board card, or move it between bottom and side",
                keys: &[Keys::Modified('c', CMD | ALT)],
            },
            Binding {
                command: Command::ToggleSidebar,
                description: "Show or hide sidebar",
                keys: &[Keys::Cmd('b'), Keys::ShiftCmd('b')],
            },
            Binding {
                command: Command::QuickPrompt,
                description: "Quick prompt (global)",
                keys: &[Keys::Modified(' ', CTRL | ALT)],
            },
            Binding {
                command: Command::Scratch,
                description: "New Scratch Session",
                keys: &[Keys::ShiftCmd('n')],
            },
            Binding {
                command: Command::New,
                description: "New session",
                keys: &[Keys::Cmd('n'), Keys::ShiftCmd('o')],
            },
            Binding {
                command: Command::Providers,
                description: "Accounts and usage",
                keys: &[Keys::Modified('p', CMD | CTRL)],
            },
            Binding {
                command: Command::Permissions,
                description: "Session permissions",
                keys: &[Keys::Modified('a', CMD | CTRL)],
            },
            Binding {
                command: Command::Stash,
                description: "Stash draft or open queue",
                keys: &[Keys::Cmd('s')],
            },
            Binding {
                command: Command::Models,
                description: "Choose model and harness",
                keys: &[Keys::Modified('m', CMD | CTRL), Keys::ShiftCmd('m')],
            },
            Binding {
                command: Command::Compose,
                description: "Write a follow-up",
                keys: &[Keys::Return],
            },
            Binding {
                command: Command::Terminal,
                description: "Toggle integrated terminal",
                keys: &[Keys::Cmd('j'), Keys::Cmd('`')],
            },
            Binding {
                command: Command::Split,
                description: "Toggle side-by-side sessions",
                keys: &[Keys::Cmd('\\')],
            },
            Binding {
                command: Command::Stack,
                description: "Toggle stacked sessions",
                keys: &[Keys::ShiftCmd('\\')],
            },
            Binding {
                command: Command::NextPane,
                description: "Focus the other session",
                keys: &[Keys::ShiftCmd('j')],
            },
            Binding {
                command: Command::Snooze,
                description: "Snooze or wake now",
                keys: &[Keys::Typed("z")],
            },
            Binding {
                command: Command::Archive,
                description: "Archive, or restore in the archive",
                keys: &[Keys::ShiftCmd('a'), Keys::CmdBackspace, Keys::Typed("a")],
            },
            Binding {
                command: Command::Undo,
                description: "Undo archive or restore",
                keys: &[Keys::Cmd('z'), Keys::Typed("u")],
            },
            Binding {
                command: Command::Star,
                description: "Star or remove star",
                keys: &[
                    Keys::Modified('p', CMD | ALT),
                    Keys::Cmd('d'),
                    Keys::Typed("s"),
                    Keys::Typed("*"),
                ],
            },
            Binding {
                command: Command::Labels,
                description: "Labels",
                keys: &[Keys::Typed("l"), Keys::Typed("#")],
            },
            Binding {
                command: Command::Resume,
                description: "Resume in your terminal",
                keys: &[Keys::Cmd('r'), Keys::Typed("r")],
            },
            Binding {
                command: Command::CopyResume,
                description: "Copy resume command",
                keys: &[Keys::ShiftCmd('c'), Keys::Typed("c")],
            },
            Binding {
                command: Command::Rename,
                description: "Rename",
                keys: &[Keys::Modified('r', CMD | ALT), Keys::Typed("n")],
            },
            Binding {
                command: Command::Repath,
                description: "Move to directory",
                keys: &[Keys::Modified('l', CMD | ALT)],
            },
            Binding {
                command: Command::CopyTo,
                description: "Copy to another agent",
                keys: &[Keys::Typed("t")],
            },
            Binding {
                command: Command::Export,
                description: "Export as HTML",
                keys: &[Keys::Typed("e")],
            },
            Binding {
                command: Command::Reveal,
                description: "Show in Finder",
                keys: &[Keys::ShiftCmd('r')],
            },
            Binding {
                command: Command::SessionMenu,
                description: "All actions",
                keys: &[Keys::Typed(".")],
            },
        ],
    ),
    (
        "Workspace",
        &[
            Binding {
                command: Command::Commands,
                description: "Command palette",
                keys: &[Keys::ShiftCmd('p'), Keys::Cmd('p')],
            },
            Binding {
                command: Command::Tab,
                description: "Open session tab",
                keys: &[Keys::Cmd('t')],
            },
            Binding {
                command: Command::NextTab,
                description: "Next tab",
                keys: &[Keys::CtrlTab(false), Keys::ShiftCmd(']')],
            },
            Binding {
                command: Command::PreviousTab,
                description: "Previous tab",
                keys: &[Keys::CtrlTab(true), Keys::ShiftCmd('[')],
            },
            Binding {
                command: Command::CloseTab,
                description: "Close session tab",
                keys: &[Keys::ShiftCmd('w')],
            },
            Binding {
                command: Command::Activity,
                description: "Activity and notifications",
                keys: &[Keys::Modified('u', CMD | ALT)],
            },
            Binding {
                command: Command::Computers,
                description: "Computers and SSH",
                keys: &[],
            },
            Binding {
                command: Command::Remote,
                description: "Pair and manage phones",
                keys: &[],
            },
            Binding {
                command: Command::Mcp,
                description: "MCP servers",
                keys: &[],
            },
            Binding {
                command: Command::Browser,
                description: "Session browser",
                keys: &[],
            },
            Binding {
                command: Command::Source,
                description: "Source control and pull requests",
                keys: &[Keys::ShiftCmd('g')],
            },
            Binding {
                command: Command::Usage,
                description: "Usage dashboard",
                keys: &[],
            },
            Binding {
                command: Command::Voice,
                description: "Voice and dictation",
                keys: &[],
            },
            Binding {
                command: Command::Jira,
                description: "Jira Cloud",
                keys: &[],
            },
            Binding {
                command: Command::Sidebar,
                description: "Toggle compact sidebar",
                keys: &[],
            },
        ],
    ),
    (
        "Browse",
        &[
            Binding {
                command: Command::Search,
                description: "Search sessions",
                keys: &[Keys::Cmd('k'), Keys::Typed("/")],
            },
            Binding {
                command: Command::Find,
                description: "Find in session",
                keys: &[Keys::Cmd('f')],
            },
            Binding {
                command: Command::ToggleArchived,
                description: "Show archived or live sessions",
                keys: &[Keys::Typed("A")],
            },
            Binding {
                command: Command::Settings,
                description: "Settings",
                keys: &[Keys::Cmd(',')],
            },
            Binding {
                command: Command::Shortcuts,
                description: "Keyboard shortcuts",
                keys: &[Keys::Cmd('/'), Keys::Typed("?")],
            },
        ],
    ),
];

/// Shown on the sheet only: these keys are handled elsewhere.
pub const NAVIGATION: &[(&str, &str)] = &[
    ("⌘1 – ⌘9", "Go to session tab"),
    ("↓  ↑   j  k", "Next or previous session"),
];

impl Keys {
    fn matches(self, event: &KeyEvent) -> bool {
        let mods = event.mods;
        match self {
            Keys::Modified(ch, bits) => chord(event) == Some((ch, bits)),
            Keys::CtrlTab(shift) => {
                event.key == Key::Tab && mods.ctrl && mods.shift == shift && !mods.alt && !mods.cmd
            }
            Keys::Return => {
                event.key == Key::Enter && !mods.cmd && !mods.shift && !mods.alt && !mods.ctrl
            }
            Keys::Cmd(c) => event.is_command(c) && !mods.shift && !mods.alt && !mods.ctrl,
            Keys::ShiftCmd(c) => event.is_command(c) && mods.shift && !mods.alt && !mods.ctrl,
            Keys::CmdBackspace => {
                event.key == Key::Backspace && mods.cmd && !mods.shift && !mods.alt
            }
            Keys::Typed(typed) => {
                matches!(&event.key, Key::Text(text) if text == typed)
                    && !mods.cmd
                    && !mods.alt
                    && !mods.ctrl
            }
        }
    }

    pub fn glyph(self) -> String {
        match self {
            Keys::Modified(' ', bits) => format!("{}Space", modifiers(bits, true)),
            Keys::Modified(ENTER, bits) => format!("{}↩", modifiers(bits, true)),
            Keys::Modified(ch, bits) => {
                format!("{}{}", modifiers(bits, true), ch.to_ascii_uppercase())
            }
            Keys::CtrlTab(true) => "⌃⇧Tab".into(),
            Keys::CtrlTab(false) => "⌃Tab".into(),
            Keys::Return => "↩".into(),
            Keys::Cmd(c) => format!("⌘{}", c.to_ascii_uppercase()),
            Keys::ShiftCmd(c) => format!("⇧⌘{}", c.to_ascii_uppercase()),
            Keys::CmdBackspace => "⌘⌫".into(),
            Keys::Typed(typed) if typed.chars().all(|c| c.is_ascii_uppercase()) => {
                format!("⇧{typed}")
            }
            Keys::Typed(typed) => typed.to_string(),
        }
    }

    fn accelerator(self) -> Option<String> {
        match self {
            Keys::Modified(ch, bits) => {
                Some(format!("{}{}", modifiers(bits, false), key_name(ch)?))
            }
            Keys::CtrlTab(_) | Keys::Return => None,
            Keys::Cmd(c) => Some(format!("cmd+{}", key_name(c)?)),
            Keys::ShiftCmd(c) => Some(format!("cmd+shift+{}", key_name(c)?)),
            Keys::CmdBackspace => Some("cmd+backspace".into()),
            Keys::Typed(typed) => {
                let c = typed.chars().next()?;
                if c.is_ascii_uppercase() {
                    Some(format!("shift+{}", c.to_ascii_lowercase()))
                } else {
                    key_name(c)
                }
            }
        }
    }
}

fn key_name(c: char) -> Option<String> {
    match c {
        'a'..='z' | '0'..='9' => Some(c.to_string()),
        ' ' => Some("space".into()),
        ENTER => Some("enter".into()),
        ',' => Some("comma".into()),
        '.' => Some("period".into()),
        '/' => Some("slash".into()),
        _ => None,
    }
}

pub fn binding(command: Command) -> &'static Binding {
    GROUPS
        .iter()
        .flat_map(|(_, bindings)| bindings.iter())
        .find(|binding| binding.command == command)
        .expect("every command has a binding")
}

fn modifiers(bits: u8, glyph: bool) -> String {
    [
        (CTRL, "⌃", "ctrl+"),
        (ALT, "⌥", "alt+"),
        (SHIFT, "⇧", "shift+"),
        (CMD, "⌘", "cmd+"),
    ]
    .into_iter()
    .filter(|(bit, _, _)| bits & bit != 0)
    .map(|(_, a, b)| if glyph { a } else { b })
    .collect()
}

fn chord(event: &KeyEvent) -> Option<(char, u8)> {
    let m = event.mods;
    let ch = match &event.key {
        Key::Enter => ENTER,
        Key::Command(c) => *c,
        Key::Text(s) if s.chars().count() == 1 => s.chars().next()?,
        _ => return None,
    };
    let ch = if event.key != Key::Enter && m.ctrl && ('\u{1}'..='\u{1a}').contains(&ch) {
        (ch as u8 + 96) as char
    } else {
        ch.to_ascii_lowercase()
    };
    Some((
        ch,
        (u8::from(m.cmd) * CMD)
            | (u8::from(m.ctrl) * CTRL)
            | (u8::from(m.alt) * ALT)
            | (u8::from(m.shift) * SHIFT),
    ))
}

#[derive(Default)]
pub struct Shortcuts {
    overrides: std::collections::HashMap<Command, Option<(char, u8)>>,
    pub recording: Option<Command>,
    pub error: Option<String>,
}
impl Shortcuts {
    pub fn load(settings: &agent_history_lib::Settings) -> Self {
        let overrides = serde_json::from_value(
            settings
                .section("keyboard")
                .get("bindings")
                .cloned()
                .unwrap_or_default(),
        )
        .unwrap_or_default();
        Self {
            overrides,
            ..Default::default()
        }
    }

    pub fn keys(&self, command: Command) -> std::borrow::Cow<'static, [Keys]> {
        match self.overrides.get(&command) {
            Some(Some((ch, bits))) => std::borrow::Cow::Owned(vec![Keys::Modified(*ch, *bits)]),
            Some(None) => std::borrow::Cow::Borrowed(&[]),
            None => std::borrow::Cow::Borrowed(binding(command).keys),
        }
    }

    pub fn hint(&self, command: Command) -> String {
        self.keys(command)
            .first()
            .map(|k| k.glyph())
            .unwrap_or_default()
    }

    pub fn command_for(&self, event: &KeyEvent) -> Option<Command> {
        GROUPS
            .iter()
            .flat_map(|(_, rows)| rows.iter())
            .find(|b| match self.overrides.get(&b.command) {
                Some(Some((ch, bits))) => Keys::Modified(*ch, *bits).matches(event),
                Some(None) => false,
                None => b.keys.iter().any(|k| k.matches(event)),
            })
            .map(|b| b.command)
    }

    pub fn custom(&self, command: Command) -> bool {
        self.overrides.contains_key(&command)
    }
}

impl App {
    pub fn change_binding(&mut self, command: Command, value: Option<Option<(char, u8)>>) {
        let keys = value.map_or_else(
            || binding(command).keys.to_vec(),
            |c| {
                c.map(|(ch, bits)| Keys::Modified(ch, bits))
                    .into_iter()
                    .collect()
            },
        );
        for other in GROUPS
            .iter()
            .flat_map(|(_, rows)| rows.iter())
            .filter(|b| b.command != command)
        {
            if keys.iter().any(|a| {
                self.shortcuts
                    .keys(other.command)
                    .iter()
                    .any(|b| a.glyph() == b.glyph())
            }) {
                self.shortcuts.recording = Some(command);
                self.shortcuts.error = Some(format!("Already assigned to {}", other.description));
                return;
            }
        }
        let mut next = self.shortcuts.overrides.clone();
        if let Some(value) = value {
            next.insert(command, value);
        } else {
            next.remove(&command);
        }
        if let Err(e) = self.settings.update_section("keyboard", |map| {
            map.insert("bindings".into(), serde_json::json!(next));
        }) {
            self.shortcuts.error = Some(e.to_string());
            return;
        }
        self.shortcuts.overrides = next;
        self.shortcuts.recording = None;
        self.shortcuts.error = None;
        if crate::quick::opens_panel(command) {
            self.bind_quick();
        }
    }

    pub fn record_key(&mut self, cmd: Command, event: &KeyEvent) {
        if event.key == Key::Escape {
            self.shortcuts.recording = None;
            self.shortcuts.error = None;
            return;
        }
        if event.key == Key::Backspace {
            self.change_binding(cmd, Some(None));
            return;
        }
        if let Some((ch, bits)) =
            chord(event).filter(|(ch, bits)| bits & (CMD | CTRL) != 0 && key_name(*ch).is_some())
        {
            if bits == CMD && ("qxcvha".contains(ch) || ch.is_ascii_digit()) {
                self.shortcuts.error = Some("Reserved for macOS, editing or tab navigation".into());
                return;
            }
            self.change_binding(cmd, Some(Some((ch, bits))));
        } else {
            self.shortcuts.error = Some(
                "Use Command or Control with Return, Space, a letter, digit, slash, comma or period"
                    .into(),
            );
        }
    }
}

/// The first key of a command, as a menu shows it beside the item.
pub fn menu_hint(s: &App, command: Command) -> Option<Shortcut> {
    s.shortcuts
        .keys(command)
        .iter()
        .find_map(|keys| keys.accelerator()?.parse().ok())
}

/// `label` with `command`'s first key, for a tooltip: "Archive (⌘⌫)".
pub fn with_hint(s: &App, label: &str, command: Command) -> String {
    match s.shortcuts.keys(command).first() {
        Some(keys) => format!("{label} ({})", keys.glyph()),
        None => label.to_string(),
    }
}

#[cfg(test)]
fn command_for(event: &KeyEvent) -> Option<Command> {
    Shortcuts::default().command_for(event)
}

/// Commands that also work while typing in a field or with a dialog open.
pub fn works_anywhere(command: Command) -> bool {
    matches!(
        command,
        Command::New
            | Command::Scratch
            | Command::QuickPrompt
            | Command::QuickCapture
            | Command::CaptureAnywhere
            | Command::BackToBoard
            | Command::CardDrawer
            | Command::Buffer
            | Command::Commands
            | Command::Tab
            | Command::NextTab
            | Command::PreviousTab
            | Command::CloseTab
            | Command::Terminal
            | Command::Split
            | Command::Stack
            | Command::NextPane
            | Command::Permissions
            | Command::Providers
            | Command::Stash
            | Command::Models
            | Command::Search
            | Command::Find
            | Command::Settings
    )
}

/// Runs `command`; false when it doesn't apply right now, so the key goes
/// on to whatever else wants it.
pub fn run(s: &mut App, command: Command, tx: &mut Tx) -> bool {
    match command {
        Command::Commands
        | Command::Tab
        | Command::NextTab
        | Command::PreviousTab
        | Command::CloseTab
            if s.dialog.is_some() || s.palette.is_some() || s.label_picker.is_some() =>
        {
            return false
        }
        Command::ToggleSidebar => s.sidebar.toggle(),
        Command::Approve | Command::ApproveSession | Command::DeclineApproval => {
            let Some(key) = s.visible_approval().map(|(key, _, _)| key.clone()) else {
                return false;
            };
            let Some(c) = s.composers.get_mut(&key) else {
                return false;
            };
            return match command {
                Command::Approve => c.approve_front(false),
                Command::ApproveSession => c.approve_front(true),
                Command::DeclineApproval => c.decline_front(),
                _ => unreachable!(),
            };
        }
        Command::Projects => crate::view::sidebar::open_project_menu(s, tx),
        Command::QuickCapture => s.open_quick_capture(None),
        Command::CaptureAnywhere => s.show_idea_panel(),
        Command::CardDrawer => return s.show_or_move_card_drawer(),
        Command::BackToBoard => {
            if s.boards.active_board.is_some() {
                s.close_board_view();
            } else if !s.back_to_board() {
                s.open_board_editor(None);
            }
        }
        Command::Buffer | Command::Steer => {
            let Some(key) = s
                .selected
                .clone()
                .filter(|key| s.composers.contains_key(key))
            else {
                return false;
            };
            if command == Command::Steer {
                s.steer(&key);
            } else {
                s.buffer_draft(&key);
            }
        }
        Command::Attention => {
            let mut keys = s
                .catalog
                .live()
                .entries()
                .map(|e| e.key())
                .filter(|k| s.needs_input(k))
                .collect::<Vec<_>>();
            if keys.is_empty() {
                s.toast("No sessions need input", None, false);
            } else {
                let next = keys
                    .iter()
                    .position(|k| Some(k) == s.selected.as_ref())
                    .map_or(0, |i| (i + 1) % keys.len());
                s.open_notification(keys.swap_remove(next).row_key());
            }
        }
        Command::Commands => s.show_commands(),
        Command::Tab => {
            s.keep_tab();
            s.open_palette();
        }
        Command::NextTab | Command::PreviousTab => {
            let Some(i) = s.tab_index().filter(|_| s.tabs.len() > 1) else {
                return false;
            };
            let count = s.tabs.len();
            s.switch_tab(
                (i + if command == Command::NextTab {
                    1
                } else {
                    count - 1
                }) % count,
                tx,
            );
        }
        Command::CloseTab => {
            let Some(key) = s.selected.clone().filter(|_| s.tabs.len() > 1) else {
                return false;
            };
            s.close_tab(&key, tx);
        }
        Command::Activity => s.panel = Some(crate::workspace::Panel::Activity),
        Command::Remote => s.panel = Some(crate::workspace::Panel::Remote),
        Command::Computers => s.show_computers(),
        Command::Mcp => s.show_mcp(),
        Command::Browser => s.open_browser(""),
        Command::Source => s.show_source(crate::source::Tab::Changes),
        Command::Usage => s.show_dashboard(),
        Command::Voice => s.show_voice(),
        Command::Jira => s.show_jira(""),
        Command::Sidebar => {
            s.compact = !s.compact;
            s.save_view_settings();
        }
        Command::QuickPrompt => s.show_quick(crate::quick::Panel::Prompt),
        Command::New
        | Command::Scratch
        | Command::Permissions
        | Command::Providers
        | Command::Stash => {
            if s.dialog.is_some() || s.palette.is_some() || s.label_picker.is_some() {
                return false;
            }
            if command == Command::Scratch {
                s.open_new();
                s.new_scratch();
            } else if command == Command::New {
                s.open_new();
            } else if command == Command::Providers {
                s.show_providers();
            } else if let Some(key) = s.selected.clone().filter(|k| s.composers.contains_key(k)) {
                if command == Command::Stash {
                    s.stash(&key);
                } else {
                    s.panel = Some(crate::workspace::Panel::Permissions(false));
                }
            } else {
                return false;
            }
        }
        Command::Models => return s.open_models(),
        Command::Terminal => {
            if s.dialog.is_some() || s.palette.is_some() || s.label_picker.is_some() {
                return false;
            }
            #[cfg(target_os = "macos")]
            s.toggle_terminal(tx);
            #[cfg(not(target_os = "macos"))]
            s.toast("The integrated terminal requires macOS", None, false);
        }
        Command::Split | Command::Stack | Command::NextPane => {
            if s.dialog.is_some() || s.palette.is_some() || s.label_picker.is_some() {
                return false;
            }
            tx.blur();
            if command == Command::NextPane {
                s.focus_other();
            } else {
                s.toggle_split(command == Command::Stack);
            }
        }
        Command::Compose => {
            let Some(key) = s.selected.as_ref() else {
                return false;
            };
            if s.snoozes.until(key).is_some() || !s.supports(key, SessionOperation::Continue) {
                return false;
            }
            let Some(c) = s.composers.get_mut(key) else {
                return false;
            };
            c.draft.focused = true;
        }
        Command::Search => s.open_palette(),
        Command::Find => s.open_find(),
        Command::Settings => s.open_settings(),
        Command::Shortcuts => s.dialog = Some(Dialog::Shortcuts),
        Command::ToggleArchived => s.set_scope(match s.scope {
            SessionScope::Live => SessionScope::Archive,
            _ => SessionScope::Live,
        }),
        Command::Undo => {
            if !s.toasts.iter().any(|toast| toast.undo.is_some()) {
                return false;
            }
            actions::undo(s, None);
        }
        Command::Snooze => {
            if let Some(key) = s.selected.clone() {
                crate::snooze::choose(s, key.clone(), key.row_key().into(), tx)
            }
        }
        Command::Archive => actions::archive_selected(s, tx),
        Command::Star => actions::star_selected(s),
        Command::Labels => actions::label_selected(s),
        Command::Resume => actions::resume_selected(s),
        Command::CopyResume => on_selected(s, "copy-resume", SessionOperation::Resume, tx),
        Command::Rename => on_selected(s, "rename", SessionOperation::Rename, tx),
        Command::Repath => on_selected(s, "repath", SessionOperation::Repath, tx),
        Command::Export => on_selected(s, "export", SessionOperation::ExportHtml, tx),
        Command::Reveal => {
            if let Some(key) = s.selected.clone() {
                actions::perform(s, &key, "reveal", tx);
            }
        }
        Command::CopyTo => {
            if let Some(key) = s.selected.clone() {
                actions::open_copy_to_menu(s, &key, key.row_key().into(), tx);
            }
        }
        Command::SessionMenu => {
            if let Some(key) = s.selected.clone() {
                actions::open_session_menu(s, &key, key.row_key().into(), tx);
            }
        }
    }
    true
}

/// Runs a menu action on the selected Session if its Harness supports it,
/// saying why not when another app holds it, as the greyed-out menu item
/// would.
fn on_selected(s: &mut App, action: &str, operation: SessionOperation, tx: &mut Tx) {
    let Some(key) = s.selected.clone() else {
        return;
    };
    if !s.supports(&key, operation) {
        return;
    }
    let blocker = match operation {
        SessionOperation::Rename => s.rename_blocker(&key),
        SessionOperation::Repath => s.blocker(&key),
        _ => None,
    };
    if let Some(blocker) = blocker {
        s.toast(
            "Can't change this session",
            Some(blocker.reason("change it")),
            true,
        );
        return;
    }
    actions::perform(s, &key, action, tx);
}

pub struct Commands {
    pub edit: rune::TextEdit,
    pub selected: usize,
}

impl App {
    pub fn show_commands(&mut self) {
        self.blur_composer();
        let mut edit = rune::TextEdit::new("");
        edit.focused = true;
        self.commands = Some(Commands { edit, selected: 0 });
    }

    pub fn matching_commands(&self) -> Vec<&'static Binding> {
        let Some(palette) = &self.commands else {
            return vec![];
        };
        let query = palette.edit.text.to_lowercase();
        let mut matches = GROUPS
            .iter()
            .flat_map(|(_, items)| items.iter())
            .filter(|b| {
                use Command::*;
                let selection = self.selected.as_ref();
                let supports = |op| selection.is_some_and(|k| self.supports(k, op));
                match b.command {
                    Commands => false,
                    Approve => self.visible_approval().is_some_and(|(_, c, a)| {
                        !a.prompt.needs_answer() || c.can_submit_answer(&a.prompt)
                    }),
                    ApproveSession => self.visible_approval().is_some_and(|(_, _, a)| {
                        crate::conversation::Composer::supports_session_approval(&a.prompt)
                    }),
                    DeclineApproval => self.visible_approval().is_some(),
                    CardDrawer => self.drawer_card_id().is_some(),
                    PreviousTab | NextTab | CloseTab => self.tabs.len() > 1,
                    NextPane => self.split.other.is_some(),
                    Undo => self.toasts.iter().any(|t| t.undo.is_some()),
                    Terminal | Browser => selection.is_some(),
                    Archive => {
                        supports(SessionOperation::Archive) || supports(SessionOperation::Unarchive)
                    }
                    Resume | CopyResume => supports(SessionOperation::Resume),
                    Export => supports(SessionOperation::ExportHtml),
                    Rename => supports(SessionOperation::Rename),
                    Repath => supports(SessionOperation::Repath),
                    CopyTo => supports(SessionOperation::Transfer),
                    Steer => selection
                        .and_then(|key| self.composers.get(key))
                        .is_some_and(|c| c.steering_issue(&c.record.draft).is_none()),
                    Compose | Models | Permissions | Stash | Buffer => {
                        selection.is_some_and(|k| self.composers.contains_key(k))
                    }
                    Split | Stack | Find | Snooze | Star | Labels | Reveal | SessionMenu => {
                        selection.is_some()
                    }
                    _ => true,
                }
            })
            .filter(|b| {
                let label = b.description.to_lowercase();
                query.split_whitespace().all(|word| {
                    label.contains(word)
                        || (b.command == Command::Repath
                            && "change working directory folder repath relocate".contains(word))
                })
            })
            .collect::<Vec<_>>();
        if !query.trim().is_empty() {
            matches.sort_by_key(|b| !b.description.to_lowercase().starts_with(query.trim()));
        }
        matches
    }

    pub fn execute_command(&mut self, command: Command, tx: &mut Tx) {
        self.commands = None;
        tx.blur();
        if !run(self, command, tx) {
            self.toast("Command unavailable for this session", None, false);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PromptStep {
    Older,
    Newer,
}

pub fn prompt_step(event: &KeyEvent) -> Option<PromptStep> {
    if event.mods != rune::Mods::default() {
        return None;
    }
    match event.key {
        Key::Up => Some(PromptStep::Older),
        Key::Down => Some(PromptStep::Newer),
        _ => None,
    }
}

pub fn suggestion_action(event: &KeyEvent) -> Option<bool> {
    let mods = event.mods;
    if mods.ctrl || mods.cmd || mods.shift || mods.alt {
        return None;
    }
    match event.key {
        Key::Tab => Some(true),
        Key::Escape => Some(false),
        _ => None,
    }
}

pub fn tab_number(event: &KeyEvent) -> Option<usize> {
    (1..=9)
        .find(|n| Keys::Cmd(char::from_digit(*n, 10).unwrap()).matches(event))
        .map(|n| n as usize - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    fn typed(text: &str, shift: bool) -> KeyEvent {
        KeyEvent {
            key: Key::Text(text.into()),
            mods: Mods {
                shift,
                ..Mods::default()
            },
        }
    }

    #[test]
    fn modified_shortcuts_persist_validate_collisions_and_reset() {
        let mut s = crate::demo_app(false);
        let ctrl = |ch| KeyEvent {
            key: Key::Command(ch),
            mods: rune::Mods {
                ctrl: true,
                ..Default::default()
            },
        };
        assert_eq!(s.shortcuts.hint(Command::Rename), "⌥⌘R");
        s.record_key(Command::Rename, &ctrl('s'));
        assert!(s.shortcuts.error.is_some());
        assert_eq!(s.shortcuts.command_for(&ctrl('s')), Some(Command::Buffer));
        s.record_key(Command::Rename, &ctrl('y'));
        let loaded = Shortcuts::load(&s.settings);
        assert_eq!(loaded.hint(Command::Rename), "⌃Y");
        assert_eq!(loaded.command_for(&ctrl('y')), Some(Command::Rename));
        assert_eq!(loaded.command_for(&typed("n", false)), None);
        s.change_binding(Command::Rename, Some(None));
        assert!(Shortcuts::load(&s.settings)
            .hint(Command::Rename)
            .is_empty());
        s.change_binding(Command::Rename, None);
        assert_eq!(
            s.shortcuts.command_for(&typed("n", false)),
            Some(Command::Rename)
        );
    }

    #[test]
    fn steering_accepts_both_return_shortcuts_and_can_be_reassigned() {
        let mut s = crate::demo_app(false);
        let ctrl = KeyEvent {
            key: Key::Enter,
            mods: Mods {
                ctrl: true,
                ..Default::default()
            },
        };
        let cmd = KeyEvent {
            key: Key::Enter,
            mods: Mods {
                cmd: true,
                ..Default::default()
            },
        };
        assert_eq!(s.shortcuts.hint(Command::Steer), "⌃↩");
        assert_eq!(s.shortcuts.command_for(&ctrl), Some(Command::Steer));
        assert_eq!(s.shortcuts.command_for(&cmd), Some(Command::Steer));
        s.record_key(Command::Stash, &ctrl);
        assert!(s.shortcuts.error.is_some());
        s.record_key(Command::Steer, &cmd);
        let loaded = Shortcuts::load(&s.settings);
        assert_eq!(loaded.hint(Command::Steer), "⌘↩");
        assert_eq!(loaded.command_for(&ctrl), None);
        s.record_key(
            Command::Steer,
            &KeyEvent {
                key: Key::Command('y'),
                mods: ctrl.mods,
            },
        );
        assert_eq!(s.shortcuts.hint(Command::Steer), "⌃Y");
        assert_eq!(s.shortcuts.command_for(&cmd), None);
        s.change_binding(Command::Steer, None);
        assert_eq!(s.shortcuts.hint(Command::Steer), "⌃↩");
    }

    #[test]
    fn no_two_commands_share_a_key() {
        let all: Vec<Keys> = GROUPS
            .iter()
            .flat_map(|(_, bindings)| bindings.iter())
            .flat_map(|binding| binding.keys.iter().copied())
            .collect();
        for (i, keys) in all.iter().enumerate() {
            assert!(!all[i + 1..].contains(keys), "{keys:?} is bound twice");
        }
    }

    #[test]
    fn every_menu_hint_parses() {
        for (_, bindings) in GROUPS {
            for binding in *bindings {
                for keys in binding.keys {
                    if let Some(accelerator) = keys.accelerator() {
                        assert!(
                            accelerator.parse::<Shortcut>().is_ok(),
                            "{accelerator} doesn't parse"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn moving_a_session_requires_option_command_l() {
        assert_eq!(command_for(&typed("p", false)), None);
        let relocate = KeyEvent {
            key: Key::Command('l'),
            mods: Mods {
                cmd: true,
                alt: true,
                ..Mods::default()
            },
        };
        assert_eq!(command_for(&relocate), Some(Command::Repath));
    }

    #[test]
    fn letters_need_no_modifier_and_case_matters() {
        assert_eq!(command_for(&typed("a", false)), Some(Command::Archive));
        assert_eq!(
            command_for(&typed("A", true)),
            Some(Command::ToggleArchived)
        );
        let with_cmd = KeyEvent {
            key: Key::Text("a".into()),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        assert_eq!(command_for(&with_cmd), None);
    }

    #[test]
    fn cmd_backspace_archives_and_shift_cmd_c_copies_the_resume_command() {
        let archive = KeyEvent {
            key: Key::Backspace,
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        assert_eq!(command_for(&archive), Some(Command::Archive));
        let copy = KeyEvent {
            key: Key::Command('c'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        };
        assert_eq!(command_for(&copy), Some(Command::CopyResume));
    }

    #[test]
    fn tooltips_show_the_first_key() {
        let s = crate::demo_app(false);
        assert_eq!(with_hint(&s, "Archive", Command::Archive), "Archive (⇧⌘A)");
        assert_eq!(with_hint(&s, "Labels", Command::Labels), "Labels (l)");
    }
}
