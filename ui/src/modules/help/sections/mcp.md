---
id: mcp
title: MCP
group: Infrastructure
route: mcp
summary: Govern every MCP tool call your agents make, and expose Otto's own tools to external MCP clients behind tokens, approvals and an audit log.
---

## What it's for

MCP (Model Context Protocol) is how coding agents call tools. The MCP page puts Otto in the path of those calls:

- **Requests** — what waits on you. Each card says what the agent wants to do in words, who asks and what it acts on, with **Approve** and **Deny**; **Raw arguments** is one click away. When nothing waits, four sentences say how many external servers are connected, how many tools agents may use, what asks first and how many calls were denied this week, each with one link. The **History** of every call sits under the queue.
- **Access** — Otto's own tools, one line per tool: a switch, what happens **when an agent calls it**, and **why**. Pick a tool to see and edit its rules beside it. The profile menu at the top shows and manages named sets of tools, and **For every tool** holds what applies to all of them.
- **Connections** — **Connect a client** (setup, access tokens, network access, troubleshooting) and your external MCP servers (GitHub, Linear, Blender…). Each server has its own page with its tools, allowlist and policies.
  Every server shows how it **runs**: *Through Otto* (allowlist → per-tool switch → policy → risk and approval → optional dry run → execute → audit) or *Direct* (the agent CLI launches it from `.mcp.json` under its own tool names, badged **No policy or audit**). ⋯ switches a server between the two; tools that run through Otto reach agents as `mcp__<server>__<tool>`, so skills and prompts that name the direct tools need updating. Settings ▸ MCP servers now opens this page.

The page opens on Requests (`#/mcp`). The other tabs live at `#/mcp/access` and `#/mcp/connections`. Older links such as `#/mcp/approvals`, `#/mcp/otto`, `#/mcp/profiles`, `#/mcp/servers` and `#/mcp/activity` keep working. On a phone the tool and its rules open as a sheet from the bottom.

## Getting started

1. Open **MCP** in the sidebar (Infrastructure). Pick a workspace in the sidebar first: session attachment and external servers are per workspace.
2. On **Access**, under **For every tool → Sessions here**, leave **Give sessions in _workspace_ Otto's read-only tools** on so new agent sessions there get Otto's built-in tools. It applies to sessions started from now on.
3. Pick a category (or search) and turn on the tools agents may use. Each line says what a call to it leads to; **Turn on all** and ⋯ change everything listed (point at that row to see its ⋯). A tool's own **⋯ → What it does** shows its description.
4. To let an outside client use Otto, turn on **Outside clients → Let external clients use these tools**, open **Connections → Connect a client**, choose **New token**, then copy the install snippet or the `claude mcp add --transport http …` command. The token is shown once.
5. To govern a third-party server, open **Connections** → **Add server**, fill in the form (or start from a template), then **Discover** its tools and turn it on.
6. Approve or deny waiting calls on **Requests**; the history is right under them.

## Reconnect after an update

Open **Connections → Connect a client → Connection troubleshooting**. Choose **Local stdio bridge** if your client starts a helper to reach Otto on the same Mac. A direct HTTP client uses no local helper.

- **Otto is unavailable.** Leave the client open. A running helper retries after a temporary catalog error. It can also request a refresh when it detects a local restart. If the client was idle during the restart, check the connection and tools in that same session when Otto returns.
- **Tools listed but disconnected.** The client may still show an old list. Check the full status in the affected session. A successful check in another session only tells you that session can connect. In Claude Code, look for a tool fetch failure even if the message starts with “Connected”.
- **The client reports a stopped helper or end of file (EOF).** Choose **Bridge closed after update**. Refreshing the tool list cannot reopen a closed connection. Only the affected client needs a new helper.

Before repeating an interrupted action, check **Requests** and the destination. The action may have finished or still need approval.

If the helper stopped or the list still looks out of date, wait for Otto to return and for active work to finish. Check the affected conversation. **Last reported connected** describes an earlier result. A configured tool count can differ from the tools loaded in this thread.

- **Codex in Otto Threads** — in your idle thread, choose **⋯ → MCP servers → Reconnect Otto…**. You need edit access and a running Codex process with Otto enabled. Other helpers in that process may also restart. Otto checks the connection and tool count in this thread without starting a turn.
- **Interactive Claude Code** — open `/mcp`, choose the affected Otto server and select **Reconnect**.
- **Standalone Codex CLI** — when active work finishes, exit the affected CLI. Run `codex resume` in the same project and pick your saved conversation. Check `/mcp` for Otto’s tools.

For scripted clients, reconnect the transport, then request a fresh tool list before resuming. Check the status again after reconnecting. A helper can announce a new list while an idle client continues showing the old one.

## Everything it can do

**Access (Otto's own tools)**

- **When an agent calls it** and **Why** — worked out from the rules in force, not from the tool's name. **Runs · Read-only** needs nobody. **Asks you · Default** waits for a person. **Always asks you · Can’t be undone** asks every time. **Runs for 1 session · Rule: …** names the rule that lets it run. **2 tokens skip it** means calls made with two of your access tokens, which were given write access, run without asking. **Usually runs** still leaves one case to a person, and the tool's pane says which.
- **Turn on all** / **Turn off all** change what is listed: the whole catalog, one category, or only what matches your search. Check the number of writes in the confirmation before applying. Approval rules and token permissions stay as configured.
- **Search** finds a tool by name or by task (`create a PR | file a Jira story`) in every category. Results under **For what you want to do** also reach session tools and REST operations.
- **Profile menu** — show only the tools of one profile, or **Manage profiles…**. **Make default** sets the initial choice for new sessions; **Connect from outside** shows the selected profile’s **.mcp.json**, **HTTP** and **Codex** tabs.
- **A tool's rules** — pick the tool. Each rule card says where it holds, which calls it covers and when it was added, with **Edit rule** beside it. **Add a rule** starts one for this tool.
- **Rules** — the opt-in way to let tools that can change things run without a human approval (e.g. agents opening PRs with `otto_create_pr`). A tool's pane has **Run without asking in all workspaces** (Slack posts and reactions have one switch for the bot and one for you). A category's ⋯ has **Auto-approve eligible _category_ writes**. **Rules → New rule** narrows a rule to one workspace or one agent session, including a structured thread; the line then says **Runs in 1 workspace** or **Runs for 1 session**. Every auto-approved call is still audited as **Auto approved**, naming the rule. Irreversible tools (merging a PR, cluster actions, producing to a live queue or topic, arbitrary HTTP requests, hard deletes) are never covered by a category and need a per-tool rule plus a second confirmation. Turning a tool off drops its per-tool rules, so turning it on again starts gated.

**Access → For every tool**

- **Use Code Mode (v2) by default in all workspaces** — saves the mode for new sessions across restarts. Existing workspace overrides stay in effect. Choose **Use default** under **Tool mode for this workspace** to follow the shared setting again.
- **Give sessions Otto's read-only tools** — per workspace, gives new agent sessions Otto's tool server (`ottod mcp-tools`). Otto's sessions also get every catalog tool you enabled that the session server doesn't already serve natively (for example `otto_create_pr`), through the same gate.
- **Let external clients use these tools** — serves the enabled `otto.*` tools over stdio (`ottod mcp-server`) or HTTP (`/api/v1/mcp/http`). Off by default.
- **From external servers** — whether the built-in tools are attached, plus the governed gateway tools from external servers (named `mcp__<server>__<tool>`). **Copy** copies the names; **Refresh** reloads them.

**Connections → Connect a client**

- **Setup** — the `.mcp.json` install snippet, the loopback HTTP URL and a ready `claude mcp add` command, each with a copy button.
- **Connection troubleshooting** — select the transport to see which Mac to check. Direct HTTP connects to the host without a helper. On another Mac, `localhost` points back to the client. Compare shared setup instructions with **Settings → Daemon** on the host. If the installed client cannot use direct HTTP, choose a supported setup such as the paired bridge. That helper runs on the client Mac and connects to a saved remote computer. The local bridge uses Otto on the same Mac as the client.
- **Copy connection summary** — choose a symptom and optionally enter the elapsed milliseconds from the client and its last successful connection in local time. The summary shows the reported phase separately from Otto’s catalog timing and omits addresses, raw errors and tokens. Changing transport clears the client observations.
- **Network access (advanced)** — lets remote clients reach `https://<host>:<port>/api/v1/mcp/http` over TLS with a self-signed certificate. Pick a port other than the daemon's loopback port. Off by default; restart the daemon to apply.
- **Access tokens** — **New token** with an owner (you or another user), a label, an optional workspace pin, **Allow tools that can change things** (otherwise read-only) and **Restrict to specific tools** (otherwise every enabled tool). Each row shows the label, prefix, owner, scope and last use, with **Rotate** (replaces only that token, shown once) and **Revoke**.

**Cross-workspace references for agents**
- The list tools (`otto_list_workflows`, `otto_list_connections`, `otto_list_repos`, `otto_list_workspaces`, `otto_list_issue_accounts`…) span every workspace you can read, current one first.
- Wherever a tool takes an id, an agent can pass a name instead: a repo name, path or `owner/repo`, a connection, cluster, workflow, vault or room name, a Jira key, a Confluence URL. An ambiguous name is settled by your current workspace when possible; otherwise the error lists the candidates.
- A reference never resolves to anything you couldn't already list. A workspace-pinned token is re-checked against the target's real workspace.

**Connections → your servers**
- **Add server** — name, transport (**stdio**: a local command with arguments and env; **http**: a Streamable HTTP URL with headers), description, and secret env or secret headers stored in the macOS Keychain and never shown again. **Advanced** sets the injection risk (low, medium, high) and default tool access (allow, deny). **Enable now** is off unless you tick it.
- **Templates** — start from a preset (Blender MCP). Templates never start enabled and default to deny.
- **A server's page** — how it runs, where it is available, its command or address, health with latency, injection risk and an on/off switch, with **Discover**, **Edit** and, in ⋯, **Check health**, **Manage access…**, **Available in…** and **Delete…**.
- **Tools** — for each tool, what a call leads to and why, its risk (read, write, dangerous, unknown), injection risk, **Enabled** switch, **Approval** switch and **Override risk**. A key icon marks a human-pinned risk label, which rediscovery never lowers.
- **Test a tool** — run any tool with JSON arguments through the full pipeline, with **Dry run (preview only)** on by default. Shows the decision, reason and result, or the approval id when it is waiting.
- **Automatic labelling** — risk and injection labels come from the tool's MCP annotations and name or description keywords. A tool with no signal is treated as `write`; one that reaches untrusted content is `high` injection risk.
- **Health sweep** — enabled servers are re-probed in the background every 5 minutes by default.

**Allowlist and policies** (on a server's page, or all servers at once with **Policies** in the header)
- **Allowlists** — per-workspace allow or deny entries per server, optionally per tool (blank covers the whole server). A deny always wins; with no match the server's default tool access applies. **Add entry**, then **Save**.
- **Policies** — policy-as-code rules, global or per workspace, with an effect (allow, deny, require approval, require dry run), a priority, an enabled switch, a reason and a JSON match on `server_id`, `server_name`, `tool`, `tool_glob`, `risk_label`, `min_injection_risk`, `mutating`, `direction`, `caller_kind`, `workspace_id`. The most restrictive matching rule wins regardless of priority.
- **Export** / **Import** the whole ruleset as JSON (append, or **Replace all existing rules**).
- **Evaluate** — pick a server and a tool name, then **Preview decision** to see what a call would get, step by step. **Rules** for Otto’s own tools never apply to these servers.

**Requests**
- **The queue** — dangerous tool calls and `otto.ask_human_approval` requests, with redacted arguments, risk, requester and expiry. Add an optional note, then **Approve** or **Deny**. **Show decided too** shows history. The queue refreshes every 5 seconds and when you return to the window; the **Requests** tab counts pending items.
- **History** — every governed call (tester, gateway, external clients, `otto.*` tools) with time, server, tool, decision, direction, success, latency and bytes. **Filters** narrow by server, tool and decision.
- **By tool** — calls, errors, error rate, average and max latency, average and total bytes, and last call per tool.

## Keyboard shortcuts

| Keys | Action |
|---|---|
| Esc | Close the **Allowlists and policies** drawer |
| J / K | Select the next or previous request while the queue has focus |
| A / D | Approve or deny the request whose card has the focus |
| ↩ | Apply the tool filter in **History → Filters** |

There are no other shortcuts specific to this page. For app-wide keys, see [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts).

## Tips and limits

- **Permissions.** Viewing needs the MCP feature. Changing Otto's tools, tokens, network access and policies needs MCP admin. Only the owner can add an external server or change its command, URL, headers or secrets, because a stdio server runs a command as the Otto daemon. Per-server **Manage access…** rules can delegate discover, invoke, configure, approve and access management, down to single tools.
- **Enabling is not approving.** Turning on an `otto.*` tool that can change things makes it callable; each call still waits for approval until a rule covers it. Turning off ordinary approvals leaves mandatory requests in place.
- **Slack** — the bot and you have separate permissions. Pick the tool in **Access** and turn on **As the bot: send without asking**, **As you: send without asking**, or both. “As you” covers every channel and direct message. To allow one channel only, choose **Check Slack approval rules → As you**. File uploads and read markers always ask. Check **Requests → History** for the rule used. A provider can also ask for permission separately.
- **Write tokens skip the prompt.** A token created with **Allow tools that can change things** counts as a deliberate grant, so its calls don't ask per call. They are still scope-checked and audited.
- **Approvals are single-use** and bound to the exact arguments; changed arguments need a new approval. They expire after 120 minutes. You can't approve your own direct request, but you can decide requests raised by your own agents.
- **Policies and allowlists govern external servers only.** They never add an approval to an `otto.*` tool.
- **Raw access.** An enabled external server is also written into session `.mcp.json` files, so an agent can call it directly outside the gateway. Keep a server disabled unless that is acceptable; the audit only covers calls routed through Otto.
- **Remote servers** must be public URLs; loopback, private and cloud-metadata addresses are refused. Use header or token auth, or **Sign in** when the server asks for it.
- **Dry run never calls the tool.** It validates and shows what would be called, so it can't reflect the tool's own validation.
- Results are redacted and capped at 500 rows. Cost in dollars isn't metered; bytes are the proxy.
- An MCP token can only reach the MCP endpoints, never the rest of Otto's API.
- **Direct servers skip Otto.** A server set to *Direct* is written into `.mcp.json` when a session starts and the agent calls it directly: no policy, approval or audit. Switch it to *Through Otto* from ⋯ when its calls should go through Otto. The old **Settings → MCP servers** link opens **Connections** here.

## Related

- [Settings](#/walkthroughs/settings)
- [Agents](#/walkthroughs/agents)
- [Database Explorer](#/walkthroughs/database)
- [API](#/walkthroughs/api)
- [Plugins](#/walkthroughs/plugins)
- [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts)
