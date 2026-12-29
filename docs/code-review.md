# Review code in a Session

Open **Review** in Source control or enter `/review` in a Codex, Claude Code or Antigravity Session. Interlinked uses the Session’s selected model, Profile and Working directory. Git and GitHub requests run on the computer that owns the checkout, including through the SSH helper.

## Choose a snapshot

| Target | What the agent sees |
|---|---|
| Uncommitted changes | The net diff of tracked files against HEAD, combining staged and unstaged changes |
| Staged or Unstaged | Changes in the index or changes since staging, respectively |
| A single file | Select the file in **Changes**, then **Review with agent**. Choose an untracked file explicitly to include its contents. |
| Branch | Enter a base branch, then **Compare** to inspect changes from the merge base to HEAD. |
| Commit | Select a recent commit to compare it with its first parent. |
| Pull request | Open **Choose a pull request**, select the PR, then **Diff** and **Review with agent**. The GitHub adapter checks the expected head and base. |

Inspect the preview for secrets. Interlinked rejects protected file paths such as `.env` and private key files. **Start review** sends the displayed snapshot as a numbered diff in a regular turn. The prompt and reply become part of the native Session transcript. Reviews use model quota. Nothing is posted to GitHub. Select a smaller comparison if the diff exceeds 96 KiB. Binary-only diffs have no reviewable lines. Older SSH helpers need an update to support the combined uncommitted comparison.

## Work through findings

The chip above the prompt opens the latest review. Interlinked orders findings by severity. Select one to see the file, line, explanation and highlighted excerpt from the reviewed snapshot. Removed lines use their original line number. The checkout may have changed since that snapshot. Choose **Show request** in the transcript to inspect the full numbered diff.

**Dismiss** takes a finding out of the fix list. **Reopen** restores it. **Draft fix** prepares one follow-up. **Draft all fixes** includes all open findings. Edit the prompt and choose the permissions for the follow-up before sending. Save any existing draft first. The review never sends fixes automatically.

The latest report and dismissal choices live in the Session’s workspace record. **Clear review** removes that report from Interlinked. **New review** lets you preview a replacement before sending. The native transcript keeps previous turns.

## How it works

The same Session dispatcher handles every Harness, including writer guards, approvals and Stop. The review requests Read only permissions for that turn. It asks for a JSON report with a summary and up to 30 findings. Each finding cites a numbered row of the sent diff. Interlinked derives the file path, line and excerpt from the snapshot. An unrecognized response or a reference outside a changed line produces an incomplete review with the reply available in the conversation.

When Background service retains a job, reopening follows the saved job. A stopped or interrupted review without a recoverable job stays incomplete. Check the conversation before starting a new review. No generated review request is queued for retry.

## Fixture checks

```sh
cargo test -p interlinked --bin interlinked code_review
cargo test -p interlinked-host literal_paths_index_changes_and_atomic_edits_are_checked
cargo test -p interlinked --test goldens -- scenes_match_their_goldens::code_review --exact
```
