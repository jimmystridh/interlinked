//! The keyboard shortcuts: one table that the key handler, the menu hints,
//! the tooltips and the shortcut sheet all read, so they never disagree.
//! Single letters match the TUI's keys.

use agent_history_lib::{SessionOperation, SessionScope};
use rune::{Key, KeyEvent, Shortcut, Tx};

use crate::actions;
use crate::state::{App, Dialog};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Commands,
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

pub const GROUPS: &[(&str, &[Binding])] = &[
    (
        "Session",
        &[
            Binding {
                command: Command::New,
                description: "New session",
                keys: &[Keys::Cmd('n')],
            },
            Binding {
                command: Command::Providers,
                description: "Accounts and usage",
                keys: &[Keys::ShiftCmd('p')],
            },
            Binding {
                command: Command::Permissions,
                description: "Session permissions",
                keys: &[Keys::ShiftCmd('a')],
            },
            Binding {
                command: Command::Stash,
                description: "Stash draft or open queue",
                keys: &[Keys::Cmd('s')],
            },
            Binding {
                command: Command::Models,
                description: "Choose model and harness",
                keys: &[Keys::ShiftCmd('m')],
            },
            Binding {
                command: Command::Compose,
                description: "Write a follow-up",
                keys: &[Keys::Return],
            },
            Binding {
                command: Command::Terminal,
                description: "Toggle integrated terminal",
                keys: &[Keys::Cmd('j')],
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
                keys: &[Keys::CmdBackspace, Keys::Typed("a")],
            },
            Binding {
                command: Command::Undo,
                description: "Undo archive or restore",
                keys: &[Keys::Cmd('z'), Keys::Typed("u")],
            },
            Binding {
                command: Command::Star,
                description: "Star or remove star",
                keys: &[Keys::Cmd('d'), Keys::Typed("s"), Keys::Typed("*")],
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
                keys: &[Keys::Typed("n")],
            },
            Binding {
                command: Command::Repath,
                description: "Move to directory",
                keys: &[Keys::Typed("p")],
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
                keys: &[Keys::Cmd('p')],
            },
            Binding {
                command: Command::Tab,
                description: "Open session tab",
                keys: &[Keys::Cmd('t')],
            },
            Binding {
                command: Command::NextTab,
                description: "Next tab",
                keys: &[Keys::CtrlTab(false)],
            },
            Binding {
                command: Command::PreviousTab,
                description: "Previous tab",
                keys: &[Keys::CtrlTab(true)],
            },
            Binding {
                command: Command::CloseTab,
                description: "Close session tab",
                keys: &[Keys::ShiftCmd('w')],
            },
            Binding {
                command: Command::Activity,
                description: "Activity and notifications",
                keys: &[],
            },
            Binding {
                command: Command::Computers,
                description: "Computers and SSH",
                keys: &[],
            },
            Binding {
                command: Command::Remote,
                description: "T3 Remote pairing",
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
                keys: &[],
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
                keys: &[Keys::Typed("?")],
            },
        ],
    ),
];

/// Shown on the sheet only: these keys are handled elsewhere.
pub const NAVIGATION: &[(&str, &str)] = &[
    ("⌘1 – ⌘9", "Go to session tab"),
    ("↓  ↑   j  k", "Next or previous session"),
    ("⇧⌘B", "Show or hide the sidebar"),
];

impl Keys {
    fn matches(self, event: &KeyEvent) -> bool {
        let mods = event.mods;
        match self {
            Keys::CtrlTab(shift) => {
                event.key == Key::Tab && mods.ctrl && mods.shift == shift && !mods.alt && !mods.cmd
            }
            Keys::Return => {
                event.key == Key::Enter && !mods.cmd && !mods.shift && !mods.alt && !mods.ctrl
            }
            Keys::Cmd(c) => event.is_command(c) && !mods.shift && !mods.alt,
            Keys::ShiftCmd(c) => event.is_command(c) && mods.shift && !mods.alt,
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
            Keys::CtrlTab(true) => "⌃⇧Tab".into(),
            Keys::CtrlTab(false) => "⌃Tab".into(),
            Keys::Return => "↩".into(),
            Keys::Cmd(c) => format!("⌘{}", c.to_ascii_uppercase()),
            Keys::ShiftCmd(c) => format!("⇧⌘{}", c.to_ascii_uppercase()),
            Keys::CmdBackspace => "⌘⌫".into(),
            Keys::Typed(typed) if typed.chars().all(|c| c.is_ascii_uppercase()) => {
                format!("⇧{typed}")
            }
            Keys::Typed(typed) => typed.to_uppercase(),
        }
    }

    fn accelerator(self) -> Option<String> {
        match self {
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

/// The first key of `command`, as a menu shows it beside the item.
pub fn menu_hint(command: Command) -> Option<Shortcut> {
    binding(command)
        .keys
        .iter()
        .find_map(|keys| keys.accelerator()?.parse().ok())
}

/// `label` with `command`'s first key, for a tooltip: "Archive (⌘⌫)".
pub fn with_hint(label: &str, command: Command) -> String {
    match binding(command).keys.first() {
        Some(keys) => format!("{label} ({})", keys.glyph()),
        None => label.to_string(),
    }
}

pub fn command_for(event: &KeyEvent) -> Option<Command> {
    GROUPS
        .iter()
        .flat_map(|(_, bindings)| bindings.iter())
        .find(|binding| binding.keys.iter().any(|keys| keys.matches(event)))
        .map(|binding| binding.command)
}

/// Commands that also work while typing in a field or with a dialog open.
pub fn works_anywhere(command: Command) -> bool {
    matches!(
        command,
        Command::New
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
        Command::New | Command::Permissions | Command::Providers | Command::Stash => {
            if s.dialog.is_some() || s.palette.is_some() || s.label_picker.is_some() {
                return false;
            }
            if command == Command::New {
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
    let changes_it = matches!(
        operation,
        SessionOperation::Rename | SessionOperation::Repath
    );
    if let Some(blocker) = s.blocker(&key).filter(|_| changes_it) {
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
                    Compose | Models | Permissions | Stash => {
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
                query.split_whitespace().all(|word| label.contains(word))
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
        assert_eq!(with_hint("Archive", Command::Archive), "Archive (⌘⌫)");
        assert_eq!(with_hint("Labels", Command::Labels), "Labels (L)");
    }
}
