<h1 align="center">
  <img src="docs/images/logo.svg" width="100%" alt="Within Cells Interlinked">
</h1>

Start a Codex, Claude Code or Antigravity session on your Mac or pick an existing one
and send the next message in its recorded working directory. You can switch projects while it works, see tool calls,
review requests and stop a turn. Change models or hand the conversation to
another agent without leaving the session. You can also [work on Windows and Linux computers](#work-on-windows-and-linux-computers) from your Mac or [phone](#use-interlinked-on-your-phone).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/screenshot-dark.png">
    <img src="docs/images/screenshot-light.png" alt="Interlinked showing a Codex session and its message composer" width="100%">
  </picture>
</p>

## Run

Use stable Rust on macOS. The first build downloads the pinned
libghostty-vt framework and verifies its checksum. Install and sign in
to the CLI for each agent you use. Open the project in a terminal and run either command.

```sh
cargo run -- --demo     # Temporary sessions and an offline example reply
cargo run               # Your local sessions
```

For a Finder app, [set up local signing](docs/local-signing.md) once per Mac, then build it.

```sh
crates/interlinked/local-signing.sh --setup
crates/interlinked/bundle.sh
open "target/release/bundle/Interlinked.app"
```

Choose **Interlinked → Check for Updates…** in a signed release. You can
[use a local checkout or a signed release feed](docs/local-signing.md#checking-for-updates).
To [prepare a local test release](docs/local-signing.md#prepare-a-local-test-release),
advance the configured checkout’s local `main` to the tested commit. The app
asks before compiling and installs on quit.

For a development bundle, use `crates/interlinked/bundle.sh --debug`.
It writes to `target/debug/bundle/`. The development profile omits debug
symbols and incremental artifacts to keep Rune builds smaller.

### Upgrading from Meta Harness

Open **Interlinked.app** after quitting the previous version. Interlinked
reuses existing `meta-harness` settings and data directories in place, including
profiles, drafts, saved computers and paired phones. New installs use
`~/.config/interlinked` and `~/.local/share/interlinked`. If both names exist
under the same XDG root, the `interlinked` directory takes precedence.
macOS may ask for permissions again under the new bundle identifier.

The SSH helper is now called `interlinked-host` (`interlinked-host.exe` on
Windows). [Install the matching helper](#set-up-each-computer-once) on any
computer running the previous version before reconnecting.

## Start a session

Press **Control–Option–Space** from any Mac app while Interlinked is running.
Type a prompt and press **Return** to send it in a fresh local
[Scratch Session](docs/scratch.md). **Shift–Return** inserts a line break.
**Escape** hides the panel and keeps the unsent draft in memory.
Optionally choose a model, effort or project folder before sending. A folder
starts a regular Session there. Change or disable **Quick prompt (global)**
in Keyboard shortcuts.

Press **⌘N** or click **+** beside Search. Choose a working folder and agent.
On **This Mac**, click **Choose folder…** to browse for a directory in macOS.
Choose **Use existing project…** to search projects on the selected computer
by name or path. The path stays editable so you can add a subfolder.
An inline notice identifies missing folders. **Create** or **Enter** creates
the folder and any missing parents on that computer, then opens the draft.
The new row is a local draft until you send the first message. To use a
particular model for new sessions in this project, select it in the composer,
then open the picker again and choose **Manage**. This saves the model,
agent, effort and service tier together. **Reset** returns to the last used
model. **Manage** also lets you reorder, rename, hide and restore models.

Open **Settings → Accounts and usage** or press **⌃⌘P** to check each CLI,
its current account and any usage limits and reset times it reports.
**Sign in** and **Update CLI** open your terminal. Finish there and click
**Refresh**. A profile can select a different Codex home, Claude configuration
folder or both. Unselected folders keep the usual login. Finish or stop
running turns before switching. Forgetting a profile removes its entry from
the list and leaves its local data and CLI login intact.

## Capture an idea

Press **Control–Option–I** from any Mac app while Interlinked is running, pick
a Board, type the idea and press **Return**. It lands at the top of the Board’s
backlog. Inside Interlinked, **⌥⌘I** or the light bulb beside **Boards** opens
the same thing as a dialog. **Shift–Return** inserts a line break. Change or
disable **Capture idea (global)** in Keyboard shortcuts.

On a Board, press **n** and type in the backlog’s idea field. **Return** adds
the idea and opens its card with the cursor in the notes. **⌘Return** adds it
and keeps the field ready for the next one. In the open card, **Return** in the
notes starts a new line and **⌘Return** closes the card.

You don’t need to write a title. A single short line becomes the title. So does
a short first line followed by an empty line. Anything longer is kept whole in
the card’s notes, and a small model writes the title a few seconds later. To
have a title written for an existing card, click the sparkle in its title field
or right-click the card. The model is the one chosen under
**Settings → Suggestions and card titles**.

## Continue a session

On the Mac, click the folder beside search to filter by project. Search by
folder, path or computer. Enter several words in any order to narrow the list.
Use ↑, ↓ and Return to choose, or Escape to cancel. The × in the search
field clears your typing. **All projects** removes the filter. Click the star beside
a project in either picker or beside the active sidebar filter to favorite it.
Matching favorites appear first in both **Filter by project** and **New session**
even while searching. Click the gold star to remove a favorite. Interlinked
remembers favorites across launches.

Use **Session group → New group…** on a session to name a group. Drag a row
by its grip to change its position or move it into a group. Click a group
heading to collapse it. Its **•••** menu can star, unstar, snooze, wake or
ungroup its sessions. Paired phones share your stars.

1. Select a row or use **⌘K** to find a session by title, project, message,
   ID, remote operating system or SSH destination.
2. Click the message box or press **Return** to focus it. **Shift-Return**
   inserts a line break. Press **Return** or click the arrow button to send.
   In an empty box, press **↑** to recall your last prompt. Keep pressing
   **↑** for older prompts in this session or **↓** to go forward. You can
   edit a recalled prompt before sending it again.
3. Review any tool requests, then **Allow once** or **Decline**. **Stop**
   interrupts the running turn. You can switch to another session and come
   back. Drafts and queued messages are saved locally.

Codex can also ask questions or request permissions for the turn or session.
File approvals include the proposed diff when Codex supplies one.
Session grants last at most as long as the current Codex runtime. MCP requests
with no fields, such as a Computer Use permission request, show **Confirm** and
**Decline** on the Mac and paired phones. Confirming sends an empty object to
the requesting server. Forms with fields still take a JSON object matching the
displayed schema. For a URL request, review and visit the address yourself
before confirming. Withdrawn requests disappear automatically.

### Sessions open elsewhere

The sidebar and **Activity** show which harness owns a session. **Idle**
means the other window still holds the session. **Working** means a turn is
underway or the harness is still writing. **Needs input** means the other
window is waiting for you. When the exact state is unknown, the row says
**Open**. A lock above the editor keeps your draft safe and disables Send.

- **Attach** opens the existing runtime in the integrated terminal on this
  Mac. It appears for sessions loaded on the local Codex app server and
  Claude Code background sessions with a live process record. Interlinked
  checks again before connecting. For other windows, finish or close the
  session in its owner. Antigravity can stay busy for 30 seconds after a write.
- **Notify when free** follows the session while you work on another tab.
  After two clear checks, Interlinked shows an alert. Enable **Mac notifications**
  in **Activity** for desktop alerts. Watches last until release, cancellation,
  disconnection or app exit. Send the draft yourself or resume the paused queue.
- Interlinked checks this Mac every two seconds and connected computers every
  ten seconds. Update the SSH helper on Windows and Linux for automatic status
  and alerts. Older helpers still support manual **Refresh**.

When sending fails, check the error and transcript before retrying. If the editor is occupied or more
messages are queued, the failed prompt goes to the front of the paused
queue. Otherwise it returns to the editor.

If Interlinked or a session worker quits or crashes during a turn, the session
shows **Interrupted** in the sidebar and asks **Resume session?** above the
composer. **Resume** sends `resume` ahead of the queue, which continues once
that turn completes. **Dismiss** withdraws the offer and leaves the queue
paused. Press **⌘⌥A** to step through the sessions that need you. Nothing is
sent until you choose. A prompt the agent never received returns to the editor
or the front of the queue.

To change the working directory of an idle, unlinked Claude Code or Codex
session on this Mac, click the folder in the footer or choose **⋯ → Move to
directory…**. You can also press **⌥⌘L**. Click **Choose…**
or type an existing folder such as `~/code/project`, then click **Change
directory**. This works even if the old folder is gone. The next message
uses the same session ID and history in the new folder. Project files stay
where they are. Already open terminal tabs keep their current directories.

The composer is available for live Codex, Antigravity and Claude Code sessions, including
ordinary Claude Code sessions listed in the Claude desktop app. Cowork,
Droid and OpenCode keep their existing browsing and supported
actions. **R** still opens a supported session in a terminal. **T** copies
a conversation to a different harness with a new ID.

### Archive Claude Code sessions

**Archive** and **Restore from archive** keep Claude Code transcripts in
their project folders. Interlinked uses Claude’s native `archived.json`
marker for terminal sessions. Where the `claude --resume` picker shows
**Ctrl+E**, use it to archive or restore a session and **Ctrl+S** to show
or hide archived sessions. Claude’s [transcript retention rules](https://code.claude.com/docs/en/sessions#archive-a-session)
still apply.

Sessions in Claude desktop’s Code tab use its own archive records. Quit
Claude desktop before changing those records from Interlinked. Cowork
stays read-only.

Run `ah migrate-claude-archives` to preview terminal and Code-tab sessions
in the old `~/.claude/projects-archive/` folder. Close the affected sessions
and quit Claude desktop if the preview includes Code-tab sessions. Then run
`ah migrate-claude-archives --apply` to back up the originals and return
the transcripts to their projects with the native archive state set.
Migrated sessions drop out of the next preview.

If a project already has a transcript with the same ID, migration stops.
To join a verified continuation or a file containing only session metadata
to the archive, add `--join-continuations` to both the preview and apply
commands. Other conflicts still block migration.

### Edit an earlier prompt

Right-click one of your prompts and choose **Edit from here…**. Interlinked
opens a new draft with the earlier context and keeps the original session.
In an isolated linked Git worktree you can also preview and restore files
from an eligible checkpoint. See [rewind and file recovery](docs/rewind.md).

## Source control

Click the branch in the footer, choose **Source control…** from a session's
menu, or type `/git`. Review changes, stage files, commit and sync branches
on the session computer. Use `/files` to edit and comment on code, `/worktree`
to isolate a new session and `/pr` to review pull requests and watch CI.
**New session → New worktree…** starts a draft on its own branch. If you manage
worktrees with `wtm`, turn on **Settings → Git worktrees** to
[use its folders and base branches](docs/source-control.md#use-the-wtm-worktree-model).
**New session → New lab project…** names a new project and has your
[`lab`](https://github.com/jimmystridh/lab) command create its dated folder.
The button appears when `lab` is installed on this Mac.
See [source control](docs/source-control.md) for cleanup, conflict resolution,
stacked pull requests and GitHub CLI setup.

To receive feedback after closing the PR panel, choose **Link to this session**
on a pull request. **Enable 5 agent wakes** lets Interlinked start up to five
turns in that session for new feedback, failing checks and merge conflicts.
Check or stop these links in **Activity**.

## Preview a website

Open **Session browser** from the command palette or type
`/browser localhost:3000`. Click a localhost link in a transcript to open
it in an isolated WebKit window. **⌘-click** a web link in the transcript
or the Session browser to open it in your Mac’s default browser.

Remote localhost links still reach the selected session’s computer over SSH.
Keep Interlinked running while you use the link. For the default browser,
the tunnel closes when the computer disconnects or one hour after the last
⌘-click for that computer and port. ⌘-click again to reconnect.

- **+ Tab** opens another tab for the same session. Use the size menu to
  check phone and tablet widths. **Profile…** on macOS 14 or later opens
  a persistent browser profile. SSH previews always use private storage.
- On an HTTPS site, **Import cookies…** accepts a Netscape cookies.txt
  export up to 2 MiB. It imports cookies matching the current host. Protect
  the export like a password and remove it when finished.
- For a phone with **Terminal** turned on, choose **Share to phone…** on the
  Mac. On the phone, open **Shared browser tabs** in the session menu to
  watch the tab. Signed-in content is visible. This view is read-only.
  Choose **Stop sharing** to end it. Leaving the site or closing the tab
  ends it too.

- **Pick** selects an element, **Annotate** marks a region and **Capture**
  takes a screenshot. Add a note and review the attachment in the draft.
- **Record** captures a silent animated GIF of up to 15 seconds and 8 MiB.
  Stop the recording to add it to the draft.
- **Allow agent…** shares the current site with the session on the next
  turn that allows tools. The agent can inspect, click, type, scroll,
  navigate within that origin and take screenshots. Keep sensitive data
  out of view. **Take control** or close the window to end access.

## Use the integrated terminal

Press **⌘J** or click the terminal icon to start a login shell in the
selected session's working directory. Use **+** for another shell, **Next**
to cycle through open tabs, and the top edge to resize. **Hide** keeps the
shell running. **×** ends the shell. Close running tabs before changing
profiles. Scroll with the trackpad and use **⌘V** to paste. The terminal asks
before pasting multiple lines or control characters.

Shell commands run as your Mac user, independently of agent permissions.
Choose an SSH session to run a shell on that computer. The demo shows sample output only.
**⌘R** still resumes a session in the configured external terminal.

## Work in two sessions

Press **⌘\\** or click the split icon in the header to open a second
session beside the first. Select a different row to replace the focused
pane. Click a pane's title or press **⇧⌘J** to move the shared composer,
find bar and session actions to that pane. Both transcripts follow new
messages. Each session keeps its own draft and pending approvals.

Drag the divider to resize. Use **⇧⌘\\** for stacked panes or click the
layout icon in the focused pane. Repeat the active layout shortcut to keep
only the focused pane. Closing a pane leaves its running turn alone.

## Manage MCP servers

With a remote session open, use **Settings → MCP servers → Remote** to
copy a global server to that project. Copies start disabled. Check the
command and variables on the destination before enabling it. For OAuth,
sign in using the provider CLI in the integrated terminal. The selected
computer keeps its own credentials.

Open **Settings → MCP servers → Add server**. Choose a local command or an
HTTP endpoint, then select one or all harnesses. **Current folder**
matches the selected session's exact working directory. A more specific
entry with the same name overrides an all-folders entry, even when disabled.

- Enter a command such as `my-server --root "Project files"`. Quotes group
  arguments. The command runs directly, without shell expansion.
- Use names of environment variables available to the app for stdio
  variables or an HTTP bearer token. Keep secrets out of the URL and
  arguments, which are saved as plain text.
- **Edit**, **Disable** and **Remove** affect the next turn. Only add
  servers you trust. Local commands run with your account's access.

This list belongs to the active Interlinked profile. It supplements the
configuration that each CLI loads on its own. Manage those entries in
their original CLI. These settings apply to Mac sessions started from a phone.

Choose **From CLIs** to see servers configured by the session’s host,
or **Project skills** to hide or enable skills for that folder. For
[OAuth sign-in](docs/interactive-tools.md), use the matching CLI on the
computer that owns the session.

## Work on Windows and Linux computers

Interlinked on your Mac can start and resume sessions on another computer
over SSH. Your paired phones can reach them through the Mac. You can
also [pair your phone directly with each computer](docs/direct-hosts.md)
to work while the Mac sleeps.
The host runs the agent in its own project folder with its own CLI login and
MCP configuration. You don't need a second checkout on the Mac.

### Set up each computer once

1. Connect the computers to Tailscale. On Windows, enable
   [OpenSSH Server](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_install_firstuse)
   and set up SSH key access. On Linux, use OpenSSH or
   [Tailscale SSH](https://tailscale.com/kb/1193/tailscale-ssh).
   Restrict SSH access to the intended users and devices on your tailnet.
   The helper runs on demand over SSH and opens no listening port.
2. As the account you will SSH into, install and sign in to Codex, Claude Code
   or Antigravity. Check that the CLI works from that account's SSH shell.
3. Download the matching artifact from a successful
   [Interlinked workflow run](https://github.com/jimmystridh/interlinked/actions/workflows/ci.yml).
   Use the same run as the Mac app. Extract the archive on the computer.

   - **Windows x64** — `interlinked-host-windows-x86_64`. Put
     `interlinked-host.exe` in a folder on that user's PATH.
   - **Linux x86_64** — `interlinked-host-linux-x86_64`. The helper links
     musl statically so it works across different glibc versions. To install
     it in a directory on your SSH PATH, run
     `install -Dm755 interlinked-host "$HOME/.local/bin/interlinked-host"`.
   - **From source** — with Rust installed, run
     `cargo build --locked --release -p interlinked-host` from the workspace
     root and copy the executable from `target/release/` to your SSH PATH.

4. In Terminal on the Mac, use the actual SSH username and Tailscale name.
   Confirm the host key fingerprint with the computer's owner on first use.
   The second command should print the helper version without prompting.

   ```sh
   ssh sam@office-pc
   # Exit the remote shell, then run this on the Mac
   ssh -T -o BatchMode=yes -o StrictHostKeyChecking=yes sam@office-pc interlinked-host --version
   ```

   If the second command fails, check the noninteractive PATH, SSH key
   access and any Tailscale authorization prompts. For a different port,
   username or identity file, use a host alias in
   [`~/.ssh/config`](https://man.openbsd.org/ssh_config). The app uses the
   system SSH client with strict host key checks and forwarding disabled.

### Start or continue work

Open **Settings → Computers** or type **/computers**. Use **Browse Tailscale**
to pick a name or IPv4 address, or type an SSH alias or `sam@office-pc`.
Check the username and click **Connect**. The app remembers successful
connections in this profile and reconnects at launch.

- Open a project such as **office-pc · billing** to continue an existing
  session. The model picker uses that computer's CLI. To start fresh, choose
  **New session** or press **⌘N**, select the computer, and enter an existing
  absolute folder such as `C:\Users\Sam\code\billing` or `/home/sam/code/billing`.
  Sending the first message creates the native session.
- To allow paired phones to read and run sessions on that computer,
  including responding to approvals, select **Share with phones**. Sharing is
  off by default. Tap the checked option to revoke it. **Disconnect** also
  stops automatic reconnection. **Forget** removes the saved destination.
- Click the monitor icon beside **Search sessions** to see connection status
  and active session counts. Choose **This Mac**, **Windows** or **Linux** to
  filter the list and search. Choose **All computers** to clear the filter.
  Open transcripts refresh every few seconds. The session list refreshes
  about once a minute and after a turn.
- **Terminal** opens an SSH shell in the selected session's working directory
  using the integrated Ghostty terminal. Windows uses PowerShell. A shell
  ends when its connection closes.
- You can attach up to 16 files totaling 32 MiB per turn, paste images, start
  a side chat, fork, compact, archive or restore. Attachments are copied to
  a private turn folder on the host and removed on completion. Use skills
  installed on the host. The model picker shows the host's available agents.
  Switching harnesses keeps all linked native sessions together on that computer.
- Phones reach shared computers through the Mac, so it must be
  awake, signed in and connected to Tailscale. Turn on **Activity → Background
  service** for access after quitting Interlinked. If the desktop is open,
  keep its live session list selected.

### Copy or move a session between computers

In Interlinked on your Mac, right-click an idle Codex or Claude Code session
and choose **Copy to computer…** or **Move to computer…**. You can also use
the session’s **⋯** menu. Update the helper on each remote computer first.

1. Choose **This Mac** or a connected computer with the same agent installed.
   You can transfer directly between Windows and Linux through the Mac.
2. Check the **Working directory** on the destination. Interlinked suggests
   a folder if exactly one known project folder matches by name. Pick a
   recent folder, choose **Home** or **Browse…** to navigate, or enter an
   absolute path. The destination folder must already exist.
3. To take your code with you, turn on **Include Git commits and local
   changes**. Pick a checkout of the same repository on the other computer.
   Interlinked creates a new worktree there with the source commit, staged
   and unstaged edits and non-ignored new files. It leaves the existing
   checkouts in place. Check your changes for secrets before you transfer.
4. Choose **Copy session** to keep both sessions live. **Move session**
   verifies the new copy and archives the original if it is still idle
   and unchanged. Restore the original from **Archived** if needed.

Each copy gets a new native ID and keeps the conversation and tool history.
Linked Codex and Claude Code sessions travel together. The destination
computer receives the full transcript, including any sensitive tool output.
Only transfer to a computer you trust. Without the Git option, the transfer
uses the destination folder as it stands. Child sessions, drafts, labels
and account settings stay on the original computer. Code transfers need
a common Git commit and are limited to 256 MiB compressed. Resolve conflicts
first. Projects with submodules require a session-only transfer.
If the connection drops, check
both session lists before retrying.

### Reconnecting

When a computer becomes unreachable, Interlinked hides its sessions on
the Mac and on phones. The monitor menu still shows the computer’s
status. Interlinked retries automatically and restores the session list
and saved drafts when the computer reconnects.

### Working while a review runs

Ask Claude Code or Codex for a background review. You can switch Sessions
after the first reply. The progress row shows outstanding work and gives
requests priority. With an empty queue, compatible settings and no pending
request, Return sends a plain-text follow-up to the live Session. Claude
delivers its own reply. Codex child results appear as **Background review**
on the Mac and paired phones. Interlinked never sends review text as a prompt.

On the Mac, click the agent count in the top-right toolbar to open
the [live work inspector](docs/agent-controls.md) on the right. Drag the divider to resize the panel. In a
narrow window the list floats over the chat. Agents are grouped by parent
Session, including Sessions hidden by a filter. Click a group to open its
parent or expand a row for activity, messages and controls. Type `/tasks`
to check active work. The count disappears when the last task finishes.

Click **Stop** beside a Codex or Claude Code agent to stop just that run.
The parent and other agents can keep working. **Stopping…** stays visible
until the Harness confirms the outcome. If Stop is unconfirmed, check the
agent before clicking **Retry**. Interlinked never retries a stop automatically.
Agents detected only through activity, jobs started by older workers and
agents without a live native target have no Stop button. The composer's
**Stop** still applies to the whole turn.

Enable **Background service** before starting work to keep local jobs alive
across a Mac app restart. Without it, local workers live in the app, and
quitting interrupts their turns. SSH jobs
and direct hosts run on the owning computer. After work settles, the connection
normally stays ready for two minutes, or up to eight while viewed. A later
prompt resumes the same native Session. Session actions request idle release.

Each durable job has its own ID and journal. Reconnecting
follows that worker and recovers pending approvals without resending the
prompt. A reboot of the computer running the agent can interrupt the turn.
Review the transcript before retrying in that case. The helper keeps a
private event log in the profile's `turns` directory for recovery. Completed
logs over a day old are removed when another worker starts. On Windows,
the helper uses the local Windows process provider through PowerShell so
the worker can outlive an OpenSSH connection.

Update `interlinked-host` on each computer to see grouped commands, reads and
searches on the Mac and phones. Expand a group to see the individual
steps. Open a command to read its input, output, exit code and duration
when recorded by the agent. The Mac fetches remote output and large patches
when you expand them. Open a file change to see its diff and line counts,
or open a subagent to read its linked session when available. Older helpers
may show only summaries or plain text.

Remote transcripts show recent messages and tool summaries. Earlier pages
stay on the host after roughly 1,200 turns or 8 MB, and long messages can
be truncated. Drafts and queues are stored in the Mac profile. The mobile
model list combines providers from the Mac and shared computers. Choose
the provider default if a model is unavailable on a host.

## Use Interlinked on your phone

Interlinked serves a web app for phones and tablets over your private
Tailscale network. There is nothing to install from an app store.

1. Connect the Mac and phone to the same tailnet. Keep the Mac awake and
   Interlinked running.
2. Open **Settings → Phones → Pair a phone** and scan the QR code with the
   phone's camera. The code works once, for ten minutes.
3. On an iPhone, add the page to your Home Screen from Safari's Share menu,
   then open it from there and tap **Pair**. The Home Screen app and Safari
   are paired separately.

Pair as many phones and tablets as you like. Each one appears under
**Settings → Phones** with its own switches for **Terminal**, **Files and Git**
and **Change permissions**, all off at first. **Forget** ends its access
immediately. A phone that isn't used for 30 days has to be paired again.

**Only pair a phone you trust.** It can read the active profile's live and
archived sessions, including command output and file changes, send prompts and
approve actions. A prompt can change files or run commands. **Terminal** gives
it a full shell as your user, on the Mac and on computers shared through it.

If the page times out on the phone but loads on the Mac, your Tailscale access
rules must let the phone reach TCP 3774 on the Mac.

See [the phone guide](docs/mobile.md) for what you can do there. To keep
working while the Mac sleeps, [pair the phone with a Windows or Linux
computer directly](docs/direct-hosts.md).

## Activity, goals and usage

**Activity** lists sessions with work in progress, pending approvals,
interrupted turns, queued messages and goals. Open a session there, stop its
turn or resume an interrupted one. Turn on **Background service** to install
the per-user launch agent `dev.interlinked.background`. Closing the window
keeps Interlinked running. After **⌘Q**, the service takes over the active
profile and the connection to your phones. At login it starts automatically. Opening
the app returns control to the desktop. Phones may briefly reconnect
during handoff. **Turn off** removes the launch agent. For local sessions,
enable the service before sending a prompt you want to survive quitting.

- Use **/goal** followed by an objective. Review the budget of 1, 3, 5 or 10
  turns, then choose **Start goal**. The session keeps its model and permissions.
  Each turn asks for a final status. Only a final `[[goal:continue]]` advances
  automatically. A stop, error, restart, queued message or missing status pauses
  the goal. Open the goal above the composer to pause, resume, add turns when
  the budget runs out, or clear it.
- **/usage** shows token totals and estimated costs across the Mac and connected
  computers. Group by harness, model, project, day or machine. Open **Limits**
  to check pooled quotas and **Model prices** to download reference rates or
  set custom prices. See [measurements and pricing](docs/usage-api.md).

### External agents

Open **Activity → External agents** or type **/external** to allow local
MCP clients to list and read sessions, propose new work and monitor results.
Review each proposed send on the Mac. See [client setup and tools](docs/usage-api.md#local-mcp-server).

## Jira Cloud

1. Open **Activity → Jira Cloud** and enter your site (for example
   `team.atlassian.net`) and Atlassian email.
2. Click **Set token…** and enter an unscoped Atlassian API token in the
   secure Mac sheet. The profile stores the site and email in settings and
   the token in Keychain. Use **Account → Forget saved account** to remove
   the current token from this Mac.
3. Search by key, text, or a query such as `jql: project = API ORDER BY updated DESC`.
   An empty query shows unfinished issues assigned to you. You can also
   type **/jira API-142** in a session. Browse 20 issues per page.
   **Save search** keeps a query with this account. Use **Account** to
   switch between saved sites and users.
4. Choose **View** and **Add to draft** to include the link, status,
   assignee and description as context. Review the draft before sending it.
   **Review comment…** and **Change status…** require confirmation before
   posting. Use **Open in Jira** for transitions that require other fields.
5. **New issue…** creates an issue after review. On an existing issue,
   edit the summary, find an assignee, unassign it or read recent comments.
   **Link to session** saves a shortcut in this session without writing
   to Jira or adding issue text to a prompt.

### Import issues onto a board

1. Open **Board settings** and choose **Link a Jira project…**. Without a
   saved account the button reads **Connect Jira Cloud…** and returns here
   once the token is saved. Find the project by name or key, then **Save**.
2. Choose **Import from Jira** in the board's toolbar. It lists the project's
   unfinished issues, the last updated first. Search by text, or enter a key,
   number or link to find one issue. **Include done** lists finished ones too.
3. Pick issues and choose **Import**. Each becomes a card at the top of the
   backlog, named after its key and summary. The notes hold the link, status,
   people, labels, related issues, description, other rich-text fields such as
   acceptance criteria, attachment links and every comment. Pictures of up to
   20 MB are copied onto the card.

An issue is imported once per board. The card is a copy: later changes in Jira
don't reach it, and editing it changes nothing in Jira. The issue key in the
card's details opens the issue.

## File access on Mac

Most sessions work without Full Disk Access. If Interlinked can’t read a
local session or project folder, click **Review file access…**. You can
also open **Settings → Full Disk Access → Check access…** at any time.
The guide estimates access for the running app and lists local session
folders that denied access. System Settings shows the actual permission.

1. Click **Open Privacy & Security**, then **Full Disk Access**.
2. Find Interlinked. If it’s missing, click **+** and drag the app from
   the guide into the file chooser. **Show in Finder** reveals the running
   copy. On older versions of macOS you can drag it directly into the list.
3. If prompted, use **Choose Folder** to grant access to just the folder
   you need. [Apple explains the alternatives](https://support.apple.com/en-us/149699).
   Full Disk Access can expose private data including Mail and Messages.
4. Reopen Interlinked if macOS asks. Otherwise return to the guide for
   an automatic recheck, then retry the session or project folder.

This setting only affects this Mac. Interlinked’s agent approvals and
access on SSH computers are configured separately.

## Notifications and voice

Use **Activity → Enable alerts** in the bundled Mac app to request permission
for notifications about approvals, completed queues, failures, goal status
and snooze reminders. While Interlinked is frontmost, alerts appear only
in the app. When you switch to another app, macOS notifications resume.
Click an alert to open the named session and review any pending request.
Disable alerts in Activity.

Even with alerts off, sessions waiting for you turn violet in the sidebar.
A shield means **Approval needed** and a question mark means **Answer needed**.
Click the row to reveal the request without losing your draft. Click the
violet count beside **Activity** or press **⌥⌘A** to cycle through sessions
you can respond to here, including those hidden by a filter or collapsed group.

Open **Activity → Voice** or type **/voice**. Choose **Dictate** to request
microphone and speech recognition access. Speech recognition uses the
current locale and runs on device when supported. Otherwise Apple may
process the audio. Choose **Finish dictation** or wait up to one minute.
Review the text in the original draft and press Return to send. Cancel
discards the recording. **Read aloud** speaks the latest reply, up to 20,000
characters. Demo mode never uses these system services.

In **Voice settings…**, leave the model blank for Apple Speech or install
whisper-cli and enter an absolute path to a whisper.cpp model for local
transcription. Enter vocabulary as comma-separated terms. To clean up
drafts, enter an installed Ollama model. Interlinked sends the transcript
to the local Ollama server on port 11434 and keeps the original text if
cleanup fails. Set a letter to hold **Control + Option + letter** to talk
while Interlinked is active. Release the keys to transcribe. Save your
settings before dictating.

## Visual replies

Use **/visual** with a question to ask for a chart or a diagram. Live replies
and saved transcripts show simple Mermaid arrow chains and fenced `visual`
JSON such as `{"title":"Build time (s)","bars":[["Before",32],["After",18]]}`.
Markdown images can reference files inside the session folder. External
images are never fetched automatically. Unsupported diagrams stay readable
as source.

Claude Code charts saved by `mcp__visualize__show_widget` appear between
the messages in the transcript, even when tool calls are collapsed.
Interlinked draws static SVGs in the current theme. **Source** shows the
original markup. For interactive HTML, choose **Open preview**.

Codex visualization references on their own line show an **Open preview**
button. HTML files can live in the session’s Codex visualization directory
or its working folder, including on a connected computer. The maximum size
is 2 MiB. The preview runs offline and opens only when you click.

For a self-contained HTML reply or a supported MCP app, select **Open preview**
to interact with it in a separate Mac window. You can also expand a tool call
and choose **Load MCP app** to request a visual from a managed server.
[See how previews work and what they can access](docs/interactive-tools.md).

## Work from the composer

After a reply, Interlinked can suggest one next prompt above an empty composer.
Click it or press **Tab** to put it in your draft. Edit it and press **Return**
when you’re ready to send. **Esc**, the close button or typing your own message
dismisses the suggestion.

Choose **Settings → Suggestions and card titles** in each Profile. The choice
also decides which model titles [captured ideas](#capture-an-idea). **Luna** is the
default. It sends a short excerpt of recent messages to Codex on your Mac,
including for Claude Code, Antigravity and remote Sessions. **Haiku** sends
the excerpt to Claude instead. Both use the selected Profile’s CLI account
and count toward usage. **Match** uses Luna for Codex, Haiku for Claude Code
and skips other providers. **On device** uses Apple Intelligence when ready
and keeps prediction on the Mac. **Off** disables suggestions and written titles. If a model
is unavailable, check this setting for its status. Interlinked never switches
to another provider for a failed suggestion.

| Action | How it works |
| --- | --- |
| Queue a follow-up | Press **Return** during a turn. Queued messages run in order after success using the model and permissions selected when they run. Open **Queue** to pause, resume, edit or remove messages. Restarting, stopping or encountering an error pauses delivery. |
| Steer a turn | Press **⌃Return** or **⌘Return** in the composer, or click **Steer**. Codex targets the active turn ID. Claude receives the message on its live stream and controls when to process it. If steering is unavailable, the draft stays in the composer. |
| Steer from the queue | Open **Queue** and click **Steer** next to a text message. It goes to the running turn immediately, even when the queue is paused. Your current draft and the order of the other messages stay intact. If delivery fails, the message returns to the paused queue for review. Attachments, skills and fresh context require a separate turn. |
| Set a prompt aside | **⌃S** saves the text, attachments and cursor position above the composer. Send another message and the saved prompt returns after a successful reply. If you have started typing again, it stays saved. Click **Restore** to bring it back sooner. |
| Save a draft | **⌘S** stashes the draft, including attachments. Restore it from **Queue**. Restoring over another draft stashes that draft first. |
| Attach files | Use the composer **+**, paste files or an image, or type **@** to search the project. Files and folders are referenced by local path. Codex also receives supported images as image inputs. Claude reads them via its tools. Access depends on provider permissions. |
| Mention context | **@** also suggests the project, local session transcripts and models. **$** finds skills in project and account skill folders. Codex receives native skill inputs. Claude receives the skill name and file path. |
| Run a command | Type **/** and a prefix, then use **↑**, **↓** and **Tab** to complete it. Try `/model`, `/usage`, `/queue`, `/stash` or `/permissions`. |
| Plan and track work | Use [`/plan`](docs/planning.md) to create and revise a read-only proposal with a checklist. **Implement** prepares an editable draft. |
| Answer questions | Respond to native Codex and Claude Code requests or use [`/ask topic`](docs/planning.md#choosing-an-approach) with any runnable Harness. |
| Review changes | Open [`/review`](docs/code-review.md) to inspect a diff, run a read-only review and draft fixes. |
| Assign specialists | Use [`/team`](docs/teams-and-context.md) for role presets, parallel tasks, dependencies and reviewed messages across agents. |
| Manage context | Open [`/context`](docs/teams-and-context.md#decide-what-to-keep) for an estimated breakdown, use `/memory` to manage instructions or `/compact` to summarize. Summaries can consume model usage. |

Above the composer, the current action and elapsed time follow the selected
session. Click the row to review commands and any reasoning summaries
the agent shares. Approvals appear above your draft. If you’re typing,
click **Review…** to expand the request. When the turn ends, the row
shows how long it ran and whether it finished, stopped or failed.

The model button and footer show the model and reasoning effort when known.
For Codex, an automatic choice uses the session's last reported settings,
then the active Codex configuration on that computer. The pie chart shows
the current token count and, when available, the percentage of the context
window in use. A `~` marks an estimate from visible text. Click the chart
for **Context**, the list for **Queue** or the branching arrows for **Related**.

The shield or **⌃⌘A** opens permissions. During a Claude Code turn the
composer shows the active mode until Claude confirms your selection.
The change applies to new tool requests. Answer any outstanding prompt
separately. If Claude declines a change, the panel shows the current mode
and the mode requested for the next turn. For Codex, Antigravity and older
turn workers, changes apply on the next turn.

Choose **Change default…** here or **Default permissions** in Settings
to set the initial mode for new sessions started from this Mac in the current
profile, including sessions on connected computers. New forks use this
default even when the parent is read-only. This includes forks created
from a paired phone. Existing sessions keep
their settings. **Supervised** is the initial default. **Read only** uses
Codex's read-only sandbox or Claude's Plan mode. **Accept edits** allows
ordinary file edits. **Auto** requests the provider's automatic approval
mode. **Full access** requires confirmation and can run commands and modify
files without asking. Use it only with trusted projects. Questions, plan
decisions and MCP requests for input can still need a reply. These settings
persist for the session, including across provider changes. Your CLI may
restrict the available modes.

### Side chats, forks and delegation

Open **Related** to start a separate draft in the same folder. You can also
type `/side question`, `/fork prompt` or `/delegate task`. Review the draft
and send it to start work. No separate worktree is created.

- Side chats start in **Read only**. Delegates can run in parallel and have
  a permission limit based on their parent's mode when created.
- **Fork** uses the CLI's native fork for the latest history of a single
  provider. **Fork here** uses quoted history through the chosen reply.
  Linked sessions, provider changes, side chats and delegates also use bounded
  excerpts.
- Open a related session to review requests or stop it. **Quote reply in
  parent** adds its answer to the parent's draft for review. The parent
  can stop all its running delegates together.

## Switch models or agents

Click the model below the draft, or press **⇧⌘M**. The first time you open
the picker, it asks the installed agent CLIs which models
they support. **Refresh** repeats discovery. No prompt is sent during discovery.

- Search by name, model ID or agent. **Tab** cycles through All models,
  Favorites, Codex, Claude Code and Antigravity. **Show legacy** reveals older models.
  To add a custom ID, pick its agent first, type the ID and click **Use**.
- Click the star or press **⌘D** to favorite a model. Favorites appear first
  and have their own tab. These stars are independent of session stars.
- Pick a row with **↑** or **↓**, set reasoning effort or a service tier
  when offered, then press **Return**. **⌘1** through **⌘9** choose a visible
  result directly. **Auto** leaves the option to the CLI. Fast service can
  affect usage costs. Custom IDs require support from the selected CLI.

Choosing a model keeps your draft. Sending to a different model in the same
agent resumes the original session. **Sending to another agent shares
context with that service.** On the first switch to each agent, Interlinked starts one
session with the receiving agent in the same directory. Subsequent switches
resume the matching native session. All three harnesses can share one desktop row. The
terminal tools and each agent's own history still show the native sessions.

The receiving agent gets a bounded excerpt of earlier messages and brief
tool summaries, including commands or paths. It can contain sensitive text.
Later handoffs include changes since the last recorded handoff. Large
histories prioritize the initial request and recent turns. Reasoning blocks,
raw tool results and attachment bytes are excluded. Codex receives the
excerpt through native history injection. Claude and older Codex servers
that explicitly lack injection receive it as quoted text preceding the
prompt. The merged view shows the original prompt and marks agent changes.

If context delivery is uncertain, check the destination before retrying.
**Enable retry** or `/recover` releases the pending delivery without sending
a message. If the new session never appeared, another send can create a
different session. Check for an existing copy first.

The original row keeps its title, star, labels and snooze. Archive, Restore
and Undo move all linked sessions. Export includes all linked histories. Terminal resume,
Copy ID and Reveal use the active agent. **Move to directory…** and
**Duplicate** are unavailable for linked sessions. A failed resume never starts a replacement session.

## Organize work

Press **⇧⌘P** or **⌘P** to search commands. Use **↑** and **↓** to select a result
and **Return** to run it. **⌘K** searches sessions and transcripts.

Right-click a session and choose **Open in tab**, or press **⌘T** to
choose a session. Drag tabs to reorder them. **Control-Tab** and
**Control-Shift-Tab** cycle through tabs. **⌘1** through **⌘9** select a
tab directly. **⇧⌘W** closes a tab. Closing a tab preserves drafts and
running turns. Switching between live and archived sessions resets the tabs.

Open **Settings → Edit shortcuts…** or press **⌘/**. Click an action and
press a new shortcut. Delete clears the binding and **Reset** restores the
defaults. Hover over a button to see its shortcut. Single letters work
outside text fields, so **⌥⌘R** renames while you’re writing and **n**
renames while browsing.

Active sessions move up in updated order. Sessions active within the last
minute keep their relative positions and the warm tint fades over three
minutes. In the transcript, click a summary such as **Edited 7 files, ran
8 commands** to see the individual steps. Click an edit to open its diff.
Nonzero exit codes remain visible inside the group.

In **Settings → Sidebar**, turn on compact rows or hide the Labels section.
Right-click a link in a reply and choose **Copy Link** to copy its full
destination. This also works for Codex file citations. Right-click elsewhere
in a prompt or reply for **Copy message** or **Quote in reply**. Both keep
the original Markdown. Quoting inserts text into the draft without sending.

| Control | Result |
| --- | --- |
| Clock or **z** | Snooze for 15 minutes, 1 hour, 3 hours, tomorrow at 09:00 or a week from today at 09:00 local time |
| **Snoozed** | See wake times and wake a session early |
| **⇧⌘A**, **a** or **⌘⌫** | Archive a session or restore it in Archived |
| **⇧A** | Switch between the session list and Archived |
| **u** or **⌘Z** | Undo the last archive or restore while its notification is visible |
| **s** / **l** | Star a session or edit its labels |
| **⌘/** or **?** | View or change shortcuts |

A snooze hides a session until the deadline, including across restarts.
It does not pause work. A new approval or failed turn brings the session
back early. Archive is the durable way to put work away. Archiving changes
the underlying harness history and clears the snooze. Restore an archived
session before continuing it.

## What runs and where

- [codex-sdk-rs 0.2.2](https://crates.io/crates/codex-sdk-rs/0.2.2) starts the local
  Codex app server on stdio, resumes the selected thread and starts a turn
  with workspace-write sandboxing and on-request approvals by default.
  Its observer keeps following child turns after the parent replies. Each
  Session can release its own thread while other Sessions keep working.
- [claude-agents-sdk](https://github.com/jimmystridh/claude-agents-sdk)
  starts Claude Code with the selected session ID, the Claude Code system
  prompt, the selected permission mode and user, project and local settings.
- Antigravity uses `agy acp --stdio` and your current `agy login`. Set
  `AGY_BINARY` to override the executable. Select a model listed by `agy models`
  or enter a custom ID. Compatible follow-ups reuse the Session’s ACP process.
  Interlinked continues listening for background work after the parent replies.
  After idle release the next prompt resumes the same native Session.
  A failed resume never creates a replacement Session.
  Use the Context panel for a read-only summary. New forks use a context snapshot. Sessions linked to
  Antigravity are ineligible for Copy or Move to computer.
- All three agents use the local CLI's authentication. Sending a message can
  transmit session context to that agent's service, incur usage and change
  files. Review the project before running its agent. The app forwards
  approval requests from the CLI. Actions already permitted by its settings
  can run without a prompt.
- Executables are located on PATH and in common Homebrew, local and fnm
  directories. Use `CODEX_BINARY` or `CLAUDE_BINARY` for an explicit executable.
  Absolute `CODEX_HOME` and `CLAUDE_CONFIG_DIR` paths override default discovery.
  Leave `CLAUDE_CONFIG_DIR` unset for the standard Claude Code login. On macOS,
  setting it explicitly can select separate credentials even for `~/.claude`.
  The terminal commands in Settings apply to external terminal launches.
- Search indexes local history. Connected computers supply their own session lists. Optional semantic search
  downloads a model and runs locally. App settings, snoozes, model preferences
  and linked session IDs live in
  `~/.config/interlinked/config.json`. Stars, labels, search indexes, exports
  and backups live under `~/.local/share/interlinked/`. Both respect XDG paths.
  The `workspace/` data folder holds plain-text drafts, goals, queues, related
  session links, handoff receipts and pasted PNGs. Treat it as sensitive.
  Pasted images are retained locally. Additional profiles use separate
  `profiles/<id>/` directories under the settings and data roots.

## Development

See [Developing and debugging Session workers](docs/developing-session-workers.md)
for a send trace, regression tests by symptom and host upgrade checks.

To exercise the Mac transport and compiled SSH helper with a fixture CLI,
run the following on the Mac. The test uses pipes and a temporary home.

```sh
cargo build --locked -p interlinked-host
INTERLINKED_TEST_HOST="$PWD/target/debug/interlinked-host" \
  cargo test --workspace --bin interlinked host_round_trip_with_two_approvals -- --ignored
```

The phone app has three browser tests. They need Node, Playwright and Chrome.
The last one serves a fixture home over Tailscale on port 3791.

```sh
node --test crates/interlinked/tests/phone-sync.mjs
cargo test -p interlinked --bin interlinked browser_pairs_sends -- --ignored
cargo test -p interlinked --test direct a_host_without_a_window -- --ignored
```

For the native WebKit test on a logged-in Mac, run
`cargo test -p interlinked --test browser -- --ignored`.

This is a fork of [Agent History](https://github.com/jimmystridh/agent-history)
at `624da0e`. The native Rune app in `crates/interlinked` is the default
workspace member. The shared readers, original terminal browser and CLI
remain in `crates/agent-history-{lib,tui,cli}`. Use `cargo run -p agent-history`
or `cargo run -p agent-history-cli -- --help` for the terminal tools.
See [storage](docs/harness-storage.md) and [desktop behavior](docs/desktop-spec.md).

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
```

SDK tests run against local protocol fixtures. Golden screenshots use demo
data. Neither requires an agent login. The MIT license and upstream history
are preserved.
