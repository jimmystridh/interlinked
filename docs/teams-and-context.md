# Specialists, team tasks and context

## Work on a task with several agents

Open a saved Session, click the branching icon beside the queue and choose
**Team and specialists**, or use `/team`. You can include a task after the
command. The board belongs to the parent Session. From a team member,
`/team` returns to the same board.

1. Enter a role and instructions. **Choose model** opens the normal picker,
   including the computer’s available Harnesses and reasoning choices.
   Picking a model here leaves the parent alone. **Save specialist** stores
   the role in the current Profile for later use.
2. Select read-only or supervised access. The parent’s permission ceiling
   still applies. Managed MCP starts off. Turning it on permits the same
   Interlinked-managed servers and browser rules as an ordinary turn. The
   Harness's native tools and configuration still follow its own permissions.
3. Enter a task and choose **Add task**. This creates a separate Delegate
   draft with the parent’s Working directory and bounded conversation
   context. You can mix Codex, Claude Code and Antigravity. Adding or opening
   a task sends nothing.
4. To make a task depend on others, select **Wait for** next to each
   prerequisite before adding it. Click **Run ready tasks** to start all
   eligible drafts together. Each uses its own Session and writer guard.
   Tasks share the checkout. Use read-only roles for parallel reviews or
   separate worktrees for conflicting edits.
5. The board shows requests for input, current replies, individual Stop
   controls and results. Click **Open** to inspect a whole Session or send
   it instructions. Use the normal queue and steering controls there.
   **Quote in parent** and **Forward to** append quoted text to a draft.
   If a specialist addresses another task, **Review message to** offers
   the proposed message. Check the recipient and text before sending.
6. Click **Run ready tasks** again to release the next group. A prerequisite
   needs a successful turn and a reply. Stopped, failed or missing tasks
   block their dependents. Review interrupted tasks in their own Sessions.
   Reconnecting or reopening the board never retries a task.

Each task stores its own role snapshot, identity and dependency IDs. Updating
or removing a saved specialist leaves existing tasks alone. Specialists see
the team task titles and the first 4,000 characters of each prerequisite
result. They can propose messages using a final line of the form
`@<task UUID> <message>`. Interlinked never treats an agent’s message as
permission. Native subagents are separate and follow the
[live controls](agent-controls.md) supported by their Harness.

On a paired phone, tap the plan or task count above the message box to see
the current Session's plan, agents and team tasks. Open individual shared
Delegate Sessions to continue them. The specialist editor and board live
in the desktop app.

## Decide what to keep

Open the context pie or type `/context`. The top line uses the latest
reported input when available. The chart estimates tokens in visible messages,
reasoning, tool requests and results, with a separate estimate for enabled
notes on the next turn. It uses roughly four UTF-8 bytes per token. Hidden
instructions, tools, images and prior compactions make this different from
provider billing or remaining space. Use the links to inspect enabled notes
and managed servers.

### Memory and rules

Use `/memory` to browse, edit, disable or remove saved instructions.
`/memory run the local test suite` fills in the form for review. New notes
default to the exact Working directory, including its computer. A Profile
note also applies to other projects and remote computers in that Profile.

Saving a note writes Interlinked settings. Enabled notes go to the selected
Harness with new turns, including queued and phone turns. The Harness may
record them in its transcript. Disabling or removing one stops future
inclusion and leaves existing history intact. Avoid storing secrets.
Use the project editor links to work with existing AGENTS.md, CLAUDE.md
or GEMINI.md files at the Git root. These use normal file conflict checks.
Provider-private memory stores remain under the control of their CLIs.

### Compact or summarize

| Action | Result |
| --- | --- |
| `/compact` on Codex or Claude Code | Ask the native provider to compact the current idle Session in place. |
| `/compact keep test failures` on Claude Code | Pass the focus text to Claude’s native compact command. |
| Focus text on Codex, or `/compact` on Antigravity | Open the summary form. Codex’s compact operation has no focus field. Antigravity’s conversation storage cleanup is unrelated to context size. |
| **Summarize in side chat** or right-click a message and choose **Summarize from here** | Send up to 48 KB of recent message text from that range to a new read-only Session on the chosen Harness. Thinking and tool calls are omitted. |

Review the side chat’s response. **Start a new session with this summary**
creates a related draft with the summary as quoted context, capped at 16,000
characters. Enter a prompt when ready. The original Session and its draft
stay available. Failed compact and summary requests never trigger a replacement
Session or automatic retry.
