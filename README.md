<p align="center">
  <img src="docs/images/icon.png" width="104" height="104" alt="">
</p>

<h1 align="center">Meta Harness</h1>

Pick an existing Codex or Claude Code session on your Mac and send the next
message from the same window. The agent resumes that session in its recorded
working directory. You can switch projects while it works, see tool calls,
review requests and stop a turn.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/screenshot-dark.png">
    <img src="docs/images/screenshot-light.png" alt="Meta Harness showing a Codex session and its message composer" width="100%">
  </picture>
</p>

## Run

Use stable Rust on macOS. Install and sign in to the CLI for each agent you
use. Open the project in a terminal and run either command.

```sh
cargo run -- --demo     # Temporary sessions and an offline example reply
cargo run               # Your local sessions
```

To build an ad-hoc signed app you can open from Finder, run

```sh
crates/meta-harness/bundle.sh
open "target/release/bundle/Meta Harness.app"
```

For a development bundle, use `crates/meta-harness/bundle.sh --debug`.
It writes to `target/debug/bundle/`. The development profile omits debug
symbols and incremental artifacts to keep Rune builds smaller.

## Continue a session

1. Select a row or use **⌘K** to find a session by title, project, message or ID.
2. Click the message box or press **Return** to focus it. **Shift-Return**
   inserts a line break. **Return** or **Send** submits the prompt.
3. Review any tool requests, then **Allow once** or **Decline**. **Stop**
   interrupts the running turn. You can switch to another session and come
   back. Drafts stay in memory while the app is open.

Codex can also ask questions or request permissions for the turn or session.
File approvals include the proposed diff when Codex supplies one.
Session grants go to the current Codex runtime. Each send reopens the thread,
so do not rely on grants carrying over to later turns. MCP forms take a JSON
object matching the displayed schema. For a URL request, review and visit the
address yourself before confirming. Withdrawn requests disappear automatically.

Each session runs one turn at a time. If Codex holds a writer lock, close that
session in the other app before continuing. When sending fails, check the
error and transcript before retrying. Your prompt is restored to the editor.
The footer shows the working directory. Move a session whose directory no
longer exists before sending.

The composer is available for live Codex and Claude Code sessions, including
ordinary Claude Code sessions listed in the Claude desktop app. Cowork,
Droid, OpenCode and Antigravity keep their existing browsing and supported
actions. **R** still opens a supported session in a terminal. **T** copies
a conversation to a different harness with a new ID.

## Organize work

| Control | Result |
| --- | --- |
| Clock or **Z** | Snooze for 15 minutes, 1 hour, 3 hours, tomorrow at 09:00 or a week from today at 09:00 local time |
| **Snoozed** | See wake times and wake a session early |
| **A** or **⌘⌫** | Archive a session or restore it in Archived |
| **⇧A** | Switch between the session list and Archived |
| **U** or **⌘Z** | Undo the last archive or restore while its notification is visible |
| **S** / **L** | Star a session or edit its labels |
| **?** | View shortcuts |

A snooze hides a session until the deadline, including across restarts.
It does not pause work. A new approval or failed turn brings the session
back early. Archive is the durable way to put work away. Archiving changes
the underlying harness history and clears the snooze. Restore an archived
session before continuing it.

## What runs and where

- [codex-sdk-rs](https://github.com/jimmystridh/codex-sdk-rs) starts the local
  Codex app server on stdio, resumes the selected thread and starts a turn
  with workspace-write sandboxing and on-request approvals.
- [claude-agents-sdk](https://github.com/jimmystridh/claude-agents-sdk)
  starts Claude Code with the selected session ID, the Claude Code system
  prompt, normal permission mode and user, project and local settings.
- Both agents use the local CLI's authentication. Sending a message can
  transmit session context to that agent's service, incur usage and change
  files. Review the project before running its agent. The app forwards
  approval requests from the CLI. Actions already permitted by its settings
  can run without a prompt.
- Executables are located on PATH and in common Homebrew, local and fnm
  directories. Use `CODEX_BINARY` or `CLAUDE_BINARY` for an explicit executable.
  Absolute `CODEX_HOME` and `CLAUDE_CONFIG_DIR` paths override default discovery.
  Leave `CLAUDE_CONFIG_DIR` unset for the standard Claude Code login. On macOS,
  setting it explicitly can select separate credentials even for `~/.claude`.
  The terminal commands in Settings apply to external terminal launches.
- Session discovery and search read local history. Optional semantic search
  downloads a model and runs locally. App settings and snoozes live in
  `~/.config/meta-harness/config.json`. Stars, labels, search indexes, exports
  and backups live under `~/.local/share/meta-harness/`. Both respect XDG paths.

## Development

This is a fork of [Agent History](https://github.com/jimmystridh/agent-history)
at `624da0e`. The native Rune app in `crates/meta-harness` is the default
workspace member. The shared readers, original terminal browser and CLI
remain in `crates/agent-history-{lib,tui,cli}`. Use `cargo run -p agent-history`
or `cargo run -p agent-history-cli -- --help` for the terminal tools.
See [storage](docs/harness-storage.md) and [desktop behavior](docs/desktop-spec.md).

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
```

SDK tests run against local protocol fixtures. Golden screenshots use demo
data. Neither requires an agent login. The MIT license and upstream history
are preserved.
