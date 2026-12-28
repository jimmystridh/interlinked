# Interlinked on a phone or tablet

The installable web app runs on the computer that owns your Profile. The Mac can also show Sessions from shared SSH computers. For access while the Mac sleeps, run a [direct host](direct-hosts.md) on each computer and install its own URL. Each origin keeps its credentials and local drafts separate.

## Enable HTTPS

Use a dedicated Tailscale HTTPS origin. Anyone who controls content on the same origin could read the phone credential. Check `tailscale serve status` first. Leave any existing site or Funnel configuration alone and use a separate host if necessary. Only allow trusted devices to reach the service. Never expose it with Funnel.

1. Find the computer's full DNS name in Tailscale. For example, use `desk.example.ts.net` without a scheme, port or trailing dot. Enable HTTPS for the tailnet if needed.
2. Start the new Interlinked build with the name set in its environment. For a Mac development checkout, quit the existing instance and run the following command.

   ```sh
   INTERLINKED_MOBILE_DOMAIN=desk.example.ts.net cargo run -p interlinked
   ```

   On a direct host, set the same variable in the environment of the process running `interlinked --serve`. Restart the service after changing it. Keep the variable set on subsequent launches, including background services.
3. On the same computer, run [Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve) in another terminal. Keep it running while using the app.

   ```sh
   tailscale serve 3775
   ```

   The proxy targets `127.0.0.1:3775`. It must preserve the Host header. Interlinked checks that host and browser origin. A 403 usually means the configured name differs from the HTTPS URL. The listener only runs during pairing or while a grant is valid. An unavailable backend before pairing is expected.
4. On the Mac choose **Settings → T3 Remote → Pair phone**. On a standalone host run `interlinked --pair` in a second shell. The existing grant allows **one** paired client per Profile. To keep T3 paired, try the PWA on a different host or Profile. Forgetting the current phone revokes its access.
5. On the phone, open the HTTPS root from Serve and install it using **Share → Add to Home Screen**. Launch the installed app and paste the pairing link from the QR code or command output. Use the phone's QR scanner to **copy** the link. The app extracts the code and sends it only to the current HTTPS origin. A link expires after five minutes and works once. Opening the Mac QR link directly in a browser pre-fills the code for browser-only use.
6. Select **Pair this device**. The host grants Session access for 30 days. Enable optional Files and Git, Terminal or agent settings only as needed. Terminal grants unrestricted shell access as the host user. Changing a grant can interrupt live shells.

To disable access, forget the phone on the Mac or run `interlinked --forget-phone` on a direct host. Stop the foreground Serve command with Ctrl+C. Remove the environment variable to return to the original T3 listener alone. Use **Remove local pairing and drafts** in the PWA to clear browser data separately.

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
