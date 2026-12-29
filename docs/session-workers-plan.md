# Keep Session workers alive across turns

Implementation plan · 28 December 2026 · Interlinked baseline `739806b`

A user asks an agent to start a long review, receives an immediate reply,
sends a follow-up and switches Sessions. The reviewer keeps working.
Its progress, requests and final result reach the correct Session exactly once.
With Background service enabled, quitting and reopening the Mac app during
the review has the same outcome. When all work ends, a short idle period
allows a fast follow-up before the worker releases the native writer.

The implementation and compatibility limits are recorded in [ADR 0007](adr/0007-session-workers.md). This document preserves the original proposal. [The desktop spec](desktop-spec.md) describes the current
behavior. Give the [implementation prompt](session-workers-prompt.md) to an
agent working from the repository root.

[Original baseline](#original-baseline) · [T3 Code](#design-borrowed-from-t3-code) ·
[Runtime contract](#runtime-contract) · [Implementation sequence](#implementation-sequence) ·
[Verification and release](#verification-and-release)

## Original baseline

This table describes the checkout before implementation. For current behavior
and regression tests see [Developing and debugging Session workers](developing-session-workers.md).

| Area | Starting point | Change needed |
|---|---|---|
| Claude Code | [The agent tracker](../crates/interlinked-host/src/runner/claude_agents.rs) and [runner](../crates/interlinked-host/src/runner.rs) already keep the query alive for recognized background agents, handle revivals, and accept text follow-ups. | Keep that behavior. Cover late notifications, other background tasks and reuse after the Session goes idle. |
| Codex | The runner creates an `AsyncCodex`, binds one thread, consumes one turn stream and closes the client on completion. Collaboration items update the progress label. | Observe native children independently, route late results and reuse compatible app-servers. |
| Execution | [Dispatch](../crates/interlinked/src/conversation.rs) uses an in-process runner locally by default. Background service and capable SSH hosts use [durable jobs](../crates/interlinked-host/src/jobs.rs). | Separate the lifetime of the SDK connection from the job that a client follows. Keep all three paths. |
| Recovery | For durable jobs the desktop saves `Record.job` before launch. A follower replays `turns/<uuid>/events`, then tails it. Only the worker invokes the Harness. | Recover the owner and pending work even between parent replies. Reconnecting must never submit a prompt. |
| Ownership | [Writer checks](../crates/agent-history-lib/src/operations.rs) and [turn locks](../crates/agent-history-lib/src/session_lock.rs) block conflicting resumes and mutations. A held Interlinked lock counts as activity. | Recognize our idle writer for routing while keeping external clients and mutations blocked. |

Preserve [Session, Child Session, Related Session and Logical Session](../CONTEXT.md)
as separate concepts. An Interlinked Delegate already has its own Session
and worker. A native Child Session remains reachable through its parent.
Listing, searching, reading, selecting a row and opening a draft must never
start a Session worker. Antigravity reuses ACP per Session (ADR 0007). Droid,
OpenCode, external terminals and model discovery keep their current behavior.

## Design borrowed from T3 Code

Use the behavior in [T3's provider guidance](https://github.com/pingdotgg/t3code/blob/42c1d0ab70afe91798bec3dcad610bc96b0a216e/docs/internals/03_providers.md#L106-L113)
as a reference. Implement the behavior in the existing Rust host.

| Decision | Reference and adaptation |
|---|---|
| Process ownership | T3 [chooses a provider session by capabilities](https://github.com/pingdotgg/t3code/blob/42c1d0ab70afe91798bec3dcad610bc96b0a216e/apps/server/src/orchestration-v2/Orchestrator.ts#L2279-L2299). Give each live Claude Session its own query. Share one Codex app-server among compatible native threads after proving isolation. |
| Work after a reply | Port the scenarios from the [Claude idle-parent test](https://github.com/pingdotgg/t3code/blob/42c1d0ab70afe91798bec3dcad610bc96b0a216e/apps/server/src/orchestration-v2/Adapters/ClaudeAdapter.test.ts#L12211-L12305) and [Codex late-child tests](https://github.com/pingdotgg/t3code/blob/42c1d0ab70afe91798bec3dcad610bc96b0a216e/apps/server/src/orchestration-v2/Adapters/CodexAdapter.test.ts#L6538-L6635) to local process fixtures. |
| Idle release | Follow T3's [idle checks](https://github.com/pingdotgg/t3code/blob/42c1d0ab70afe91798bec3dcad610bc96b0a216e/apps/server/src/orchestration-v2/ProviderSessionManager.ts#L2193-L2295). Defer release whenever it would kill known work. |
| Restart | T3 [accounts for work lost on server shutdown](https://github.com/pingdotgg/t3code/blob/42c1d0ab70afe91798bec3dcad610bc96b0a216e/apps/server/src/orchestration-v2/ProviderRuntimeRecoveryService.ts#L363-L407). Keep Interlinked's independent workers across desktop, service and SSH observer changes. Report an actual worker crash separately. |

## Runtime contract

### Identity and scope

Keep the following identities separate. Use typed Rust keys internally and
existing portable IDs at the boundaries.

| Identity | Lifetime and purpose |
|---|---|
| Native owner | One writer per owning computer, canonical Harness home, Harness and native Session ID. Bind it to the initiating Profile and validated Working directory. A different Profile using the same home must neither borrow the owner nor open a second writer. |
| Runtime | Random worker UUID and incarnation, protocol capability set and process configuration. One Claude query or one Codex app-server. A PID is diagnostic only. |
| Job | Existing UUID for a submitted unit of work and its journal. It can cover multiple native replies while children finish. A fresh ordinary send after job completion gets a new UUID even when the process stays alive. |
| Native turn and task | Route by owner, runtime incarnation, native thread, turn and task or item ID. Include the run ID for a revived task. Allocate a local sequence when a Harness omits a turn ID. |
| Observer | Desktop generation, SSH follower or phone subscription. Losing it never cancels a durable job. |

Resolve the destination of a Handoff on the owning computer. Use the native
key behind the row, including the SSH computer ID on the Mac. Never use a
title, a Project, a row ID alone or a working path as the owner. For an
explicit new draft, Fork, Side chat, Delegate or first Harness switch, reserve
a provisional owner by job UUID. On `Bound`, validate the ID, acquire the
native guard and rekey atomically before accepting another send. Preserve
draft promotion, linked peers and phone identity. A failed resume, fork or
Handoff cannot create a replacement Session.

### State and completion

Use one serialized owner per native Session. Derive presentation from the
foreground turn, pending requests, a map of background work, results awaiting
delivery and the connection state. A single running boolean cannot represent
an active parent and three children with an approval pending.

| Observation | Action |
|---|---|
| First send or resume | Check capability, target, external ownership and configuration. Claim the writer, bind the SDK, then deliver the prompt once. |
| Foreground reply arrives | Publish the reply immediately. Settle that native turn only. Keep processing callbacks, task progress and completion notifications. |
| Parent idle, work remains | Show background activity. Keep the owner, locks and job open. Allow a compatible follow-up on the existing connection. |
| Request pending | Show the request above other status. Keep it answerable across reconnect. A withdrawal or answer consumes only that request. Stop withdraws all requests belonging to the targeted job. |
| Child finishes | Mark that run terminal. If a parent response is owed, retain the result until the Harness consumes it or a visible recovery outcome is recorded. |
| All work settles | Finalize the job once. Clear its controls, finish accounting, update the queue and emit one terminal event. Retain the idle connection for reuse. |
| Idle deadline or release request | Recheck ownership, generation, reservations and work under the same serialization as send. Unload the native thread or close the query, then release the guard. |
| Stop or failure | Stop the targeted work, drain or withdraw requests, and settle with an explicit outcome. Pause automatic delivery on failure, Stop or uncertain delivery. |

Keep `Event::Done` and `Update::Finished` as **job** boundaries. Add a
distinct foreground-settled update and a replaceable activity snapshot.
Do not run the current `Finished` handler on every result. It clears the job,
approvals, steering state and active draft, advances goals and may notify the
user. Keep those effects idempotent on replay.

For example, job J1 starts review C, the parent replies, and the user sends
a compatible follow-up. J1 stays open. If C finishes during that follow-up,
record its result once and let the current parent consume it. If the parent
is idle, handle its continuation as described below. Once everything settles,
J1 ends. A new send within the idle window uses J2 on the same connection.
A late Stop for J1 cannot interrupt J2.

The worker owns the authoritative state. Give every snapshot a job ID,
runtime incarnation, sequence, foreground turn ID if present, active tasks,
pending request IDs and any results awaiting delivery. Store an accepted
follow-up separately from an unconfirmed draft. A crash after the parent
has replied must never put the original, already answered prompt back at
the head of the queue. Preserve the Transcript as the record of what ran.

## Implementation sequence

Each milestone ends with a runnable regression test. Keep the old launch path
available until the new path passes the same tests. Land the following as
small, independently reviewable changes.

### 1. Characterize the SDK boundaries

Start in [the process fixtures](../crates/interlinked-host/tests/fixtures)
and [stdio tests](../crates/interlinked-host/tests/stdio.rs). Record a
per-process nonce, initialization count, native IDs, inputs, interrupts and
exit in the temporary home. Use explicit barriers to control ordering. Give
Codex distinct thread and turn IDs instead of the current fixed pair.

- Preserve `claude_keeps_background_agents_alive_across_parent_results_and_followups`,
  `a_revived_claude_agent_keeps_the_worker_until_idle_or_explicit_stop` and
  `a_followup_while_claude_waits_for_agents_uses_the_same_worker`.
- Add a Claude sequence with an empty task list before the terminal
  notification, then a parent reply. Add a Codex sequence with a child
  starting before the root completes and finishing afterwards. Verify the
  host receives the child's terminal event even when no root stream remains.
- Inspect the revisions in [the host manifest](../crates/interlinked-host/Cargo.toml).
  At `10be9d6`, the Codex SDK's
  [`Router::route_notification`](https://github.com/jimmystridh/codex-sdk-rs/blob/10be9d6aad03cd8a2e9afb76c9f34a43673a65b5/src/transport.rs#L235-L273)
  routes events carrying turn IDs to turn subscriptions and returns before
  the global queue.
  `AsyncCodex::next_notification()` alone misses them. The generic request
  method is private. Prove child event delivery, thread unload and cancellation
  with fixtures before depending on those capabilities.
- Prefer a compatible SDK revision with an explicit subscription and typed
  unload operations. If unavailable, specify and test the minimal SDK
  extension or implement a narrow host transport adapter behind the same
  interface. Use one reader per connection, preserve early events and explicit
  approval handling. Avoid competing stdout readers, editing Cargo caches or
  committing a sibling path dependency. Keep unsupported features disabled
  and document the gap until proven.

**Exit check.** The fixture distinguishes a stopped process from a detached
observer. Demonstrate the regression against the old close path. Commit the
test with the fix so the suite stays green.

### 2. Split job execution from SDK ownership

Extract the common logic in [runner.rs](../crates/interlinked-host/src/runner.rs)
into request preparation, a long-lived runtime and per-job state. Put shared
code in `interlinked-host` so local, direct-host and SSH execution agree.
Suggested modules are `runner/session.rs`, `runner/activity.rs` and
`runner/codex.rs`. Keep the existing Claude tracker focused on Claude events.

1. Move process startup, the Tokio runtime, the SDK reader and callback
   routing to the runtime lifetime. Keep `RunSpec`, draft, channels, turn
   settings, handoff ledger, attachments and cancellation scoped to a job.
2. Serialize admission, SDK events, Stop, permission changes and idle release
   per Session. Allow unrelated Sessions to progress concurrently. Never
   hold a registry lock while awaiting a user, an SDK response or disk I/O.
3. Keep the current preparation checks on every send. Revalidate folder
   access, model, mode, MCP configuration, hidden skills, browser grant,
   CLI identity and Profile.
   Apply safe live changes only after confirmation. If incompatible, release
   a genuinely idle owner and resume the same ID. While work is active,
   explain the conflict and preserve the draft.
4. Scope [rewind recording](../crates/interlinked-host/src/rewind.rs) to
   attributable changes. Finish before idle retention. If overlapping work
   makes the prompt or file boundary ambiguous, mark restore unavailable.
   Keep the worktree lock out of the idle period.
5. Keep the one-shot entry point as a wrapper around the same logic. With
   Background service off, retain reusable runtimes in the app process
   and close them on quit. Do not silently install a service.

**Exit check.** Two compatible sends after separate completed jobs use one
process, two distinct job IDs and the same native ID. An incompatible idle
restart resumes that ID. A failed resume leaves the draft recoverable.

### 3. Preserve durable jobs and reconnect safely

Extend [jobs.rs](../crates/interlinked-host/src/jobs.rs),
[background.rs](../crates/interlinked/src/background.rs) and
[the SSH helper](../crates/interlinked-host/src/main.rs). A durable runtime
owns the Harness independently of the desktop, launch agent and followers.

1. Keep the existing `turns/<job>/` layout, worker lock, event journal,
   control path, closed-request markers, finish marker and retention policy.
   Factor their lifetime out of the current `FnOnce` worker. An idle process
   must no longer hold a completed job's lock or its attachment files.
2. Add a versioned registry under the owning Profile's data root. A runtime
   publishes its incarnation, supported operations and native bindings,
   current job IDs and state. Use an OS lock for liveness, safe filenames
   and atomic replacement. Keep credentials, raw prompts and browser access
   tokens out of the registry. Never treat a stale file or PID as authority.
3. Use a private local control endpoint per runtime, such as a Unix socket
   or a current-user Windows named pipe. Reuse bounded protocol framing.
   Verify the peer, Profile and runtime incarnation before accepting a
   command. Preserve Windows detached worker creation. The SSH helper
   performs admission on the remote computer. Keep this endpoint off TCP.
4. Checkpoint the job UUID before sending. Serialize lookup, launch and
   claim so simultaneous sends cannot start two writers. Reserve the job
   directory exclusively and acknowledge only after its owner and journal
   are recoverable. A repeated ID can observe that job, never submit again.
   If the connection drops after a possible submission, follow the same ID.
   If its fate is unknown, pause and show the recovery message.
5. Keep one journal writer per job. Sequence new events and controls, scope
   controls by job and request ID, and reject stale generations. Replay
   restores state without duplicating text, answers, toasts, queue sends
   or goal consumption. A disconnect cannot answer or decline an approval.
   Compact long-running journals to an atomic snapshot plus a sequenced
   tail once all readers support it. Retain every unresolved request and
   unacknowledged result across compaction.
6. If a native event starts work after a job is closed, create an observable
   job for that native activity without sending a prompt. Publish the binding
   before announcing it. Reconcile the registry with `Record.job` on startup,
   foreground/service handoff and SSH reconnection. Never append after
   `Done` or reopen a completed journal.
7. On worker death, verify the released OS lock and native writer state.
   Report interrupted work and uncertain sends, retain drafts for review
   and stop automatic retries. If the native writer survives, keep blocking
   new writers. Clean abandoned metadata only after proving it has no owner.

**Exit check.** Disconnect before the start acknowledgment, during an
approval and between a parent reply and child completion. Rejoin each job
by UUID with exactly one prompt and one effective answer. Kill a fixture
worker by its captured handle and verify the different recovery path.

### 4. Keep Claude Code responsive between replies

- Retain one `SubprocessTransport` and `Query` per native Claude Session.
  Initialize once, keep reading while idle and offer subsequent prompts to
  the same query. Preserve the existing environment flags, default home
  behavior, permission acknowledgment and refusal handling.
- Build on `Agents`, `AgentActivity`, `task_started`, `task_updated`,
  `task_progress`, `task_notification`, `background_tasks_changed` and
  `session_state_changed`. Keep older tool-result launch and revival support.
  Track background shell tasks, workflows and scheduled wakeups separately
  when the CLI reports them. Do not count ordinary shell commands as agents.
- Correlate by native Session, task and run. Treat opaque run IDs as
  identities. Ignore stale progress and old completions after revival.
  Reconcile snapshots with notifications. An empty snapshot or an old idle
  signal can precede a final notification. Retain outstanding parent work
  across that gap. Keep a bounded, tested drain for older CLIs with sparse
  events. A timer alone cannot declare a known running task complete.
- Let Claude deliver its own next response. Buffer early frames until the
  receiver is ready. Never echo a completion notification as a new user
  message. Keep `SendMessage` revivals and Child Session reloads working.
  Show a recoverable status if a required response cannot be confirmed.

**Exit check.** A parent reports two agents, receives a follow-up while
waiting, observes a revival and delivers a final reply. One Claude process
handles the whole sequence and a subsequent ordinary send. Test old and new
CLI event shapes, including failure, Stop and a missing notification.

### 5. Retain Codex children and share compatible app-servers

First prove the lifecycle with one native thread per runtime. Then enable
sharing for compatible configurations. Keep work observable in both modes.

- Replace the single captured `OnceLock` thread identity and mode in the
  approval callback with a routing table keyed by runtime, thread and turn.
  Register provisional ownership before requests can arrive. Resolve a child
  through verified parentage. Decline unknown, stale or ambiguous requests.
  Always install the custom async handler. Preserve private questions, MCP
  forms, withdrawals and the distinction between turn and Session grants.
  Bind requests without a turn ID only if ownership and the effective policy
  are unambiguous. Scope approvals to their origin even if the user switches
  models, selects a different Session or lowers permissions.
- Retain the app-server after root `turn/completed`. Track native child
  threads and active turns, outstanding command processes, background
  terminals, dynamic tools, pending answers and undelivered results. A
  completed spawn Tool call confirms launch only. Route child output to the
  right Child Session even after a later parent turn starts.
- When a child finishes, display its result once. Prefer native delivery.
  If a continuation is needed and the parent is idle, reserve one delivery
  keyed by child run, persist its status and use a supported continuation
  mechanism on the same thread. Respect the current permission ceiling,
  the initiating grant's lifetime and goal limits. Treat child output as
  data. If a parent turn is running, merge or defer delivery without starting
  a competing turn. Never retry
  uncertain delivery. Surface the result for review when automatic delivery
  is unavailable, stopped or would exceed the allowed budget.
- Group compatible threads by computer, Profile, CLI home, binary and
  effective process configuration. The current `CodexConfig` includes
  startup directory, environment, MCP and skill overrides. Isolate different
  settings until they can be supplied safely per thread. Keep ephemeral
  browser grants isolated and revocable. Never retain one Session's access
  file, approval policy or MCP credentials for another.
- Send each turn with its own sandbox, approval policy, model, effort and
  service tier. On Stop, interrupt the target and its owned work only. On
  release, unsubscribe the idle thread and verify closure before dropping
  its writer guard. Close the app-server only when no threads depend on it.
  If selective unload or isolation cannot be guaranteed, use dedicated
  runtimes for that configuration.

**Exit check.** Two compatible Sessions run concurrently on one fixture
app-server. Interleave approvals, child completion, Stop and idle unload.
The other Session continues uninterrupted. Different Profiles or conflicting
configuration use separate processes. Repeat with an older CLI.

### 6. Release idle writers without breaking Session actions

Implement a single policy in the host, with an injectable monotonic clock.
Start with T3's defaults. These are proposed internal constants.

| Condition | Release rule |
|---|---|
| Resumable, unviewed Session | Check after 2 minutes of genuine inactivity. |
| Viewed Claude or Codex Session | Allow up to 8 minutes total from idle start. Use expiring view signals from visible panes, including split views and connected clients. |
| Runtime with no reliable resume | Allow 30 minutes if such a runtime opts into reuse. Antigravity uses the normal deadlines with a native activity check. |
| Active turn, request, pending delivery, process-dependent task or verified listening child server | Keep alive for as long as that condition holds. Start the idle clock when work settles. |
| Work independently verified to survive release | If retained for convenience, cap that extension at 4 hours. Never apply this cap to work that would die on release. |

Use the [Claude driver](https://github.com/pingdotgg/t3code/blob/42c1d0ab70afe91798bec3dcad610bc96b0a216e/apps/server/src/provider/Drivers/ClaudeDriver.ts)
and [Codex adapter settings](https://github.com/pingdotgg/t3code/blob/42c1d0ab70afe91798bec3dcad610bc96b0a216e/apps/server/src/orchestration-v2/Adapters/CodexAdapterSupport.ts)
as timing references. A view can extend an existing runtime only. Heartbeats,
catalog scans, journal replay, repeated selection and tail reads cannot reset
inactivity. Recheck on wake from sleep. Invalidate old timers on admission.

- Probe for agent-started listening servers on the execution host, off the
  UI thread. Require a verified process relationship and start identity.
  Avoid guessing ownership from a port, path or executable name. Exclude
  Interlinked's own listener, SDK infrastructure and unrelated terminals.
  If ownership is uncertain, report it and retry with backoff. Never kill
  processes by name. Track retained reasons so stuck workers are diagnosable.
- Distinguish an idle owner from active work in [presence](../crates/interlinked/src/presence.rs).
  Send may route to a verified owner. Keep the existing blocker for competing
  writers. Use the shared `turn-locks/` guard through SDK shutdown. Keep
  `AgentHistory::supports` as the sole capability query.
- For Archive, rename, repath, transfer, rewind and external Resume, request
  release of an owned idle writer before the operation. Recheck blockers and
  paths for all affected native Sessions after release. Refuse on busy or
  unknown ownership. A race with Send has one winner. A CLI or TUI that
  cannot request release must still honor the lock and explain the wait.
- Release idle owners before Profile, login, executable or incompatible
  configuration changes. Do not terminate active agents for an optional
  update. Revalidate live permission changes and enforce revocation, including
  the existing fail-safe when Claude cannot leave Full access.

**Exit check.** Advance a fake clock through each deadline. Send exactly
as an idle timer fires. Verify one owner, one prompt and an eventual free
writer. A 5-hour fixture agent survives. A verified listener delays release
until it closes. An unrelated listener has no effect.

### 7. Connect desktop, background service, SSH and phone

| Files under `crates/` | Required behavior |
|---|---|
| `interlinked-host/src/{protocol,main,jobs}.rs`, `interlinked/src/computers/{mod,ssh}.rs` | Negotiate lifecycle support in the catalog and opt in on Start and Follow, like `live_agents`. Default missing fields to the legacy path. Do not send new enum variants to old readers. Preserve frame limits, attachment checks, explicit Stop and follow-only reconnects. |
| `interlinked/src/{background,service,workspace,workers}.rs` | Share discovery between the desktop, launch agent and direct host. Restore the job after a restart without creating a new worker. Preserve atomic saves, Profile isolation, draft promotion, paused queues and the existing desktop/service locks. |
| `interlinked/src/{conversation,compose,state,goal,pr_watch}.rs` | Separate running, background-only, waiting for input, idle and disconnected states. Keep request priority, native destination checks, Snooze behavior and manual Stop. Do not advance queued work, goals or watches on replay or an intermediate result. |
| `interlinked/src/view/{composer,progress,transcript}.rs`, `interlinked/src/{catalog,blocks}.rs` | Reuse the progress row, child disclosures and Activity view. Distinguish parent reply from background counts and outstanding input. Keep idle owners out of the running list. Preserve stable Part keys, scroll position and drafts. |
| `interlinked/src/remote/{bridge,wire,direct,continuity}.rs` | Project the same state and request ownership to T3 clients. Preserve run targeting, command deduplication, attachment handling and Mac-only private answers. Scope request IDs to the owning job, including two workers that both issue request 1. |

Use Return to queue during a foreground turn and preserve the current
steering shortcuts. When only background work remains, a compatible plain
text follow-up with no pending request or queue can reach the same owner.
Use Claude's existing follow-up path. In Codex, start a new turn on the
loaded thread if the prior turn completed. Steering a completed turn is
invalid. Files, skills, fresh context and incompatible settings retain the
existing queue or explicit review behavior. Show unconfirmed sends for review.

Stop must reach the current job and its owned native children even after the
parent replies. Keep group Stop for Related Sessions explicit. A disconnected
observer shows unknown status until it can reconcile. Closing a tab,
snoozing, filtering or switching to a different Session cannot trigger Stop.

**Exit check.** A headless Rune test and phone projection test see the same
pending request during a late child result. Neither a stale click nor replay
can answer a different request. One completion notification is emitted.

## Verification and release

Use temporary fixture homes and stub executables for all three Harnesses.
Never use a real account, production SSH host, real Harness storage or live
launch agent in a test. Keep demo mode offline. Drive the clock and fixture
barriers explicitly. Assert recorded IDs, counts, locks and outcomes.

| Scenario | Required evidence |
|---|---|
| Parent and child finish in either order, two children finish together, one revives | Correct child run and order, no dropped reply, at most one continuation per delivery, no duplicate prompt. |
| Approval arrives before start acknowledgment, is withdrawn or is replayed | Correct owner and mode, no leaked grant or automatic answer. Test Full access next to Read only. |
| Lost acknowledgment, duplicate Start, reconnect during Stop, partial journal line | One submit, one journal owner, bounded recovery, no replay of a control or fallback Session. |
| Desktop → service → desktop, direct host restart, SSH disconnect | Same durable job, worker and native ID. Compare with service off and a genuinely dead worker. |
| Handoff, fork, compact, model change, folder moved, external writer takes over | Native ID retained where required. No duplicate context injection or second writer. Read-only access remains available. |
| Same ID on two computers, Profiles sharing a home, revoked browser grant, changed MCP settings | No cross-routing, duplicated writer, stale access or leaked credentials. |
| Old helper with new desktop, old follower with new helper, upgrade with jobs in flight | Existing journals remain readable, unsupported features stay off, in-flight jobs drain on their original binaries. |
| Repeated send and release cycles | Record process count and follow-up latency against the baseline. Verify bounded event buffers, no stale files holding locks, no surviving fixture processes and no idle worktree guards. |

Run focused checks during development and the repository gates before each
commit. From the repository root, use the following commands.

```sh
cargo test -p interlinked-host --lib
cargo test -p interlinked-host --test stdio
cargo test -p agent-history-lib session_lock
cargo test -p interlinked conversation
cargo test -p interlinked remote::
cargo test -p interlinked computers::
cargo fmt --all
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --all
```

Run the existing desktop-to-helper approval test separately on macOS.
It invokes the freshly built helper with an isolated home and fake Codex.
The filter is important because other ignored tests use real data.

```sh
cargo build -p interlinked-host --bin interlinked-host
INTERLINKED_TEST_HOST="$PWD/target/debug/interlinked-host" \
  cargo test -p interlinked --bin interlinked host_round_trip_with_two_approvals -- --ignored
```

Add a non-ignored, offline test of direct-host recovery. The existing
[`direct.rs`](../crates/interlinked/tests/direct.rs) test is ignored and
requires Tailscale. Running the default suite alone gives no coverage of
that scenario.

Add deterministic light and dark scenes for a waiting parent, late child
approval and reconnect. Register scenes in both `scenes.rs` and
`tests/goldens.rs`. Review changed PNGs on macOS and avoid blanket updates.
Exercise the helper on Linux and Windows with disposable fixtures where
available. State which targets and checks actually ran.

### Rollout and rollback

1. Enable the new path for fixture tests first, then local Claude, dedicated
   Codex, shared Codex, durable workers and negotiated SSH. Gate sharing
   independently so a routing problem can fall back to dedicated workers
   **before** a new job starts.
2. Record lifecycle transitions, reuse counts and release reasons with
   opaque IDs. Exclude prompt text, tool output, paths, credentials and
   approval contents. Compare idle and peak worker counts with the baseline.
3. For rollback, stop new admissions to the affected path, keep following
   existing jobs, drain active workers and release idle ones. Never downgrade
   an active journal, replay a prompt or replace a live worker in place.
4. Update [the README](../README.md), [desktop spec](desktop-spec.md),
   [storage notes](harness-storage.md), [direct host docs](direct-hosts.md)
   and [project map](../AGENTS.md) alongside each behavior change. Record
   the final process ownership and compatibility choices in an ADR.

**Definition of done.** Demonstrate the opening review scenario on Claude
and Codex, including a real process boundary with fake Harnesses, an observer
restart and eventual lock release. Show that an idle follow-up reuses the
process, an expired follow-up resumes the same native Session, and the
unrelated Session sharing a Codex process is unaffected. Report gaps
explicitly if any capability remains unavailable.
