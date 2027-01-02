# Interlinked desktop app

Decisions from the design interview that are not recorded as ADRs. Terms are defined in [`CONTEXT.md`](../CONTEXT.md); architectural decisions live in [`docs/adr/`](adr/).

## Source control

The [source control panel](source-control.md) stays pinned to the selected
Session and routes typed Git, file, worktree and GitHub operations through
the same host implementation locally and over SSH. Request IDs prevent
late responses from updating another panel. Git operations run off the UI
thread. Unsent inline review comments go to the composer. Publishing to
GitHub requires a separate confirmation. Managed worktree cleanup follows
successful archive of the full linked Session group and retains the branch.
Restoring the group first recovers a missing managed checkout.
New worktrees go in the data directory, or where `wtm new` would put them when
Settings › Git worktrees is on (`desktop.worktree_layout`: `interlinked` or
`wtm`). The choice travels with the request and the host reads wtm's
configuration on its own computer. See
[the wtm model](source-control.md#use-the-wtm-worktree-model).

## Scope

- A native desktop workspace for Sessions from every Harness, built on Rune + `rune-kit` (ADR 0002), styled with `rune-theme-opencode` (OpenCode desktop look), light and dark following the system.
- Full action parity with the TUI. Claude Code and Codex support every mutation (rename, archive/unarchive, duplicate, repath); Antigravity supports rename and archive/unarchive; Droid and OpenCode support what they support today. Actions a Session does not support are **hidden**, driven by a capability query in the library shared by TUI, `ah` and GUI.
- macOS first. The TUI and `ah` stay cross-platform, first-class, and are migrated onto the shared library services rather than replaced.

## Packaging

- Crate `crates/interlinked`, binary `interlinked`, macOS bundle `Interlinked.app` ([local signing](local-signing.md), no notarisation in v1).
- Rune is pinned to one `dev` rev; its `[patch.crates-io]` block lives in the root `Cargo.toml`. The virtual workspace defaults to the native app. The terminal UI lives in crates/agent-history-tui.
- CI builds the GUI and checks goldens on macOS only.

## Library services (shared by all frontends)

- **Transcript model** (ADR 0001): Turns of typed Parts (text, thinking, Tool call); Tool calls paired with results and carrying a Tool kind; sub-agent Tool calls link to their Child Session. Shell commands are classified into read/search where recognisable.
- **Projects**: Working directory → git repository root (linked worktrees resolve to their main repository via `.git` → `commondir`); fall back to the Working directory; Sessions with none go to an "Unknown" Project. Resolution is cached and runs off the UI thread.
- **Child Sessions**: listed only through their parent; search hits inside a child surface on the parent; mutations of a parent carry its children; children are never mutated alone.
- **Codex** (ADR 0003): metadata from `state_5.sqlite`, Transcripts from rollouts, list = union; direct writes with the five safeguards.
- **Antigravity archive**: Antigravity's own flag. Archive and restore set or clear `archived` and `archival_status_timestamp` in `<app>/annotations/<id>.pbtxt` (protobuf text format, created when missing) for the conversation and its Child Sessions, leaving every other field byte-for-byte; the reader sorts conversations into live or archived by that flag and prefers an annotation `title`. Refused for the whole family while a member is busy (summaries `not_fully_idle`, or its `.db` written in the last 30 s) and for annotation syntax the editor does not know; the original is backed up to `backups/antigravity/<id>/`, written atomically, and re-read afterwards to catch Antigravity writing its cached copy over it.
- **Search** (ADR 0004): FTS5 trigram index over text, thinking and Tool call inputs; tool output only on explicit opt-in. A query that looks like a Session id (one word of six or more letters, digits, `-` or `_`, with a digit) also matches Session ids, in any case and any part, and those Sessions lead the results, in ⌘K, the TUI and `ah search`; such a query skips meaning search.
- **Semantic search** (ADR 0006): off until turned on, because it downloads a ~135 MB model. The desktop app offers it once on first start in a card ("Turn on" / "Not now"; dismissing is remembered as `desktop.semantic_prompt_dismissed`); Settings › Semantic search always has Turn on, Rebuild and Remove (asks once), with download and embedding progress. The TUI has it in its settings modal (Space turns on, or off after a second press; `r` rebuilds), the CLI has `ah semantic [on|off|rebuild]`. When on, ⌘K merges word and meaning hits and tags meaning-only ones "Similar"; a session's menu has "Find similar sessions"; `ah search` merges by default (`--exact` / `--meaning` pick one) and `ah similar <id>` lists neighbours.
- **Resume**: per-Harness resume command built in the library; the GUI launches it in an external terminal (Ghostty first, then iTerm2, Terminal.app; others later) or copies `cd '<dir>' && <command>` to the clipboard.
- **HTML export** moves from the TUI into the library.

## Settings and data

For each XDG root, Interlinked uses the existing `meta-harness` directory
when the new directory is absent. Profiles retain their paired phones. The Jira Keychain service identifier stays unchanged.

- Settings: `~/.config/interlinked/config.json`. Shared keys (Harness commands, preferred terminal) are read by every frontend; TUI view state keeps its existing top-level keys; GUI view state lives under `"desktop": { … }`. Writes re-read, merge only changed keys, and replace the file atomically (temp file + rename).
- Claude desktop app. Read-only Cowork sessions are listed from the app's `local-agent-mode-sessions` records and the transcripts its VM kept, with the app's title, archive state and the user-picked folder as Working directory; they show "Cowork" instead of the Harness name and offer no Resume, rename, archive, duplicate or move. Code-tab sessions are ordinary Claude Code transcripts that the app also lists; they show "Claude desktop" instead of the Harness name and take the app's title unless renamed. Copying to "Claude Code (desktop app)" writes the Claude Code transcript and opens `claude://resume?session=<id>`, the app's own link for taking a terminal session into its Code tab: the app, launched if needed, writes its record under the account it is signed in to and opens the copy, with no restart (it reads its session list only at start). It needs the Session's folder to exist. Demo mode never opens the link; if opening fails, the copy stays in Claude Code's history and the app lists it after a restart. The app's session folders are watched.
- Interlinked and Claude desktop share the Code tab’s archive state. Archive and Restore keep the transcript and ID in place. Quit Claude desktop before changing a Code-tab archive from Interlinked so Claude cannot overwrite the change from memory. Terminal-only Sessions use Claude Code’s native `archived.json` marker. Interlinked watches both the desktop records and the project folders for changes.
- Loopback links open in the Session browser and other web links use the system browser. ⌘-click opens web links in the system browser, including loopback links. Links to local files and folders (absolute, `~/`, `file://`, or relative to the Working directory, with any `:line`, `:line:col` or `#L12` suffix dropped) open in their default app; files that would run are revealed in Finder instead; a file that is gone says so.
- Data: `~/.local/share/interlinked/` — `labels.json` (Labels and which Sessions have them, written and watched like Stars), `stars.json` (Stars; the TUI marks them `★` and toggles with `*`, `ah star` / `ah unstar` / `ah list --starred` in the CLI; written like settings: re-read, merge, atomic replace; watched so other frontends' changes show live), `search.sqlite`, `semantic.sqlite` and `models/` (Semantic search, removed by turning it off), and `backups/codex/<id>/<timestamp>.jsonl` before every Codex mutation.
- Startup uses a private, disposable `catalog-v1.json` in the profile data directory. It stores local Claude Code and Droid file metadata, plus JSONL sidebar previews with at most 120 characters of title or first prompt and the activity time. The desktop app and background service rediscover files and check their size and modification time before reuse. A missing or unreadable cache triggers a fresh scan. Search reuses the first live listing and adds the archive separately.
- A slow Git lookup cannot block the session list or search. Live and archived Sessions share four background workers that check each Working directory once. The catalog waits up to 40 ms total for new lookups. Until the repository is known, the sidebar groups a Session by its recorded Working directory. A late result updates the grouping on refresh without reopening the Session.
- To diagnose startup, launch with `INTERLINKED_TRACE_STARTUP=1`. The app reports the first window, catalog, transcript and content row to stderr. The trace includes counts and omits paths, titles and message text.
- Settings window (⌘,): Harness commands, terminal, theme (system/light/dark), search-tool-output default, the wtm worktree model, index status + rebuild, Semantic search (turn on, rebuild, remove).

## Window layout

- **Sidebar**: search field (⌘K), Harness filter (All · Claude · Codex · Droid · OpenCode · Antigravity), mode toggle:
  - *By Project*: collapsible Projects ordered by most recent Session, Top-level Sessions beneath.
  - **Filter by project** opens from the folder beside search. Pick one Project, or click the Project name above an open Session to show just that Project. The filter applies to both sidebar modes and ⌘K search, alongside the computer, Harness and Label filters. Choose **All projects** or click × beside the selected Project to clear it. Use the star beside the active Project or inside either Mac picker to favorite a Project. Matching favorites sort first in both the sidebar picker and New session, with search relevance preserved within each group. Computer and Project selections and favorites persist across launches. The phone groups its own list by Project.
  - *By Date* ("Recent"): flat list with Today / Yesterday / This week / Earlier headers, Project name as a muted second line. While a Session is active or needs input, its state follows the Project name, as in "acme-api · Running command". A "Sort by" picker switches between last activity (Updated) and start time (Created); the choice applies to ordering, date headers and row times, and is remembered.
  - Row: name, Harness glyph, relative time and writer status. Compact rows show activity in place of time. Settings controls row density and visibility of the Labels section. Rows show a filled star before the time on Starred rows. An **Archived** entry at the bottom switches to the archive scope.
  - On hover (the selected row too), a star toggle and an archive box take the time's place without reflowing the row. Harnesses without archiving show only the star; a Session open in Codex shows the box dimmed with "Open in Codex: close it there to archive", and a running Antigravity conversation with "Still running in Antigravity: wait until it is idle to archive". In the archive scope the box is a restore button.
  - *Labels*: rows show up to three dots in their Labels' colours before the time. A collapsible **Labels** section above Archived lists every Label with how many listed Sessions have it; clicking one filters the list by it, clicking more adds them. Active filters show as removable chips under the view controls, with an **Any of / All of** switch and Clear; the filter combines with the Harness filter, applies in both modes and is remembered. ⌘K narrows by `label:name` words, suggests Label names while one is typed (Tab or Enter completes) and shows the narrowing Labels as chips.
  - *Starred*: in both modes, live Starred Sessions leave their usual place for a collapsible "Starred" group at the top, newest first; it is absent when nothing live is starred. Archiving keeps the Star and restoring brings the Session back to Starred.
  - Updated order promotes active Sessions as soon as the sidebar is idle. Hover and a 600 ms grace period protect a click or scroll. Sessions active in the last minute keep their relative order. A warm accent stays during work and fades over three minutes after activity stops. Explicit manual ordering and Created order take precedence.
  - A Session waiting for input stays violet until its requests are answered or withdrawn. The next request determines the icon and label. A shield means **Approval needed** and a question mark means **Answer needed**. Compact rows show **Approval** or **Question**, and the icon stays visible on hover. Clicking a waiting row unfolds the request and preserves the draft.
  - The violet count beside **Activity** includes Sessions with a request you can answer here, even behind filters or in collapsed groups. Click the count or press ⌥⌘A to cycle through them. Sessions waiting in another app or on another host are marked in the list and excluded from this count.
- **Header**: Session name, Harness badge, Project · git branch · model · started · duration, `⋯` actions menu (also the sidebar row context menu): Star/Remove star, Resume ▸ (terminal / copy command), Rename, Archive/Unarchive, Duplicate, Repath, Copy to ▸ (Claude Code (terminal), Claude Code (desktop app), Codex, Droid; never where the Session already is), Export HTML, Reveal in Finder, Copy id. A filled star by the title of a Starred Session unstars it. The Session's Labels follow as chips (× removes one) and a tag button (`L`) opens the label picker: type to narrow or name a new Label, Enter ticks or creates. The actions menu has Labels ▸ with a tick per Label and New label…. Settings › Labels renames (merging into an existing name), recolours and deletes Labels everywhere, deleting only after a second click. A details popover shows file path, id and other metadata.
- **Archive and restore** work from the sidebar, the Session menu or ⌘⌫. After a successful restore, the app returns to the live list, expands the Session’s group, scrolls to the row and opens the conversation with the message field focused when available. It waits for the correct computer’s list to include the Session. A failed restore leaves the archive selection in place. Both actions offer **Undo** in the toast (also ⌘Z outside text fields).
- **Transcript**: centred column (~760 px max). Replies group under their recorded model and local time when available. A Copy button below each prompt and reply copies its original Markdown, including links and code fences. A checkmark briefly confirms the copy. The context menu also lets you copy a message or quote it into the draft. Consecutive Tool calls and their intervening Thinking Parts fold into a Step group such as “Edited 7 files, ran 8 commands”. Distinct paths count once per group. Opening a group lists the calls. Diffs and outputs each require a further click. Nonzero command exits appear in muted text. Child Sessions render as their own row, expandable. A view setting toggles prose-only.
- **Footer**: Working directory, model and token usage when the Harness records it (`128.4k in · 12.1k out · 98k cached`). For unlinked local Claude Code and Codex Sessions that support **Move to directory…**, clicking the folder opens the same dialog as **⌥⌘L**. Choose an existing folder or enter an absolute path or `~/` path. Validation runs in the background. The Session keeps its ID, draft and history. The sidebar follows it to its new Project, and the open pane follows the relocated Transcript. Project files and open shells stay in place.
- **Keyboard**: one table (`shortcuts.rs`) drives the key handler, the hints beside menu items, tooltips and the `⌘/` sheet. Settings → Edit shortcuts lets each profile rebind, clear or reset an action. Conflicts are rejected.
  - ⇧⌘P or ⌘P opens the command palette. Type to filter, use ↑ or ↓ and press Return. Escape dismisses it.
  - ⌘T opens the Session picker in tab mode. Open in tab also appears in the Session menu. Drag to reorder, Control-Tab or Control-Shift-Tab to cycle, ⌘1 through ⌘9 to select, ⇧⌘W to close. Tabs preserve each Session’s composer and running turn. Changing scope clears the strip.
  - Mac chords: ⌘K search, ⌘F find in Transcript, ⌘, Settings, ⌘R resume, ⇧⌘C copy resume command, ⇧⌘R show in Finder, ⇧⌘A or ⌘⌫ archive (restore while the archive shows), ⌥⌘R rename, ⌥⌘P or ⌘D star, ⌘Z undo archive or restore.
  - Outside text fields, a archives or restores, u undoes, s or * stars, l or # labels, r resumes, c copies the resume command, n renames, p moves to a directory, t copies to another Harness, e exports, . shows all actions, / searches, ⇧A switches scope and ? shows shortcuts. ↑/↓ and j/k navigate the sidebar.
  - Text inputs retain editing keys. Workspace commands such as search and switching tabs work while drafting. Modal dialogs keep their own navigation.

### Integrated terminal

On macOS, ⌘J opens a resizable terminal drawer beneath the composer.
Each tab owns a PTY and a libghostty-vt instance. The shell starts in
the selected Working directory. Hiding a tab preserves the process and
scrollback. Closing it ends the shell. Tabs follow their Session when a
local draft acquires a native ID. Switching profiles requires closing
active shells. Terminal output and keystrokes stay out of the Transcript
and the remote protocol. The offline demo feeds example bytes to the
emulator without launching a shell.

### Split views

A split keeps two distinct Sessions in side-by-side or stacked panes. Drag
the divider to resize. Each pane has a separate live tail, expansion state
and scroll position. The highlighted pane owns the shared composer, find
bar, footer and toolbar. Selecting the other pane's row focuses it. Selecting
a third Session replaces only the focused pane. Changing lists clears the
split. Removing a Session from the list keeps its surviving neighbor open.

### Boards (prototype)

Boards sit above the Sessions in the sidebar and open as a Kanban board in the
main pane. A board has a name, any number of linked folders with one default,
and its own columns. Cards, columns and their Session links live in
`boards.sqlite` in the Profile's data directory.

Starting a card's first Session moves the card from Backlog to In Progress.
After that, cards move only when the user moves them. A Session linked to a
card shows a card bar above its Transcript. ⌥⌘B returns to the board with that
card selected.

Right-click a Session in the Card drawer for the same actions as its sidebar
row, including **Move to directory…** when supported. When a local Session
linked to a Card opens, Interlinked checks its Working directory in the
background. If the folder is missing, for example after worktree deletion,
the Card bar offers **Relocate…**. The move dialog suggests the Card's folder
or the Board's default folder. Choose another folder if needed and confirm
the move. This keeps the Session ID and leaves Git branches and files alone.

⌥⌘I, and the light bulb in the sidebar's Boards header, open Capture idea: a
Board picker and one text field. ⌃⌥I opens the same as a floating panel over any
app while Interlinked runs. Return saves to the top of the backlog. The picker
starts on the Board in view, else the one the open Session belongs to by card or
folder, else the last one opened. The floating panel keeps its draft when hidden
and its Board between ideas. Without a Board, both open the Board editor.

An idea is saved before any model runs. A line of up to 72 characters that stands
alone, or is followed by an empty line, is the title. Anything else goes whole
into the notes under a shortened first line, shown faint until the model chosen
in Settings → Suggestions and card titles has written a title. The backlog's own
idea field and Quick prompt's Backlog choices work the same way. In the
backlog's field, Return adds the idea and opens its card with the caret in the
notes; ⌘Return adds it and stays in the field for the next one. The drawer's
title field and the card's context menu can write a title from the notes at any
time. A card renamed meanwhile keeps its name. In the drawer, undo brings the old
title back. When the title was the whole idea, it moves to the notes. Failures
leave the card as it was. With Off, the first line is always the title. Match
follows the card's primary Session, then the Board's default agent, then Codex.
The model receives up to 4,000 characters of the notes, never the images.

Card details open in a drawer docked below or beside the board or the
Session, never over it. ⌥⌘C opens the drawer, and moves it to the other edge
when it is open. So does the button in its header. The edge and the size for
each edge are remembered. The drawer leaves at least 40% of the window height,
or 55% of its width, to the rest. Selecting another card, or a Session linked to
another card, updates the open drawer. Selecting a Session without a card closes
it. Edits save when typing pauses. Return adds a line in the notes. Esc closes
the drawer after any dialog in front of it, and goes to the shell when the
terminal has focus. ⌘Return closes it from any of its fields, or when no text
field has focus. In the composer, ⌘Return still steers.

A card can hold PNG, JPEG, GIF and WebP images of up to 20 MB each, stored as
copies in `card-images/` beside `boards.sqlite`. Paste one in the drawer's title
or notes, or on the board for the selected card. Drop files on a card or the
drawer, or choose them with the button above the notes. Text copied with a
picture of itself pastes as text. Thumbnails sit under the notes: clicking one
opens it, and × asks once before deleting the copy. Starting a card gives the
new Session the card's title, attaches its images to the first prompt and adds
the card's id.

Agents read and change cards with `ah card`, and the open app follows their
changes. Text an agent appends joins what the user is typing. For any other
conflict the user's text wins. `ah` has no command to delete a card.

Board settings can link one Jira project, read through an account saved in the
Jira Cloud panel. Linking without an account opens that panel in front of the
settings and returns to them once the token is saved. A linked Board has Import
from Jira in its toolbar: a list of the project's unfinished issues to pick
from, 50 at a time. An import adds the picked issues to the top of the backlog
in the order shown, whatever their status in Jira, since starting a card is what
moves it. It stops at the first issue Jira doesn't give and keeps what it added.

A card made from an issue is a copy, taken once. Its title is the issue's key
and summary, so that the branch and Session named after it carry the key. Its
notes hold the link, status, people, labels, related issues, description, the
project's own rich-text fields, attachment links and all comments, converted to
Markdown. PNG, JPEG, GIF and WebP attachments of up to 20 MB become card images;
one that can't be copied is reported and leaves the card in place. Other files
stay links. The issue key in the drawer's header opens the issue. An issue
already on the Board can't be picked again until its card is deleted. Unlinking
the project keeps the cards. Nothing is written to Jira.

[The interactive mockup](mockups/boards-card-ux-options.html) compares the
bottom drawer with a centered sheet, a full card page and a pane beside the
Session. Keep it for later changes to card details.

## Live tail (no flicker)

1. Turns and Parts are keyed by the Harness's own ids (byte offset as fallback), never list position.
2. File changes parse only appended bytes; a full re-parse happens only on shrink/replace and is diffed by key.
3. Watcher events are coalesced per Session and applied at most ~4×/s.
4. State changes (running → done, Step group counts) update in place inside fixed-height rows.
5. Scroll anchoring: when not at the bottom, the viewport stays fixed; when at the bottom, it follows with a spring. Otherwise a "↓ N new" pill appears.
6. Search index updates are debounced (~5 s idle per Session) and off the UI thread.
7. A headless test asserts unchanged node identity and scroll offset across appends.

OpenCode is polled on its `updated` column instead of watched.

## Verification

1. Four-Harness fixture home in the library (feature `fixtures`), used by `--demo` in both TUI and GUI and by tests.
2. Golden screenshots via Rune headless at 1440×900, light and dark, for the key scenes; `RUNE_BLESS=1` updates.
3. Element-tree tests for live tail, capability-hidden actions, keyboard navigation.
4. Manual side-by-side against Rune's `demo/opencode/session-top.png`.
5. Ignored integration tests run Codex mutations against a copied real `~/.codex`.

## Milestones

Each leaves `cargo fmt`, `cargo clippy --all-targets --all-features -- -D warnings` and `cargo test --all` green.

1. Library Transcript model; TUI, `ah` and HTML export migrated; glyph-sniffing removed.
2. Codex read model + mutations; Projects; capability query; resume/settings/HTML export into the library; fixtures.
3. FTS5 search index; incremental live-tail parsing; TUI switched over.
4. GUI shell: crate, Rune pin, theme, sidebar (both modes), Transcript rendering, header, footer, goldens.
5. GUI behaviour: actions and dialogs, resume launchers, ⌘K/⌘F, live tail, Settings.
6. `.app` bundle and macOS CI job.

## Continuing work in Interlinked

The desktop composer takes precedence over the external Resume workflow.
A live, writable Codex or Claude Code Session accepts a follow-up in place.
Clicking a Session in the sidebar focuses its prompt when available, even
if the row is already selected. The draft and caret position are preserved.
Return focuses the composer, Return inside submits, Shift-Return adds a line.
In an empty composer or at the start of a draft, ↑ recalls the latest
prompt in this Session. Repeated ↑ steps back through earlier prompts.
↓ steps forward and restores the original draft after the newest prompt.
Recall includes a pending prompt once, skips answers to questions and
leaves attachments alone. Editing a recalled prompt ends navigation.
An open completion list takes precedence over prompt history.
The external Resume command remains available. Other Harnesses retain the
actions described above. Demo sends stay offline.

Before starting Claude Code, the turn worker opens the project directory.
It retries an interrupted open once within the same deadline. It never
retries the prompt automatically.
If the directory is missing, access is denied or the open stalls for 12
seconds, the turn stops before sending the prompt. The draft stays available.
Claude startup errors distinguish known file access, sign-in and missing
Session failures without copying raw process diagnostics into the journal.

The composer checks the chosen Harness's native Session when opened and
every two seconds while selected and idle. An external writer shows a lock
notice. Reading and drafting stay available. Send, Return, compaction and
opening another terminal cannot start a second turn. A pending queue pauses
without consuming the next message. Interlinked's own running turn still
accepts follow-ups and steering. Switching Harnesses checks the destination
independently, since a handoff only reads the source.

The sidebar and Activity sample live writer locks and process records.
Codex activity comes from the latest recognized event in the last 128 KiB
of its rollout. Claude Code reports activity in its live PID record.
Antigravity reports busy Sessions in its summaries. Recent database writes
also count as activity. Reading an idle database leaves its Session in place.
An idle writer still owns the Session. Notify when free requires two clear
checks against the watched native Session, including its family. A missing
remote Session or failed SSH connection cannot trigger a notification.

Attach runs a terminal client after checking that the Session is still loaded
on the selected Codex home's control socket or that Claude Code still has a
live background record. Ordinary CLI windows retain their original owner.
The terminal keeps its own input stream. Attach never submits a draft.

The SSH helper includes ownership in the first Transcript page. New helpers
advertise presence in the catalog and answer one batch request per connected
computer every ten seconds. Older helpers use Refresh. Phones see external
activity without a local run ID or control over the other window. Local and SSH workers check again on every resume,
including requests from a phone, and hold an OS file lock through SDK shutdown.
Only Interlinked uses these additional locks, under `turn-locks/` in its
shared data directory. An abandoned file does not keep a Session locked.

Sending binds the native Session ID, Working directory and Profile. Selecting
a row, reading history and opening a draft never start an SDK. An active
Session keeps its writer while the parent replies and children continue.
A parent reply leaves the job open. The queue, goals, completion notification
and work timer advance only at the end of the job. A late Codex review is
shown separately as data, keyed by child thread and turn. Claude Code delivers
its own parent replies. Repeated journal events replace activity and preserve
the unsent draft. An interrupted turn or uncertain send pauses automatic delivery.

After settlement, idle workers disappear from activity. Compatible sends can
reuse the connection for two minutes, extended to eight by recent views.
Listening descendants can delay release. Mutating a Session or resuming it in
a terminal requests release and rechecks ownership. A changed CLI, Claude
model or permission mode, MCP configuration or skill selection can require a
fresh process resuming the same ID. Turn-scoped browser grants prevent reuse.
See [ADR 0007](adr/0007-session-workers.md) for capability and recovery limits.

Events are routed by Harness, ID and turn generation. The app shows text as
it streams and removes the preview when the same text reaches the Transcript.
The local Harness owns the durable record. Switching rows preserves drafts,
requests and active turns. For Codex, Stop interrupts the selected Session's
current turn and its running child turns together. The composer returns to
editing while slow cleanup continues. A new send still requires the previous
writer to release the Session. Queued prompts stay paused. The app refuses
to archive or move a Session during a turn; renaming a newly created or
in-progress Session queues the rename and applies it once the Session settles. The progress row above the
composer shows the selected Session's action, elapsed time and pending input.
The row counts running background agents. Expand it to see their names,
latest tools and tool counts when available, followed by recent steps.

The top-right toolbar shows the number of active subagents across filters
and connected computers, including native tasks. Click the count to toggle a resizable
panel on the right. The list opens as a popover when docking would crowd
the chat or split panes. Group agents by parent Session with the selected
Session first. Show each agent's latest activity when available. Selecting
a group reveals the parent. Expanding a worker shows its latest published
activity and [supported controls](agent-controls.md) without submitting
anything. The panel and count disappear when no agents or tasks are running.
A Child Session never gets a separate Session row or Session actions.
The **Stop** button beside a controllable agent targets that run only.
Keep the panel open, leave selection and drafts alone and wait for the
Harness to confirm completion. Show **Stopping…** while pending. A rejected
request or eight seconds without completion shows **Stop unconfirmed**
with **Retry**. Never retry automatically. Do not offer the control for
activity-only rows, older workers, replaying jobs or a disconnected host.
The composer still stops the whole turn. Only a native withdrawal clears
the corresponding pending request during an individual stop.
Worker updates and Codex presence count the same child once. A child can
remain visible between parent replies. Commands and scheduled tasks can
keep workers alive. Report native tool activity separately from subagents.

Interlinked saves the latest turn's duration and outcome with the Session
and reads native timing when available.
In Supervised mode Codex routes approvals to a human reviewer. The
SDK cancels withdrawn requests. Each pending prompt has its own reply channel
and key so late clicks cannot answer a different prompt. For Codex questions,
choose an option or type an answer on the Mac or the paired phone. Private
questions stay on the Mac. Claude Code’s AskUserQuestion collects answers
one at a time even with Full access. Multiple selections and a custom answer
wait for Submit. A decline cancels the group without returning partial input.
A question can pause the turn or leave it running.
While it runs, answers go to the same turn. Saved replies show the question
and answer together. An MCP form that declares no fields and needs no data
shows **Approval needed** with **Confirm** and **Decline** on the Mac and
paired phone. Only **Confirm** returns an empty object. Forms with fields
or unrecognized constraints retain the JSON editor. A URL confirmation
includes the address. Closing a request without answering grants nothing.

### MCP servers

Settings → MCP servers manages local stdio commands and HTTP endpoints for
one profile. A server name can be scoped to an exact Working directory,
a Harness, or both. Folder matches take priority, then Harness matches.
A disabled override hides the broader managed entry. Removing the override
restores the broader match. Later saves from a stale dialog fail with a
request to reopen the list.

The runner resolves enabled entries at dispatch. Codex receives structured
TOML overrides. Claude Code receives a private temporary JSON file for the
life of the turn, including any resolved environment variables. No CLI
settings files are edited. Existing tool approvals still apply.

**From CLIs** discovers configured servers on the Session’s computer.
Local HTTP sign-in delegates OAuth to the selected CLI. **Project skills**
stores overrides for the exact Working directory on the owning computer.
See [MCP tools and sign-in](interactive-tools.md) for per-Harness support.

### Follow-up suggestions

After a desktop prompt gets a reply, the Mac can offer one likely next
message in the empty composer. Click it or press Tab to edit it. Escape or
the close button dismisses it. Return only sends the actual draft. A
suggestion stays in memory with its Session and follows a new draft when it
gets a native ID. Switching Sessions never moves a suggestion into another
composer. Typing, starting a new turn or changing the preference discards
outstanding predictions. A waiting parent can offer a suggestion while its
children finish. Finishing the worker cannot repeat the same suggestion.
Existing drafts, buffers, queued work and pending requests take precedence.
Opening history or replaying a saved job never starts a prediction.

Settings → Suggestions and card titles is per Profile. Luna (the default) uses
`gpt-6-luna` with low effort through ephemeral, read-only Codex exec.
Haiku uses Claude Code in print mode with tools and Session persistence
disabled. Both use the Mac Profile’s account even for other Harnesses
and connected computers. Match chooses Luna for Codex and Haiku for
Claude Code, skipping other Harnesses. On device uses the bundled
Foundation Models helper on macOS 26 or later when Apple Intelligence
is available. Off disables generation. Failures never change the selected
model or trigger a fallback.

The excerpt contains up to two previous text turns (480 characters each),
the latest prompt (800) and reply (1,600). It excludes separate thinking,
Tool and attachment Parts. The generator receives this text on standard
input in a temporary directory, independently of the Session’s Working
directory, writer and permission mode. It has a 25-second deadline. Demo
mode uses a fixed offline reply. The phone and headless hosts do not
request suggestions.

### Drafts, accounts and related work

⌘N opens New session. On **This Mac**, **Choose folder…** opens the macOS
folder picker at the current absolute path. Choosing a folder fills the
editable Project folder field. Cancelling leaves the field unchanged.
**New lab project…** replaces the folder field with a name when the user's
[`lab`](https://github.com/jimmystridh/lab) command is installed on This Mac.
Create has `lab` make the dated folder, so its naming, collision and Git
rules apply, and opens the draft there. The panel names the labs folder. It
comes from the `lab init` snippet in the login shell's startup files, then
`LAB_PATH`, then `~/src/labs`. Other tools called `lab` are never offered. A
failure keeps the name editable. **Use a folder instead** returns to the folder
field. Remote computers and the phone don't offer labs.
Opening the draft checks the directory on its owning computer.
Missing directories require confirmation before creating the hierarchy.
Declining returns to the path field. A file or failed creation blocks the draft. A draft can be discarded
without modifying any Harness history. Once the first turn finishes and
the corresponding native Session appears, the app moves the draft, queue
and relationship to that ID. A failed resume never creates a new Session.

⌃⌘P opens account checks and provider usage. Login and CLI updates use the
selected terminal. Profiles select CLI directories and separate settings
and workspace storage. The selected profile cannot change during a turn.
Default Claude Code authentication preserves an unset `CLAUDE_CONFIG_DIR`.

The composer accepts file references, pasted images, @ mentions, $ skills
and slash commands. During a turn Return queues the next message. ⌃Return
and ⌘Return steer the running Codex or Claude Code turn with text. When
Claude or Codex has replied and is waiting for background work, Return sends a
plain-text follow-up to that same process if the queue is empty and no
request is pending. This starts a new native Codex turn on the loaded thread. It uses the existing Claude query. The steering shortcut is configurable. An unavailable
steer leaves the draft intact.
**Queue → Steer** sends a text follow-up to the active turn without touching
the draft, the other messages or the queue’s pause state. Only one steering
instruction can await confirmation at a time across Mac and mobile. A failed
or unconfirmed instruction returns to its queue position for review and
pauses delivery. Files, skills and fresh context need a separate turn.
⌘S stashes a draft.
⌃S saves the current draft with attachments and selection in a visible buffer.
The next successful intervening prompt restores it if the field is empty.
Returning to the composer reveals the caret. Approval cards sit above the
composer and fold during typing, keeping their header single-line, their body
bounded and scrollable within the viewport, and their answer field and action
buttons pinned below it. When an approval card is unfolded and visible, ⌘Y
allows once (or submits a valid answer), ⇧⌘Y allows for the session when
supported, ⇧⌘D declines, and Return submits from the answer input. File changes open on request. Queue delivery pauses on
restart, failure or Stop.

A turn is interrupted when its process ends without a result: the app quit or
crashed without the background service, or the worker died. The saved job
activity shows that the Harness took on the prompt, so it never returns to
the queue. The Session keeps it as an interrupted turn instead, across further
restarts. The composer asks **Resume session?** and the sidebar row, tab, pane,
Card and Activity mark the Session as needing input. One toast covers the
Sessions found together after a restart. **Resume** sends `resume` ahead of the queue,
which follows when that turn succeeds. **Resume queue** does the same. A plan
resumes in Plan mode, and a question is asked again. If the Session is busy
elsewhere, the offer and the queue stay as they were. **Dismiss** leaves the
queue paused. Sending another prompt withdraws the offer. Never resume
automatically.

Without that activity the Harness may not have the prompt. It returns to the
empty composer, or to the front of the paused queue, with a request to check
the Transcript first. So does the prompt of a turn that reported a failure.
Interrupted reviews and goals keep their own controls.
`workspace/drafts.json` stores these states using the same atomic update
mechanism as settings. Pasted PNGs stay in `workspace/images/`.

The sidebar uses short activity labels such as **Running command** and
**Thinking**. Requests for input take priority. The conversation’s progress
row shows commands, filenames and Harness-provided reasoning summaries when
available. Opening it reveals up to 32 recent actions.
The model button and footer show the selected model and reasoning effort.
Automatic choices use the latest matching Harness data, then the active
Codex profile on the computer running the Session. Displaying those values
leaves automatic selection in place. The context pie shows the last reported
token count and the percentage used when the window size is known. A tilde
marks an estimate based on visible text.

The model picker shares a toolbar with permissions, context usage, the queue,
related Sessions and the send arrow. Each icon has a tooltip and accessible
name. Non-default permission modes show their names. Full access uses a
warning icon. Remote Sessions replace the branching arrows with Computers.

⌃⌘A opens permissions. The default is Supervised. Read only selects the
read-only sandbox or Plan mode. Accept edits handles ordinary file edits,
Auto selects provider review, and Full access requires explicit confirmation.
Full access accepts ordinary tool requests for that turn. Questions, MCP
elicitation and Claude plan decisions still reach the user.

The Mac sends permission changes to a running Claude Code turn after the
worker reports its active mode. This also works across a background handoff
or SSH reconnect. The composer shows the active mode until Claude confirms
the change. An outstanding approval still needs its own answer. A refusal
shows the reason and keeps the selected mode for the next turn. If Claude
cannot confirm the change in time, keep a requested read-only boundary or
leave Full access when requested, the worker stops the turn. On resume,
Interlinked checks Claude's initial mode against the saved selection.
Codex, Antigravity, compaction and workers without live permission controls
apply changes on the next turn.

Settings and the permissions panel both offer a
profile default for new Sessions started from this Mac, including over SSH.
Choosing Full access as the default requires its own confirmation. Existing
Sessions, Side chats, Delegates and phone permission controls keep their rules.
The [Context panel](teams-and-context.md) distinguishes provider usage
from the estimated cost of loaded transcript parts. Codex and Claude Code
can compact idle Sessions in place. Claude accepts a focus instruction.
All three Harnesses can summarize a range in a new read-only side chat.
Folder and Profile memory is opt-in. The project editor opens existing
repository instructions using normal local or SSH edit guards.

Session tools include [planning and questions](planning.md), [structured
code review](code-review.md) and [specialists and tasks](teams-and-context.md).
An explicit Run ready tasks action starts independent Delegate drafts.
Missing or unsuccessful prerequisites block dependent work. Each member
retains its own draft and the permission limit set at creation. Message
proposals stay unsent until a person reviews and sends them.

Related opens Side chats, Forks and Delegates. Each receives its own draft
and row. New Forks use the current Profile’s default permissions, including
Forks from a read-only parent, a particular reply or a paired phone.
Changing the default leaves existing Sessions and drafts unchanged.
A full Fork of a single Session uses the matching native CLI.
A Fork from a reply receives history through that reply. A Fork across
Harnesses, Side chat or Delegate receives bounded quoted history. Side chats
start read-only. A Delegate's permissions are limited by the parent mode at
creation. Stop group interrupts the parent and running Delegates. Bringing
an answer back inserts it into the parent draft for review.

### Rewind

**Edit from here…** opens a Related Session draft with the preceding context
and the selected prompt. The source remains intact. Eligible isolated linked
Git worktrees also support reviewed file restore from a checkpoint. See
[rewind safeguards and retention](rewind.md).

### Models and handoffs

The model control and ⇧⌘M open a searchable picker for Codex, Claude Code and Antigravity.
Antigravity keeps one ACP connection per compatible Session worker. A parent
reply leaves active tasks visible and permits a text follow-up. Stop cancels
the Session. Once idle, the worker can release the connection. When opening
an existing Session Interlinked prefers session/resume,
using session/load only if resume is unavailable. The client advertises no
file or terminal capabilities, handles single-use permission requests and
cancels the active session on Stop. A failed setup never starts a replacement.
Discovery runs on workers in a temporary directory on first open and on
Refresh. The picker offers favorites, custom model IDs, a legacy toggle and
the reasoning effort and service tiers the CLI reports. In the picker ⌘D
stars a model, Tab cycles filters, ↑ and ↓ move the selection, Return applies
it, ⌘1–9 choose a result directly and Escape dismisses the picker. A running
turn keeps the options it started with. Manage allows renaming, hiding,
ordering and restoring models. A Project default includes Harness, model,
reasoning effort and service tier for new Sessions.

The draft belongs to the original Session. A same-Harness send uses the
original native ID. The first send to each new Harness creates a peer in the same
Working directory. All native IDs and the active Harness live under
`paired_sessions` in the desktop settings file. `models` stores model
preferences and `model_selections` stores choices for individual rows.
The app never creates a Logical Session just for browsing or selecting models.

Codex receives new history through `thread/inject_items`. Only a missing
method permits inline fallback. Claude receives a quoted excerpt with the
user message. The last source Part key in the destination Transcript or
acknowledged in `workspace/handoffs.json` determines which turns are new.
Unconfirmed injection requires review before retry. A missing cursor
selects bounded context again.
The app prioritizes the first request and latest work within a 64,000-byte
budget for context, reduced if the receiving context window has less room.
The new prompt is kept intact. The SDKs receive no
reasoning blocks or raw tool results from the other Harness.

All linked Transcripts are followed in the same view. Harness-specific keys keep
Parts distinct. Search results point to the original row. The active Harness
owns terminal Resume, Copy ID, Reveal and usage. Export combines all linked
Transcripts. Rename, Star, Labels and Snooze use the original row. Archive,
Restore and Undo move every linked Session and try to reverse a partial move if any
operation fails. Move to directory and Duplicate apply only to unlinked Sessions.

### Windows and Linux computers

Settings → Computers and /computers manage SSH destinations. Browse Tailscale
reads the local Tailscale peer list on demand. Choosing a device only fills
in the address. Connect requires noninteractive SSH access, a known host key
and the matching interlinked-host executable on the remote PATH. Successful
connections are saved in the active profile under `ssh_computers`. Disconnect
disables reconnect at launch. Forget removes the saved destination.

With saved computers, a monitor button beside Search opens a menu with
connection status and active Session counts. Computers with the same OS
use their SSH destinations as labels. Selecting a computer filters the
Session list and search. The Search label shows the selected computer.
All computers clears the filter. A failed presence check or catalog refresh
immediately hides that computer’s Sessions, including remote drafts, from
the sidebar, search, tabs, Activity, Archived and phones. The computer
stays in the menu. A filter on an offline computer stays selected and shows
“Computer offline”. Cached history, drafts and availability watches survive.
The next successful catalog refresh restores the rows. Retry backs off to
a minute. Online catalogs refresh
every minute and open remote Transcripts poll every five seconds until
the pane closes or changes Session.

The system SSH client runs `interlinked-host --stdio` for JSON lines and
`interlinked-host --shell` with an encoded directory for the integrated
terminal. The helper opens the directory directly. It validates the native
ID, Harness and Working directory before continuing or moving a Session.
The Mac scopes keys by computer UUID, including new drafts. A first
provider switch links the new native Session to the original on that
computer. Further switches resume the existing IDs. Archive and restore
move the entire group together, attempting to roll back any partial move.

Copy to computer and Move to computer appear in the actions menu for idle
live Codex and Claude Code Sessions. The Mac coordinates both ends, including
remote to remote. The destination picker excludes the source computer.
Each destination supplies its own directory listing. The editable absolute
path defaults to a unique matching folder name in that computer’s catalog.
The destination verifies a readable, existing directory and installed
Harness before writing. The default transfer uses that folder as it stands.

Native JSONL records travel compressed over SSH, subject to a 256 MiB limit
per uncompressed transcript and the 16 MiB encoded SSH frame limit for the
group. The receiver generates fresh IDs, rewrites working directory metadata,
keeps message content and tool calls, and reopens the files to verify the
IDs, paths and turn counts. Linked Codex and Claude Code Sessions get new
links and retain their active Harness. Move archives the source only after
verification and a new source revision and blocker check. A lost reply
never triggers an automatic retry. Child Session files, drafts and local annotations stay
on their original computer.

**Include Git commits and local changes** negotiates a common commit, sends
a verified Git bundle and separate binary patches for the index and working
tree, then restores non-ignored new files. The receiver checks the destination
revision and creates a managed worktree under a fresh branch. It preserves
the Session’s relative working directory. Move rechecks code and transcript
revisions before archiving the original. The compressed code package travels
in 4 MiB blocks with a 256 MiB limit.

A new durable job reserves a UUID before the helper invokes the Harness. Followers
read the worker's event log. Reconnecting only follows the saved ID. A lost
observer leaves approvals pending. A Stop is an explicit control message.
The Mac stores the ID with the draft before sending and remembers recent
phone submissions across restarts. Up to 16 individual files totaling
32 MiB can accompany a turn. Remote branch requests carry the context
excerpt and, for native forks, the validated parent ID.

Share with phones is off by default for each computer. The Mac filters the phone's
projects and threads and checks access again when processing commands. The
phone uses its existing pairing and can launch new supervised Sessions in a
shared project. Unsharing removes access through this pairing. The Mac must
remain awake with the desktop or background service running. SSH setup and installation are in the
[README](../README.md#work-on-windows-and-linux-computers).

### Phones over Tailscale

**Settings → Phones** pairs a phone or tablet with the web app that Interlinked
serves. Remote access starts off. Pairing, or a phone that is already paired,
starts a listener on an ephemeral loopback port and a private HTTPS address
through Tailscale Serve on TCP 3774. Tailscale Serve ends with Interlinked, and
an existing route on that port is left alone. Every request must carry that
exact host and origin. Demo mode never starts a listener.

The QR code holds the address and a one-time code in the URL fragment. The
12-digit code works once, for ten minutes or five attempts. The phone exchanges
it for a bearer token. `phones.json` in the active profile keeps each phone's
ID, name, permissions, token digest and expiry. Any number of phones can pair.
Using a phone renews its pairing, and an unused one lapses after 30 days. The
web app grant from `t3-remote.json` moves over once. A T3 Code grant does not.

Each phone has its own switches, all off at first:

- **Terminal** runs commands as the host user and shows shared browser tabs.
- **Files and Git** edits files, commits, pushes and rewinds.
- **Change permissions** loosens a Session's permission mode, within
  delegation limits, while it is idle with an empty queue.

A request runs with the permissions of the phone that sent it. Changing them
closes that phone's socket, and it reconnects with the new set. Forgetting a
phone ends its connection at once and leaves the others connected. The listener
stops when no phone is left. Changing profiles or handing off to the background
service closes the sockets, and phones reconnect with their existing pairing.

The web app uses JSON frames over one WebSocket, opened with a one-use
30-second ticket. Subscriptions send a fresh snapshot after every reconnect.
Each continuable live Session gets one row, including a linked group. Projects
map to recorded working directories, and those on a shared SSH computer start
with its name. A Session started from the phone keeps its ID as the draft
becomes a native Session. History pages contain up to 80 items, including Tool
calls. The phone requests command output and Child Sessions by ID, and the SSH
helper resolves each against the original Session.

Commands use the same composer, SDK workers, approval IDs and stop channel
as the Mac. They leave desktop selection and unsent drafts intact. Repeated
command IDs are deduplicated for the most recent 1,024 commands while the host
runs. New Sessions default to Supervised mode. Use the Mac for secret answers.
Messages and attachments use the Mac's persistent queue. Upload and download
URLs grant temporary access to one attachment. The phone can archive idle
Sessions and restore them independently of the desktop view. The catalog
worker keeps the live list current while the Mac displays Archived. Visits and
unread status are shared, and **From phone** resumes the most recent phone
visit visible in the sidebar.

The look follows the desktop app: the web app takes its colours, shadows, fonts
and icons from the same OpenCode theme. The terminal is xterm.js, sized to the
screen, with a key bar for the keys a phone keyboard lacks. The host keeps each
shell and up to 512 KiB of its output, so reconnecting continues where it was.
Losing the SSH connection, restarting the host or turning Terminal off for every
phone closes the shells.

Direct Windows and Linux hosts use the [standalone service](direct-hosts.md).
They accept a pairing request made locally or over the configured SSH
connection. Each host has its own phones. The server checks the current shared
project on every file and Git request. See [On a phone](source-control.md#on-a-phone)
for the available operations.

### Snooze and archive

The clock button, z or the Session menu offers snooze presets. Wake deadlines
are local settings, stored as absolute milliseconds under `snoozed_until`.
Snoozed Sessions remain searchable. The Snoozed list supports early wake.
A new approval, an error or the deadline returns a Session to the main list.
Archive clears the snooze and retains the existing Restore and Undo actions.

## Activity

The macOS menu bar shows the Interlinked mark while the desktop or background
service owns the profile. Its menu counts running Sessions, pending approvals
and connected phones. Open Interlinked brings back the main window. The desktop
menu controls the same login setting as Activity → Background service.

When the desktop has quit, Pause Background Service disconnects phones and
suspends processing until Resume Background Service or the next desktop launch.
Quit Completely asks for confirmation, turns off the login service and exits.
Pause and Quit Completely are unavailable during active turns or approvals.
Demo mode and individual Session workers have no menu bar item.

The Activity sidebar entry lists turns, interrupted turns, queued work, approvals and goals. A
profile can opt into a per-user launch agent for the background service.
The desktop and service use exclusive locks to hand the active profile and
phone listener to one another. Local turns launched with the service enabled
and supported SSH turns have independent workers that survive this handoff. Goals run through the same dispatch and approval paths
as manual turns. A final continuation marker permits one more turn within
the user-selected budget. Restarting requires an explicit resume.

Usage groups recorded token counts from this Mac and connected computers by
harness, model, project, machine or day. It attributes whole sessions to
the date of last activity. Estimates use downloaded or custom rates and
exclude unknown prices. Limits deduplicate identified accounts per harness.

An optional [stdio MCP server](usage-api.md) lets local clients read active
Sessions and propose new work. Each send requires review in Activity.

The Transcript and live preview show Codex file citations in replies as
links. Google Docs, Sheets and Slides links include a short document ID
so several files can be distinguished without fetching their titles.
Copying the whole reply preserves its original citation syntax.

Right-click a link for **Open Link** or **Copy Link**. Copy Link preserves
the full destination, including query parameters and fragments.

The transcript and live preview render local Markdown images, simple
Mermaid paths and bar charts in fenced visual JSON. Self-contained HTML
and MCP Apps open on request in a separate sandboxed WebKit window.
The Mac gives Claude Code's `mcp__visualize__show_widget` its own block
in transcript order. It reads `widget_code` from the saved Tool call input
and keeps surrounding Step groups folded. A worker renders static SVGs
with theme-aware colors and labels. HTML and unsupported SVGs offer
**Source** and **Open preview**. Failed calls stay in the Step group.
Standalone Codex visualization references outside code blocks offer an
offline preview of HTML up to 2 MiB in the Session’s visualization folder
or working directory. Remote reads run on the owning computer.
The [interactive preview](interactive-tools.md) renders saved data offline.
Only a freshly loaded managed app can request another tool on its bound
server, with a separate confirmation for each call.

## Session browser

A Session can have isolated WebKit windows. The palette and `/browser` open
a preview. Loopback previews on an SSH computer use a local SSH forward
that ends when the window closes. Element selections, marked regions,
screenshots and silent GIF clips go to the owning Session’s unsent draft.
Selecting a different Session does not move a capture or grant.

⌘-click in the Session browser opens the link in the Mac’s default browser
and leaves the preview in place. A remote loopback link opened this way
or from the Transcript uses a separate SSH forward per computer and port.
The forward ends on disconnect, app exit or one hour after the last
⌘-click for that port. Clicking again starts a fresh forward if needed.

The Mac streams explicitly shared tabs to phones with one-use tickets. The viewer
is read-only and sharing ends on a change of origin. Tabs support width
presets and zoom. Persistent profiles and explicit cookie import apply to
local browsing. SSH previews always stay private.

The window’s Allow agent action binds access to one Session and origin.
A subsequent non-read-only turn receives the browser MCP tools. A remote
turn uses reverse SSH forwarding. Tools can inspect, navigate, type, click,
scroll and capture the viewport. Taking control or closing the window
revokes access, including requests from a running turn.

## Mac integrations

**Settings → Full Disk Access → Check project folder…** checks the open
local Session’s directory in a separate worker without contacting a Harness.
The composer also offers this check when opening the folder stalls or access
is denied. **Choose folder…** lets the user select the original folder in the
Mac file picker and repeats the check. It never repaths a Session or resends
a draft.

**Settings → Full Disk Access → Check access…** opens a Mac-only guide.
Local permission errors when opening a Session or checking a project folder
also link to it. Closing it returns to the original draft with the folder
intact. The guide never changes system permissions. It offers the running
app bundle as a copy-only drag and can reveal it in Finder. On macOS 27.3
and later it opens Privacy & Security and guides the user to the file
chooser and [folder-specific access](https://support.apple.com/en-us/149699).

The check runs off the UI thread when the guide opens, when the user asks
and when the app becomes active with the guide open. Startup and demo mode
skip it. The estimate uses a read-only open of the protected system Time
Machine preferences file, immediately closing it without reading contents.
A missing file or ambiguous error leaves the result unknown. The guide
separately checks local Harness storage directories for permission denials.
It ignores missing directories, refreshes the catalog when access improves
and keeps results in memory only. SSH failures never prompt for Mac access.

Activity contains the opt-in notification switch, Voice and Jira Cloud.
While Interlinked is frontmost, alerts appear only inside the app. macOS
notifications resume when another app becomes active. If Interlinked
becomes active before delivery, macOS stays silent and shows no banner.
Clicking an alert reveals the Session, including a pending approval.
The app waits for its catalog during startup, clears conflicting filters
and opens the relevant group. ⌥⌘A cycles through pending requests. Dictation is an explicit action,
ends after one minute and inserts into the originating session without
sending. The microphone stops when the voice panel or window closes.
Voice settings offer an optional local whisper.cpp model, vocabulary,
a foreground hold-to-talk shortcut and local Ollama cleanup.
The app can also read the latest assistant reply aloud.

Jira Cloud keeps accounts, saved queries and Keychain credentials by profile.
Linking an issue saves a Session shortcut locally. Creating, editing,
assigning, commenting or changing status requires confirmation.
Demo mode never accesses Jira, Keychain, notifications or audio hardware.

## Scratch Sessions

**Control–Option–Space** opens Quick prompt on the display under the pointer
while the Mac app is running. The shortcut is configurable in Keyboard
shortcuts. The floating panel has its own draft. Escape hides it until the
next invocation, Profile change or app exit. Shift–Return adds a line.

Return or Send prepares a fresh Scratch workspace on this Mac. Choosing a
local project instead creates a regular Session. Auto uses the project
default, then a recent visible model, then the configured Codex default.
The effort picker follows the selected model. If the chosen folder is
unavailable, the panel keeps the prompt for correction. Successful preparation
opens the Session in the main window and submits through the normal composer.

Use **⌘⇧N** to open a disposable draft or **Scratch here** in New Session for an existing project. See [Scratch Sessions](scratch.md) for retention, cleanup and recovery.
