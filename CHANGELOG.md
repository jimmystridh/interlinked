# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Interlinked

- Add **New lab project…** to New session. It names a project and has the `lab`
  command create its dated folder, then opens a draft there.
- Replace the T3 Code connection with Interlinked's own phone app. Pair any
  number of phones under **Settings → Phones**, each with its own permissions.
  T3 Code can no longer connect. A phone already paired with the web app stays
  paired.
- Give the phone app the desktop app's look, Markdown replies, grouped steps and
  a full terminal with colours, a key bar and resizing.
- `interlinked --pair` adds a phone and `--forget-phone [name]` removes one.
  `INTERLINKED_PHONE_PORT` changes the port. `INTERLINKED_MOBILE_DOMAIN`,
  `INTERLINKED_MOBILE_DEV` and `INTERLINKED_T3_PORT` are gone.

- Open remote command input, output, timing, exit codes, file diffs and
  Child Sessions on Mac and iPhone. Update the SSH helper on shared computers.
- Send attachments, manage queued messages and archive or restore Sessions
  from T3 Code over Tailscale.

- Group remote commands, reads and searches on Mac and in T3 Code for iPhone.
  Update the SSH helper on each computer to enable grouping.

- Combine the model picker, permissions, context usage, queue and related
  Sessions in a compact toolbar with tooltips.
- Show a lock when a Session is in use elsewhere. Keep drafts editable
  and check again before resuming on the Mac or an SSH host.

- Rename Meta Harness to Interlinked. The Mac app, SSH helper, T3 environment
  and downloads use the new name. Existing settings, pairings and session
  handoffs remain readable.
- Start and continue Windows and Linux sessions over SSH from the Mac.
  Browse Tailscale devices and share selected computers with T3 Code on iPhone.
  Download the host executables from the Windows and Linux CI jobs.
- Search Jira Cloud, add an issue to a draft, comment or change status.
- Link a board to a Jira project and import its issues as cards, with their
  description, comments, attachments and a link back.
- Enable macOS alerts, dictate a draft or listen to the latest reply.
- Track goals and usage in Activity and keep working after closing the window.
- Show project images, bar charts and linear diagrams in live and saved replies.
- Start and resume Antigravity sessions with model choice, tool approvals and handoffs.
- Open a libghostty-vt terminal in the session folder with ⌘J on macOS.
- Follow two sessions in resizable panes and move the composer between them.
- Manage stdio and HTTP MCP servers by profile, folder and harness in Settings.
- Pair the App Store T3 Code client over Tailscale to read, continue and stop
  live Sessions, start a supervised Session and respond to approvals.

- Start sessions with ⌘N, set project defaults and organize model names, visibility and order.
- Check provider accounts and usage, sign in through the CLI and switch between profiles.
- Keep drafts across restarts, queue follow-ups, steer active turns and attach files, images or skills.
- Choose permissions and compact context. Track native Codex injections and recover interrupted handoffs.
- Start side chats, fork at a reply or delegate tasks and bring answers back to the parent draft.

- Switch between Codex and Claude Code in one desktop session. Reuse each
  native session on return and hand over the work since the previous switch.
- Choose models with ⇧⌘M. Search both CLIs, favorite models, add custom IDs
  and select supported reasoning levels and service tiers.

- Continue a selected Codex or Claude Code session in the native Mac app.
  Drafts, streamed replies, approvals and Stop follow the selected session.
- Snooze sessions until a chosen time and restore work from Archived.
- Keep Interlinked settings, labels, stars and search data in separate
  directories from Agent History.

## Inherited from Agent History at 624da0e

### Added
- Desktop app `Agent History.app` (crate `agent-history-gui`, built on Rune):
  sidebar by Project or by date, Transcripts with Step groups and diffs,
  live tail without flicker, ⌘K search, Settings, golden screenshot tests
- Google Antigravity harness (IDE and `agy` CLI), with rename and archive
- Claude desktop app sessions: Code-tab titles and read-only Cowork sessions;
  copying into the app's Code tab through its `claude://resume` link
- Codex rename, archive/unarchive, duplicate and repath, written into Codex's
  storage with schema checks, writer-lock checks and backups (ADR 0003)
- Structured Transcript model shared by every frontend (ADR 0001)
- FTS5 trigram search index shared by the TUI, `ah` and the app (ADR 0004)
- Opt-in local semantic search: `ah semantic`, `ah similar`, ⌘K meaning hits
- Stars and Labels for sessions of any harness, in all three frontends
- Droid sub-agents and mission workers shown as Child Sessions of their parent
- `ah` commands: resume, export, star/unstar, label/unlabel/labels, semantic,
  similar; `list --sort/--by-project/--project/--label/--starred`
- Desktop keyboard shortcuts matching the TUI's letters, with a `?` sheet
- Multi-harness support: unified history across Claude Code, OpenAI Codex CLI,
  Factory Droid (sessions + missions), and OpenCode (SQLite)
- `Harness` enum and per-harness readers (`CodexReader`, `FactoryReader`,
  `OpenCodeReader`) in `agent-history-lib`
- `AgentHistory` aggregator with `list_sessions(filter)` and dispatching
  `get_messages_for` across harnesses
- TUI harness filter: press `H` to cycle All → Claude → Codex → Droid → OpenCode
- Colored harness badge column (CC/CX/DR/OC) in the session list
- Droid missions rendered as a synthetic transcript (brief + progress log)
- CLI `--harness`/`-H` flag on `ah list`/`show`/`search`
- `rusqlite` dependency for the OpenCode SQLite reader
- Listing reads only the first ~50 lines of each JSONL file for faster startup

### Changed
- Renamed packages/binaries: `cc-history-rs` → `agent-history` (TUI),
  `cch` → `ah` (CLI); library crate `cc-history-lib` → `agent-history-lib`
- Config directory moved to `~/.config/agent-history/`
- `ConversationMeta` gained `harness`, `is_mission`, and `updated_at` fields
- Archive/rename/duplicate/repath operations are now Claude Code-only (guarded)

## [1.0.4] - 2025-09-15

### Added
- Download section in README with links to GitHub releases
- macOS notarization notice and workaround instructions

### Fixed
- Conversation parsing for sessions that start with summary lines (newer Claude sessions)
- Timezone display now shows local time instead of UTC in all views
- Missing conversations now appear correctly in the listing
- Info modal timestamps now display in local timezone

### Changed
- Improved conversation metadata detection to handle new Claude session format
- Applied clippy suggestions for cleaner code

## [1.0.3] - 2025-09-15

### Added
- Configurable quit-after-launch behavior in settings modal
- Multi-field settings navigation with ↑/↓ arrow keys
- Space/Y/N toggle for quit-after-launch setting
- Proper terminal state restoration when returning to TUI
- Settings modal now immediately editable without extra steps

### Changed
- Settings modal redesigned with better UX and visual indicators
- Settings are now saved/cancelled with Enter/Esc respectively
- Improved terminal handling for external command launches

### Fixed
- Terminal state corruption when returning to TUI after Claude exits
- Input conflicts during settings editing

## [1.0.2] - 2025-09-15

### Added
- Informational output after launching Claude sessions
- Display of command executed and working directory

### Changed
- Simplified session resumption logic
- Removed complex directory persistence attempts

### Fixed
- Working directory context information for users

## [1.0.1] - 2025-09-15

### Added
- Session resumption with 'r' key to launch `claude --resume <session_id>`
- Settings modal with Claude command configuration
- Session info modal with 'i' key showing detailed session metadata
- Terminal state management for external command launches
- Support for command switches (e.g., `claude --verbose`)
- Configuration persistence to `~/.config/cc-history/config.json`

### Fixed
- Duplicate message parsing in conversation display
- Input conflicts - hotkeys no longer active during text input
- Terminal corruption when launching external Claude sessions

### Changed
- Binary name from `cc-history-rs` to `cc-history` for CI compatibility
- Improved error handling and user feedback

## [0.1.0] - 2025-09-14

### Added
- Initial release of cc-history-rs
- Fast, keyboard-driven terminal UI for exploring Claude Code session history
- Conversation list with sortable columns (Time, CWD, First Message)
- Lazy loading of message previews for fast startup
- Global search across all conversations
- Live file watching for auto-updates
- Chat view with markdown rendering and inline code styling
- Search within conversations with match navigation
- Export conversations to clean HTML files
- Tool result handling with special Edit tool diff rendering
- Preferences persistence for sort order, filters, and watcher state
- Cross-platform support for macOS and Linux terminals

### Technical Features
- Reads session logs from `~/.claude/projects/**/<sessionId>.jsonl`
- Async sorting and searching for responsive UI
- File system watching with automatic refresh
- Home directory abbreviation (`~`) in paths
- TrueColor terminal support
