//! Icons the OpenCode theme lacks, drawn on its 16 pt grid with the same
//! rounded 1 pt strokes so they sit beside its own.

use rune::Icon;

pub static COMMAND: Icon = Icon {
    name: "interlinked-command",
    view: 16.,
    body: r#"<path d="M5.5 5.5H3.5a2 2 0 1 1 2-2v9a2 2 0 1 1-2-2h9a2 2 0 1 1-2 2v-9a2 2 0 1 1 2 2H5.5Z" stroke-linecap="round" stroke-linejoin="round" stroke="currentColor"/>"#,
};

pub static STAR: Icon = Icon {
    name: "agent-history-star",
    view: 16.0,
    body: r#"<path d="M8 2L9.62 6.38L14.28 6.56L10.62 9.45L11.88 13.94L8 11.35L4.12 13.94L5.38 9.45L1.72 6.56L6.38 6.38Z" stroke-linejoin="round" stroke="currentColor"/>"#,
};

pub static STAR_FILLED: Icon = Icon {
    name: "agent-history-star-filled",
    view: 16.0,
    body: r#"<path d="M8 2L9.62 6.38L14.28 6.56L10.62 9.45L11.88 13.94L8 11.35L4.12 13.94L5.38 9.45L1.72 6.56L6.38 6.38Z" stroke-linejoin="round" stroke="currentColor" fill="currentColor"/>"#,
};

/// The theme's archive box with an arrow out of it.
pub static RESTORE: Icon = Icon {
    name: "agent-history-restore",
    view: 16.0,
    body: r#"<path d="M2.5 5.5V13.5H13.5V5.5M2.5 5.5H1.5V2.5H14.5V5.5H13.5M2.5 5.5H13.5M8 12V7.5M6 9.5L8 7.5L10 9.5" stroke-linecap="round" stroke-linejoin="round" stroke="currentColor"/>"#,
};

/// A price tag, for Labels.
pub static TAG: Icon = Icon {
    name: "agent-history-tag",
    view: 16.0,
    body: r#"<path d="M2.5 2.5H7.9L13.5 8.1L8.1 13.5L2.5 7.9Z" stroke-linejoin="round" stroke="currentColor"/><circle cx="5.5" cy="5.5" r="1" fill="currentColor"/>"#,
};

pub static SNOOZE: Icon = Icon {
    name: "interlinked-snooze",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="6" stroke="currentColor"/><path d="M8 4.5V8L10.5 9.5" stroke-linecap="round" stroke-linejoin="round" stroke="currentColor"/>"#,
};

pub static SEND: Icon = Icon {
    name: "interlinked-send",
    view: 16.0,
    body: r#"<path d="M8 13V3M3.5 7.5L8 3L12.5 7.5" stroke-linecap="round" stroke-width="1.5" stroke-linejoin="round" stroke="currentColor"/>"#,
};

pub static KEYBOARD: Icon = Icon {
    name: "interlinked-keyboard",
    view: 16.0,
    body: r#"<rect x="1.5" y="3.5" width="13" height="9" rx="1.5" stroke="currentColor"/><path d="M4 6.5h.01M6.7 6.5h.01M9.3 6.5h.01M12 6.5h.01M5 9.5h6" stroke-linecap="round" stroke="currentColor"/>"#,
};

pub static SPLIT: Icon = Icon {
    name: "meta-split",
    view: 16.0,
    body: r#"<rect x="1.5" y="2.5" width="13" height="11" rx="2" stroke="currentColor"/><path d="M8 3V13" stroke="currentColor"/>"#,
};
pub static STACK: Icon = Icon {
    name: "meta-stack",
    view: 16.0,
    body: r#"<rect x="1.5" y="2.5" width="13" height="11" rx="2" stroke="currentColor"/><path d="M2 8H14" stroke="currentColor"/>"#,
};

#[cfg(target_os = "macos")]
pub static TERMINAL: Icon = Icon {
    name: "meta-terminal",
    view: 16.0,
    body: r#"<rect x="1.5" y="2.5" width="13" height="11" rx="2" stroke="currentColor"/><path d="M4.5 6L6.5 8L4.5 10M8 10H11" stroke-linecap="round" stroke-linejoin="round" stroke="currentColor"/>"#,
};
pub static ACTIVITY: Icon = Icon {
    name: "meta-activity",
    view: 16.,
    body: r#"<path d="M1 8H4L6.5 2L9.5 14L12 8H15" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static CONTEXT: Icon = Icon {
    name: "interlinked-context",
    view: 16.,
    body: r#"<path d="M7 2a6 6 0 1 0 7 7H7Z M9 2v5h5a6 6 0 0 0-5-5Z" stroke="currentColor" stroke-linejoin="round"/>"#,
};

pub static BOARD: Icon = Icon {
    name: "interlinked-board",
    view: 16.,
    body: r#"<rect x="2" y="2.5" width="3" height="11" rx="0.8" stroke="currentColor"/><rect x="6.5" y="2.5" width="3" height="7.5" rx="0.8" stroke="currentColor"/><rect x="11" y="2.5" width="3" height="9.5" rx="0.8" stroke="currentColor"/>"#,
};

pub static IMAGE: Icon = Icon {
    name: "interlinked-image",
    view: 16.,
    body: r#"<rect x="2" y="3" width="12" height="10" rx="1.5" stroke="currentColor"/><circle cx="5.5" cy="6.3" r="1" stroke="currentColor"/><path d="M2.5 11.5L6 8.8L8 10.3L11 7.5L13.5 9.8" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static NOTES: Icon = Icon {
    name: "interlinked-notes",
    view: 16.,
    body: r#"<path d="M3 4.5H13M3 8H11M3 11.5H8.5" stroke="currentColor" stroke-linecap="round"/>"#,
};

pub static IDEA: Icon = Icon {
    name: "interlinked-idea",
    view: 16.,
    body: r#"<path d="M6 11.5V10.3C4.7 9.6 3.9 8.2 3.9 6.6a4.1 4.1 0 0 1 8.2 0c0 1.6-.8 3-2.1 3.7v1.2ZM6.5 13.8H9.5" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub static WRITE_TITLE: Icon = Icon {
    name: "interlinked-write-title",
    view: 16.,
    body: r#"<path d="M7 3.5L8.2 7.3L12 8.5L8.2 9.7L7 13.5L5.8 9.7L2 8.5L5.8 7.3ZM12.5 2V5M11 3.5H14" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
