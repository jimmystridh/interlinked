# Source control in a session

Click the branch in the footer or right-click a live session and choose **Source control…**. You can also use the command palette or enter `/git`, `/files`, `/worktree` or `/pr` in the composer.

The Mac sends operations to the computer that owns the session. For an SSH session, update `interlinked-host` there and make sure Git is available to the SSH user. Use a trusted repository. Git uses the checkout's configuration, credentials and hooks. These are your own actions, independent of the agent's permissions. Paired phones require a separate [files and Git grant](#on-a-phone).

## Review and commit

- In **Changes**, select a path to see its working tree or staged patch. Use **Edit** to open the file. Stage or unstage individual paths or all changes, enter a commit message and choose **Commit staged**. Refresh if an agent or another window has updated the index.
- **Branches** creates and switches to a branch from the current checkout. Switching to an existing local branch requires a clean working tree. **Push** sets an upstream on the first push. **Pull** fast-forwards only. **Pull and merge** allows a merge commit if the two histories diverge.
- If a merge stops with conflicts, refresh. **Ours** and **Theirs** replace a whole file with the chosen side and stage it. To combine both sides, use **Edit**, save, return to **Changes** and stage the resolved file. Check the staged diff and choose **Commit merge**. For rebase conflicts, Git's “ours” refers to the branch being rebased onto.
- In **History**, select one of the last 100 commits or enter a branch or commit and choose **Compare**. The comparison shows changes from its common ancestor with HEAD to HEAD. The initial comparison branch comes from the remote's default branch when available.

## Edit and discuss code

**Files** searches tracked and untracked paths by name. Open and save existing UTF-8 files up to 512 KiB. Interlinked checks for external edits before replacing a file. Optional autosave waits for a pause in typing. An external edit suspends autosave and opens a comparison. Choose **Load disk version** to discard your edits or **Keep edits unsaved** to continue editing against the new version. Review the diff before saving again. Symlinks and protected paths such as `.git` and `.env` cannot be edited here.

The Files preview renders Markdown, highlights supported code and shows CSV and TSV tables up to 500 rows and 24 columns. PDF previews use PDFKit on the Mac and accept files up to 6 MiB. Browse the first 2,000 files of a ZIP up to 16 MiB and read UTF-8 members up to 512 KiB without extracting them.

Choose **Review lines** or open a diff. Select a line and write feedback, then choose **Add to draft**. This inserts the path, line number, snippet and comment into the current session's composer. Removed lines use the old path and line number. You can add more comments before sending. Review patches are limited to 1 MiB.

## Give a session its own branch

In **New session**, choose a computer, provider and project folder, then **New worktree…**. From an existing session, use **Worktrees**. Accept the generated branch name or replace it. The starting revision defaults to HEAD. **Create worktree and draft** opens a fresh draft on the new branch. Existing sessions stay where they are. Uncommitted changes stay in the original checkout.

Turn on **Clean up on archive** to remove the checkout after the last live session is archived. The branch is kept. Restoring the session checks out the saved branch at its current tip in the original folder. If another checkout is using that branch, free it before restoring.

Cleanup skips modified, untracked and ignored files, changed branches, live sessions, drafts and unfinished Git operations. To retry, open **Worktrees** in a different checkout of the same repository and choose **Remove checkout**. Only worktrees created by Interlinked are eligible. Worktrees and their records live under the owning computer's Interlinked data directory, unless you use the wtm model.

### Use the wtm worktree model

Turn on **Settings → Git worktrees → Use the wtm worktree model** to put new worktrees where `wtm new` would. It applies to **New worktree…**, to cards started in a new worktree and to transfers that bring code along. Existing worktrees stay where they are.

| | Interlinked (default) | wtm |
|---|---|---|
| Folder | `<data_dir>/worktrees/<id>` | `<worktrees root>/<repository>/<branch>`, with `/` in the branch replaced by `-` |
| Starting point when you don't choose one | The current commit | wtm's base branch for the repository, or else the main branch. Uses the last-fetched `origin` copy when there is one |
| Branch name | As entered | As entered, after `<base>-` if wtm's `prefix_branch` is on for the repository and you don't choose a starting point |

- Interlinked reads `~/.config/wtm/config.toml`, or else `~/.config/wtm/config`, on the computer that owns the checkout. Without either file, it uses wtm's default root, `~/code/worktrees`. The wtm command doesn't have to be installed.
- The repository folder is named after the last part of the `origin` URL, or after the main checkout's folder if that gives no name. `wtm ls` and `wtm goto` therefore find these worktrees.
- Interlinked doesn't fetch first. Fetch the base branch yourself if you need its newest commits.
- An existing branch or folder is never reused or replaced. `wtm new` would delete a branch of the same name that isn't checked out.
- Cleanup follows the same rules as above. A worktree you make with wtm is never cleaned up, even in a folder that Interlinked used before.

## Pull requests and CI

On the Mac, open a pull request by number to review its files, mark them viewed, request a reviewer, comment on a diff line, reply to a thread or resolve it. The review panel lists up to 100 files and 50 threads, with up to 20 comments per thread. **Draft review guide** prepares a prompt for the selected agent. Review and send it to generate the guide. Auto-merge uses squash and may merge immediately if GitHub already allows it. Open a merged pull request by number to propose a revert as a draft pull request.

Sign in with `gh auth login --hostname github.com` on the checkout computer. The **Pull requests** tab uses its GitHub CLI and the repository's `origin`, or its only remote if no origin exists. It lists up to 100 open pull requests.

1. Push your branch, choose **New pull request**, check the base branch and enter a title and description. Create a draft or open it for review.
2. Select a pull request to see review feedback, merge status and checks. Watching refreshes the selected pull request every 45 seconds while open. Writing feedback pauses automatic refresh. Use **Diff** to discuss specific lines with your agent.
3. Use **GitHub review** to post a comment, approve or request changes on GitHub. You can mark drafts ready, change the base branch or merge using merge commit, squash or rebase. Confirm the repository and action. The app checks the reviewed head and base again and passes the expected head to GitHub when merging.
4. To stack a change, set the base to the branch below it. **Based on** and **Next** navigate linked requests. To manage a local stack, install the official extension with `gh extension install github/gh-stack` if `gh stack` is missing. **Stack** initializes two or more existing local branches in bottom-to-top order. You can rebase, resolve conflicts and continue or abort. **Publish stack** uses `gh stack submit --auto` to push branches, update bases and create draft PRs. Local stack operations require a single remote named `origin`.

If a network operation times out, check the repository or GitHub before retrying.

## Link a pull request to a Session

Open `/pr`, select a pull request and choose **Link to this session**.
This saves the link without sending anything. The panel’s **Watch checks**
control only refreshes the open view.

Choose **Enable 5 agent wakes** to monitor new comments, reviews, failing
checks and merge conflicts every two minutes. Interlinked groups changes
into one follow-up per poll and stops after five turns or when the PR closes.
It sends a fixed description of the event. The agent must inspect the PR
itself and treat its contents as untrusted.

Automatic turns wait for a live, awake, idle Session in Supervised or Read
only mode with a clear draft and queue. A paused queue, active goal, offline
computer or another client using the Session prevents dispatch. **Activity**
shows linked PRs and retry errors. **Stop waking** keeps the link. **Unlink**
removes it. Enable the Mac background service to keep checking after quitting
while the Mac is awake.

## On a phone

Turn on **Files and Git** for the phone under **Settings → Phones**. It covers
the Mac and computers shared through it.

- Use a Session rooted at the Git checkout. **Files** in the Session menu
  browses and searches tracked and non-ignored files, and edits existing UTF-8
  files up to 512 KiB. Saving checks the file revision, so reload after an
  external change. Protected paths and symlinks are refused.
- **Changes and Git** shows the working tree. Review a file or everything,
  commit the files you select, pull, push, and open a pull request with the
  checkout computer's GitHub login. These actions run as the account on the
  checkout computer, including Git hooks.
- Use the Mac to switch branches, manage worktrees and review pull requests.
