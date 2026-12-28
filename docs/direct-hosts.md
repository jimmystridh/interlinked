# Connect T3 Code directly to Windows or Linux

A direct host runs under your own account. Your phone talks to the computer over Tailscale, including while your Mac sleeps. Each machine has a separate T3 environment and a separate phone grant. The existing SSH helper is still used for sessions you open on the Mac.

## Session workers

Direct hosts use durable jobs. A restart follows the UUID stored in the
workspace. Disconnecting the phone leaves work and requests on the host.
A second host or an SSH follower can observe only what the existing sharing
and pairing grants allow. A live request belongs to one Session and job.
Reconnecting cannot submit the original prompt again. If the machine or
worker dies, check the native Transcript before deciding whether to resend.

Use matching builds for the Mac, direct host and SSH helper to see child
results and reuse idle connections. Older helpers keep their existing
protocol. The host's private worker mailbox needs no listening port.
The direct service and SSH helper have separate executable identities and
share native writer guards. A different executable asks an idle owner to
release before resuming the same ID.

## Install on each computer

Download the matching `interlinked-service-*` artifact from the [Interlinked workflow](https://github.com/jimmystridh/interlinked/actions/workflows/ci.yml). Keep the matching `interlinked-host-*` SSH helper installed alongside it. Use the same user and CLI login as the helper.

On **Linux**, extract the service executable, then run these commands from the repository. The systemd user unit starts at login. To start at boot without a login the user manager needs lingering enabled. If your CLIs use another directory, add it to the service's PATH in a systemd user override.

```sh
install -Dm755 /path/to/interlinked "$HOME/.local/bin/interlinked"
install -Dm644 packaging/interlinked.service "$HOME/.config/systemd/user/interlinked.service"
systemctl --user daemon-reload
systemctl --user enable --now interlinked.service
systemctl --user status interlinked.service
```

On **Windows**, place `interlinked.exe` in `$HOME\.local\bin`. Run `packaging\install-service.ps1` under the account that owns the sessions. It creates a limited scheduled task named `Interlinked-T3` at boot and login. The task stores no password. Windows policy may require an elevated PowerShell to register it. The task's local account token cannot use network credentials or encrypted files that require an interactive login.

For manual use, run `interlinked --serve` in a terminal and keep it open. Only one host process may own the profile. A new host waits for a pairing request before opening a listener. The service uses the default profile and binds TCP 3774 on its Tailscale IPv4 address. Allow connections from your phone on the tailnet. Avoid exposing this port to the public internet.

## Pair an iPhone

1. On the Mac, open **Settings → Computers**. Under the connected host, click **Pair phone directly…**. Choose **Files and Git** or **Terminal** as needed, then **Show QR code**. Both switches start off for Session access alone. A paired phone can send prompts, approve actions and read live and archived sessions. Terminal access also permits unrestricted shell commands as the host user.
2. In T3 Code on the phone, choose **Add environment → Scan QR code**. Scan within five minutes. Repeat for the next computer.
3. Pick the new environment in T3 Code. Turn off **Share with T3** for that host on your Mac to remove duplicate listings from the Mac environment. This leaves the direct pairing intact.

To include files and Git in a direct pairing, run
`interlinked --pair --source-control` on that host. Add `--terminal` for
shell access too. Each new grant requires its own pairing. A phone paired
through the Mac uses **Settings → T3 Remote → Allow phone files and Git**
for the Mac and computers shared through it.

Alternatively, on the host run `interlinked --pair` or `interlinked --pair --terminal` in a second terminal and scan the printed QR code. Keep the one-time pairing link private. The phone grant expires in 30 days. Run `interlinked --forget-phone` on that host to revoke it before pairing another phone or changing direct terminal access.

## What follows you

Pair both environments, share the computer with the phone on the Mac and keep the SSH connection online. For the same saved Session and folder, the two hosts exchange saved draft text, reading positions, queued messages and pending requests over the Mac’s existing SSH connection. Allow a few seconds for changes to appear. No inbound connection to the Mac from the PC is required.

Send `!draft your text` in T3 to save a text draft. Use `!draft` to view it and `!draft clear` to clear it. Unsent iPhone input stays on the phone. The latest saved text wins. Drafts with local attachments or skills stay on their original host.

Only the original host runs its queue. You can answer a pending request, queue text, or edit, reorder and cancel queued text from the other environment. A changed queue or resolved request invalidates an outstanding action. Use the original host for private questions, attachments, terminal tabs and links between native Sessions.

For the Mac environment use **Settings → T3 Remote → Allow phone terminal**. This also covers computers shared through the Mac. Reconnect in T3 to refresh permissions. Changing the setting ends existing phone shells. The terminal runs in the selected session's directory, independent of the harness sandbox. Windows uses PowerShell. Up to 16 phone terminals keep 512 KiB of in-memory scrollback each while the host runs. A phone WebSocket reconnect keeps them alive. Closing the terminal, losing its SSH session, unsharing the host, or restarting the host service ends the shell. Desktop terminal tabs are separate.

[Phone actions](../README.md#continue-on-another-device) work in the paired environment. With terminal access, `!preview 3000` opens that host’s localhost port 3000. With Files and Git, `!rewind` reviews eligible checkpoint files before you confirm. Send `!help` for the full guide and current permissions, `!help preview` for one command, or `!actions` for the quick menu.

To remove the service, revoke pairing first. On Linux, run `systemctl --user disable --now interlinked.service` and remove the user unit. On Windows, run `Stop-ScheduledTask -TaskName Interlinked-T3` followed by `Unregister-ScheduledTask -TaskName Interlinked-T3`.
