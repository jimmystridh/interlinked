---
name: interlinked-boards
description: Read and update cards on the user's Interlinked Kanban boards with the `ah` CLI, including the images on a card. Use when a prompt says "This is card … on my Interlinked board", when the user mentions a card, board or backlog in Interlinked ("what's on my board", "add this to the backlog", "read the card", "note that on the card", "put the screenshot on the card", "move it to review"), or when work in a card's session or worktree needs its notes or images. Not for Jira issues, and not for finding past sessions: that is the agent-history skill.
---

# Interlinked boards (`ah card`)

The user collects ideas as cards on boards in the Interlinked app and starts
agent sessions from them. `ah` reads and changes the same cards, and an open
app shows your changes at once.

## Working on a card

1. Run `ah card show`. Without an id it finds the card that this session, or
   the worktree you are in, belongs to. If it finds none, use the id from the
   prompt or look in `ah card list`.
2. Open every image it lists: each one is printed with the path of a file you
   can read. They are often the clearest part of the card.
3. Do the work.
4. A card with a **Jira** line is a copy of that issue from when it was
   imported. Its notes hold the description, attachments and comments. Jira may
   have moved on, so check the issue itself when that matters and you have
   access.
5. If the result belongs on the card, such as a decision, a cause or what is
   left, add it with `--append`.

## Commands

```bash
ah boards                                  # boards with their columns
ah card list                               # every card that isn't done
ah card list -b Interlinked -c backlog     # one board, one column; --all adds Done
ah card show 1a2b3c4d                      # notes, images, sessions, worktree
ah card add "Title" -b Interlinked -n "Markdown notes" -i shot.png
ah card edit current --append "Cause: the clock is read twice."
ah card edit current --append - < findings.md
ah card attach current before.png after.png
ah card detach current <image id>
ah card move current review
ah card move current -b "Other Board"      # optional column; defaults to matching column or backlog
ah card link <card> <session id>           # also unlink; --primary
```

- A card is named by its id, the first characters of it (at least four), or
  `current`.
- Use `-f json` when you process the output.
- `-b` is only optional when there is a single board.

## Ground rules

- **The user moves cards.** Use `move` only when they ask for it, also when
  you think the work is finished. Say that it is ready instead.
- **Their notes are theirs.** Use `--append`. `--notes` replaces everything,
  so use it only when they ask you to rewrite the notes, and after `show`.
- **Add cards when asked**, or offer it when you find separate work. Don't
  fill the backlog on your own.
- `detach` deletes the card's copy of the image. Only do it on request.
- There is no command to delete a card. The user does that in the app.
- An imported card is not synced. Changing it changes nothing in Jira, and
  nothing is written to Jira unless the user asks.
- Cards are private. Don't copy notes or images to external services unless
  the user asks.

## When it fails

- **"Unable to open the database file", or read-only:** your sandbox blocks Interlinked's
  data directory under `~/.local/share`. Ask for approval to run that `ah`
  command outside the sandbox. Never edit `boards.sqlite` or the image folder
  yourself.
- **`ah` doesn't know `card`:** the installed `ah` is too old. Tell the user
  to rebuild it from the Interlinked repository.
