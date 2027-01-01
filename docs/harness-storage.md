# Harness storage

Where each Harness keeps its history, what Interlinked reads and writes, and how the undocumented parts were worked out. None of these formats is a public API: they were learned by reading real installs (read-only) and the tools' own binaries. When a Harness updates and something breaks, start here.

All paths are below `$HOME`. Every root can be pointed elsewhere through `HistoryRoots` (the fixture home in `fixtures.rs` does exactly that).

## Interlinked Session workers

Under each Profile's data root, `workers-v1/owners/` contains per-Harness
bindings with filesystem-safe Session IDs, a generation, an OS-locked idle
marker, expiring view signals and release requests. A status file records
opaque runtime and job identifiers, use count and state. A retained marker
describes a listening child or inconclusive probe. Use OS locks for liveness.
A leftover file alone never proves a writer exists. The existing shared
`turn-locks/` guard stays held through SDK shutdown.

The executable-specific subdirectory under `workers-v1/` contains admission
and liveness locks and a fresh mailbox incarnation. The `continuations/`
directory links a previous job UUID to the next UUID when a parked runtime
reports native work. No prompt accompanies this link. Only job IDs travel
through that mailbox. Each `turns/<uuid>/` owns its private, bounded input,
ordered controls, event journal, closed-request markers, worker lock and
finish marker. Input is consumed once. Journals can contain sensitive
conversation and approval contents. Completed journals age out after a day
on subsequent launches. Interlinked stores Codex review results and job
recovery state with the Session in `workspace/drafts.json`. The Harness
remains authoritative for the native Transcript.

## Claude Code

| What | Where |
|---|---|
| Sessions | `.claude/projects/<encoded cwd>/<session id>.jsonl`; the encoded cwd is the path with `/` and `.` turned into `-` |
| Sub-agents | `.claude/projects/<encoded cwd>/<session id>/subagents/agent-<id>.jsonl`; also recognised by a `sessionId` starting with `agent-` |
| Terminal archive | `.claude/projects/<encoded cwd>/<session id>/archived.json` |
| Legacy file archive | `.claude/projects-archive/…`, mirroring `projects/`. Interlinked can still list, restore and migrate these files. |

- One JSON object per line: `user`, `assistant`, `system`, `summary` records with `uuid`, `parentUuid`, `timestamp`, `cwd`, `gitBranch` and `message.content` blocks (`text`, `thinking`, `tool_use`, `tool_result`). `claude_parse.rs` turns them into a Transcript.
- Many `user` records weren't typed by the person: slash-command wrappers, `<bash-input>`, command output, background-task notices and injected context. `injected.rs` turns each into the prompt the person actually typed, a Notice, or nothing.
- A background Agent's `async_launched` result links a Child Session. A successful `SendMessage` that revives it starts a separate run of the same child. The Transcript pairs each run with its task notification, including grouped stops on resume and notifications queued while Claude is busy. A stop reported on resume has no reliable end time.
- Listing reads only the head of each file, cached per file in `head_cache.rs`. Live sessions are followed from the last complete line in `tail.rs`.
- **Terminal archive and restore** keep the Session ID and transcript path. The native `archived.json` marker records the `archived` boolean, an `at` timestamp and an optional `by` field that identifies the writer. Interlinked reads the marker on refresh. A newer human prompt in the transcript preview reopens a terminal Session. Background activity and title edits leave it archived. Claude’s [terminal picker](https://code.claude.com/docs/en/sessions#archive-a-session) offers Ctrl+E to archive or restore and Ctrl+S to toggle archived Sessions where enabled. Claude’s retention policy still applies.
- **Migration** starts with a preview. Run `ah migrate-claude-archives` to list terminal and Code-tab Sessions in `projects-archive/` without changing files. With `--apply`, Interlinked backs up the originals, sets the native archive state and returns each transcript to its project. Both commands reject existing transcripts by default. With `--join-continuations`, a file in the same project with the same Session ID can be appended to the archived transcript if it is a verified continuation or contains only Session metadata. Migrated Sessions drop out of the next preview.
- Transcript mutations (`writer.rs`) use a temporary file and an atomic rename.
  - rename backs up the transcript under `backups/claude/<id>/`, validates the JSONL and replaces previous `custom-title` records with one at the start. The listing, preview and full Transcript then agree on the name. Summaries and generated titles stay intact.
  - duplicate gives the copy a new id and its own `(Copy)` title.
  - repath backs up the transcript under `backups/claude/<id>/`, validates the JSONL records, and replaces the directory metadata with the new `cwd`. The transcript and its companion directory, including Child Sessions, move together to the new encoded folder. Existing destination files or companion directories block the move.
- Claude Code versions with a Session registry write `sessions/<pid>.json` next to `projects/`. Interlinked matches `sessionId` and the live PID, using process start information when available to reject reused PIDs. An idle terminal can still write to its Session. This check is best effort when a client does not register its Session. See [Claude Code's guidance on concurrent resumes](https://code.claude.com/docs/en/sessions).
- Resume: `claude --resume <id>`, run in the session's directory.

### The Claude desktop app

The app lives in `Library/Application Support/Claude/`. It keeps its own list of sessions, separate from the terminal's (`claude_desktop.rs`):

- **Code tab** (`claude-code-sessions/<account>/<org>/local_<id>.json`) records link to ordinary Claude Code transcripts by `cliSessionId`. Interlinked shows "Claude desktop" and uses the latest custom title in the transcript or the app's title. The app can set `isArchived` or `archivedInTerminalAtMs` without moving the transcript. Both applications can archive and restore these Sessions.
- **Code-tab writes** (`claude_desktop/archive.rs`) require a unique matching record and a closed Claude desktop app. Interlinked updates `isArchived` and `archiveSetAtMs`, clears the terminal override and synchronizes an existing `<session id>/archived.json` marker. On restore it records the cleared marker and exempts the Session from automatic archiving. Claude rebuilds its optional `archived-sessions.idx` on startup. Writes back up the originals under `backups/claude/<id>/<change id>/`, replace each file atomically and verify it. Sessions with pending questions or an entered worktree need Claude’s own handling.
- **Code-tab migration** clears stale `transcriptUnavailable` flags. A lost import link can be repaired only when Claude recorded a single failed resume of that same ID and the transcript and project agree. Restoring a legacy file directly also clears its native archive state.
- **Cowork** (`local-agent-mode-sessions/<account>/<org>/local_<id>.json`): sessions run in the app's VM. The transcript stays inside the app's folder, at `local_<id>/.claude/projects/<encoded cwd>/<cli session id>.jsonl`, and the cwd exists only in the VM, so the record's user-selected folder stands in as the Working directory. Read-only: no resume, rename, archive or move.
- `config.json` names the account and org the app last used.
- **Copying into the app.** The app reads its session list only at startup, so writing a record directly needs an app restart. Instead, a copy is written as a normal Claude Code transcript and then `claude://resume?session=<id>` is opened. The app (launched if needed) takes the session into its Code tab under the signed-in account and opens it.
  - The link was found by unpacking the app: `npx @electron/asar extract /Applications/Claude.app/Contents/Resources/app.asar <dir>`, then searching `.vite/build/*.js` for `claude-code-sessions` and the URL handler.
  - Demo mode never opens the link.

## Codex

| What | Where |
|---|---|
| Live rollouts | `.codex/sessions/YYYY/MM/DD/rollout-<timestamp>-<thread id>.jsonl` or `.jsonl.zst` |
| Archived rollouts | `.codex/archived_sessions/` with the same filenames and either extension |
| Thread metadata | `.codex/state_5.sqlite`: `threads` and `thread_spawn_edges` (parent → child) |
| Names | `.codex/session_index.jsonl` (append-only `{id, thread_name}`) plus `threads.title` |
| Open sessions | `.codex/thread-writer-locks/<thread id>.lock`, held with `flock` by every running Codex that has the thread open, even when idle |
| Newer item store | `.codex/thread_history_1.sqlite` (`thread_items`); deliberately **not** read, see ADR 0003 |

- **Running Child Sessions.** For a held writer lock with a working rollout,
  the presence check follows `thread_spawn_edges` to the top-level parent.
  The Subagents panel uses the path below `/root/` in `source.subagent.thread_spawn`
  or the agent nickname when available. This check also finds a child when
  Codex reports no active collaboration item in the parent's current turn.
  An idle lock or an old spawn edge alone cannot mark a child as running.
- **Rollouts.** A rollout starts with a `session_meta` line (id, cwd, cli_version, source). After that come `response_item` lines (what the model sees: messages, function calls and outputs, reasoning) and `event_msg` lines (what Codex's own UIs draw: `task_started`, `user_message`, `agent_message`, `task_complete`, `item_completed`). Recent rollouts carry structured `item_completed` items with Codex's own command classification; `codex_parse.rs` prefers those when present.
- **The `threads` table** includes `id`, `title`, `rollout_path`, `cwd`, `archived`, `archived_at`, `has_user_event`, `preview`/`first_user_message`, `source`, `model_provider`, `cli_version`, `history_mode`, sandbox and approval settings, `is_pinned` and `agent_role`. Columns come and go between Codex versions (sqlx migrations), so writes check `PRAGMA table_info` and refuse on drift.
- **Guardian reviews** are internal approval threads and can lack a parent link. Interlinked omits them from live and archived Session lists when `thread_source` is `guardian_review` or `source` identifies Guardian through `subagent.other` or `internal`. This applies to both database rows and unindexed rollout headers. A Session's title never triggers this filter.
- **Browser activity.** Codex sends a standalone `::browser-complete{title="…"}` assistant message when Computer Use finishes. Interlinked hides this signal in the Transcript and live preview. User prompts, examples in replies and Tool output keep their original text.
- **Codex's lists only show a thread when both of these hold:**
  - It has a `threads` row with a `preview`. Codex itself adds the row only when a thread is resumed.
  - Its rollout has `event_msg` turn events. Without them, Codex can resume the thread (the model sees the history) but shows an empty transcript.
  Copies into Codex therefore write both (`transfer.rs`).
- **Mutations** (`codex_write.rs`, ADR 0003) include rename, archive/unarchive (move the rollout and update `threads.archived`), duplicate and repath. Each uses the five safeguards. An open Codex terminal may hold the writer lock even when idle.
- **Changing the Working directory.** Codex can compress a live rollout while `threads.rollout_path` still ends in `.jsonl`. Repath checks the archive flag and location for the Session and each Child Session. It preserves each rollout’s compression and recorded path, and backs up the original bytes under `~/.local/share/interlinked/backups/codex/<id>/` as `<timestamp>.jsonl` or `<timestamp>.jsonl.zst`.
- Resume: `codex resume <id>`. Interlinked tests the native writer lock directly even for rollout-only Sessions without a state database. A leftover lock file alone does not count.

## Factory Droid

| What | Where |
|---|---|
| Sessions | `.factory/sessions/<encoded cwd>/<id>.jsonl` (Claude Code's JSONL schema) and `<id>.settings.json` |
| Missions | `.factory/missions/<uuid>/` (brief and progress log, shown as a synthetic transcript) |
| Indexes | `.factory/sessions-index.json`, `.factory/task-invocations.json` (not needed for reading) |

- **Sub-agents and mission workers are sessions too.** Their first line has `callingSessionId` naming the session that started them; on one real install that was 4,989 of 5,369 files.
  - They're listed only as Child Sessions of that parent. A child whose parent no longer exists stays top-level, so it isn't lost.
  - In the parent, a `Task` tool result starts with `session_id: <child id>`, which links the call to its child. The line is hidden in the transcript.
- `settings.json` can carry `archivedAt` (Droid's own archive marker). It isn't read or written yet; archiving Droid sessions the Antigravity way is an open option.
- Resume: `droid --resume <id>`.

## OpenCode

- `.local/share/opencode/opencode.db` (SQLite: sessions, messages, parts). Read-only.
- There's no file per session to watch, so live updates poll the `updated` column.
- Resume: `opencode --session <id>`.

## Google Antigravity

Three apps share `.gemini/`: `antigravity` (the IDE's agent), `antigravity-cli` (`agy`) and `antigravity-ide`.

| What | Where |
|---|---|
| Conversations | `.gemini/<app>/conversations/<id>.db`: one SQLite file per conversation, with steps stored as protobuf blobs |
| Titles and state | `.gemini/antigravity-cli/conversation_summaries.db` (covers both apps; `not_fully_idle` marks a running conversation) |
| User annotations | `.gemini/<app>/annotations/<id>.pbtxt` (`ConversationAnnotations` in protobuf **text** format: `title`, `archived`, `archival_status_timestamp`, `starred`, `pinned`, `tags`, `last_user_view_time`, …) |
| Old IDE format | `.gemini/antigravity/conversations/*.pb`, encrypted; skipped (17 on the original install) |

- **Decoding the steps.** The protobuf field numbers come from the `exa.cortex_pb` and `exa.jetski_cortex_pb` descriptors embedded in the `agy` binary.
  - They were recovered by extracting the serialized `FileDescriptorProto`s from the binary and printing the messages and fields; the result is the subset in `antigravity_pb.rs` (decoded with prost).
  - A conversation not in the summaries database is described from its own `trajectory_metadata_blob`.
  - Model names are internal codes, so the footer shows no model.
- **Sub-agents.** `invoke_subagent` starts a separate conversation whose metadata names `parent_conversation_id`; it shows as a Child Session.
- **Activity.** A Session is busy when Antigravity sets `not_fully_idle` or its database or nonempty write-ahead log (`-wal`) was written in the last 30 seconds. For WAL-mode conversation databases, `not_fully_idle` is verified against a live POSIX lock on `-shm` so a flag left behind by a crashed Antigravity process cannot keep a Session busy across restarts. A read-only scan can create an empty log and update the shared-memory index (`-shm`). Both are ignored when checking activity and estimating the last update.
- **Hidden system messages.** `SYSTEM_MESSAGE` steps with `render_info.hidden` set (such as internal reminders and the boilerplate server-restart notice `agy` injects when resuming a conversation in a new process) are omitted from the Transcript.
- **Rename and archive** (`antigravity_write.rs`, ADR 0005) edit only `title`, or `archived` + `archival_status_timestamp`, in the annotation file, which is created when missing. The rest of the file is kept byte for byte.
  - Archiving covers the whole sub-agent family.
  - Refused while any member is busy.
  - Refused on syntax the editor doesn't know.
  - Backed up to `backups/antigravity/<id>/`.
  - Re-read afterwards, because a running Antigravity can write its cached copy back over the file.
- `agy` itself has no archive or rename command (only `conversations list / clean / compact`); the IDE's list honours `archived` via `include_archived`.
- Resume: `agy --conversation <id>`.

## Interlinked data

These are the defaults for new installations. The app, CLI, TUI and SSH
helper reuse an existing `meta-harness` directory in each XDG root where
`interlinked` is absent.

| File | What |
|---|---|
| `~/.config/interlinked/config.json` | Settings shared by every frontend (Harness commands, terminal); TUI view state at top level, desktop view state under `"desktop"`, snooze deadlines under `"snoozed_until"` |
| `~/.local/share/interlinked/search.sqlite` | FTS5 trigram index (ADR 0004). Large on a big history: about 1 GB for ~10k sessions |
| `~/.local/share/interlinked/semantic.sqlite`, `models/` | Semantic search (ADR 0006), present only once turned on |
| `~/.local/share/interlinked/stars.json`, `labels.json` | Stars and Labels, keyed by Harness + Session id |
| `~/.local/share/interlinked/backups/{codex,antigravity}/` | Copies taken before every write into those Harnesses |

## When a Harness changes

1. Reproduce read-only against the real install. Copy the store into a temp dir if a tool needs write access.
2. Add the new shape to `fixtures.rs`, so `--demo` and the tests cover it.
3. For writers, keep refusing on anything unrecognised. A clear "can't do this yet" beats a corrupted history.
