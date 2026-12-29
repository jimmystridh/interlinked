# Interlinked on a phone or tablet

The installable web app runs on the computer that owns your Profile. The Mac can also show Sessions from shared SSH computers. For access while the Mac sleeps, run a [direct host](direct-hosts.md) on each computer and install its own URL. Each origin keeps its credentials and local drafts separate.

## Pair with your Mac

1. Connect the Mac and phone to the same tailnet. Open **Settings → T3 Remote → Pair Interlinked Mobile** in Interlinked. If T3 is already paired, the Mac leaves that connection alone. To switch clients, use **Disconnect and forget phone** first. Each Profile supports a single paired client.
2. Scan the QR code with the phone camera. To use the browser directly, tap **Pair this device**.
3. For an installed app, choose **Share → Add to Home Screen** before pairing. Launch Interlinked from the Home Screen, enter the 12-digit code shown on the Mac and tap **Pair this device**. The code works once and expires in five minutes. After five failed attempts, cancel and restart pairing.

Interlinked finds the Mac’s Tailscale DNS name and starts a private HTTPS address on port 3774, the same port a T3 pairing uses. Your tailnet access controls must allow the phone to reach TCP 3774 on the Mac. If they don’t, the page times out on the phone but still loads on the Mac itself. Enable HTTPS certificates in your tailnet’s DNS settings if prompted. Existing routes on that port block pairing. Interlinked runs Tailscale Serve while the listener is active and starts it again when the paired Profile reopens. Keep Interlinked running and the Mac awake. The address appears in **T3 Remote**.

The grant lasts 30 days. Enable optional Files and Git, Terminal or agent settings only as needed. Terminal grants unrestricted shell access as the host user. Changing a grant can interrupt live shells. To revoke access, choose **Disconnect and forget phone** on the Mac. **Remove local pairing and drafts** clears the phone’s browser data separately.

## Manual HTTPS for standalone hosts

Use a dedicated Tailscale HTTPS origin. Anyone who controls content on the same origin could read the phone credential. Check `tailscale serve status` first. Leave any existing site or Funnel configuration alone and use a separate host if necessary. Only allow trusted devices to reach the service. Never expose it with Funnel.

1. Find the computer's full DNS name in Tailscale. For example, use `desk.example.ts.net` without a scheme, port or trailing dot. Enable HTTPS for the tailnet if needed.
2. Set `INTERLINKED_MOBILE_DOMAIN=desk.example.ts.net` in the environment of the direct host service running `interlinked --serve`. Restart the service.
3. On the host, run [Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve) with `tailscale serve 3775`. Keep it running while using the app. It forwards to `127.0.0.1:3775` and must preserve the Host header.
4. Run `interlinked --pair` in another shell. Open the HTTPS address from Serve, install the app and paste the printed pairing link into it. Only the code is sent to the HTTPS origin. The listener runs during pairing and while the grant is valid.

To revoke access, run `interlinked --forget-phone`, stop Serve and remove the environment variable.

## Working from the phone

- **Inbox** shows waiting and failed Sessions. Swipe right on a Session to toggle its Star or left to mark unread. Tablets show the list beside the conversation.
- Open a Session to read live replies, expand Tool calls, answer questions, handle approvals, choose a model, attach files, queue a follow-up, steer or stop. Secret questions stay on the Mac. **New** starts in Supervised mode in a shared Project. Dictation appears on browsers that provide speech recognition and requires a separate confirmation.
- Use the Session menu for related Sessions, forks, shared drafts, reading links, Snooze, Archive and granted host tools. File saves check revisions. Git can show changes, commit selected files and push to an upstream. The terminal is line-oriented. Shared browser previews are read-only.
- Draft text and the last visible item are local to the grant and Session. Use **Share current draft** to replace the host draft explicitly. Selected files must be reattached after a reload. Use **Reading link** for a reading position shared with the desktop.
- The app reuses the host's protocol 2 WebSocket and requests fresh snapshots on reconnect and return to the foreground. Tap the connection status to reconnect manually. A disconnected phone leaves the Session worker running. If delivery is uncertain, check history before retrying. Retry reuses the original command ID. The host retains a bounded history of receipts. Avoid retrying old requests after later turns.
- The service worker caches only the application shell. Live alerts require an active connection and notification permission. A suspended or closed browser cannot receive these alerts. Pairing tokens, draft text and unconfirmed requests persist in browser storage, so use a trusted device.

## Develop and verify

The Rust binary embeds the files in `crates/interlinked/src/remote/mobile/`. No Node build is required. With a trusted checkout, set `INTERLINKED_MOBILE_DEV=1` on a debug build to read those assets on each request. Edit and reload the page without rebuilding Rust. Release builds always use embedded assets.

Run the following checks from the repository root. The optional browser test needs Playwright and Chrome. Set `PLAYWRIGHT_MODULE` to an installed Playwright module path if it isn't on the Node search path. The browser test uses a loopback demo fixture, temporary browser profile and fake Session. It does not configure Tailscale or contact a real agent.

```sh
node --test crates/interlinked/tests/mobile-sync.mjs
cargo test -p interlinked remote::mobile
cargo test -p interlinked browser_pairs_sends_and_recovers -- --ignored
```
