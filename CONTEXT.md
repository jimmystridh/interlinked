# Interlinked

A native macOS workspace for continuing Claude Code and Codex Sessions. The original history tools and readers remain available.

## Language

### Sources

**Harness**:
A coding-agent tool whose local history Interlinked reads: Claude Code, Codex, Droid, OpenCode, or Antigravity.
_Avoid_: Provider, agent, backend, source

**Desktop session**:
A Claude Code Session the Claude desktop app's Code tab lists. Its transcript sits with the terminal's, but the terminal and the app keep separate lists, so a copy into Claude Code goes to one or the other.

**Cowork session**:
A Claude Code Session the Claude desktop app ran in its own virtual machine. It belongs to the Claude Code Harness, but the app owns its files, so Interlinked reads it and never changes it, and it cannot be resumed from a terminal. Its Project is the folder the user picked for it in the app.

**Session**:
One continuous interaction between a user and a Harness, stored by that Harness as a single file, mission, or database record.
_Avoid_: Conversation, thread, chat

**Logical Session**

One desktop row linking one native Session per Harness after the first
cross-Harness send. The original Session owns the row. The active Harness
receives the next turn unless the user chooses another one.

**Handoff**

The context passed with a message when changing Harnesses in a Logical
Session. Selecting another model within a Harness needs no Handoff.

**Draft**

A local message with optional file and skill references. A new Session
begins as a draft with a Working directory. After the first send, its
native ID takes over as soon as the Session appears in the catalog.

**Lab**

A dated project folder made by the user's own `lab` command. Interlinked asks
`lab` to create one and opens a Draft there. It is an ordinary Project
afterwards.

**Related Session**

A user-created Side chat, Fork or Delegate with its own desktop row and a
link to the parent. Returning an answer adds quoted text to the parent's
draft. Related Sessions share the Working directory and have independent
lifetimes.

**Profile**

A named selection of Codex and Claude Code home directories with its own
workspace and preferences. The CLIs manage credentials.

**Child Session**:
A Session started by a Tool call in another Session (its parent) to run a sub-agent. It is never shown, searched, or mutated on its own: it is reached through its parent, and moves with it.
_Avoid_: Subagent session, sidechain, spawned thread

**Top-level Session**:
A Session that is not a Child Session.
_Avoid_: Root session, main session

**Live Session**:
A Session with a live writer or activity reported by its Harness. An idle writer may still own the Session. The desktop tracks this separately from the live (unarchived) catalog.
_Avoid_: Active session, running session, open session

**Working directory**:
The directory a Session was run in, as recorded by its Harness.
_Avoid_: Path, cwd

**Star**:
A user's own mark on a Top-level Session, kept by Interlinked for every Harness and never written into a Harness's storage. It belongs to the Session's Harness and id, so it survives rename, Working-directory moves and archiving, and is not carried over to copies.
_Avoid_: Pin (Codex's own flag), favourite, bookmark

**Label**:
A name and colour the user gives Sessions to find them again; a Session can have any number. Like a Star it is kept by Interlinked for every Harness, never written into a Harness's storage, belongs to the Session's Harness and id, and is not carried over to copies. Deleting a Label takes it off every Session and never touches the Sessions.
_Avoid_: Tag (Antigravity's own field), category, folder

**Semantic search**:
Finding Sessions by what they are about rather than by the words they contain, in Swedish and English. Off until the user turns it on; it never sends a Session anywhere.
_Avoid_: AI search, vector search, smart search

**Passage**:
A piece of a Session's prompts and replies, short enough for Semantic search to compare as one unit. A Session is as close to a query as its closest Passage.
_Avoid_: Chunk, snippet (a Snippet is what a search result shows)

**Project**:
The git repository a Session's Working directory belongs to (worktrees count as their main repository), or the Working directory itself when it is not in a repository.
_Avoid_: Group, workspace, folder, repo

**Board**:
A named Kanban setup the user creates, with its own columns, cards and linked folders. Projects are inferred from Sessions; Boards are not.
_Avoid_: Project, workspace

**Card**:
An idea or piece of work on a Board. It links to any number of Sessions, one of them primary, and optionally to a Git worktree. It can hold images.
_Avoid_: Ticket, issue, task

**Issue**:
A piece of work in Jira Cloud. Importing one from a Board's linked Jira project makes a Card that holds a copy and a link back; the two are not kept in sync.
_Avoid_: Ticket, card

### Transcript

**Transcript**:
The ordered sequence of Turns that make up a Session.
_Avoid_: Messages, log, history

**Turn**:
One contiguous contribution by a single role (user or assistant) within a Transcript, made up of Parts.
_Avoid_: Message, entry

**Part**:
One typed piece of a Turn: text, thinking, a Tool call, or a Notice.
_Avoid_: Block, chunk, content item

**Notice**:
A Part recording something the Harness did rather than something said, such as compacting context or a mission's progress.
_Avoid_: Event, system message, status

**Tool call**:
A Part recording one action the assistant asked a tool to perform, together with that action's result and outcome.
_Avoid_: Tool use, function call, tool message

**Tool kind**:
The Harness-independent category of a Tool call: read, search, command, edit, sub-agent, or other.
_Avoid_: Tool type, tool name (the name is the Harness's own label, e.g. `Bash` or `shell`)

**Step group**:
A run of consecutive Tool calls, none of them edits, between two text Parts of a Transcript, presented as one summary of how many of each Tool kind it contains.
_Avoid_: Activity, tool batch, steps

**Snooze**

A local wake time for a Session, stored by Harness and Session ID. A snoozed
Session leaves the main list until it wakes. The Harness can keep working.

**Archive**

A reversible change to the Session in its Harness. This is the single action
for putting finished work away. A Session must be restored before sending.
