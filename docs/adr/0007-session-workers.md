# Session workers own native connections across jobs

Accepted 28 December 2026. See the [implementation plan](../session-workers-plan.md)
for the baseline, T3 Code references and process-fixture scenarios.

## Decision

An observer, a job and a native Session have different lifetimes. The Rust host
owns the connection. A job spans the parent reply, any compatible follow-ups,
requests, background work and required result delivery. A second ordinary
send after settlement gets another job UUID. The observer can change while
the same job runs. Selecting a Session never invokes the Harness.

A native writer owns the Interlinked turn lock until the query stops or the
thread unloads. The lock is shared across Profiles on the computer. Its key
is deliberately conservative, so matching Harness and Session IDs in distinct
homes can block each other. Only the initiating Profile can take back a parked
connection. Each admission rechecks the destination and compares the effective
configuration, including the canonical home, binary, Working directory, MCP
and hidden skills. Changing incompatible settings resumes the same native ID
after release. Browser grants and compaction use dedicated one-shot connections.
Antigravity continues to use one ACP connection per turn.

### Claude Code

Keep one query per Session with the existing SDK at `bde33f7`. Bind the
approval callback to the active job and use the acknowledged permission mode.
Retain the tracker introduced in `739806b`. Task and run IDs are opaque.
A missing task in a snapshot can still owe a terminal notification and a
parent reply. While the parent is idle, give missing confirmations three
seconds before reporting an uncertain result. An older CLI with no Session
state and no known work gets a short drain. A known running task has no
idle deadline. Only Claude supplies its continuation.

### Codex

The test `late_child_turn_is_absent_from_codex_global_queue` demonstrates
why reading just the root stream and then the global queue fails at
`10be9d6`. The SDK routes turn events away from that queue. The host pins
[codex-sdk-rs 0.2.1](https://github.com/jimmystridh/codex-sdk-rs/blob/v0.2.1/COMPATIBILITY.md#notification-routing)
and registers one observer before admitting work. The SDK delivers child
events and registers approval ownership in wire order on the original reader.
Decisions run asynchronously. The same client exposes process identity,
targeted interruption and typed unsubscription. No other component reads
the CLI's stdout.

Pool compatible app-servers within the host process. Disable sharing for
per-Session MCP configuration and when the CLI cannot acknowledge an
unsubscribe probe. Each thread has its own policy, turn and pending requests.
Unknown and stale requests fail closed. Pending decisions keep their job alive.
Stop interrupts the current parent turn and all known live child turns
concurrently, even during steering. The batch gets 500 ms for acknowledgments.
Shared release requests selective unload of the parent and children together.
If cleanup takes more than another 500 ms, the durable job finishes and the
worker continues cleanup with the native writer lock. After three seconds
without confirmed unload, the host stops admitting new Sessions to that
server. It keeps listening for the original confirmations and retains the
writer until they arrive or the server exits. Stop never kills a peer's server.

A collaboration launch establishes child ownership. A child's terminal event
publishes a result identified by native thread and turn. Display that result
as data. The SDK has no guaranteed idempotent parent continuation for this
case. Do not feed the review back as user instructions or spend another goal
turn. An explicit follow-up after the parent settles starts a fresh turn on
the loaded thread. Bound early-event and per-owner queues protect other
threads. Overflow fails the affected route. Only events actually reported by
the CLI can be tracked.

## Recovery

With Background service off, the Mac owns the local SDK in process. Closing
the process ends that guarantee. With the service enabled, on a direct host,
or on an SSH helper advertising lifecycle support, an independent worker
owns the SDK. It accepts jobs through a private, versioned filesystem mailbox
under the Profile's data root. This works over local disks without opening a
network listener. Unix permissions and the owning account protect the mailbox.
Windows relies on the account's private profile directory and detached CIM
launch. Executable path, build timestamp and launch environment partition
admission. OS locks arbitrate discovery, shutdown and job ownership. A PID or
an old registry entry cannot authorize a send.

Reserve and checkpoint the job before submission. A repeated Start follows
its existing directory. On a lost connection, use Follow with the saved UUID
only. A replay boundary distinguishes historical events from new activity.
Completed or withdrawn approvals cannot become actionable again. A torn last
frame and a released worker lock mean interruption. Preserve the draft for
review and pause automatic delivery. Only the worker can write the journal.
Its terminal event ends that journal permanently. If native work begins later,
the same owner publishes an atomic previous-to-next UUID link and records
a new job without sending input. Presence reconciles links for the matching
computer and saved job. Older followers receive their existing event vocabulary.

Keep the append-only journal and one-day retention while older followers
read by byte offset. Atomic compaction needs a negotiated snapshot and cursor
format first. A long-running job can therefore use substantial disk space.
The [storage notes](../harness-storage.md) describe the privacy boundary.

## Release and rollback

After two minutes idle, or eight with a recent view, recheck the owner
generation and pending work. A view can extend an existing owner only.
A verified descendant listening on TCP defers release. An inconclusive
listener probe is retried. Detection depends on process visibility, a
matching PID and start time, and OS socket tools. A Claude CLI without
a verifiable Session process record cannot provide this extra signal.
A shared server's listening descendant conservatively retains its threads.

Set `INTERLINKED_NO_SHARING=1` for dedicated Codex processes or
`INTERLINKED_NO_REUSE=1` for release after each job. Apply these to new
launches on the execution host. Keep following active jobs on their original
binaries. Drain before removing a build. Never replace an active journal,
retry an uncertain submission or start a replacement Session on failure.
