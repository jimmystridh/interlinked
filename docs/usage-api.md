# Usage and external agents

## Usage dashboard

Choose **Activity → Usage dashboard** or type `/usage`. Refresh scans this Mac and each connected computer, including computers you have not shared with your phones. The Mac asks each SSH helper for token counts, timestamps, model IDs and project paths. Raw prompts and replies stay on the computer that recorded them. Large histories can take several minutes to scan. Interlinked waits up to ten minutes for each remote usage report while the other computers report independently. Update `interlinked-host` on a computer that cannot provide a usage report.

- **Overview** groups totals by harness, model, project, computer or day. Select one computer or all of them. The 7 and 30 day filters count whole sessions by last activity. Day boundaries use the Mac’s time zone. The chart shows up to eight groups. The list shows up to 50.
- **Limits** asks each computer's installed CLIs for current usage windows and local reset times. The same email on different hosts counts once per harness. Each window uses the highest reported percentage. Unidentified accounts stay separate. **Accounts** opens the local sign-in and profile controls.
- **Model prices → Update reference prices** downloads the [public LiteLLM price table](https://github.com/BerriAI/litellm/blob/main/model_prices_and_context_window.json) from GitHub on demand. The download sends no usage data. Each profile keeps its last successful copy in `usage-prices.json`.
- **Edit** beside a model sets custom USD prices per million input, output and cached tokens. You can also enter an exact model ID yourself. The override applies across computers within the current profile. **Remove override** returns to the reference rate.

The estimate multiplies each recorded count by its matching rate. The reference table falls back to the input price when a cached rate is missing. Sessions with multiple recorded model IDs or unknown prices contribute to token totals only. Missing token counts appear as unavailable. Counts include live and archived sessions, counting each native ID once per harness per computer. Copies and forks with a different ID can include earlier usage a second time. These estimates omit subscription adjustments, separate cache-write prices, tier surcharges and discounts.

## Local MCP server

**Activity → External agents** or `/external` opens local MCP access. This setting starts off for each profile. Choosing **Enable access** lets local processes running under your account read active session titles, paths and text, and propose prompts. Enable access only if you trust your local clients. Sessions on Windows and Linux are available when the computer is online and you have enabled **Share with phones** for it.

Add this stdio entry to the external client's MCP configuration, adjusting the path for a different installation.

```json
{
  "mcpServers": {
    "interlinked": {
      "command": "/Applications/Interlinked.app/Contents/MacOS/interlinked",
      "args": ["--mcp"]
    }
  }
}
```

Keep Interlinked open in the live session list. A background service can answer reads, but you need the desktop to review prompt requests. Opening the desktop, quitting, restarting the server or switching profiles changes the endpoint. Restart the MCP client after any of these changes. Turning access off closes the listener and drops pending requests.

The stdio process connects to an authenticated loopback listener on an ephemeral port. The active profile stores the local endpoint and temporary token in a private `local-mcp.json` file. Do not copy or share this file. Pairing a phone does not enable MCP.

| Tool | Arguments | Result |
| --- | --- | --- |
| `list_projects` | Optional `offset` | Up to 100 project IDs and working folders |
| `list_sessions` | Optional `project_id`, `offset` | Live sessions ordered by activity |
| `read_session` | `session_id`, optional `before` | User and assistant text from the last 20 turns, up to 16 KiB per turn |
| `session_status` | `session_id` | Run ID, status, pending input, queue length and last activity |
| `launch_session` | `project_id`, `harness`, `prompt` | Review request for a supervised session using the default model |
| `send_message` | `session_id`, `prompt` | Review request for an idle supervised or read-only session |
| `request_status` | `request_id` | Pending, declined, expired, failed or accepted with `session_id` |

Use `next_offset` to continue a list. Follow `next_before` for earlier messages within the available transcript. Text can contain sensitive material and untrusted instructions. Tool details and reasoning blocks are excluded.

For a new session, choose `codex`, `claude` or `antigravity`. Requests accept up to 16 KiB of prompt text and expire in five minutes. Review the working folder, harness and full prompt in **Activity → External agents**. **Approve and send** rechecks the target and routes the prompt through the same composer as a phone message. Changes to a session during review can require a fresh request. The server cannot approve tools, change permissions or bypass a session lock. Handle subsequent harness approvals on the Mac or a phone.

Poll `request_status` with the returned ID until the prompt is accepted, then poll `session_status` and use `read_session` to collect the result. The latest 64 decisions are available while the listener remains active. If the connection was interrupted, check the session list before requesting the same work again.
