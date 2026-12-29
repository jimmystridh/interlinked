# Developing and debugging Session workers

Start with the computer that owns the Working directory. A phone using a Mac
share and a phone paired directly to a Linux host can show the same Session
through different paths. Identify the execution host, Profile and Harness
before looking at a process or log.

[ADR 0007](adr/0007-session-workers.md) explains ownership and recovery.
[Agent controls](agent-controls.md) lists the operations each Harness can
actually perform. The [original plan](session-workers-plan.md) describes the
starting point at `739806b`.

## Trace one send

For a fixture reproduction, record the following values at each transition.
Use synthetic IDs in bug reports. Keep prompts, tool output, account paths,
approval payloads and credentials out of diagnostics.

| Question | Evidence | Where to look |
|---|---|---|
| Which conversation did the user select? | Computer, Profile, Harness, native Session ID and Working directory. After a Harness switch, check which native Session backs the Logical Session. | [Conversation dispatch and rejoin](../crates/interlinked/src/conversation.rs), [handoff](../crates/interlinked/src/handoff.rs) |
| Who owns the job? | Background service off runs locally in the Mac app. A durable launch saves a job UUID before submission. Check the SSH helper’s advertised capabilities for remote work. | [Mac launcher](../crates/interlinked/src/background.rs), [SSH transport](../crates/interlinked/src/computers/ssh.rs), [worker admission](../crates/interlinked-host/src/jobs/broker.rs) |
| Can this process be reused? | Compare the worker configuration fingerprint and native writer guard. Check for a one-job browser grant, compaction, changed settings or an expired owner. | [Claim, execute, park and sweep](../crates/interlinked-host/src/runner/session.rs) |
| Did the parent reply? | `Update::Settled` marks a foreground reply. Check pending requests, tasks and owed results before concluding that the job finished. | [Activity snapshots](../crates/interlinked-host/src/runner/activity.rs), [Harness adapters](../crates/interlinked-host/src/runner.rs) |
| What did the observer receive? | Match job UUID and sequence, then check replay state and the composer generation. Verify both the live preview and the Harness transcript after persistence. | [Journal and follow](../crates/interlinked-host/src/jobs.rs), [desktop updates](../crates/interlinked/src/conversation.rs), [phone projection](../crates/interlinked/src/remote/) |

Use job and runtime identity to distinguish outcomes within one native Session.

| Action | Expected evidence |
|---|---|
| Reconnect to an unfinished job | Same job UUID. Follow only. Zero new prompt writes. |
| Send a compatible follow-up while the parent waits for children | Same job and runtime, one explicit new instruction. |
| Send after the job ends, before idle release | New job, same runtime if compatible. The native writer stays held. |
| Receive spontaneous native output after parking | A previous-to-next job link, same runtime, zero new prompt writes. |
| Send after idle release | New job and runtime, resume the original native ID. No fallback to Session creation. |

A process ID alone cannot distinguish these cases. Codex can share a process
across threads. A worker can also survive an app upgrade. See the
[storage layout](harness-storage.md) for owner records and journals. Inspect
only fixture records during development. Never delete locks, edit journals
or resubmit an uncertain prompt to recover a Session.

## Reproduce the failure first

From the repository root on macOS, use the [fake CLIs](../crates/interlinked-host/tests/fixtures/).
Use a fixture barrier to control ordering. For example, the Antigravity
fixture waits for a file named `complete` after sending `end_turn`. The test
creates it only after observing the waiting task. This exposes premature
process shutdown without relying on a slow model or a timing guess.

| Symptom | First check | Test filter |
|---|---|---|
| Mismatched Codex turn or approval on the wrong prompt | Deliver an old item and approval before the new `turn/start` response. Only the acknowledged turn may receive the early output and valid approval, even with Full Access. | `shared_codex_scopes_early_approvals_stop_and_unload_by_thread` |
| Claude review disappears after a follow-up | Keep the query and task tracker alive. A missing task snapshot can still be followed by a terminal notification. | `late_child_after_idle_parent_delivers_one_result_without_another_prompt` |
| Antigravity reports a server restart | Check when ACP stdin closed. Exercise an unfinished tool at parent reply, an idle wake, a follow-up and cancellation. | `antigravity_` |
| Fast sends launch a fresh process | Count fixture launches and prompt writes separately. Advance the sweep clock and check guard release before the next resume. | `in_process_idle_deadlines` |
| A suggestion appears in another draft | Check the suggestion UUID and invalidation on edit. Luna uses a separate ephemeral CLI with a bounded excerpt. Accepting a suggestion fills a draft. | `suggestion_` in the desktop binary |

Run the first four filters against the host library. Check that the selected
test actually runs. Several fake process tests are Unix-only. The last three
commands cover transport, saved-job recovery and the desktop suggestion path.

```sh
cargo test --locked -p interlinked-host --lib shared_codex_scopes_early_approvals_stop_and_unload_by_thread
cargo test --locked -p interlinked-host --lib late_child_after_idle_parent_delivers_one_result_without_another_prompt
cargo test --locked -p interlinked-host --lib antigravity_
cargo test --locked -p interlinked-host --lib in_process_idle_deadlines -- --nocapture
cargo test --locked -p interlinked-host --test stdio
cargo test --locked -p interlinked --test direct offline_direct_host_and_service_follow_the_same_saved_job_after_restart
cargo test --locked -p interlinked --bin interlinked suggestion_
```

For changes to the protocol, cover both a current and an older helper.
Keep controls optional when the helper cannot advertise them. A replayed
request must never become actionable after withdrawal. The [README development
checks](../README.md#development) include the compiled helper and phone
fixtures. Run only the named opt-in checks. The full ignored suite includes
tests that access real history.

## Verify the build that will run

1. Record the branch, revision, working tree and SDK pins in
   [the host manifest](../crates/interlinked-host/Cargo.toml) and
   [lockfile](../Cargo.lock). If another developer is changing the checkout,
   use a consistent source snapshot including intended untracked files.
   Separate Cargo target directories isolate artifacts but still read any
   changes to shared source files.
2. Run the [repository gates](../AGENTS.md#commands). Review changed desktop
   goldens in both themes. A fixture test proves protocol behavior for the
   events it emits. Record live CLI, physical phone and native OS checks
   separately.
3. Build the Mac bundle and both remote binaries from the same source.
   [CI](../.github/workflows/ci.yml) builds the SSH helper `interlinked-host`
   with the release profile and the direct service `interlinked` with the
   service profile. On Windows both have the `.exe` suffix. Updating only
   the helper leaves direct phone connections on the old service.
4. Check for active jobs before replacing binaries. Preserve the previous
   build for rollback. On Mac, verify the signature and compare the installed
   executable with the signed bundle. Confirm the background service is
   running if enabled. Verify active worker identities across the restart.
   Test new behavior with a new fixture worker.
5. On each [direct host](direct-hosts.md), verify the installed hashes and
   the running service path after restart. Check SSH and direct pairing
   separately. Report an offline computer as pending even when its archive
   passed checksum verification.
