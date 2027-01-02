# AGENTS.md

Interlinked is a native macOS workspace for continuing Claude Code and Codex sessions, forked from Agent History.

Read these first:

| File | What it holds |
|---|---|
| [`CONTEXT.md`](CONTEXT.md) | The glossary. Use its terms (Harness, Session, Child Session, Star, Label…) in code, docs and commits. |
| [`docs/history.md`](docs/history.md) | How the project got here, what the user decided and why, and what is still open. |
| [`docs/harness-storage.md`](docs/harness-storage.md) | Where and how each Harness stores its history, including the reverse-engineered parts. |
| [`docs/desktop-spec.md`](docs/desktop-spec.md) | The desktop app's behaviour, decided in design interviews with the user. |
| [`docs/developing-session-workers.md`](docs/developing-session-workers.md) | Trace a send, reproduce worker failures with fake CLIs and verify host upgrades. |
| [`docs/adr/`](docs/adr/) | Decisions that are hard to reverse, with the alternatives that were rejected. |
| [`skills/agent-history/SKILL.md`](skills/agent-history/SKILL.md) | How an agent should use the `ah` CLI on the user's behalf. |
| [`skills/interlinked-boards/SKILL.md`](skills/interlinked-boards/SKILL.md) | How an agent reads and updates Cards with `ah card`. |

## What it is

Three frontends over one library, all reading the same Harness storage and Interlinked data:

| Frontend | Binary | Crate / path |
|---|---|---|
| Terminal UI | `agent-history` | `crates/agent-history-tui` (ratatui) |
| CLI | `ah` | `crates/agent-history-cli` |
| Desktop app (macOS) | `interlinked`, bundled as `Interlinked.app` | `crates/interlinked` (Rune) |

Harnesses read: **Claude Code** (plus the Claude desktop app's Code-tab and Cowork sessions), **Codex**, **Factory Droid**, **OpenCode** and **Google Antigravity**. What each supports (continue, resume, rename, archive, duplicate, repath, transfer, export) comes from one capability query, `AgentHistory::supports(meta, SessionOperation)`, and every frontend hides what a Session doesn't support.

## Layout

```
crates/agent-history-lib/src/
  transcript.rs            Turns of typed Parts; Tool calls with kinds and results (ADR 0001)
  unified.rs               AgentHistory: every reader behind one API, HistoryRoots
  operations.rs            SessionOperation, the capability query, shared mutations
  reader.rs claude_parse.rs injected.rs   Claude Code (Droid shares the JSONL schema)
  claude_desktop.rs        The Claude desktop app's session records and claude:// link
  codex.rs codex_parse.rs codex_store.rs codex_write.rs   Codex (ADR 0003)
  factory.rs               Droid sessions, sub-agents and missions
  opencode.rs              OpenCode SQLite
  antigravity*.rs          Antigravity reader, protobuf decoding, annotations, writes (ADR 0005)
  writer.rs paths.rs       Claude Code mutations and archive paths
  transfer.rs              Copying a Session into another Harness's format
  search.rs                FTS5 trigram index (ADR 0004)
  semantic/                Opt-in local embeddings (ADR 0006)
  stars.rs labels.rs json_store.rs   Stars and Labels, shared by every frontend
  boards.rs                Boards and Cards in boards.sqlite
  settings.rs resume.rs terminal.rs export.rs project.rs tail.rs head_cache.rs
  fixtures.rs fixtures/    A fake $HOME with every Harness, for --demo and tests
crates/agent-history-cli/src/commands/   one file per `ah` command
crates/interlinked/src/
  main.rs       AppSpec, key handling, live-tail and scroll tests
  state.rs      App state, Dialog, toasts, selection
  workers.rs    Background threads and the Message channel back to the UI
  boards.rs view/boards.rs   Kanban Boards, Cards and the docked card drawer
  ideas.rs         Capturing ideas and the titles a small model writes for Cards
  quick.rs         The floating Quick prompt and Capture idea panels (quick.m)
  catalog.rs    Sidebar ordering and grouping (Projects / Recent / Starred)
  visual.rs        Reply charts, diagrams and local image previews
  goal.rs          Session objectives and turn budgets
  interruption.rs  Turns that ended with their process, and the offer to resume
  service.rs       Window lifetime and background preferences
  jira.rs          Jira Cloud search, issue context, comments and transitions
  jira/            Jira rich text as Markdown, full issues, and importing them onto Boards
  native.rs        Notifications and speech via the native.m macOS bridge
  dashboard.rs     Local token usage across live and archived sessions
  conversation.rs  Drafts, turn routing, pending replies, stop and approvals
  compose.rs       Attachments, mentions, commands, skills and steering
  workspace.rs     Drafts, saved queues, new and related Sessions
  providers.rs     Account profiles, CLI homes, health and limits
  computers/       Tailscale discovery, SSH transport, remote catalogs and shared access
  remote/          Phone pairing and permissions, the web app in mobile/, its sockets and Session projections
  mcp.rs           Profile-scoped MCP servers and per-turn SDK configuration
  models.rs        Model discovery state, favorites, defaults and picker actions
  handoff.rs       Logical Sessions, context transfer and merged transcripts
  snooze.rs        Persistent wake times and the Snoozed view
  blocks.rs     Transcript → rendered blocks with Step groups
  actions.rs    The Session actions menu and what each item does
  terminal.rs terminal/shell.rs view/terminal.rs   libghostty-vt, PTY workers and terminal drawer
  view/split.rs    Resizable Session panes backed by independent live tails
  shortcuts.rs  The one keyboard-shortcut table (keys, menu hints, tooltips, ? sheet)
  lab.rs        New Sessions in a folder made by the user's `lab` command
  labeling.rs semantic.rs links.rs scenes.rs view/
crates/interlinked-host/src/
  main.rs protocol.rs   SSH helper and versioned stdio messages
  runner.rs runner/ Request preparation and Harness adapters
  runner/session.rs runner/activity.rs Native guards, idle release and job snapshots
  runner/codex.rs Codex app-server routing, approvals and selective unload
  jobs.rs jobs/broker.rs Durable job journals, followers and private worker admission
  Cargo.toml            Pinned Codex SDK with ordered notifications and typed unload (ADR 0007)
  catalog.rs models.rs workspace.rs  Session keys and portable turn settings
  mcp.rs providers.rs handoff.rs     Shared provider and context handling
crates/agent-history-tui/src/   the TUI: app.rs, list_keys.rs, view_keys.rs, session_actions.rs, …
skills/agent-history/ skills/interlinked-boards/   agent skills, symlinked into ~/.claude/skills and ~/.agents/skills
```

## Commands

```bash
cargo build --workspace
cargo run -- --demo                            # offline Mac app
cargo run -p agent-history -- --demo           # TUI on fixture data
cargo run -p agent-history-cli -- list         # ah

cargo test --all                               # full suite, including all golden screenshots on macOS
cargo test -p interlinked shortcut       # by name
cargo test -- --ignored                        # tests against real data on this machine
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo fmt --all
```

Before every commit, all three must be clean: `cargo fmt --all`, clippy with `-D warnings`, and `cargo test --all`. The only accepted warning is cargo's note about the unused `edition` in `[workspace.package]`.

### Golden screenshots (desktop app)

`crates/interlinked/tests/goldens.rs` renders every scene in `scenes.rs`, light and dark, at 1280×820, and compares them with `tests/golden/*.png`. It runs on macOS only, because fonts render differently elsewhere.

```bash
cargo test -p interlinked --test goldens -- scenes_match_their_goldens::settings --exact
RUNE_BLESS=1 cargo test -p interlinked --test goldens   # write new goldens
target/debug/interlinked --snap /tmp/x.png --scene settings --settle \
  --size 1280x820 --scale 1 --theme dark --demo                # one scene
```

- Use a **debug** build for `--snap`: release builds of Rune ignore the snapshot flags and open a real window.
- Adding a scene means adding it to both `scenes.rs` and the `scene!` list in `goldens.rs`.
- After re-blessing, look at the changed PNGs. A re-bless is a visual review, not a formality.

### Preparing a local test release

On the development Mac, the signed Interlinked app tracks **local `main`**
in the checkout named by `defaults read dev.interlinked.desktop InterlinkedUpdateRepository`.
Follow the [local test release checklist](docs/local-signing.md#prepare-a-local-test-release).

- Run the checks above and commit the change. If working on a branch, follow
  the user's merge instructions. A branch push alone won't make an update available.
- Verify that the configured checkout's `refs/heads/main` contains the intended
  commit and is a strict descendant of the installed `InterlinkedRevision`.
  Report the candidate SHA and subject. Preparing a release ends here.
- Leave approval to **Interlinked → Check for Updates… → Build and Install on Quit**
  unless the user requested installation. The updater builds the approved commit.
  No tag, GitHub Release, Sparkle feed or manual bundle install is needed.
- After installation, verify the revision in `/Applications/Interlinked.app`.
  A staged bundle alone does not establish which version is installed.

### Building and installing the apps

```bash
crates/interlinked/local-signing.sh --setup  # once per Mac, see docs/local-signing.md
crates/interlinked/bundle.sh --install       # first install or recovery of the signed app
install -m 755 target/release/ah target/release/agent-history ~/.local/bin/
```

If Interlinked is running, `bundle.sh --install` stages the verified bundle under `<data_dir>/updates/` and Interlinked swaps it into `/Applications/` automatically when you quit. Use `bundle.sh --preview --install` for a separate Mobile Preview identity. Never install an ad-hoc build over the signed release. The bundled binary won't match `target/release/interlinked` byte for byte, because signing changes it. That's expected.

## Rules that matter here

- **Never write to real Harness data from tests or experiments.** Tests use `--demo` and the fixture home, which lives in a temp dir. When inspecting a real install, open SQLite with `?mode=ro` and only read. Writes to `~/.codex`, `~/.gemini` and `~/.claude` happen only through the guarded operations, and only at the user's request.
- **Writes into another tool's private storage need safeguards** (ADR 0003, ADR 0005):
  - check the schema or syntax, and refuse on anything unknown;
  - refuse while the tool has the Session open;
  - back up first;
  - replace files atomically;
  - re-read afterwards wherever the tool may overwrite the change.
- **Demo mode must never reach outside its temp home**: no `claude://` links, no terminals, no real settings.
- **One source of truth per concept**:
  - shortcuts live only in `shortcuts.rs`;
  - capabilities only in the library's capability query;
  - Stars and Labels only in the Interlinked data dir, never written into a Harness.
- **The UI thread never does I/O that can take long.** Listing, blocker checks (is the Session open elsewhere?), search, embedding and actions run in `workers.rs` threads and report back as `Message`s.
- **Live tail must not flicker** (see the spec's "Live tail" rules): keep Part keys stable, and append rather than rebuild.
- **Interlinked files:**
  - On upgrades, each XDG root reuses its existing `meta-harness` directory if `interlinked` is absent. Use the shared path helpers.
  - Data lives in `~/.local/share/interlinked/`: `search.sqlite`, `semantic.sqlite`, `models/`, `stars.json`, `labels.json`, `workspace/`, `phones.json`, `profiles/` and `backups/`.
  - Settings live in `~/.config/interlinked/config.json`, with the desktop app's view state under `"desktop"`.
  - Write both by re-reading, merging and replacing atomically: the TUI, `ah` and the app may run at once.

## Code style

- Rust 2021. Binaries use `anyhow`; `agent-history-lib` uses its own `HistoryError`.
- Prefer self-documenting names over comments. Doc comments say what something is for or why it exists, not what the code does.
- Module order: `mod` lines, external `use`s, `std`, then local imports; constants, types, impls, helpers; `#[cfg(test)] mod tests` last.
- Tests sit in each file's `tests` module. GUI tests drive a headless `rune::Runtime`; see `actions.rs` and `main.rs`. Name tests after the behaviour they check.
- Conventional commits: subject of 50 characters or fewer, in the imperative, e.g. `feat(gui): …`, `fix(codex): …`, `docs(adr): …`. One logical change per commit.

## SDK checks

Use the local process fixtures in `crates/interlinked-host/tests/fixtures` for all three harnesses. Tests must not contact a real agent account.
Keep the session ID, harness and working directory together. New turns resume the
existing session. A first send from an explicit new draft, fork, side chat,
delegated task or first switch to another Harness may create a Session.
Changing models within a Harness keeps its ID. Never start a replacement
session automatically when a resume, fork or context transfer fails.
Do not use the Codex SDK default approval callback.

## Git

The private repository is `jimmystridh/interlinked`. The original Agent History
repository is the read-only upstream. Only push this fork to `origin`.
