# Interactive replies and MCP tools

## Preview a visual

On the Mac, type **/visual** followed by a request such as “Make a filterable chart of these benchmark results.” Interlinked asks the Harness for a self-contained HTML page, a simple chart, or a Mermaid diagram. A complete `html` or `visual-html` code fence in a live or saved reply gives you **Source** and **Open preview**. Use **Source** to inspect the code. **Open preview** opens a resizable WebKit window. Closing the window discards the view’s state.

Opening a Session does not execute its HTML. The preview uses a nonpersistent data store and a sandboxed frame with inline JavaScript and CSS. External requests, navigation, file selection, pop-ups, and form submission are blocked. Embed images as data URLs. Keep the HTML and the surrounding reply within 512 KiB. Only use previews you trust. Avoid entering passwords or other sensitive information into them.

## Read a Claude Code chart

When a transcript includes the saved `widget_code` from Claude Code’s
`mcp__visualize__show_widget` call, Interlinked displays it at the point
where Claude created it. This works in the archive too. Charts use the
current light or dark theme. The inline renderer draws static SVG shapes
and labels without running scripts, loading external images or contacting
the MCP server. For HTML and more complex SVGs, use **Open preview** to
open the offline viewer. **Source** shows the original code. The same
512 KiB limit applies to widgets.

## Open an MCP app

Expand a tool call. A saved MCP Apps resource with a `ui://` URI and the `text/html;profile=mcp-app` media type offers **Open preview**. The app receives the tool’s saved arguments and result, including structured content when available.

For a local tool from an enabled **Managed** server, **Load MCP app…** can also look up the app. Review the server in the confirmation dialog. Loading starts its configured command as your Mac user or connects to its configured HTTP endpoint. Interlinked requests the tool list and reads the UI resource declared by the tool. It never repeats the original tool call. If the server requires authentication, the preview client can use the configured bearer variable. Harness-owned OAuth credentials stay in their respective CLIs.

The preview supports the [MCP Apps initialization and tool data protocol](https://github.com/modelcontextprotocol/ext-apps/blob/main/specification/2026-01-26/apps.mdx). The view can filter, calculate and redraw locally. Saved previews reject new tool calls. An app fetched with **Load MCP app…** may ask for another tool on the same managed server while its original Session is selected. Interlinked shows the tool name and arguments for each request. **Allow once** runs that call and returns its result to the app. A call may change data or send information to the server. The app cannot download files, open external links or send messages into the Session. Apps that require a live connection or remote assets may render only partially. The iPhone client keeps the original transcript representation.

## Discover servers and sign in

Choose **Settings → MCP servers** or type **/mcp**.

- **Managed** shows servers you added to this Mac profile. HTTP servers without a bearer variable offer **Codex sign-in** and/or **Claude /mcp**, according to the Harness selection. Claude opens its interactive MCP picker with the chosen server. Select the server and choose **Authenticate**. Use HTTPS for sign-in outside localhost and omit URL query parameters. Antigravity uses its own credentials.
- **From CLIs** reads configuration from the computer that owns the open Session. It lists server names, configuration paths and HTTP origins. Discovery never runs a configured command, copies credentials or modifies CLI files. The sources include the active Codex home and project `.codex/config.toml`, Claude’s `.claude.json` and project `.mcp.json`, and Antigravity’s `mcp_config.json`. Select **From CLIs** again to refresh.
- **Sign in** on a local HTTP entry uses the CLI’s own `mcp login` command in the selected project and profile. Review the server address before authorizing in your browser. CLI sign-ins are independent. On Windows and Linux, **Sign in** launches the remote provider CLI in the Mac terminal drawer. Follow its sign-in instructions on the host. **Remote** can copy a global managed server into that Session’s project, enable or disable it and remove it. Only configuration is copied. Environment variable names resolve on the destination. Review arguments and URLs before copying. Use **Sign in** only for servers that support OAuth.

## Manage project skills

Select a Session and open **MCP servers → Project skills**. The list combines project and account skill directories, grouping copies by name. **Hide** removes the name from local composer suggestions and asks Codex and Claude Code to disable it on subsequent turns in this exact working directory. **Enable** removes the override. Changes do not delete skill files or affect other projects. Remove any hidden skill still attached to a draft before sending it.

On a remote computer, update `interlinked-host` first. The helper loads the host’s configuration and saves project skill choices on that computer. Antigravity may still discover installed skills independently.

## Verify the native preview

From `crates/interlinked` on macOS, run the offscreen WebKit test. It checks script execution, frame isolation, blocked fetch and peer connections, MCP initialization, tool input and result delivery, and rejection of an attempted tool call.

```sh
probe=$(mktemp -d)
clang -mmacosx-version-min=13.0 -fobjc-arc -fblocks -framework AppKit -framework WebKit -framework PDFKit tests/preview.m -o "$probe/check"
"$probe/check"
```
