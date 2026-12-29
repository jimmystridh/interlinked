# Inspect and direct live work

Use `/tasks` or click the count at the right of the chat. The inspector groups active agents and tasks by their parent Session, including work that continues after a reply. In a narrow window it opens over the chat. Click an agent or task to expand its latest activity. Click a group heading to open its parent. A child discovered only through external Session presence opens its parent directly.

When a run accepts messages, enter text under the child and press Return or **Send to agent**. Acknowledgement means the Harness accepted the instruction. A reply still follows the Harness's normal parent and child flow. **Stop** targets only that row. A Stop stays pending until the native terminal event. If the worker can't confirm Stop it offers a manual retry. Neither action answers a pending approval or submits the parent's draft.

## Native controls

| Harness | Live details | Direct message | Individual Stop |
| --- | --- | --- | --- |
| Codex | Published child text and tool activity. Process-backed commands and MCP or dynamic calls appear separately with sampled output. | An owned child with a current turn uses `turn/steer` with that thread and expected turn ID. | `turn/interrupt` for the bound child turn. Calls running inside a turn have no separate interrupt here. |
| Claude Code | Background task progress, published child content associated with the launching tool use, and background shell and workflow lifetimes. | Only active agents advertising `accepts_messages` use `send_task_message`. | `stop_task` for a native task ID. A launch inferred solely from an old tool result has no controls. |
| Antigravity | ACP tool calls during and after a parent reply, including their titles, reported commands, status and text updates. | ACP exposes no independent agent address on this connection. | ACP offers Session cancellation. Individual native calls are inspectable only. |

The controls follow capabilities reported by the running helper. Older helpers can expose fewer controls. The inspector shows active work only. Its bounded excerpts are samples of published activity, so use the Session transcript for completed work. Samples can contain code or command output and travel with the existing job snapshots. No arbitrary task output files are opened.

## Routing and recovery

The native worker issues independent, one-use message and Stop tokens. It checks the owning Session and the current live run before forwarding a command. An accepted message rotates the message token. A missing acknowledgement leaves delivery unconfirmed. No timeout, reconnect or rejection resends input, posts to the parent, answers an approval or opens a replacement Session. The direct message editor is separate from the Session draft and queue and lives in memory for the active run.

The Mac uses the same controls for direct runs, background jobs and SSH helpers. Reattachment follows the existing job and disables controls during replay. A paired phone shows the current plan, agents and team status above its message box. The native inspector and its buttons are Mac controls. [Interlinked-managed tasks](teams-and-context.md) have individual Session controls on all three Harnesses.

Fixture checks cover late child updates after the parent replies, stale controls, repeated delivery attempts, independent approval handling, a reconnect through the stdio helper, an ACP event for another Session, and the headless Mac inspector.

```sh
cargo test -p interlinked-host live_work
cargo test -p interlinked-host individual_stop
cargo test -p interlinked --bin interlinked live_work
cargo test -p interlinked --bin interlinked subagent
```
