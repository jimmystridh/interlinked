# Planning a change

Open **Plan** in the Session tools or type `/plan` to see the current proposal
and checklist. **Use Plan mode** applies to the next draft. Alternatively,
`/plan improve the retry policy` leaves the topic ready in the composer.
Review the prompt and send it. The draft keeps its Plan flag in the queue or
draft buffer, and needs its own turn. An active implementation cannot be
steered into Plan mode.

Interlinked asks the Harness for a proposal with numbered steps. The turn
uses read-only permissions, keeping the Session’s usual permission selection
for subsequent turns. The Plan row opens the proposal and its checklist.
Click a step’s status to mark it done or reopen it. The next native snapshot
can replace manual progress. **Revise** prepares a read-only draft with the
proposal and room for feedback. **Implement** prepares an ordinary draft
under the Session’s existing permissions. Both actions wait for your send.
If a draft already exists, save it before preparing another one. **Dismiss
plan** clears the local projection, leaving the Harness transcript alone.

## Native sources and fallbacks

- Codex receives `turn/start.collaborationMode` with the selected model or
  the effective model reported when the thread opened. Later turns send
  `default` to leave Plan mode on the same thread. If the server supplies
  no model and none was selected, the read-only sandbox and prompt still
  apply. The adapter handles `turn/plan/updated` and completed plan items.
- Claude Code uses its native Plan permission mode. Interlinked captures
  `ExitPlanMode` proposals, declines the transition and asks Claude to show
  the plan. It also reads `TodoWrite` and pairs root `TaskCreate`,
  `TaskUpdate` and `TaskList` calls with successful tool results. The
  Harness controls which operations it allows during planning, including
  its own plan files.
- Antigravity uses the ACP `plan` mode and structured `session/update`
  plan entries. Interlinked denies permission requests in this mode.
- If an explicit Plan turn provides no native proposal, its first successful
  foreground reply supplies the proposal. A numbered list, bullets and
  Markdown checkboxes supply steps. Ordinary replies do not trigger parsing.
  At most 64 steps of 512 characters each and 32,768 proposal characters
  are stored in the workspace record. Check the original reply for longer
plans. The checklist records progress without scheduling further turns.

Plan updates travel through the worker journal and SSH helper. Use a matching
updated helper on each computer. A paired phone can select **Plan** through
`thread.interaction-mode.set` or thread creation. Its setting persists until
the phone turns **Plan** off. Each queued message retains its original choice.
The phone setting is separate from the Mac draft. Proposals and checklists
appear above the phone's message box. The desktop supplies the explicit Revise and Implement actions.

## Choosing an approach

Use `/ask which platform should we target?` in any Harness to prepare a
read-only prompt for one question and two to eight options. Send the prompt,
then open **Review options** in the composer. Single-choice questions keep
one selection. Multiple-choice questions let you toggle several. **Prepare
reply** moves any existing draft into saved drafts and puts an editable answer
in the composer. You can also dismiss the question. Neither action sends text
or responds to a permission request. If the Harness returns prose or malformed
JSON, the answer stays in the conversation and you can reply normally.

This workflow is separate from the live native question and approval APIs.
Only an explicit question draft enables the structured response parser. The
model cannot preselect answers. Choices persist in the Session workspace.

## Fixture checks

Run `cargo test -p interlinked-host -p interlinked --lib --bins plan` and
`cargo test -p interlinked --bin interlinked portable_question`. These checks
use local fake CLIs and a demo workspace.
