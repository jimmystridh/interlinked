# Pair a phone directly with Windows or Linux

Use matching builds of the app, direct service and SSH helper for Plan mode,
team instructions and focused compaction. A Mac checks the helper's advertised
capabilities before forwarding those turns. The phone shows a shared
Session's plan and active work above the message box. See [live controls](agent-controls.md)
and [team tasks](teams-and-context.md) for differences between hosts.

A direct host runs under your own account. Your phone talks to the computer over Tailscale, including while your Mac sleeps. Each machine serves its own web app and has its own paired phones. The existing SSH helper is still used for sessions you open on the Mac.

## Session workers

Direct hosts use durable jobs. A restart follows the UUID stored in the
workspace. Disconnecting the phone leaves work and requests on the host.
A second host or an SSH follower can observe only what the existing sharing
and pairing grants allow. A live request belongs to one Session and job.
Reconnecting cannot submit the original prompt again. If the machine or
worker dies, the Session offers to resume. Check the native Transcript first.

Use matching builds for the Mac, direct host and SSH helper to see child
results and reuse idle connections. Older helpers keep their existing
protocol. The host's private worker mailbox needs no listening port.
The direct service and SSH helper have separate executable identities and
share native writer guards. A different executable asks an idle owner to
release before resuming the same ID.

For individual subagent stops in the Mac panel, update the helper before
starting the job. A reconnected Mac can follow the same job and use its
live controls. An already running older worker stays read-only for this
action. The phone's **Stop** button still targets the whole turn.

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

On **Windows**, place `interlinked.exe` in `$HOME\.local\bin`. Run `packaging\install-service.ps1` under the account that owns the sessions. It creates a limited scheduled task named `Interlinked` at boot and login, and replaces the earlier `Interlinked-T3` task. The task stores no password. Windows policy may require an elevated PowerShell to register it. The task's local account token cannot use network credentials or encrypted files that require an interactive login.

For manual use, run `interlinked --serve` in a terminal and keep it open. Only one host process may own the profile. The service uses the default profile. While a phone is paired or being paired, it serves a private HTTPS address with Tailscale Serve on TCP 3774. Set `INTERLINKED_PHONE_PORT` for the service and the `--pair` commands to use another port. Let your phone reach the port in your Tailscale access rules, and never expose it with Funnel.

Tailscale needs MagicDNS and HTTPS certificates turned on for the tailnet. On Linux, run `sudo tailscale set --operator=$USER` once so the service may use Tailscale Serve without root.

## Pair a phone

1. On the Mac, open **Settings → Computers**. Under the connected host, click **Pair a phone with it…**. Choose **Files and Git** or **Terminal** as needed, then **Show QR code**. Both start off. A paired phone can always send prompts, approve actions and read live and archived sessions. Terminal permits unrestricted shell commands as the host user.
2. Scan the code with the phone's camera within ten minutes. On an iPhone, add the page to the Home Screen before pairing. Each computer has its own address and its own Home Screen app.
3. If you see sessions twice, turn off **Share with phones** for that host on the Mac. The direct pairing stays.

You can also pair on the host itself. Run `interlinked --pair` in a second terminal, with `--terminal` and `--source-control` for those permissions, and scan the printed QR code. Repeat for each phone.

Run `interlinked --forget-phone` to remove a phone. With several paired, add its name, for example `interlinked --forget-phone iPad`. To change what a phone may do, forget it and pair it again with other options.

## What follows you

Pair the phone with both computers, share the computer with the phone on the Mac and keep the SSH connection online. For the same saved Session and folder, the two hosts exchange saved draft text, reading positions, queued messages and pending requests over the Mac’s existing SSH connection. Allow a few seconds for changes to appear. No inbound connection to the Mac from the PC is required.

A draft on the computer shows above the message box on the phone. Use **Move draft to the computer** in the Session menu to send yours the other way. Until then it stays on the phone. The latest saved text wins. Drafts with local attachments or skills stay on their original host.

Only the original host runs its queue. You can answer a pending request, queue text, or edit, reorder and cancel queued text from the other computer. A changed queue or resolved request invalidates an outstanding action. Use the original host for private questions, attachments, terminal tabs and links between native Sessions.

The terminal runs in the selected session's directory, independent of the harness sandbox. Windows uses PowerShell. Up to 16 phone terminals keep 512 KiB of output each while the host runs. Losing the phone's connection keeps them alive, and another phone with **Terminal** can continue the same one. Ending the shell, losing its SSH session, unsharing the computer or restarting the host service ends it. Desktop terminal tabs are separate.

To remove the service, forget its phones first. On Linux, run `systemctl --user disable --now interlinked.service` and remove the user unit. On Windows, run `Stop-ScheduledTask -TaskName Interlinked` followed by `Unregister-ScheduledTask -TaskName Interlinked`.
