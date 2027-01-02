# Interlinked on a phone or tablet

Interlinked serves a web app from the computer that owns your Profile. The Mac also shows Sessions from the SSH computers you share. To keep working while the Mac sleeps, run a [direct host](direct-hosts.md) on the other computer and pair the phone with it too.

## Pair a phone

1. Connect the computer and the phone to the same tailnet.
2. Open **Settings → Phones → Pair a phone** on the Mac and scan the QR code with the phone's camera.
3. On an iPhone or iPad, choose **Share → Add to Home Screen** in Safari and open Interlinked from there. The Home Screen app has its own storage, so pairing in Safari doesn't carry over. The code should be filled in already. If it isn't, enter the 12 digits shown on the Mac.
4. Give the phone a name and tap **Pair**.

A code works once and expires after ten minutes or five wrong attempts. Repeat for each phone. A pairing renews whenever the phone is used and lapses after 30 days without use.

Each phone has its own switches under **Settings → Phones**, all off at first:

| Switch | What it allows |
| --- | --- |
| **Terminal** | A full shell as your user on the Mac and shared computers, and viewing shared browser tabs |
| **Files and Git** | Edit project files, commit, push, open pull requests and rewind files |
| **Change permissions** | Loosen a Session's permission mode, up to full access |

**Forget** ends a phone's access at once. **Unpair this phone** in the web app clears the phone's own copy.

### If the page doesn't load

- **It times out on the phone but opens on the Mac.** Your Tailscale access rules must let the phone reach TCP 3774 on the Mac.
- **Interlinked asks for HTTPS certificates or MagicDNS.** Turn them on in your tailnet's DNS settings.
- **The port is already in use.** Interlinked leaves existing Tailscale Serve routes alone. Remove that route, or start Interlinked with `INTERLINKED_PHONE_PORT` set to another port that your rules allow.

Interlinked runs Tailscale Serve only while it needs it, and stops it on exit. Keep Interlinked or its background service running and the computer awake. Never expose the port with Funnel.

## What you can do

- Tap **Sessions ▾** at the top left to browse **Boards** by column, read Card notes and open linked Sessions available on this phone. **New Idea** adds a Card to the selected Board’s backlog. Create and configure Boards on the computer.
- Tap **+** for a **New Session**. Choose an existing Project or **Scratch** for a fresh workspace on the paired computer. Permissions default to **Ask first**. Phones with **Change permissions** can also choose **Edit files**, **Automatic** or **Full access**.
- **Sessions** lists everything by date or Project, with those that need you on top. Filter by status or search. Swipe right to star a Session and left to mark it unread. Tablets show the list beside the conversation.
- **A Session** shows live replies, grouped steps with their output and diffs, and approvals and questions above the message box. Answer secret questions on the Mac. While a turn runs you can queue a follow-up, steer or stop. Resume or dismiss a turn that was interrupted by a crash or restart. Pick the model and reasoning effort below the message, attach files, or dictate where the browser supports it.
- **Plan** makes the next messages plan first without changing files. The plan, its checklist and running agents show above the message box.
- **The Session menu** has files, Git, terminal, permissions, related Sessions, fork, snooze, archive, rewind, and sending with a fresh context.
- **Terminal** is a full terminal that fits the screen. The key bar has Esc, Tab, Ctrl, arrows and other keys that phone keyboards lack. Hold an arrow to repeat it. The menu has text size, select and copy, restart and end. A shell keeps running when you leave, and you return to it with its recent output.
- **Drafts** stay on the phone until you send them. A draft on the computer shows above the message box. **Move draft to the computer** goes the other way.
- **Prompt history** works with a hardware keyboard. Press ↑ in an empty message box or at the start of a draft to recall the last prompt in this Session. Press ↑ again for older prompts or ↓ to return to your draft. Edit or send the text when ready.

A disconnected phone leaves the work running. When it returns it fetches a fresh snapshot. If a message couldn't be confirmed, the app keeps it and offers **Retry**, which never sends it twice.

Alerts need notification permission and a live connection, so a suspended app can't show them. The pairing, drafts and unconfirmed messages are stored in the browser. Use a phone you trust.

## Develop and verify

The files are in `crates/interlinked/src/remote/mobile/`, without a build step. Debug builds read them from the checkout on each request, so edit and reload. Release builds embed them. Colours, shadows, fonts and icons come from `rune-theme-opencode` through `remote/assets.rs`. `vendor/` holds xterm.js, its fit addon and marked, with their licences.

The browser tests need Node, Playwright and Chrome. Set `PLAYWRIGHT_MODULE` if Playwright isn't on Node's search path. The second test uses a loopback demo host. The third serves a fixture home over Tailscale on port 3791 and drives real shells, files and Git there. Set `SCREENSHOTS` to a folder to keep its screenshots. No test contacts a real agent.

```sh
node --test crates/interlinked/tests/phone-sync.mjs
cargo test -p interlinked --bin interlinked browser_pairs_sends -- --ignored
cargo test -p interlinked --test direct a_host_without_a_window -- --ignored
```
