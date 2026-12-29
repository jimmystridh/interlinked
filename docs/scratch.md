# Scratch Sessions

Use **⌘⇧N** for a fresh Working directory on the selected computer. You can change the shortcut in Settings. In **New Session**, select a computer and Harness, then choose **Scratch** for a private folder or **Scratch here** for the displayed project. The latter follows the ordinary folder checks. Both open a focused draft. No agent starts until you send.

Scratch Sessions use ordinary Codex, Claude Code and Antigravity history, permissions and accounts. The Harness can retain the conversation after cleanup. Use **Keep permanently** to stop automatic archiving and cleanup without changing the Session ID or path. Archived Sessions stay archived until restored.

## Find and recover work

- **Archive → Scratch** narrows the list. Restore brings the Session back to the live list with a fresh idle interval.
- **Settings → Scratch Sessions** or **Manage** in the composer opens storage and scheduling. Select a time to cycle through the presets, including Never. Refresh sizes to inspect workspaces on connected computers. Project folders do not count toward usage.
- **Recreate workspace** makes an empty directory at the original location. The conversation remains intact. It cannot recover deleted files. Restore and send explicitly to continue.
- On the Mac, **Save files** copies the workspace to a new folder under the destination. It refuses links, special files and existing targets. **Move to project** also updates a live Session's Working directory through the normal guarded Harness operation where supported. The original workspace remains as a backup. A failure may leave a partial copy. Check it before retrying.
- **Move files to Trash** requires confirmation and an archived managed Session on this Mac. Restore files from Finder's Trash if necessary. Remote file management stays on the owning computer.

## Lifecycle

The desktop checks once per minute while running and catches up after launch. By default it archives a native Session after 30 minutes without activity. Drafts that have never been sent stay drafts. Pending jobs, questions, queued or saved input, active goals, linked Sessions, open Interlinked terminals and writer guards defer the operation. The archive action uses the same implementation as manual archiving. A disconnected computer is never replaced with local storage.

Each managed workspace lives in the owning Profile's data directory under `scratch/<uuid>/workspace`. A separate versioned marker identifies the allocation. A project Scratch Session never gets a managed directory ID.

After 30 days in Archive, the host rechecks the archived Session ID, Harness, path and writer lock. It refuses a workspace still shared by a live Session. Automatic cleanup removes empty workspaces. When enabled, it also recognizes a standalone Python bytecode cache with matching file names and headers. Other files, repositories, links and ambiguous caches are retained. The ownership marker stays available for recovery. No automatic cleanup recursively deletes a directory.
