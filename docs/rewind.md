# Edit a prompt and rewind

In the Mac app, right-click one of your prompts in an idle session and choose **Edit from here…**. This works for sessions on the Mac and sessions on connected computers.

- **Edit and keep files** opens the prompt as a new, unsent draft in the same folder. Edit it in the composer, check any file references and send when ready.
- **Restore files too…** shows which files would be restored, recreated or removed. Review the list, then choose **Restore files and edit** to apply it and open the draft. The restore takes effect immediately, even if you later discard the draft.

The original session, its later replies and its unsent draft stay accessible. The new draft links back through **Related sessions**. Its first send creates a new native session and passes a bounded excerpt of the messages before the selected prompt. Starting from the first prompt gives the agent a clean slate. File attachments, approvals and queued messages are not replayed. A remote excerpt can only include history available on the Mac.

## When file restore is available

Interlinked records checkpoints for new turns that it runs at the root of a linked Git worktree. The regular checkout and folders shared with other live sessions support **Edit and keep files**. File restore also requires a single harness, an idle session and a recorded prompt that matches the original send. For an SSH session, update the helper before sending turns you may want to rewind.

The checkpoint includes tracked files and untracked files that Git lists, up to 8,192 ordinary files and 32 MiB in total. Ignored untracked files, Git metadata and common credential files such as `.env` and private keys are excluded. Unsupported files or paths, unavailable Git data and oversized worktrees can prevent recording a checkpoint. Treat the checkpoint folder as sensitive since other project files may contain secrets.

Interlinked checks the commit, Git index and file contents across the selected turn and all later checkpoints. It refuses to overwrite intervening edits, changes since preview or a different checkout. **Manual edits made during a turn can be part of that turn’s changes.** Review the file list before confirming. Rewinding cannot undo commits, remote actions, database updates or changes outside the worktree.

## Backups

Each computer stores the latest 20 checkpoints per worktree under `checkpoints/` in its Interlinked profile data directory. Each checkpoint stores the prior contents of changed files. Before restoring, Interlinked saves a separate `backup-*.json` on that computer and reports its path on success. The backup maps worktree-relative paths to file modes and base64-encoded contents. A null value means the path was absent. Backups are retained separately from the 20 checkpoints.

If a write fails, Interlinked attempts to put already changed files back without overwriting concurrent edits. If the SSH connection drops during a restore, check the worktree on the session computer before retrying.
