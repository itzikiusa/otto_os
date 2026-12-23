# Use another Mac’s Otto from Claude Code or Codex

Claude Code can connect directly over HTTPS on your LAN. For the paired stdio bridge used by Otto workspaces, Claude Code or Codex, see [Pair and authorize](#pair-and-authorize). These steps cover Otto’s built-in self-signed listener.

## Claude Code on a developer Mac without Otto

1. On the host, open **Settings → Daemon**. Enable the network listener on a trusted LAN and restart if prompted. Under **MCP → Access → Outside clients**, let external clients in, then issue each developer a scoped token under **MCP → Connections → Connect a client**. Send tokens through a secure channel.
2. Under **Settings → Daemon**, choose **Copy certificate**. Expand **Use Claude Code directly on the LAN**. Select the reachable address if several appear, then choose **Copy MCP configuration**. The current daemon supplies the public certificate and active port, even when saved settings are pending restart.
3. On the developer Mac, save the public certificate as plain text in `~/otto-lan.pem`, including the BEGIN and END lines. Compare the SHA-256 fingerprint with the host owner before using it. Run `openssl x509 -in ~/otto-lan.pem -noout -fingerprint -sha256` and ignore differences in case and colon separators.
4. In the trusted project root, paste the configuration into `.mcp.json`. If it exists, merge the new entry under `mcpServers`. Keep the literal `${OTTO_REMOTE_TOKEN}` reference. Never put a token in project files.
5. Choose **Copy zsh command** and run it from the project directory. Paste the token at the hidden prompt, approve the project server in Claude Code, then check `/mcp`. This sets `NODE_EXTRA_CA_CERTS` for the launched process. If you already use a company CA bundle, use a separate combined PEM file containing both certificates instead of replacing the company bundle.

Otto is designed to keep the certificate during an app update. If the LAN addresses change, the daemon may reissue it on restart. Verify the new fingerprint, replace `~/otto-lan.pem`, update the URL if needed and restart Claude Code. Copying from Otto does not automatically change files on other computers.

## Check a shared setup

When using instructions such as `Otto-Claude-Code.zip`, check the actual
connection type and the version installed on **each** computer. An older
example might use an address from the author's Mac. Compare it with the
current address shown in **Settings → Daemon** on the Mac running Otto.
Keep any existing listener settings unchanged during diagnosis.

| What the client uses | Where it runs | What to compare |
| --- | --- | --- |
| Direct HTTP or HTTPS | The client talks to Otto itself. | The host's active address, port and `/api/v1/mcp/http` path. An example such as `otto.local` works only when it resolves to that host on the client network. |
| Local stdio bridge | The client starts its helper on the same computer. | The installed helper and the local Otto version. Reconnect the affected client if that helper exited during an update. |
| Paired remote bridge | The helper runs on the client Mac and reaches another Mac's Otto. | The saved computer and the active address on the remote Mac. |

In a client address, `localhost` and `127.0.0.1` mean the computer running
that client. They do not name a different Otto host. A refusal from
`localhost` says nothing about whether that other Mac is reachable.

On the Otto host open **MCP → Connections → Connect a client →
Connection troubleshooting**. Choose the client transport to see which
computer to check. For a paired bridge, compare **Settings → Remote
computers** on the client with **Settings → Daemon** on the host. If you
change the transport, the client observations reset so a previous
connection’s timing stays out of the new summary.

Choose the message shown by the affected client. A missing server or
unsupported transport is a setup issue. A
refusal is a connection issue. A version negotiation timeout means the
client did not finish initialization in time. Enter the reported duration,
for example `5000` for a 5000 ms timeout. A connected client with no tools
needs a catalog check. Compare the enabled tools and refresh the client
catalog. If the installed version cannot use its configured transport,
use a supported setup such as the paired bridge where available.

Check the tool list **in the affected client**. Choose **Tools visible** or
**Tools missing** to record what you saw and when you recorded it. A catalog
retry in Otto leaves this observation alone. Changing the symptom clears
the tool check. Each phase keeps its own elapsed time. Switching back to
initialization restores the time you entered for that phase. Reloading the
page clears the whole report.

Before repeating an interrupted action, check **MCP → Requests** and
the destination. The action may already have finished. Check pending
approvals separately.

**Copy connection summary** includes only the displayed diagnostic text.
Client observations are optional and unverified. The measured local
catalog duration and last successful catalog read describe Otto's own
view. Neither proves another computer connected. Share the summary and
version numbers instead of raw client logs or configuration files.

### Separate a client restart from host downtime

Record a separate summary for each affected connection. A restart of a
local app can stop its helper, while a direct HTTP client connected to
another host has no dependency on that helper. A restart or sleep of the
computer **hosting** Otto can interrupt every client using it.

| Reported state | Next step |
| --- | --- |
| Client reconnecting | Note whether that client reconnects automatically. Check its tool list afterward. Leave working clients alone. |
| Local service unavailable | Keep the client open while Otto restarts. Once Otto returns, check the connection and tool names in that client. [Automatic refresh](#when-tools-refresh-automatically) depends on the helper and client. |
| Local bridge closed | A refresh cannot reopen a closed connection. [Resume standalone Codex](#resume-standalone-codex-after-a-local-helper-exits) or follow the [local recovery steps for Otto Threads or Claude Code](mcp-control-plane.md#recover-a-local-mcp-connection). Leave working clients alone. |
| Paired bridge closed | The helper (`ottod mcp-server --remote …`) runs on the client Mac, and a catalog refresh cannot reopen closed standard streams. Check the saved host in **Settings → Remote computers** on the client Mac, then reconnect or restart only the affected client once the remote host is reachable. |
| Host unavailable | Check whether the host is awake, on the expected network and finished updating. Record when it was last reachable. |
| Host configuration changed | Compare the current host address with the saved destination. Confirm the change with the host owner before updating the client. |
| Access denied | Stop automatic retries from the affected client. Ask the host owner to review its access. |

These are reports entered by a person. Refreshing the Otto catalog updates
the local measurement only. Keep the client observation until you have
checked the client itself. Changing transports clears the old observation.

### When tools refresh automatically

An updated local session helper (`ottod mcp-tools`) retries temporary catalog
errors. When it uses the configured `127.0.0.1` port and the daemon’s data
directory, it starts watching the local startup marker after its first tool
listing. If the helper stays running, it reads the catalog again when the
marker changes after a restart and sends
`notifications/tools/list_changed`, even when idle. It can also send that
notice when it detects a changed list after a tool call.

The client decides whether to fetch the new list automatically. If the list
looks stale, request a fresh list in that client once Otto is available.
The local and paired `ottod mcp-server` bridges, direct HTTP or HTTPS clients
and helpers from the released v0.7.25 build do not use this restart watcher.

### Resume standalone Codex after a local helper exits

**Check the connection status even if new tools appear.** In three offline
trials with standalone Codex CLI 0.177.4 and a local `ottod mcp-tools`
helper, `/mcp verbose` showed `otto: failed (2 tools)` after the helper exited.
A short-lived helper fetched the new list, but the conversation stayed
disconnected.

1. Once Otto is available, run `/mcp verbose` in the affected conversation.
   Check the status beside the Otto server name. A tool count alone cannot
   tell you whether the connection recovered.
2. If the helper exited and Codex still says `failed`, wait for active
   work to finish. For a saved conversation, exit only that Codex CLI with
   Ctrl-C. Keep the `codex resume <id>` command it prints.
3. Run that command in the same project. Confirm the original conversation
   reopened, then run `/mcp verbose` again. Look for `connected` and the
   expected tool names. If it still says `failed`, check the
   [client setup](#check-a-shared-setup) before continuing.
4. Before repeating any interrupted action, check **MCP → Requests**, pending
   approvals and the destination.

Each trial resumed its original saved conversation by ID. A new helper
stayed running and Codex showed `otto: connected (3 tools)`. The counts
came from a test catalog that changed between checks. The conversations
were idle, with no model turns. These trials did not establish automatic
reconnection, recovery of work in progress or recovery over a paired bridge.

### Surviving vs closed helpers, directions and supported limits

**Surviving vs closed helpers.** Replacing the `ottod` binary on disk during an
update or rollback does not restart the daemon and does not terminate a
running helper. A **surviving** helper keeps its original process, code image
and open standard streams (`stdin`/`stdout`), and unaffected sibling helpers
stay open when another client's helper exits or is replaced.

**The version number alone cannot identify the restart behavior.** The
released and updated builds tested both reported `0.7.25`. Check which build
the client launched for its local `ottod mcp-tools` helper.

- **After updating from the released v0.7.25 build**, a surviving release
  helper keeps its open pipes but lacks the idle restart watcher. Request
  a fresh list after its 30-second cache window or relaunch the helper.
- **After rolling back to the released v0.7.25 build**, a surviving updated helper still
  watches the local startup marker and requests a refresh when that marker
  changes, while newly launched helpers run the rolled-back binary.

Once a helper exits or is terminated (**closed**), its standard streams stay
at EOF and cannot be reused. Refreshing the tool list cannot reopen closed
pipes; only the client that owns that helper can launch a fresh one.

**Directions.** Check which computer runs the helper and which direction each
request travels before restarting anything:

| Connection path | Helper location & direction | Restart / update effect | Recovery when interrupted |
| --- | --- | --- | --- |
| Local session helper (`ottod mcp-tools`) | Same Mac → local `127.0.0.1` daemon | A daemon restart can interrupt catalog reads. An updated helper watches the startup marker after its first listing and requests a refresh. | Keep the client open while the helper runs. If it exits (EOF), [resume standalone Codex](#resume-standalone-codex-after-a-local-helper-exits) or follow the [recovery steps for Otto Threads or Claude Code](mcp-control-plane.md#recover-a-local-mcp-connection). |
| Local outward bridge (`ottod mcp-server`) | Same Mac → local daemon (`kind='mcp'` token) | Fetches tools on client request only; does not watch the startup marker or emit `list_changed` notifications. | Request a fresh tool list once Otto returns; if closed, reconnect or restart only that client. |
| Paired remote bridge (`ottod mcp-server --remote …`) | Client Mac helper → host Mac `POST /api/v1/mcp/http` | Restarting Otto on the client Mac never restarts the remote host (though it may stop a client-owned helper). Host downtime fails per-request HTTPS calls without closing standalone local pipes; no marker watcher, no `list_changed` and no automatic HTTP retries. | Wait for the host and issue a fresh client request; if the helper closed, reconnect or restart only that client on the client Mac. |
| Direct HTTP or HTTPS | No local helper; client Mac → host Mac `POST /api/v1/mcp/http` | Independent of any local Otto app or helper restart on the client Mac. Affected only by the host Mac's daemon/network or the client's own network/process. | Wait for host or network return, then refresh the client's tool list. |

**Supported limits and unverified boundaries.**

- **No automatic replay of interrupted tool calls.** Neither the local
  `ottod mcp-tools` catalog retry loop nor the paired remote bridge repeats an
  interrupted `tools/call`. Check **MCP → Requests**, pending approvals and
  the destination before repeating a write.
- **Transport and protocol boundaries.** `POST /api/v1/mcp/http` is
  request/response only (`GET /api/v1/mcp/http` returns `405`; there is no
  standalone SSE stream). Direct HTTP or HTTPS has no helper to close
  (**Bridge closed after update** does not apply). The paired remote bridge
  requires a plain `https://` origin and a 64-character SHA-256 leaf
  fingerprint, refuses redirects, disables automatic HTTP retries and enforces
  an 8-second connect timeout and a 32 MiB response limit.
- **Unconfirmed client state.** Otto's troubleshooting panel measures only
  Otto's own catalog read and never contacts external clients (copied summaries
  record `Client connection and negotiation · Unverified`). A cached tool list
  in a client cannot confirm a live connection.
- **Boundaries of local verification.** In separate tests, scripted clients
  refreshed synthetic catalogs through surviving helpers after a local daemon
  restart. Other trials covered explicit helper relaunch, binary replacement
  and rollback. The standalone Codex result above covers manual resume after
  a helper exit. Vendor client continuity across daemon restarts, signed
  updates, sleep, mixed daemon versions, interactive Claude Code recovery,
  pending approvals and two-computer recovery remain unverified.

### Check a recovery on two computers

For a planned check, use a separate test host and a standalone direct
client on another computer. Keep the client open and leave access and
approval settings unchanged. Record the client and host versions, the
transport and the last successful client tool-list refresh. Use a fresh
read each time. A cached list or a successful read in Otto's troubleshooting
panel cannot establish that the client reached the host.

Observe each event separately. Start the next observation only after the
client can refresh its list again.

| Event | What to record |
| --- | --- |
| Only the Otto app on the client computer restarts | While the host stays available, check the direct client before, during and after the restart. Record any disconnect, reconnect or failed refresh as an interruption. If you missed the restart window, leave continuity unverified. |
| The Otto host updates | Record when the host becomes ready and the first fresh list in each affected client. Include the host version before and after. |
| The client loses its network connection | Record when connectivity returns on that computer and when that client next refreshes successfully. Record another client's observation separately if available. |
| The host sleeps | Record wake time, host readiness and each client's first successful refresh separately. |

Measure each client's recovery from service availability or network return
to its first confirmed refresh. Record whether it reconnected on its own
or required a manual step. If access is denied or configuration changed,
pause and record that state separately. Leave missing times unknown.
Keep addresses, configuration files and raw logs out of shared notes.

## Pair and authorize

1. On the Mac hosting the tools, open **Settings → Daemon**. Enable the network listener only on a trusted network, restart the daemon if prompted, and find its HTTPS address and SHA-256 certificate fingerprint.
2. On the Mac running the agent, open **Settings → Remote computers**. Pair the HTTPS address. Compare the entire fingerprint with the one displayed on the host Mac before trusting it.
3. On the host Mac, open **MCP → Access → Outside clients** and turn on **Let external clients use these tools**. Enable only the tools you want to share.
4. On the agent Mac choose **MCP setup** for the paired computer. Select the workspace option or a standalone client.

## Start sessions from Otto

In the desktop app, the local owner can choose **Otto workspace · Claude Code and Codex** in **MCP setup**. Select a trusted workspace. On the host Mac, choose **MCP → Connections → Connect a client → New token** and grant only the access that workspace needs. Paste the token into the masked field on the agent Mac and choose **Enable for workspace**. Start a new session and check `/mcp`. There is no shell export or configuration file to edit for this path.

This adds a **Direct** server to the selected workspace. The host Mac governs tool access, approvals and audit. The local MCP gateway does not intercept the calls. Other supported native agents in the same workspace may also receive this server. Otto uses its existing secret store and private launcher files. Disable or remove the entry in **MCP → Connections** before forgetting a computer. Revoke the remote token to cut off already running sessions. To change a certificate, disable the old server, verify the new fingerprint and set up the new entry.

## Start a standalone client

On the agent Mac choose **Copy configuration** to copy the server entry without its token. Then choose **Copy zsh command** and run the command in Terminal. For a single macOS **zsh** session it prompts for the token without displaying it and exports it for the client. The command looks like this, with the variable name specific to the paired computer.

```zsh
read -rs 'OTTO_REMOTE_MCP_TOKEN_0123456789ABCDEF?Remote MCP token ' && export OTTO_REMOTE_MCP_TOKEN_0123456789ABCDEF && echo
```

On the host open **MCP → Connections → Connect a client → New token**. Grant only the tools, write permissions and workspaces the agent needs. Copy the token when shown, paste it at the hidden prompt and press Return. This credential is separate from your browser session and local Otto token.

Keep secrets out of project files, shell history and command arguments. A shell export applies only to that shell and its children. A separately launched desktop app or managed session needs the variable supplied by its own launcher.

- **Claude Code** — copy the generated JSON into the project’s `.mcp.json`. If it exists, merge the new entry under `mcpServers` and preserve the others. Start `claude` from that project, review the project server approval and check `/mcp`. [Claude Code expands environment references in project configuration](https://code.claude.com/docs/en/mcp#environment-variable-expansion-in-mcp-json).
- **Codex** — add the generated table to `~/.codex/config.toml` or the active `$CODEX_HOME/config.toml`. Preserve existing servers. Start `codex` and check `/mcp`. [Codex forwards named variables to stdio servers through `env_vars`](https://developers.openai.com/codex/mcp/).

The generated command assumes Otto is installed at `/Applications/Otto.app`. Adjust the command path if necessary. Keep the server name, arguments and variable name together.

## Trust and troubleshooting

The local `ottod mcp-server --remote … --fingerprint …` process sends requests only to the selected origin’s `POST /api/v1/mcp/http`. It verifies the exact leaf certificate fingerprint, signature, validity and host or IP before sending a bearer token. It refuses redirects and ignores `OTTO_API_TOKEN` and `OTTO_MCP_BASE` in this mode. Pairing changes no system trust settings and needs no Node CA bundle. Tool visibility, governance, approval and audit remain on the remote Otto.

- **Server missing** — run `claude mcp get <server-name>` or `codex mcp get <server-name>` from the same project and environment as the agent. Check the active configuration directory and any client policy restricting project servers.
- **Cannot connect** — confirm the listener is running and the address is current. After a certificate change, compare the new fingerprint on the host before pairing again. Replace the old server entry with a fresh configuration and use its new variable name.
- **Access denied or missing tools** — check the token on the host, its scope, enabled tools and any profile filter. Rotating the token requires updating the environment value and restarting the client.
- **Disconnect permanently** — revoke the token on the host, remove the client configuration and clear the variable. Forgetting a computer in Otto does not revoke an independently configured MCP client.
