# MCP

A **governed path** between agents and MCP (Model Context Protocol) tools, plus a way
to expose **Otto itself** as an MCP server to external agents. Otto becomes an
**outbound MCP client** that connects out to each registered server (local `stdio`
command or remote `http`), discovers its tools, health-checks it, and routes every
`tools/call` through a single **governance pipeline** — allowlist → per-tool
permission → policy-as-code → risk/approval gate → dry-run → execute → fail-closed
audit → stats. The same daemon additionally runs an **outward** `ottod mcp-server`
that exposes Otto's own `otto.*` tools — spanning **every Otto feature** (workflows,
message brokers, git/PRs, Jira/Confluence issues, the swarm, the vault, sessions,
code-review findings, product stories, usage, channels, skills, self-improvement,
scheduled tasks, …) — to other agents (Claude Code, Copilot, …) over a **restricted
token**, itself governed by the same pipeline.

## Code Mode (v2)

In **MCP → Access**, under **For every tool → Code Mode**, turn on **Use Code Mode (v2) by default in all workspaces** once. Otto saves this choice across restarts. New sessions in existing and future workspaces follow it wherever Otto’s tools are attached. The initial default is Classic v1. Earlier workspace choices remain overrides. Under **Sessions here → Tool mode for this workspace**, select **Use default** to follow the global choice again, or select a specific mode to pin it.

Connection snippets follow the global default until you make a separate choice on this device. For external clients choose Code Mode in the connection snippets, add `--code-mode` to `ottod mcp-server`, or append `?mode=code` to `/api/v1/mcp/http`. To return to v1, undo that choice and reconnect. Existing clients keep their connection mode.

To locate a switch, open **MCP → Access** and describe the action in the search field, which finds tools by name and by task. For example, enter `create a PR | file a Jira story`. Narrow the results to UI control, session tools or REST APIs as needed. Choose a result under **For what you want to do** to jump to its individual switch. The settings search includes disabled tools, uses Code Mode ranking and makes no permission changes. A session sees only the tools it may discover.

The model first sees **otto_search** and **otto_execute**. The full catalog, token selection and activity still use individual tools. Search returns only the operations visible on that connection. For example, send this to `otto_search` on an external connection.

```json
{"queries":["create a PR for my branch","file a Jira story","query our staging database"],"schemas":true}
```

Ask in everyday language with `query` or give up to 16 alternatives in `queries`. The default `match: "auto"` can ignore extra detail such as a board key, repair typos and match related words in names, groups, descriptions and schemas. The best distinct matches for the alternatives appear first. Only the visible catalog is searched. A match never chooses a repository, board, database or account for you. Verify those separately using the appropriate listing tools before you act.

If the first page misses, try a shorter description or a second wording. Use `match: "all"` to require every term, `match: "any"` for broader matches, or `names` for exact full names. To enumerate everything send `{}`, then pass each `next_offset` as `offset` until null. Use the returned spelling. Managed tools often start with `otto_` while external tools use `otto.`.

Pass this example as the `code` string to `otto_execute` on an external connection with a workspace and both tools enabled.

```rust
let w = call("otto.list_workspaces", {});
let r = call("otto.list_repos", {workspace_id: w.items[0].id});
return {name: w.items[0].name, repos: len(r.repos)};
```

The interpreter accepts JSON values, unquoted identifier keys, `let`, `.field`, `[index]`, `==`, `!=`, `if` with optional `else`, `for item in array`, `push(array, value)`, `len(value)`, `call("literal_name", arguments)` and a final `return`. It cannot compile arbitrary Rust, run a shell or open sockets. Only the selected tools can act outside the interpreter. Each operation is subject to its own checks. A script can make up to 16 calls. A failure or pending approval stops it. Check `completed` and the Activity log before continuing with the remaining steps. Replaying a script can repeat a write.

**Session tools** lists the native tools with no matching external operation. You can disable them individually in v2. Changes to canvas or scratch files, browser navigation, login and summarization require approval. Where a native tool has an external counterpart, v2 respects its catalog switch even when the classic session exposes it by default. In both v2 sections, type fragments of a name or description and use `|` to combine alternatives.

**UI control** stays with the owner of each session. An agent can search for “open the pull request screen.” If allowed by the tool switches and profile, the first step before consent is `return call("otto_ui_request_control", {});` on its own. Once the owner chooses **Allow for this session**, search again. The visible command is `otto_ui_git_tab` with `tab: "prs"`. This opens the Pull requests tab. It does not publish a PR. To narrow discovery, use `{"groups":["ui"],"query":"pull request screen"}`. **Stop** removes the commands immediately. The person's write confirmations are separate. See [Agent UI control](./agent-ui-control.md) for scope and headless behavior.

**Additional REST operations** start off. In **MCP → Access → For every tool**, open **REST API** to find and enable specific method/path pairs. This setting applies across workspaces. A scoped MCP token needs explicit operation names, no workspace pin and write permission for changes. Even a read requires a person in **Requests** to approve that specific request. A pending operation can be retried with identical arguments after approval. Turning off Code Mode in one workspace leaves these global settings intact.

Approval authorizes one attempt with those exact arguments. Otto still treats the caller as an agent. For example, approving a workflow rename allows a permitted rename, while an edit to the workflow graph can require a person even on the same route. The [additional exclusions](../../crates/otto-mcp/src/code_mode/excluded.tsv) identify operations that need a person, credentials, root access for changes or an unsupported transport. The [verification report](../reviews/mcp-code-mode/index.html) includes discovery results, successful calls, denials and instructions to repeat the checks.

Discovery provides path parameters and short contract hints where available. Use the [API contract](../contracts/api.md) for exact body fields. For instance, after enabling and granting `otto.rest_post_design_projects`, a call could be `return call("otto.rest_post_design_projects", {body:{workspace_id:"WORKSPACE_ID",name:"Demo"}});`. Administrative, secret, exempt, wildcard and selected sensitive routes are excluded. Only JSON and empty responses are supported. A response error or timeout can occur after a change took effect.

## Select tools in bulk

**Requests** shows what waits for you and, when nothing does, how many tools
agents may use. Open **Access** to review them.

- In **Access**, **Turn on all** / **Turn off all** and the matching items in ⋯
  apply to the current search, or to the whole list when search is empty. Pick a
  category to change just that group. Confirm the number of changes before applying them across
  workspaces. Existing approval rules stay in place.
- In a profile, **All** selects the listed tools. The separate **All tools**
  switch covers future additions. **None** clears the profile selection,
  including broader patterns.
- When restricting a token to specific tools, **None** leaves an empty
  selection. Select at least one tool to create it. Write permission stays
  a separate choice.

## Guide coverage

This is the definitive end-user + operator guide. It documents what the code in
`crates/otto-mcp/` (the engine, incl. `src/outward/` — the outward tool catalog,
policy lists, `route_for` and the JSON-RPC transport), `crates/otto-server/src/mcp_outward.rs` +
`mcp_capabilities.rs` + `routes/mcp_cp.rs` (the outward server, gateway, token
rotation, session attachment, and capability endpoints),
`crates/ottod/src/mcp_server.rs` + `mcp_tools.rs` (the two stdio binaries),
`crates/otto-state/migrations/0077_mcp_control_plane.sql`, and `ui/src/modules/mcp/`
actually do — the real governance stages, the outward tool list, the server command,
the token kind, and the routes.

> **For the internals/threat-model**, see the internal design doc
> [`mcp-control-plane-design.md`](./mcp-control-plane-design.md) (and its companion
> [`mcp-control-plane-plan.md`](./mcp-control-plane-plan.md)) — including §14, the
> two adversarial-review resolutions this implementation follows. This guide is the
> **user-facing** reference; it links to the design for internals rather than
> duplicating them. Related: **[Scheduled Tasks](./scheduled-tasks.md)** (whose 8
> `otto.*` tools ride on the outward surface), the
> **[daemon HTTP API](./daemon-http-api.md)**, and `docs/contracts/api.md`
> (MCP Control Plane) — authoritative for the API shape.

---

## 1. Summary

| | |
|---|---|
| **What it is** | Otto governs MCP tool calls (in the call path) **and** exposes itself outward as an MCP server. |
| **Two halves** | (A) a **control plane** for registered MCP servers/tools; (B) **Otto-as-MCP-server** — Otto's own `otto.*` feature tools (read + write, every feature) served to external agents. |
| **Outbound client** | `otto-mcp` connects out to each server: `stdio` (spawn a command) or `http` (Streamable-HTTP, SSRF-pinned). |
| **Governance** | Two entry points with the same stage order but different stage sets. **Registered servers** (`McpService::invoke`, `otto-mcp/src/service.rs`): resource access → server gate → workspace allowlist → per-tool permission → **policy-as-code** → risk/approval → dry-run → execute (re-checked at the transport) → guaranteed audit → stats. **Otto's own `otto.*` tools** (`governed_invoke`, `otto-server/src/mcp_outward.rs`): token scope → outward enable list → reference resolution → workspace pin → dangerous-tool approval with **auto-approve rules** → dry-run → execute → guaranteed audit. Policy rules apply only to registered servers, and auto-approve rules only to `otto.*` tools. After its own admission gates, each entry point hands the rest — [policy-as-code] → approval gate ([auto-approve] may clear it) → approval → dry-run → the fail-closed audit insert — to one stage runner, `otto_mcp::governance::run` (`otto-mcp/src/governance.rs`), with a named stage set (`REGISTERED_SERVERS` / `OTTO_TOOLS`) whose doc comment says which optional stage applies and why; the entry point then executes the call. |
| **Outward server** | `ottod mcp-server` (stdio) **and** the Streamable-HTTP transport `POST /mcp/http`, authenticated by a **restricted `kind='mcp'` token** that can reach only the governed choke point. Reachable over loopback HTTP and (opt-in) the TLS `network_listener`. |
| **Scoped tokens** | **Multiple** MCP tokens, each owned by a user and carrying an **McpScope** (tools / read-only / workspace pin) enforced at the choke point — different users get different access. Tokens can be revoked individually (`mcp:admin`) and rotated by `mcp:admin` when the caller owns the token or is root. |
| **Gateway** | `ottod mcp-tools` surfaces governed downstream tools (namespaced `mcp__<server>__<tool>`) and proxies them through the same pipeline. |
| **Persistence** | SQLite (migration **0077**): augmented `mcp_servers` + `mcp_tools`, `mcp_allowlist`, `mcp_policies`, `mcp_call_log`, `mcp_approvals`. |
| **RBAC** | `Feature::Mcp` (`mcp`): reads = **View**, mutations/invoke = **Edit**, posture (policy writes/import, outward config, approvals) = **Admin**; stdio registration = **Admin** in-handler. |
| **UI** | Three tabs. **Requests** (`#/mcp`, the default) shows what waits for you, one card per request: the decision in words, who asks, and **Raw arguments** one click away, with **Approve** and **Deny**; when nothing waits, four sentences — servers connected · tools agents may use · what asks first · recent denials — each with one link. The history (audit log and per-tool stats) sits under it (`#/mcp/audit` shows it alone). **Access** (`#/mcp/access`) has one line per Otto tool: its switch, what happens when an agent calls it, and why. Categories and the profile menu are beside it, and the picked tool’s pane holds its rules and, under **For every tool**, session attach, outside clients, Code Mode, session tools and the REST API. **Connections** (`#/mcp/connections`) holds **Connect a client** (setup, tokens, network access, troubleshooting) and every MCP server — *Direct* and *Through Otto* (§3.1.1) — each on its own page with its tools, allowlist and policies. Older addresses (`#/mcp/home`, `/activity`, `/approvals`, `/audit`, `/otto`, `/tools`, `/profiles`, `/servers`, `/servers/rules`) keep opening the part they named. An outage is one notice line with one Retry. Approvals refresh on the `mcp_approval_changed` event (every approval write emits it); the poll runs only while the event socket is down. The four sentences, the audit, the stats, the servers' tools and health, the auto-approve rules and Otto's own server settings follow changes made anywhere (`resource_changed`, one quiet read per burst); a denial reason or a filter being typed stays. |
| **Defaults** | Outward server **off**; dangerous-tool approval **on**; health sweep every **300 s**. |

---

## 2. Architecture — where it lives

```
                ┌──────────────────────── ottod (daemon) ─────────────────────────┐
 external agent │  otto-server (Axum)                                              │
 (Claude/Copilot│    /mcp/* , /workspaces/{wid}/mcp/*   ── RBAC: Feature::Mcp       │
  elsewhere)    │        │                                                         │
      │ stdio   │        ▼                                                         │
      ▼         │   otto-mcp::McpService.invoke ── governance pipeline             │
 ottod          │        │        │   allowlist→perm→policy→risk/approval→dry-run   │
 mcp-server ───▶│  POST /mcp/otto-tools/invoke   →execute→fail-closed audit→stats  │
 (otto.* tools) │        │        │                                                │
 kind='mcp' tok │        ▼        ▼                  SQLite (migration 0077):       │
                │  outbound MCP client              mcp_servers(+cols) mcp_tools    │
                │   stdio child / http(SSRF-pinned) mcp_allowlist mcp_policies      │
                └─────┼──────────────────────────── mcp_call_log mcp_approvals ─────┘
                      ▼
        registered downstream MCP servers (Linear, GitHub, DB, web-fetch, …)

 Otto's own agents (inward): .mcp.json → ottod mcp-tools
   ├─ first-party read-only tools: DB (otto_db_schema/_query), git PR review,
   │  product story, canvas, + feature reads (otto_list_workflows,
   │  otto_list_broker_clusters, otto_search_memory, otto_list_findings, …)
   └─ gateway: governed downstream tools via /mcp/gateway/tools + /mcp/gateway/invoke
```

| Layer | File | Responsibility |
|---|---|---|
| **Engine** | `crates/otto-mcp/src/service.rs` (`McpService`) | The `invoke` pipeline, discovery, health, the secret resolver. |
| **Outbound client** | `crates/otto-mcp/src/client.rs` | stdio + Streamable-HTTP JSON-RPC 2.0 with caps + SSRF-pinned remote. |
| **Risk labeling** | `crates/otto-mcp/src/risk.rs` | `read`/`write`/`dangerous` + `low`/`medium`/`high` injection from annotations + keywords. |
| **Policy engine** | `crates/otto-mcp/src/policy.rs` | Most-restrictive-wins matcher (`mcp_policies`). |
| **Control-plane HTTP** | `crates/otto-mcp/src/http.rs` (`api_router`) | The `/mcp/*` + `/workspaces/{wid}/mcp/*` governance routes. |
| **Outward server** | `crates/otto-mcp/src/outward/` + `crates/otto-server/src/mcp_outward.rs` | The categorised `otto.*` tool catalog (`otto_tool_specs`), policy lists, the pure `route_for` map and the Streamable-HTTP JSON-RPC framing live in `otto_mcp::outward`; the server glue keeps `/mcp/otto-tools/invoke`, `/mcp/otto-server`, the gateway and the governed pipeline. |
| **CP extensions** | `crates/otto-server/src/routes/mcp_cp.rs` | Per-token rotation and per-workspace session attachment. |
| **Capability endpoints** | `crates/otto-server/src/mcp_capabilities.rs` | `code-search`, `context-packet`, `proof-pack` (injection-safe). |
| **stdio binaries** | `crates/ottod/src/{mcp_server,mcp_tools}.rs` | The outward (`ottod mcp-server`) + inward (`ottod mcp-tools`) servers. |
| **Persistence** | `crates/otto-state/migrations/0077_mcp_control_plane.sql` + `mcp_control.rs` | The six tables + repos. |
| **UI** | `ui/src/modules/mcp/` | `mcpRoutes.ts` (addresses → tab and part), `RequestsTab` (`ApprovalsTab`, `McpHome` for the four sentences, `AuditTab`), `OttoServerHome` + `ToolCatalog` + `ToolDetail` + `EveryTool` (Access; the words come from `toolEffect.ts` / `ruleWords.ts`), `ServersTab` + `ServerPage` + `ClientsPane` (Connections), `ProfilesTab`. |

The servers in **Connections** are workspace-scoped: with no workspace selected the
page asks you to select one before managing governed servers and tools. Requests,
Access and **Connect a client** remain available without a selected workspace; session
attachment controls appear once a workspace is selected. Servers are registered
**per workspace**.

> The per-workspace `.mcp.json` config routes (`/mcp-servers`, migration 0036)
> manage the same `mcp_servers` rows as **native** servers (§3.1.1) and stay
> Exempt from `Feature::Mcp` — Otto is not in the call path of a native server.
> Their old page, Settings ▸ MCP servers, now redirects to `#/mcp/servers`.

---

## 3. Setup

Open **MCP** in the sidebar (it requires the `mcp` feature capability).
The default `#/mcp` route opens Requests: what waits for you, and the history under
it. Use `#/mcp/access` for Otto's own tools and `#/mcp/servers` for the external
servers.

### 3.1 Register a server (control plane)

Open **MCP → Connections** (`#/mcp/servers`) → **Add server**. Choose a transport:

- **`stdio`** — a local command Otto spawns (`command`, `args`, `env`). **Registering
  a stdio server requires MCP Admin**, because it runs an arbitrary command *as the
  Otto daemon* (the UI warns of this). Changing a stdio server's command later is
  also Admin.
- **`http`** — a remote Streamable-HTTP endpoint (`url`, `headers`). Requires MCP
  Edit. Every remote URL is SSRF-checked (see §9); a URL that names a local
  address by literal (`localhost`, `127.0.0.1`, a LAN or Tailscale IP) is
  connected to directly, since only the owner can set it.

Secret env values / auth headers go in the **`secret_env` / `secret_headers`** fields
— these are written to the macOS Keychain (`mcp-{id}`) and **never** stored in the DB
or returned by the API (responses list only `secret_env_keys` / mask them). The
MCP page and the workspace MCP-servers page each own one half of that blob
(`headers` / `env`); both saves hold one per-server lock from reading it through
writing the row's secret key list, so neither reverts the other.

Env keys (plain and secret) must be shell variable names (`[A-Za-z_][A-Za-z0-9_]*`):
agent sessions hand a server its env through an `sh`-sourced file, so any other key
could never reach it. Both save routes refuse one with a 400 naming the key, and the
form flags it inline. A server name may be any text: Codex sessions attach a name
that isn't a bare key ("Linear MCP") under a codex-safe key (`Linear_MCP`), and skip
it (with a daemon warning) only when that key collides with another server's.

Select a server to open its page (`#/mcp/servers/<id>`): how it runs, its health, its
discovered tools with what a call to each leads to and why, the tester, and its own
**Allowlist** and **Policies**. Per-server actions include **Discover**, **Check
health**, and **Delete**. **Policies** in the page header opens the allowlists and
policies of every server at once, with import, export and the evaluator.

On create/enable Otto **discovers** the server's tools (`initialize` + `tools/list`),
labels each (§6), and upserts the catalog. A background **health sweep** runs
every `mcp_health_interval_secs` (default **300 s**; `0` disables it). A server
— **stdio** (probing one means starting its process) or **HTTP** (a fresh
connection, DNS + TLS + `initialize`) — is only checked when a governed call
used it in the last 6 hours, over its parked session when one is live; unused
servers keep their last health until used or until you press **Check health**.
Each client parks up to **two** sessions: a call waits up to 250 ms for a busy
one before it opens the second, so parallel calls to one `npx` server rarely pay
a fresh spawn.
A tool call has **no time limit**: what a tool does may take as long as it needs.
After 10 s a call gives its session back and goes on over its own connection (at
most eight such calls per server; more wait for their turn), so a long call never
keeps others from the server. It ends with its answer, when the server exits or
the connection breaks, or when its caller gives it up: the server then gets
`notifications/cancelled` and the connection is closed. A call that may have
reached the server is never sent again. Connecting, listing tools and a ping keep
their 20 s. Governed calls
also record health as they go: a transport failure marks the server unhealthy,
any answer marks it healthy (written only when the status changes).

### 3.1.1 Native and governed servers

`#/mcp/servers` is the one place every MCP server of the workspace is managed.
Each row says how it **runs**:

| Runs | Who launches it | Tool names in the agent | Governance |
|---|---|---|---|
| **Direct** (native) | the agent CLI, from each session's `.mcp.json` (codex `-c`, agy/grok/pi launchers alike) | the server's own (`get_issue`) | none: the row says **Runs: Direct** with a **No policy or audit** badge — no policy, approval or audit applies |
| **Through Otto** (governed) | Otto's gateway (stdio child of the daemon, or remote http) | `mcp__<server>__<tool>` | allowlist, per-tool switches, policy, approval, dry-run, audit (§4) |

There is one table, `mcp_servers`, and its `managed` column **is** the mode
(`true` governed, `false` native), so a server is never both. A native server is
also never under an Enforced access policy: it is written into a file every
session in the workspace reads, so per-person rules can't follow it
(`McpRegistryRepo::list_native_enabled` is the set written to `.mcp.json`:
enabled + unmanaged + stdio + not Enforced; the gateway and the invoke gate skip
an unmanaged Legacy server).

- **Add server** asks **Runs**: *Through Otto* registers through
  `POST /workspaces/{wid}/mcp/servers` as before; *Direct* (stdio only) goes
  through `POST /workspaces/{wid}/mcp-servers`, the route Settings used. Both are
  owner-only.
- A native row offers **Edit** (name, command, arguments, env, secret env — a
  bare `KEY=` keeps the stored Keychain value — and Enabled), the **Enabled**
  switch (written to `.mcp.json` for new sessions) and **Remove**, all through
  `/mcp-servers`, so disabling, renaming or removing still sweeps the launcher
  env files that hold its resolved secrets. Otto never connects to a native
  server, so it has no health, tools or Discover.
- **⋯ → Run through Otto's gateway…** / **Run natively…** switches the mode
  (owner only; `PATCH /mcp/servers/{id}` `{runs: "governed" | "native"}`). The
  confirm says exactly what changes: governed tools reach the agent through
  Otto's gateway under different names (`mcp__<server>__<tool>`), so skills and
  prompts that name the native tools must be updated (and the reverse).
  - *To governed*: the row becomes managed, stops being written into
    `.mcp.json` at the next spawn, and Otto runs discovery. Per-person access
    rules kept from before are enforced again.
  - *To native* (stdio only): the access policy turns Legacy — its rules are kept,
    not enforced, and come back when you switch back — and the row becomes
    unmanaged, so the next spawn writes it into `.mcp.json`.
  - Secrets never move: both modes read the same Keychain blob (`mcp-{id}`)
    through the row's `secret_ref`; no value is copied into SQLite or a log.
  - Sessions already running keep what they started with until they restart.
- The per-workspace `otto` server switch (Settings' "Connections MCP") is
  **Sessions here → Give sessions … Otto's read-only tools** in Access (§3.2); there is one copy.

**Upgrading.** Every row used to be `managed`, so a stdio server without an
Enforced access policy (one added under Settings before access policies) ran
both ways: written into `.mcp.json` and surfaced through the gateway. A
migration marks those rows unmanaged — they keep running natively and leave the
gateway. Servers with an Enforced policy (every server added since) were never
written to `.mcp.json` and stay governed. Rolling back is safe: the previous
build reads the same rows and already treats an unmanaged Legacy server as
direct-only.

### 3.1.2 Available in — one server for several workspaces, or all

A server belongs to one **home** workspace (where it was added, and where its
settings live), and a **governed** (*Through Otto*) server can also be available
elsewhere. The add form and **⋯ → Available in…** (owner only) offer:

| Available in | Where it is | Stored as |
|---|---|---|
| **This workspace** (default; every server from before) | its home only | — |
| **Selected workspaces…** | its home + the ticked workspaces (at least one) | `mcp_server_workspaces` rows |
| **All workspaces** | every workspace except Scratch, **also every workspace added later** | `mcp_servers.all_workspaces = 1`, read at query time; the chosen links are cleared |

It stays ONE row: one place to edit it, one Keychain secret blob (`mcp-{id}`),
one OAuth token set, one health state — never a copy per workspace. A wider
scope confirms first: members of those workspaces can use its tools, which Otto
calls with the credentials and sign-in it holds for the server; they can't read
or change them. A server shared into the workspace you are in shows a
**Shared from <home>** badge; one of yours shared out shows **All workspaces** /
**Shared with …**.

- **Only governed servers are shared.** A direct (native) server's command, env
  and secrets are written into agent config files, so it stays in its home: the
  control shows *This workspace* with "A direct server stays in its home
  workspace. Run it through Otto to share it." (and the dialog offers **Run
  through Otto…**); the API refuses a scope on a native server (**400**) and a
  switch to native while the server is shared (**400**).
- **Scratch and archived workspaces.** Scratch gives every user an implicit
  role, so it is never part of "all" and can't be picked (**400**). An archived
  workspace isn't reached while archived (its link is kept and counts again when
  it is restored) and is never offered in the picker.
- **One query.** Every "which servers does workspace W have / may W use server
  S" read goes through `otto_state::mcp_scope::available_in`: the Servers list
  and the gateway's tool list for a session (`McpRegistryRepo::list_for_ws`),
  the per-call check (`is_available`: gateway and UI invoke — re-checked inside
  the governed pipeline, so a call approved after the scope was narrowed is
  refused — and allowlists) and who may use it from elsewhere
  (`reach_workspaces`). A session in a workspace the server is shared to gets
  its tools exactly like a home-workspace session (Enabled, per-workspace
  allowlist, Enforced-policy rules all apply). Narrowing takes it out of the
  next tool list there.
- **Name clash.** Agents key gateway tools by server name
  (`mcp__<server>__*`): a workspace's own server wins over a same-named shared
  one, then the oldest shared one; the others are not available there.
- **Access.**
  - only the owner (root authority, the same rule as attaching credentials or
    commands) changes where a server is available (**403** "only the owner can
    change where an MCP server is available");
  - its settings — edit, enable, health, discover, sign-in, delete, tool
    switches, managing its access — stay with members of its home workspace
    who may `configure` it; elsewhere the row is read-only ("Shared from …:
    only its members can change it");
  - using it (`discover` / `invoke` / `approve`) needs the same role, by real
    membership, in a workspace it is shared with (Legacy: viewer to see, editor
    to invoke); a user in none of them can't see it, even when its access
    policy names them; an approval also needs an editor role in the workspace
    the call came from;
  - a call runs in a named workspace (the UI test-invoke's `workspace_id`,
    default the home; the gateway's session workspace): its allowlist,
    policies and audit apply, and the caller needs the role there;
  - an Enforced access policy still decides who may use it;
  - a member of a workspace it was shared into sees that it exists and its
    tools, never its command, env, URL, headers, secret key names, OAuth host
    or error, or where else it is shared.
- **Deleting a workspace.** Workspaces are archived, not deleted, so nothing
  disappears. A direct `DELETE` of the home workspace row is refused while the
  server is shared (it would cascade the server away); deleting another
  workspace drops only its link.
- **Archive / restore.** The links are access data (like the allowlist) and are
  not archived; a restored server is home-only.
- **Rollback.** The previous build ignores the new column and table: every server
  is simply in its home workspace again.

### 3.2 Enable the outward Otto MCP server

At `#/mcp/access`, under **For every tool**, use **Sessions here** to control whether
newly started sessions in that workspace receive Otto's built-in MCP server, and
**Outside clients** to let external clients in. The table chooses which `otto.*` tools
agents may use: one line per tool with its switch, **When an agent calls it** and
**Why**. The categories beside it narrow the list, the search looks in all of them,
and **Turn on all** / **Turn off all** change what is listed after one confirmation.

The two answers are computed from the rules in force, never from the tool's name:
the server's approval default, the tool's risk, every auto-approve rule that covers
it, and the access tokens that skip approval (only while outside clients are let in).
For example **Runs · Read-only**, **Asks you · Default**, **Always asks you · Can’t be
undone**, **Runs for 1 session · Rule: Release check**, or **Asks you · Default · 2
tokens skip it**. A registered server's tool says the same on that server's page, as
decided by the pipeline of §2 (`when_called`, CP8).

Session tools come from the inward `ottod mcp-tools` catalog, which **also** offers
every tool enabled here that it doesn't serve natively (e.g. `otto_create_pr`),
proxied through the same governed choke point — so the checklist, and the approval
setting below, apply to Otto sessions as well as external clients.

**Auto-approve — calls that change things, without a human approval (opt-in).** Turning on a
tool that can change things (a *mutating* tool) makes it *callable*; each call still waits for a human approval by
default. An **auto-approve rule** is the explicit, opt-in exception — mainly so agents
can open PRs (`otto_create_pr`) without someone clicking Approve each time. A rule
names **what** and **where**:

| | Options |
|---|---|
| **What** | one mutating tool (`create_pr`), or every mutating tool of a catalog **category** (`Git`, `Issues`, `Sessions`, `Message Brokers`, …) — a category rule also covers tools added to it later |
| **Where** | **Everywhere** (global) · **one workspace** (the workspace the call lands in — for git tools, the repo's workspace) · **one agent session** (a PTY session or a structured thread, only for its own credential, deleted with the session) |

Manage rules beside the tool they affect: select it in **MCP → Access**, then **Add a
rule**, or **Edit rule** on a card (on/off, name, note, delete). **Rules** above the
table lists every rule (**New rule**; on/off switch and delete per rule) — MCP Admin, signed in as a person: an agent session's own credential
(or any MCP token) is refused, so an agent can never auto-approve its own calls. The tool's line shows the effect: **Runs for 1 session**, **Runs in 2 workspaces** or **Runs for some calls** (an argument filter).
The tool's pane shows where each rule holds and its exact arguments beside the separate **Run without asking in all workspaces** switch; its **⋯ → What it does** adds the tool's description. In the rules list, **Audit** shows the calls a rule covered, then **Back to tools** returns to the same search.
A category's ⋯ menu offers **Auto-approve eligible _category_ writes** (a global category rule).

- **Off by default.** No rule ⇒ the call is gated exactly as before.
- **Nothing is silent.** An auto-approved call still runs every other gate (per-token
  scope, enable, workspace pin, RBAC) and is written to **Audit** with the
  decision **Auto approved** and a reason naming the rule — e.g. `auto-approved by
  policy 'Agents open PRs' (global, tool otto.create_pr) [rule 01J…]`. The governed
  reply carries `auto_approved_by: {id, name, scope, …}`. Every rule create / change
  / delete is in the admin audit log (`mcp.auto_approve.create|update|delete`).
- **Most specific rule is recorded**: session > workspace > global, and a per-tool
  rule over a category rule.
- **Guardrail — irreversible tools.** `merge_pr`, `k8s_action`,
  `produce_broker_message`, `aws_sqs_send`, `api_execute`, `api_run_automation`,
  `delete_scheduled_task`, `assistant_forget` and `query_db` act on something nobody
  can take back from inside Otto (a merge into the target branch, a live cluster, a
  message consumers already acted on, an arbitrary — possibly production — HTTP write,
  a hard delete, a committed database write). A **category rule never covers them**; a per-tool rule covers one only with
  the **second explicit toggle** `allow_irreversible` (the UI asks twice). Opening,
  commenting on or reviewing a PR, Jira/Confluence edits, messages to agents and vault
  edits (`vault_delete` is a soft trash move) are reversible and auto-approvable.
- **Disabling a tool drops its per-tool rules** (any scope), so re-enabling it starts
  gated again. Category rules stay.
- With `mcp_require_approval_dangerous` off, ordinary writes run without a prompt
  (audited `allowed`). Sensitive actions and explicit agent rules can still require approval.
- **Slack identity matters.** Agent posts and reactions as the bot can match a rule.
  Agent calls acting as you (`as=user` or `as=me`) ask by default, even when the bot
  runs without asking. Bot rules never grant personal access. A Slack tool's
  pane has one switch for each sender.
  - **As the bot: send without asking** covers the workspace's Slack bot.
  - **As you: send without asking** covers every channel and direct message, from every
    Otto workspace, for your own connected Slack account. It is off by default. Only you
    can turn it on, signed in as an MCP admin, and it covers only calls that run as you.
    With several Slack accounts there is one switch for each. If none is connected,
    connect one in **Settings → Channels → Act as me in Slack** first. A waiting request
    that acts as you offers the same choice.
  - For less, open **Check Slack approval rules**, select **As you**, check the policy and
    confirm **Allow this channel as you…**. That covers one action in one channel and one
    Otto workspace, including future replies there.

  The tool's state names who still asks, for example **Bot won’t ask · posts as you still
  ask**. It says **Runs** only when both are covered. File uploads
  (`slack_upload_file`) and `slack_mark_unread` always ask. A personal agent's own rules
  and allowed Slack workspaces still apply, and so do read-only sessions and token scopes.
  A message that starts with a link or path to a sharing, password or members page counts as a
  sensitive action and still asks, for the bot too. Disconnecting the Slack account stops
  the calls, but the permission stays until you turn it off.
  To check either sender, open the Slack tool's pane → **Check Slack approval rules**.
  Choose the sender, channel and optional session, then **Check policy**. This can read
  Slack's directory but sends no message and creates no approval or rule.
  Exact rules distinguish an omitted sender from `as=bot`, and `daily` from `#daily`.
  To allow both spellings, confirm **Allow this bot channel…** after checking the
  resolved channel ID and Otto workspace. The rule covers eligible bot calls to
  that channel from any session in scope. Existing filters stay unchanged.
  A provider can also request its own permission.

Upgrading: migration 0146 turned each tool of the old per-tool **Ask before each
call** switch (`mcp_approval_exempt_tools`) into a global per-tool rule (keeping an
irreversible one — it was an explicit per-tool choice). Policies and per-tool server
rules (§7, on the server's page) govern registered external servers only; they never
re-impose an approval on an `otto.*` tool, and auto-approve rules never lift a gate on
an external server's tool (use that tool's **Require approval** switch and risk label
there — a `dangerous` external tool stays gated while `mcp_require_approval_dangerous`
is on).

Open **MCP → Connections → Connect a client** to see
the HTTP URL, install commands, network-access controls, and **Access tokens**. A new
restricted `kind='mcp'` token is shown **once**; only its 12-character prefix is shown
thereafter. The disclosure includes this install snippet for an external agent's
`.mcp.json`:

```json
{
  "mcpServers": {
    "otto": {
      "command": "ottod",
      "args": ["mcp-server"],
      "env": { "OTTO_API_TOKEN": "<token>" }
    }
  }
}
```

`ottod mcp-server` reads `OTTO_API_TOKEN` (the restricted token) and optionally
`OTTO_MCP_BASE` (defaults to `http://127.0.0.1:<port>`). It is **off by default**
(`mcp_otto_server_enabled = false`) — nothing is exposed to outside clients until an
admin enables it. The switch does not apply to Otto's own sessions (threads and agent
sessions calling with their per-session token): they reach every tool turned on under
**Tools**, still through approval, RBAC and agent policy.

### 3.2.1 Reach it over HTTP, not only locally — the Streamable-HTTP transport

In **MCP → Connections → Connect a client → Connection troubleshooting**,
select the client transport and the message you saw. For a client on another
Mac, `localhost` and `127.0.0.1` refer to that other Mac. Use the active HTTPS
address shown by **Daemon settings** on the Otto host. A direct HTTP client
has no local Otto bridge to restart.

**Copy connection summary** copies the displayed text. The client section
shows the selected transport, symptom and phase. Enter the duration from the
client message in milliseconds and the last known client success in this
computer’s local time if available. Otto converts it to UTC. Leave either
field blank when unknown. Changing transport clears the client observations.
The second section shows Otto’s measured catalog request time, the external
tools setting and the last successful catalog read in this view. Addresses,
tokens, tool names, account details and raw errors are excluded. Use
**Refresh** or **Retry** after a catalog error. The observations survive a
retry and clear when you leave the view.

The catalog timing measures Otto’s own request. A remote client can still fail
during initialization. A negotiation timeout describes a phase, and identifying
the cause requires evidence from the affected client. A local bridge that exits
requires the owning client to reconnect or relaunch it.
See [checking a shared setup](remote-mcp.md#check-a-shared-setup) for
hostname differences, older instructions and unsupported client transports.

The stdio bridge above requires `ottod` on the **same machine**. For an external
client to reach Otto's tools **over HTTP**, the daemon also serves the MCP
**Streamable-HTTP transport** at:

```
POST {base}/api/v1/mcp/http       Authorization: Bearer <mcp-token>
```

It speaks JSON-RPC 2.0 (`initialize` / `tools/list` / `tools/call` / `ping`), one
request/response per HTTP round trip. A client points straight at the URL — no local
subprocess. Example (Claude Code):

```
claude mcp add --transport http otto http://127.0.0.1:7700/api/v1/mcp/http \
  --header "Authorization: Bearer <mcp-token>"
```

- On the **loopback** listener it works for same-machine HTTP clients.
- Over the opt-in **`network_listener`** (off by default; binds `0.0.0.0` with a
  self-signed TLS cert) it works for **remote** clients at
  `https://<host>:<port>/api/v1/mcp/http` — *MCP over HTTP, not only locally*.

**Connections → Connect a client** surfaces the loopback URL and an
advanced **Allow network access** toggle (it writes the `network_listener` setting;
a daemon restart applies it). A
`kind='mcp'` token is route-confined by the feature guard to `/mcp/http` (+ the legacy
`/mcp/otto-tools/invoke` and `GET /mcp/otto-server`), so even leaked it can never reach
a feature endpoint directly. `GET /mcp/http` returns `405` (no standalone SSE stream).

### 3.2.2 Multiple tokens, different users, different access

Instead of one token per user, an admin can mint **many scoped MCP tokens** — the
mechanism for *different users have different accesses*. Each token is owned by an Otto
user (identity + that user's base RBAC) **and** carries an **McpScope**:

| Field | Meaning |
|-------|---------|
| `tools` | bare tool names this token may call; omit/`null` = every globally-enabled tool |
| `allow_writes` | `false` (default) ⇒ every mutating tool is denied — a read-only token |
| `workspace_id` | optional pin; a call to another workspace is denied |

The scope is enforced at the **single governed choke point** (`governed_invoke`), so it
applies identically to the HTTP transport and the legacy stdio path: `tools/list` only
shows tools the scope permits (a read-only token never even sees a mutating tool), and
`tools/call` denies an out-of-scope/mutating/other-workspace call with `token scope: …`
*before* the global-enable and approval gates. The scope can never *widen* access — it
is always intersected with the server's enabled set and the owner's RBAC.

Manage tokens under **Connections → Connect a client → Access tokens**, or
over the API (`mcp:admin`):

```
GET    /api/v1/mcp/tokens            # list all (no secrets), with owner + scope
POST   /api/v1/mcp/tokens            # {user_id?, label?, scope?} → {token, info} (once)
POST   /api/v1/mcp/tokens/{id}/rotate # replace only this token → {token, info, revoked_id} (once); owner or root
DELETE /api/v1/mcp/tokens/{id}       # revoke (evicts the auth cache immediately)
```

#### Rotate a token

Choose **Rotate** on that token's row and confirm. Otto preserves its owner, label,
and scope, immediately revokes only the selected old secret, and shows the replacement
secret once. You can rotate your own tokens; only root can rotate a token another user
owns (the new secret signs in as that owner), and anyone else gets 403. Every other token — including tokens owned by the same user — keeps
working. Update the external client before dismissing the one-time secret.

### 3.3 The outward tool catalog — every Otto feature

`otto_tool_specs()` is the authoritative catalog (each tool carries `name`,
`description`, `mutating`, `category`, `inputSchema`). Each tool wraps an **existing**
daemon REST endpoint via a self-call executed **as the token's user**, so it reuses
that endpoint's native RBAC — no new privilege path. The `(tool, args) → (method,
path, body)` binding is a **pure function** (`route_for`) covered by unit tests.

Coverage by category (✅ = read tools, ⚠ = mutating tools, approval-gated):

| Category | Read tools | Mutating tools (DANGEROUS) |
|---|---|---|
| **Workflows** | ✅ list (every workspace) / get / list_runs (summary rows) / get_run (with the run's `overview`: state, headline, who it waits on, a goal's progress and hold) | ⚠ run, cancel_run, control_workflow_run (pause / resume any run; `extend` sets a goal's new budget totals on resume) |
| **Message Brokers** | ✅ list_clusters (every workspace) / list_topics / get_topic / list_consumer_groups / *consume*¹ | ⚠ produce |
| **Git** | ✅ list_repos / status / list_prs (paged) / get_pr / get_pr_checks / *get_pr_diff*¹ / *open_pr_draft*¹ | ⚠ create_pr, comment_pr, merge_pr, start_pr_review |
| **Database** | ✅ list_connections (every workspace) / *query_db_readonly*¹ | ⚠ query_db (a statement that may write, through the Explorer's own query path; the connection's read-only / production setting still refuses it) |
| **API Client** | ✅ api_list / api_get_request / api_history / api_list_presets (masked: no secret values, no tokens, JWTs as claims) | ⚠ api_execute (sends one saved request; method/new-host confirm flags), api_upsert_request (`presets` sets the request's presets), api_run_automation, api_save_preset (a login, headers or a script many requests share; its key is never shown back), api_use_preset (on requests or a whole collection) |
| **Issues** | ✅ list_issue_accounts / search_issues / get_issue / list_issue_transitions / list_issue_projects / list_issue_types / search_confluence / get_confluence_page / list_confluence_page_comments — `account_id` optional with one account | ⚠ create_issue (Markdown description → ADF; labels / priority / parent / epic / fields; createmeta pre-checks → `{key, url, verification}`), update_issue (summary / description / labels or add/remove / priority / assignee — `"none"` unassigns / parent → `{key, url, updated}`), comment_issue, transition_issue, create/update/comment_confluence_page (validated storage; each returns a read-back `verification`) |
| **Swarm** | ✅ list (every workspace) / get / list_runs / list_swarm_projects / list_swarm_tasks / get_board | ⚠ post_swarm_board, create_work_item² |
| **Vault (docs home)** | ✅ vault_list / vault_dir / vault_read / vault_search / vault_backlinks / vault_tags / vault_graph / vault_okf_validate | ⚠ vault_write, vault_write_file, vault_rename, vault_delete (delete = soft move to `.trash/`) — `workspace_id` optional on all vault tools (vaults are global; omitted → token pin, else first accessible workspace); `vault_id` may be the vault's name |
| **Design Hall** | ✅ design_list / list_design_projects / design_get / design_links / design_search / design_comments (review comments with their 2D / 3D pins; version_id, resolved narrow) | ⚠ design_assist, design_link, design_comment (optional pin_3d, or a reply with parent_id), design_resolve_comment (resolved false reopens) — the comment tools are hidden from narrow (review) sessions |
| **3D, voice & Smart mode** | ✅ list_3d_providers / get_3d_job (status, progress_pct, stage message, result artifact + version) / list_3d_jobs / list_tts_providers / list_tts_voices / list_voice_clips / get_production / list_productions | ⚠ start_3d_job (generate / gameready / rig / animate, default generator otto-forge), cancel_3d_job, export_3d_artifact, synthesize_voice (returns the clip: id, duration_ms, visemes), delete_voice_clip (irreversible), create_production (project_id: a new scene of that project), start_production, cancel_production, steer_production (comment + pins), redraw_production_item, revert_production, rebuild_production_scene, start_sound / start_music (a sound or music clip; get_audio_job ✅ / list_audio_jobs ✅ to follow), cancel_audio_job — no provider admin, no keys; hidden from narrow (review) sessions |
| **Sessions** | ✅ list / get / wait_session; linked threads of the caller's own group: thread_open / thread_capabilities / thread_answer / thread_list / thread_message / thread_read / thread_close (`remove: true` also deletes a sub-thread the caller's agent opened, once it has answered) | ⚠ broadcast_message, open_session (spawns an agent session + opening prompt), send_message (one session by id) |
| **Code Review** | ✅ list_pr_reviews / list_findings / get_finding | ⚠ start_pr_review |
| **Product** | ✅ list_stories (global library) / get_story (id or Jira key) | — |
| **Channels** | ✅ list_integrations | ⚠ test_integration |
| **Usage / Skills** | ✅ get_usage_summary / list_bundled_skills | — |
| **Self-Improvement** | ✅ get_config / list_runs / get_run / list_edits | ⚠ run, approve_edit, reject_edit, rollback_edit |
| **Scheduled Tasks** | ✅ list (every workspace) / get / list_runs | ⚠ create / update / set_enabled / run / delete |
| **Personal Agents** | ✅ list_agent_rooms / room_read / room_post (never approval-gated — persisted + user-visible) | — |
| **AWS** | ✅ aws_list_accounts / aws_s3_list_buckets / aws_s3_list_objects / aws_sqs_list_queues / aws_ec2_list_instances / aws_athena_list_tables / aws_athena_get_query / aws_eks_list_clusters / aws_logs_list_groups / aws_logs_get_insights — opt-in (off by default, content): aws_s3_preview / aws_logs_filter | ⚠ aws_athena_query (starts a billed Athena scan; poll `aws_athena_get_query`), aws_logs_insights (billed per GB scanned; poll `aws_logs_get_insights`), aws_sqs_send (produces one message), aws_sqs_peek³ — no S3 write, no EC2 start/stop |
| **Kubernetes** | ✅ k8s_list_clusters / k8s_get_resources / k8s_describe / k8s_top — opt-in (off by default, content): k8s_logs (text tail, never `follow`) | ⚠ k8s_action (restart / scale / delete_pod / rollout_* / Argo Rollouts promote-abort-retry / argocd_sync-refresh-terminate_op-app_restart / cronjob_*; destructive ones — every mutating one on a prod cluster — need `params.confirm_name == name`, and such a call is always a person's approval: it runs as the approving person) |
| **Jenkins** | ✅ jenkins_list_controllers / jenkins_list_jobs (flat, `q` + paging) / jenkins_get_build (stages, failed tests; passwords never) / jenkins_lint (the controller's Declarative linter on `text` or a workspace `path`) / jenkins_steps (the controller's own step catalogue) — opt-in (not listed by default, content; the listing is not a security boundary, see `ci.md`): jenkins_build_log (bounded: a tail of ≤ 2,000 lines / ≤ 512 KiB, one stage, or forward from an offset; redacted) | none — no tool starts, aborts, rebuilds or replays a build; controllers are host-global (lint's `path` is pinned to its workspace); hidden from narrow (review) sessions |
| **Simulators** | ✅ sim_list (iOS simulators and Android emulators: state, screen, capabilities, host readiness) — opt-in (off by default, content): sim_logs (recent logcat / the last 2 minutes of the iOS unified log) | ⚠ sim_action (boot — embedded unless `open_gui` — / shutdown / open_url / orientation / appearance / launch_app / terminate_app), sim_input (tap / swipe / text / key_event) — no screenshot tool (a frame is megabytes of base64 text); host-global; hidden from narrow (review) sessions |
| **Remote work** | ✅ remote_computers (the person's other Macs, with state and load) / remote_run_output (state, exit code and output; only runs an agent started) | ⚠ remote_run (a command of a git folder on another Mac: the approval shows the whole command, the folder and the computer, and the call then runs as the approving person), remote_run_cancel (only an agent's run) — an agent cannot pair or approve a computer; host-global, so a token kept to one workspace gets none; hidden from narrow (review) sessions |
| **Code & Context / Agents / Approvals** | ✅ list_workspaces / list_goal_loops (goal runs, then the older loops) / *search_codebase*¹ / get_context_packet / get_proof_pack / ask_human_approval | ⚠ run_goal_loop (starts a goal — a workflow run) |

¹ Off by default (opt-in): non-mutating tools that stream large/sensitive *content*
(messages, recalled knowledge, code, rows) are defined but not in `DEFAULT_ENABLED`.
² `create_work_item` is the Swarm-task create (mutating).
³ `aws_sqs_peek` is `receive-message` with visibility timeout 0 (messages stay
visible) but it increments each message's receive count — repeated peeks can
dead-letter on a queue with a redrive policy — so it is `aws_sqs:Edit` and approval-gated. The AWS/K8s tools carry
no `workspace_id` (accounts/clusters are global rows); the self-call reuses the
per-service feature grants (`aws_s3`/`aws_sqs`/`aws_ec2`/`aws_athena`/`aws_eks`,
`kubernetes`) — see [aws-console](./aws-console.md) / [kubernetes-console](./kubernetes-console.md).

**Classification rule.** Every read tool is in exactly one of `DEFAULT_ENABLED`
(surfaced when the server is on) or the opt-in set; every mutating tool is in
`DANGEROUS` (off by default, approval-gated). A unit test enforces this invariant.

**Git: finding the repo across workspaces.** A repo is registered in exactly one
workspace (`repos.path` is unique), but an agent session runs in whichever
workspace it was opened in — so the git tools never assume "this workspace":

- `otto.list_repos` / `otto_list_repos` list the repos of **every** workspace the
  caller can read (Git:View + workspace Viewer), each row carrying `workspace_id` +
  `workspace_name`, the session's own workspace first (`GET /git/repos/directory`).
  An optional `workspace_id` narrows to one workspace.
- Every tool that takes a `repo_id` (`git_status`, `list_prs`, `get_pr`,
  `create_pr`, `comment_pr`, `start_pr_review`, `open_pr_draft`, and the native
  `otto_git_pr_review`) accepts a **friendly reference** — the id, the repo name,
  a local path inside the checkout, or the remote (`owner/repo` or any URL
  spelling). Omit it inside a session to use the repo the session is working in
  (its cwd, or — for a workflow clone outside every registered path — the
  checkout's `origin` remote). Resolution is server-side
  (`GET /git/repos/resolve`, and in-process in the governed choke point).
- An **ambiguous** reference (the same name/remote registered twice) is settled by
  the caller's own workspace when exactly one candidate lives there; otherwise the
  call fails listing the candidates (id, name, workspace). An **unknown** one fails
  listing the closest matches or what IS available — the agent can retry with an
  id at once, never "search again".
- Safety: resolution only sees workspaces the effective user can read; a
  `kind='mcp'` token pinned to a workspace only sees that workspace, and the pin is
  re-checked against the **resolved** repo's workspace. The resolved `repo_id` +
  the repo's own `workspace_id` replace the caller's arguments for audit, the
  approval's workspace and args-hash (a name and the id reuse one approval) and
  execution. A repo that isn't registered anywhere is not auto-registered — add
  it under **Git → Add repository**.

**Every other id: names, not opaque ids, across workspaces.** The repo fix
above is generalised to every id an `otto.*` tool takes (`crates/otto-server/src/agent_refs.rs`):

- **Discovery.** The list tools for per-workspace objects — `list_workflows`,
  `list_connections`, `list_broker_clusters`, `list_swarms`,
  `list_scheduled_tasks`, `list_goal_loops`, `list_agent_rooms` — span EVERY
  workspace the caller can read (current first) and answer
  `{kind, items, current_workspace_id, workspace_count}`, each row carrying
  `workspace_id` + `workspace_name`; `workspace_id` narrows to one.
  `list_workspaces` and `list_issue_accounts` supply the two ids no tool used to
  list. Served by `GET /refs/directory` (inward) and in-process (outward).
- **Friendly references.** Every id argument also takes a human reference —
  a workflow / connection / cluster / swarm / scheduled task / goal loop / room
  / vault / artifact / AWS account / K8s cluster by name, a story by its Jira
  key, an issue account by label / email / base URL, a saved API request /
  automation / environment by name, a workspace by name, a Confluence page by
  URL, a Jira transition by name or target status. An issue account may be
  omitted when you have exactly one. Same error contract as repos: ambiguous →
  the candidates (settled by your current workspace when exactly one is
  there), unknown → the closest matches or what IS available. Served by
  `GET /refs/resolve` (inward) and in-process (outward).
- **Safety.** Every lookup is a self-call of the kind's own list route AS the
  caller (a short-lived token, revoked afterwards), so that route's RBAC decides
  visibility — a reference can never resolve to anything the caller could not
  already list. The resolved object's own workspace joins the arguments, and a
  workspace-pinned `kind='mcp'` token's pin is re-checked against it — for
  id-only objects (a workflow run, a session, an improvement run) the workspace
  is read back from the object. A pinned token is **denied** any tool whose
  workspace cannot be established (findings, swarm tasks, improvement-edit
  actions) instead of the old silent bypass; global rows (AWS / K8s, your own
  issue accounts, the story + design libraries, usage, skills) stay reachable.
- A plain id from an unpinned caller costs nothing extra — no lookup runs.

The same feature **reads** are also injected into Otto's *own* agent
sessions through the inward `ottod mcp-tools` server (§5) as `otto_list_workflows`,
`otto_list_broker_clusters`, `otto_search_memory` (keyword memory search),
`otto_list_findings`, `otto_list_improvement_edits`, `otto_vault_read`,
`otto_api_list`, `otto_api_get_request`, `otto_api_history`, `otto_api_list_presets`, `aws_list_accounts`,
`k8s_get_resources`, … so an Otto session can inspect every feature. That server
stays read-only with named exceptions: the two canvas tools, the three Vault v3
doc writers (`otto_vault_write`/`_write_file`/`_rename`/`_delete` — Editor-gated as
the session owner; delete only trashes), the API-client writers `otto_api_execute`,
`otto_api_upsert_request`, `otto_api_run_automation`, `otto_api_save_preset`,
`otto_api_use_preset`, and the cloud-console
writers `aws_athena_query` / `aws_sqs_send` / `aws_sqs_peek` (it consumes
receive counts) / `k8s_action` / `k8s_pod_http` (per-feature `Edit`-gated as the
session owner). The **IRREVERSIBLE** ones among them — `k8s_action`,
`k8s_pod_http`, `aws_sqs_send`, `otto_api_execute`, `otto_api_run_automation`
(`NATIVE_SESSION_WRITERS`) — do not call their daemon routes directly: the
bridge runs them through `POST /mcp/otto-tools/invoke` as `otto.<tool>`, so they
get the same approval gate, irreversible guardrail (an auto-approve rule needs
`allow_irreversible`) and audit as the governed tool; a `confirm_name` the agent
fills in itself is not an approval. They reach the governed path from a session
credential even when not ticked in the catalog (the bridge always offered them).
A call awaiting a human returns the `pending_approval` envelope.

### 3.4 API client through MCP

For example, *“call the login request against staging and show me the token
expiry”* maps to `otto_api_list {q:"login"}`, then `otto_api_execute` against the
staging environment with `confirm:true` when the method is unsafe. The result
contains the expiry as `jwt_claims.…exp_iso`; the JWT itself is never returned.

The Activity trail records each tool call, including the confirm handshake. The
API client's History shows the durable execution row with an `agent` chip and an
**Agent runs** filter, and the `api_history_appended` WebSocket event refreshes it
live.

Secrets are resolved by the daemon and scrubbed from every agent-shaped result;
`resolved.secrets_used` contains names only. Agents can execute saved requests
only—there is no ad-hoc URL tool—and `vars` values containing `{{` are rejected
to prevent nested substitution. The method and new-host confirm flags are
agent-side speed bumps for inward tools; the three outward writers are also
human-approval-gated as DANGEROUS tools. An inward session still holds its owner's
API token and could use raw curl, so daemon-side response scrubbing protects that
path too.

### 3.5 MCP profiles — named tool sets per session and per connection

The full Otto tool block is large; most sessions need a slice of it. An **MCP
profile** is a named subset of the tools, and every session and external
connection can run under one (or several).

**What a profile is.** A set of **tool groups** plus per-tool overrides:

- Groups are derived from the catalog and keyed by tool name
  (`otto_mcp::profiles::GROUPS`): Database, Issues (Jira), Confluence, Git &
  PRs, Code review, Sessions & agents, Workspace & context, AWS, Kubernetes,
  Remote work,
  Browser & Simulators, Vault & docs, Workflows & automation, Swarm & work items, Design &
  canvas, Message brokers, API client, Product stories, Assistant, Channels,
  App UI control and External MCP servers (`mcp__server__tool`). Every tool of
  the outward catalog and of the session server's native catalog belongs to
  exactly ONE group — a test in `otto-mcp` and one in `ottod` fail when a tool
  is added without one.
- A tool its groups leave out can be **added**; one they include can be
  **removed**. **All tools** is the Full shape (every tool, minus removals).
- Names are canonical: `otto.create_pr` (outward), `otto_create_pr` (session)
  and `create_pr` are the same tool.

**Built-in profiles** (seeded by migration 0194): **Full** — every tool, the
connection exactly as before; it can't be edited or deleted and is the initial
default — **Database**, **Issues** (Jira + Confluence), **Git & PRs** (Git +
code review) and **Cloud** (AWS + Kubernetes). Create, edit, duplicate and
delete your own under **MCP → Profiles** (MCP Admin, a person's own
credential). Exactly one profile is the **default**; ⋯ → *Make default*
changes it. Deleting the default hands it back to Full.

**Per session.**

1. The new-session sheet has an **MCP tools** picker with the default
   preselected. Pick several and the session gets the UNION of their tools.
   Picking exactly the default stores nothing, so the session follows a later
   default change — the same as every session created before profiles existed.
2. The ids are stored on the session (`meta.mcp_profiles`). When the agent
   starts, Otto passes them to its `otto` MCP server for every provider
   (`OTTO_MCP_PROFILES` in the environment Claude, agy and grok hand to
   the server; the `profiles` field of Codex's per-session creds file).
3. The session's `ottod mcp-tools` resolves them through
   `GET /mcp/otto-server/enabled?profiles=…` (the enable-list read it already
   makes, cached with it) and **lists only the allowed tools** — native,
   governed `otto_*`, gateway `mcp__*` and UI tools alike. A call to anything
   else gets a tool error naming the profile, recorded as a failed call.
4. Change it from the session's ⋯ menu → **MCP tools…** (the row shows the
   active profile). The profile is captured when the agent starts, so the
   change **applies when the agent restarts** — the dialog offers *Save &
   restart*. The agent itself can't change its own profile (`403`).

**External connections.** Each profile has its own connection config on its
MCP → Profiles page (copy as `.mcp.json`, a `claude mcp add --transport http`
command, or a Codex TOML block):

- stdio: `ottod mcp-server --profile database` (or `OTTO_MCP_PROFILE=database`);
- HTTP: `POST /api/v1/mcp/http?profile=database`.

So an outside Claude Code or Codex can attach "Otto · Database" only. The
plain `ottod mcp-server` / `/mcp/http` connection (no profile) keeps working
unchanged and is shown as the Full profile's config.

**Governance — profiles only narrow.** A profile decides what a caller SEES
and may dispatch; it never grants. Every call it lets through runs exactly the
path it ran before: the per-token scope, the control-plane enable list (what
is enabled under *Otto server* is what sessions see, filtered by their
profile), RBAC, personal-agent policy, approvals and auto-approve rules. No
new restriction applies to a connection without a profile. A profile is a
tool-list narrowing, not a security boundary: the session's credential can
still reach the daemon routes its owner may.

---

## 4. The governance pipeline (`McpService::invoke`)

Every governed `tools/call` to a **registered server** — from the UI tester and the
live-agent gateway — funnels through one choke point. (Otto's own `otto.*` tools use
their own choke point, `governed_invoke`: per-token scope → enable → git repo
resolution → approval (a mutating tool unless an **auto-approve rule** covers it —
audited `auto_approved` — or a trusted token write grant clears it (never for the CI
actions `argocd_action`, `jenkins_build`, `jenkins_build_action`), under the global
`mcp_require_approval_dangerous` switch) → dry-run → execute → audit. Allowlists,
policies and per-tool server rules below do not apply to them.) The stages run in
this order; the **first** decisive stage wins:

1. **Resolve** the server (must exist) and the tool. An **undiscovered/unknown tool
   fails closed** — treated as `dangerous` + `high` injection + disabled.
2. **Server gate** — the server must be `enabled` **and** `managed`.
3. **Allowlist** (per workspace) — evaluate `mcp_allowlist` for `(ws, server, tool)`:
   a `deny` match wins; else an `allow` match; else fall back to the server's
   `default_tool_access` (`allow`/`deny`). A tool-less entry covers the whole server.
4. **Per-tool permission** — `mcp_tools.enabled` must be true (a **global** per-tool
   switch, distinct from the per-workspace allowlist).
5. **Policy-as-code** — evaluate `mcp_policies` (global + this workspace),
   **most-restrictive-wins** independent of priority: any matching `deny` → deny;
   else any `require_approval`; else any `require_dry_run`; else `allow` (§7).
6. **Risk / approval gate** — if the tool is `dangerous` (with
   `mcp_require_approval_dangerous` on, the default), or policy/per-tool requires
   approval, the call needs a **human approval** bound to the exact args (a SHA-256
   `args_hash`). With no usable approval it creates a **pending** `mcp_approvals` row
   and returns `pending_approval` — unless the caller asked to wait
   (`wait_seconds`, ≤ 300; the stdio bridge every agent session uses passes
   300): then the call holds for the decision, and an approval runs that SAME
   call (a denial answers `denied`). A thread shows the card in its attention
   dock (Deny · Allow once · "Always allow in this workspace" for eligible reversible
   `otto.*` tools, which adds a workspace auto-approve rule), so the agent
   never has to resubmit; `pending_approval` is only the fallback when
   nobody answers in 5 minutes. A retry of the same call (same tool, args hash,
   workspace and requester) while that row is still pending **reuses it** — the
   same `approval_id` comes back and no duplicate card is filed, however often a
   waiting agent resubmits. An existing approval is **consumed single-use**
   (atomically) and must match `(server, tool, workspace, args_hash)`, be unexpired,
   and have been decided by **someone other than the requester**. A `dry_run` request
   skips approval *creation* (a preview executes nothing).
7. **Dry-run** — if requested, or under a policy `require_dry_run` when no
   preview of the same call exists yet: **pure simulation** — it
   validates args, resolves the target, and returns
   `{ executed:false, mode:"preview", would_call:{server,tool,arguments} }`. It
   **never** calls the downstream tool (the gate in step 6 precedes it and is never
   bypassed). Under `require_dry_run` the first call IS the preview and requests or
   spends no approval; the identical repeat (same caller, server, tool and
   canonical args hash, within 120 minutes) runs — through the approval gate if
   one applies — and uses the preview up, so the next call previews again. The
   previews live in daemon memory: after a restart the call previews again.
8. **Execute** via the outbound client; measure latency + response bytes; **cap every
   result array to 500 rows** and `redact_json` the content.
9. **Audit + stats** — exactly **one** `mcp_call_log` row per terminal path (denied /
   pending / dry-run / ok / error). The audit insert is a **fail-closed** step before
   execution: if it fails, the call does **not** run. Stats are derived from this
   table — no separate counter to drift.

The terminal decision is one of `allowed` · `approved` · `denied` · `dry_run` ·
`pending_approval` · `error` — plus `auto_approved` on the `otto.*` choke point (a
mutating call an auto-approve rule let through; `decision_reason` names the rule).

---

## 5. The outward `otto.*` tools — core set + full feature catalog

`ottod mcp-server` exposes a static catalog (`otto_tool_specs`), filtered to the
admin-enabled set. `tools/list` reflects `GET /mcp/otto-server`; `tools/call`
forwards to `POST /mcp/otto-tools/invoke`, which governs (enabled? allowlisted?
dangerous→approval?), audits (`direction='inbound'`), then executes the capability
**as the token's user** via a short-lived **ephemeral self-call** so each tool reuses
its endpoint's native RBAC (no privilege escalation).

The catalog spans **every Otto feature** — see the category table in **§3.3** for the
complete list and `otto_tool_specs()` / `route_for` for the authoritative source. The
**core/original** tools are detailed here:

| Tool | Mutating | Default-enabled | What it does |
|---|---|---|---|
| `otto.search_codebase` | no | no | Literal code search confined to the workspace root (`code-search`). |
| `otto.get_context_packet` | no | **yes** | Workspace metadata + the most-relevant code excerpts for a query. |
| `otto.run_goal_loop` | **yes (dangerous)** | no | Start a **goal**: a workflow run that works and checks the criteria within a budget ([Goals](./goal-loops.md)). The name and input schema are the Goal Loops ones; it answers `{workflow_id, run_id}` and lists the roles a goal does not have (`planner`, `digester`, `definer`) as `ignored`. An engineering graph or a cost cap is refused. |
| `otto.control_workflow_run` | **yes (dangerous)** | no | `{run_id, action: pause\|resume, extend?: {iterations?, active_s?}}` — pause a running workflow run or resume a held one; `extend` gives a goal new totals. The approval card reads "Pause workflow run '<id>'" / "Resume workflow run '<id>' with up to N iterations, up to M min of active time". Governed only: sessions reach it through the governed bridge, never as a native tool. |
| `otto.create_work_item` | **yes (dangerous)** | no | Create a Swarm task under a project. |
| `otto.db_schema_summary` | no | **yes** | One connection's whole schema as markdown (tables, columns with PK/FK/NOT NULL, foreign keys; ≤300 tables). No row data. |
| `otto.query_db_readonly` | no | no | A **read-only** SQL query against a connection (statement-classified; writes/DDL/multi-statement rejected). |
| `otto.query_db` | **yes (dangerous, irreversible)** | no | A statement that **may write** (INSERT/UPDATE/DELETE/DDL) against a connection, through the Database Explorer's `/db/query` path — refused on a read-only or production connection. |
| `otto.open_pr_draft` | no | no | Draft a PR title + description from a diff — **does not** publish a PR. |
| `otto.get_proof_pack` | no | **yes** | An evidence bundle: git status/recent-commits/diffstat + a goal loop's machine-checked acceptance criteria. |
| `otto.ask_human_approval` | no (creates a request) | **yes** | Create a pending human-approval item and optionally wait (`wait_seconds ≤ 30`) for the decision. |

The **default-enabled** set (`mcp_otto_server_tools`) is the safe read subset —
`get_context_packet`, `get_proof_pack`, `ask_human_approval` — **plus** the two
scheduled-task reads (`list_scheduled_tasks`, `list_scheduled_task_runs`). DB +
code-search are read-exfiltration vectors and are **opt-in**; all mutating tools are
off by default and `DANGEROUS` (approval-gated). In addition to the core tools above,
the outward surface carries **read + write tools for every Otto feature** (workflows,
brokers, git/PRs, issues, swarm, vault, sessions, code-review, product, usage,
channels, skills, self-improvement) and the **eight Scheduled-Tasks tools** — the full
category table is in **§3.3**, and see the
[Scheduled Tasks guide](./scheduled-tasks.md#9-mcp-surface-the-8-otto-tools).

**Workflows on threads (what changes for MCP).** A workflow's agent steps run
as threads on the structured runtime ([Workflows](./workflows.md)), which
changes three things here:

- **A governed call from a step waits for you.** A governed `otto.*` call
  made by a workflow step's thread holds for a person's approval as long as a
  person's own session would, instead of the 15 s headless wait; the step
  shows **Approval** on its run page and under **Needs you**, and the call
  goes on when you answer. (A step on the terminal runner, a scheduled task
  and a personal agent's routine keep the short wait.)
- **No secrets, and reviewers get no servers.** `otto.request_secret` from an
  engine thread is refused at once ("an unattended workflow step cannot ask
  for a secret"). An untrusted read-only reviewer thread gets no MCP servers
  at all — not `otto`, not the workspace's.
- **Sub-threads are bounded and removable.** A step's agent may open at most 4
  sub-threads at a time with `otto.thread_open`. `otto.thread_close` closes a
  linked thread (it stays in History); with `remove: true` it also deletes a
  sub-thread that the calling thread's own agent opened, once it has answered
  — refused while it still works (409), while it has open sub-threads of its
  own (409), or when the caller did not open it (403). The parent keeps a
  compact record of a removed sub-thread.

`otto.run_goal_loop` and `otto.control_workflow_run` are not listed to narrow
(review) sessions.

`otto.query_db_readonly` is enforced read-only **server-side**, in two layers,
**regardless** of the connection's write-guard flag: the tool classifies the
statement itself (only `SELECT/SHOW/DESCRIBE/EXPLAIN/WITH`, single statement),
then runs it through `/connections/{id}/db/mcp-query` — the same path the
per-session DB tools use — which re-classifies with the engine's own lexer and
executes inside the engine's read-only mode (a read-only transaction on
MySQL/Postgres, `readonly` on ClickHouse), with sensitive cells masked. An
optional `node` (e.g. `db:<name>`) scopes the query.

`otto.query_db` is its **writing** sibling: the same arguments (`connection_id` id
or name, `statement`, `max_rows`, `node`), and the same result shape — rows for a
read (masked, ≤ 200), the driver's affected-row counts for a write. Neither tool
has a time limit: a statement ends on the server when its caller gives the call
up. A write whose connection is lost is never sent again; the answer says that
nobody knows whether it was done. It is
`DANGEROUS` and `IRREVERSIBLE`: every call asks a person (the card shows the
connection and the statement), a category auto-approve rule never covers it, and a
per-tool rule needs `allow_irreversible`. After the approval it runs through
`POST /connections/{id}/db/query` — the route a person's Explorer run uses — **as the
calling credential**, so the connection's own settings decide exactly as they do in
the UI:

- **Workspace role Editor** and **Database Edit**, like any Explorer run.
- **Resource access** (new connections are access-enforced): the caller needs the
  data/schema operations on the target database. On an enforced **read-only**
  connection a write is refused (`read-only connection '<name>' cannot perform
  database mutations; turn off Read-only in the connection's settings…`); on an
  enforced **production** connection it is refused with `review_required:` — changes
  there go through Database Explorer → ⋯ → Database changes.
- **The write-guard** (legacy connections): a connection marked **Read-only** or with
  environment **Production** refuses the write with `write_blocked: … so an agent
  cannot write to it; a person can run the write in the Database Explorer, or turn
  off Read-only / set an environment other than Production in the connection's
  settings`. The tool never sends `confirm_write`, and an agent credential's
  confirmation would not count anyway (S6-304), so no approval lifts the guard.

A writable (dev / staging, not read-only) connection the caller may write to takes
the statement once approved. `otto.query_db_readonly` is unchanged — still refused
for every write, on every connection.

---

## 6. Tool discovery & risk labeling

On **Discover**, Otto runs `initialize` + `tools/list` and labels each tool
(`risk.rs`). Open a server in **Connections** to see **Tool, Risk, Injection,
Enabled, Approval, Override risk** and what a call leads to, plus a progressively disclosed **dry-run/invoke
tester** (run a tool with JSON args, toggle **Dry run**, see the governed decision).

- **Risk label** (`read` / `write` / `dangerous`) — from MCP `toolAnnotations` when
  present (`destructiveHint=true`→`dangerous`; `readOnlyHint=true`→`read` only when
  no write keyword contradicts it — the hint is the server's claim), refined by
  name/description **keywords** (`delete|drop|remove|exec|deploy|payment|…`→dangerous;
  `create|update|write|send|publish|merge|…`→write). **No signal → `write` (fail
  closed).**
- **Injection risk** (`low` / `medium` / `high`) — `openWorldHint=true` (the tool
  reaches untrusted external content — the classic prompt-injection vector) → **high**;
  keywords like `fetch|browse|web|url|http|search|email|…` → at least **medium**;
  unlabeled → **medium**.
- **`supports_dry_run` is always false** — Otto never trusts a server's claim of a
  dry-run affordance (a lie would let a "dry-run" execute a mutation). Dry-run is
  always pure local simulation.
- A human can **pin** labels (`risk_overridden`); rediscovery never lowers a pinned
  label.
- **Review baseline** (`mcp_tools.reviewed_hash`). A server's first catalog is
  what the person adding it reviews: those tools start enabled. A tool that appears
  on a later discovery starts **disabled** and badged **New — not reviewed**;
  enabling it (or **Acknowledge**) reviews it. When a rediscovered tool's
  description, input schema or annotations differ from the reviewed ones it is
  badged **Changed since reviewed** and every call needs approval until a person
  clicks **Acknowledge** (`PATCH /mcp/tools/{id}` `{acknowledge: true}`). Tools
  from before review tracking are baselined on their next discovery.

---

## 7. Policy-as-code

The **Policies** button in Connections opens every `mcp_policies` rule (global +
per-workspace; a server's page shows those that can decide a call to it), with **Export** / **Import** of the full ruleset as one JSON document
and a **Preview decision** evaluator. Columns: **Name, Scope, Prio, Effect, Match,
On**. Each rule is a `match` object + an `effect` (`allow` / `deny` /
`require_approval` / `require_dry_run`).

Evaluation is **most-restrictive-wins**, *independent of priority* — among all
matching enabled rules, `deny` beats `require_approval` beats `require_dry_run` beats
`allow`. Priority only orders display + tie-breaks the displayed reason.

The matcher grammar (all fields optional, **AND**-combined; empty match = matches
everything): `server_id`, `server_name`, `tool` (exact), `tool_glob` (simple `*`),
`risk_label`, `min_injection_risk` (`>=`), `mutating` (bool), `direction`,
`caller_kind`, `workspace_id`. Create, update and import refuse (400) any other key
and any wrong value — a typo'd key used to be ignored, making the rule match every
call.

**Import** validates every rule first, then applies in one transaction: with
`replace`, only the scopes the document names (each rule's `workspace_id`, or the
global rules) are cleared; other workspaces keep their rules, and a failure leaves
the old ruleset untouched.

All policy **mutations** (create/update/delete/import) require **MCP Admin**; export
and evaluate are read-only (View). **Preview decision** shows the final verdict and
each stage. Its auto-approve stage is always skipped for a registered server, as in a
real call: auto-approve rules cover only Otto's own tools.

---

## 8. Approvals, audit & stats

- **Approvals** (`mcp_approvals`) — the first part of **Requests** is the queue for
  dangerous-tool calls and `otto.ask_human_approval` requests. Each card says
  the decision in words and shows, under **Raw arguments**, the
  **redacted** args (never full/secret values), a risk pill, and **Approve** / **Deny**
  with an optional note; a *"Show decided too"* toggle reveals history. A decision
  requires **MCP Admin**, and the repo enforces **approver ≠ requester** (separation
  of duties) for a human's own direct request (`requested_by_kind = "ui"`). A request
  raised by the user's **own agent** (`mcp_server`, `gateway`, `agent` — including
  `otto.ask_human_approval`) is exempt: every Otto session authorizes as its owner,
  and the human-in-the-loop check exists precisely so that owner can weigh in
  (`McpApproval::requester_may_decide`). The decision itself must come from a
  **person's own Otto sign-in**: an agent session's credential, an MCP token or a
  share token gets `403`, so the agent that raised a request can never approve it.
  Stale approvals expire (default TTL 120 min for tool-calls). A card raised by an
  agent session names that session (a link that opens it) and shows relative
  times. On an eligible `otto.*` tool call, **Approve & always allow…** opens the
  auto-approve rule form prefilled with that tool and the requesting session (else
  the call's workspace); **Create rule & approve** saves the rule and approves this
  request. Irreversible tools still need the form's second toggle.
- **Audit** (`mcp_call_log`) — **History**, under the queue, is the ledger of **every**
  governed call (UI tester, gateway, inbound `otto.*`, outbound downstream). Its
  server / tool / decision filters are collapsed by default. The **Log** view shows
  **Time, Server, Tool, Decision, Dir, OK, Latency, Bytes**. Args and error text are
  stored redacted. An **Auto approved** decision (amber) is a mutating call an
  auto-approve rule let through without a person; hover it for the rule.
  It loads 200 rows at a time; **Load more** fetches the next page (`offset`)
  and appends it.
- **Stats** (derived from the audit table) — choose **By tool** in the Audit panel to
  see **Calls, Errors, Err rate, Avg/Max latency, Avg/Total bytes, Last called**. Cost
  in USD is a **partial** signal — Otto meters latency/bytes/errors (the available
  signals) and leaves true per-vendor cost out.

Both **Audit** and **Stats** are **filtered to the workspaces the caller can access**
(or the global view for root) — no cross-workspace governance via a
single-workspace grant. Every `otto.*` row records the **workspace** the call
resolved to (else the calling agent session's workspace) and the
**calling session** (`caller_session_id`, Otto-minted session credentials only).
A workspace-less `otto.*` row is visible to a non-root viewer only when they
made the call, so one user's outward calls never show in another's audit or
per-tool stats.

### 8.1 Live signals

Every approval write emits `mcp_approval_changed`; when a **gateway** call lands
in `pending_approval`, the daemon also broadcasts a generic `notice` event
(*"MCP approval needed"*). Everything else travels as the id-less
`resource_changed` cue (`docs/contracts/ws.md`): `mcp_server` (registered,
edited, discovered, or its health flipped, also by the background sweep),
`mcp_policy`, `mcp_auto_approve`, `mcp_otto_server` (Otto's own server settings
and a workspace's session attach) and `mcp_audit` (audit rows written; at most
one cue per 500 ms). The open tab reads again with the reader's own rights; the
cues carry no tool names, arguments or reasons.

---

## 9. The two stdio binaries & the gateway

**Outward — `ottod mcp-server`** (`mcp_server.rs`): the external-facing server. Reads
`OTTO_API_TOKEN` (the restricted `kind='mcp'` token) + optional `OTTO_MCP_BASE`. Its
`tools/list` is the enabled `otto.*` catalog (from `GET /mcp/otto-server`); its
`tools/call` forwards to `POST /mcp/otto-tools/invoke`. Those are the **only two
routes** the restricted token may reach (see §10).

**Inward — `ottod mcp-tools`** (`mcp_tools.rs`): the per-session server Otto injects
into its own agents' `.mcp.json` (read-only by construction — GETs or read-only-enforced
viewer POSTs only, with the canvas, vault, API-client, and cloud-console writers
as the named Editor-gated exceptions; 20 s timeout for a single request and none for
work such as a query, an API automation, a page summary or a tool of a connected
server; 1 MiB body cap, 500-row cap,
redacted, audited). It
serves the first-party **read-only** tools: the DB connection tools
(`otto_list_connections`, `otto_db_schema`/`_children`/`_object`, `otto_db_query`),
`otto_git_pr_review`, `otto_product_story`, `canvas_list_scenes`/`canvas_get_scene`,
the Vault v3 doc tools (`otto_vault_list`/`_dir`/`_read`/`_search`/`_backlinks`/
`_tags`/`_graph`/`_okf_validate`, plus the write trio `otto_vault_write`/
`_rename`/`_delete` — see [vault](./vault.md)),
**plus per-feature reads** — `otto_list_workflows`, `otto_get_workflow_run`,
`otto_list_broker_clusters`/`_topics`, `otto_search_issues`, `otto_list_swarms`,
`otto_search_memory`, `otto_list_repos`, `otto_list_sessions`, `otto_get_session`, `otto_wait_session`,
`otto_list_product_stories`, `otto_list_findings`, `otto_usage_summary`,
`otto_list_improvement_runs`/`_edits` (the pure `read_route` map, unit-tested),
the discovery tools `otto_list_workspaces`, `otto_list_issue_accounts`,
`otto_list_issue_transitions`, `otto_list_goal_loops`, `otto_list_agent_rooms`,
`otto_list_workflow_runs` and `k8s_health`,
the API-client tools `otto_api_list`, `otto_api_get_request`, `otto_api_history`,
`otto_api_execute`, `otto_api_upsert_request`, `otto_api_run_automation`,
`otto_api_list_presets`, `otto_api_save_preset`, `otto_api_use_preset`,
and the **cloud consoles** — AWS: `aws_list_accounts`, `aws_s3_list_buckets`/
`_list_objects`/`_preview`, `aws_sqs_list_queues`/`_peek`, `aws_ec2_list_instances`,
`aws_athena_list_tables`/`_get_query`, `aws_eks_list_clusters`; Kubernetes:
`k8s_list_clusters`, `k8s_get_resources`, `k8s_describe`, `k8s_logs` (text/plain
tail, 256 KiB cap keeping the newest lines, never `follow`), `k8s_top` — plus the
Edit-gated writers `aws_athena_query`, `aws_sqs_send`, `aws_sqs_peek`,
`k8s_action`, `k8s_pod_http` (the irreversible ones approval-gated through the
governed invoke — see above). The content reads `aws_s3_preview`,
`aws_logs_filter` and `k8s_logs` follow the control plane's switch here too
(refused until an operator enables `otto.<tool>`), and `aws_logs_insights`
(billed per GB) and `aws_athena_query` (billed per byte) run through the governed
invoke like the writers. The opt-in reads are also left out of this surface's
`tools/list` while their control-plane twin is off.

**Cross-workspace, by name.** The native list tools (`otto_list_workflows`,
`otto_list_connections`, `otto_list_broker_clusters`, `otto_list_swarms`,
`otto_list_product_stories`, `otto_list_goal_loops`, `otto_list_agent_rooms`,
`otto_list_workspaces`, `otto_list_issue_accounts`) read `GET /refs/directory`
— every workspace the session owner can read, this session's first — instead of
only `OTTO_WORKSPACE_ID`; `otto_list_sessions`, `canvas_list_scenes` and the
improvement lists take an optional `workspace_id` (id or name). Before a call,
the bridge resolves every friendly id argument (a connection / cluster / account
/ vault / workflow / room / scene name, a workspace name, an omitted sole issue
account) through `GET /refs/resolve`, so `otto_db_query {connection_id:
"GROOVE_SINATRA_STG"}` just works and an unknown name answers with the
candidates. When the daemon cannot be reached at all the reference is passed
through untouched, so the call's own checks report the real problem.

**Control-plane parity.** The inward server *also* mirrors the operator's
MCP → Access list: every `otto.*` tool enabled there (`GET /mcp/otto-server`)
that the inward server does not already serve natively is advertised under the
stdio naming (`otto.create_pr` → `otto_create_pr`, `otto.open_pr_draft` →
`otto_open_pr_draft`, `otto.run_workflow` → `otto_run_workflow`, …) and each
call is proxied through `POST /mcp/otto-tools/invoke` — the same
allow-list → approval → audit choke point the outward server and the HTTP
transport use, so a mutating tool still waits on a human approval. Native tools
win by name; a governed twin of a native capability under a different name
(`otto.get_usage_summary` vs `otto_usage_summary`, `otto.get_product_story`,
`otto.query_db_readonly`, `otto.list_swarm_projects` / `_tasks` vs
`swarm_list_projects` / `_tasks`, `otto.list_pr_reviews` vs `otto_git_pr_review`,
and every `otto.aws_*` / `otto.k8s_*` vs the bare-named console tools — which a
session used to see twice) is not re-advertised. The session's `workspace_id` is
injected only when the governed tool REQUIRES one: an optional one means "span
every workspace" (the directory list tools) or is filled server-side. A tool
disabled in the checklist is refused by name with a pointer to where to enable
it. If the daemon can't answer `GET /mcp/otto-server/enabled`, no governed
tool is advertised and the reason is logged to the bridge's stderr.

**One tool surface (twins).** A capability served natively under the SAME
stdio name as a control-plane tool (`otto_x` ⇄ `otto.x`, 46 of them, listed in
`NATIVE_TWINS`, `crates/ottod/src/mcp_tools/catalog.rs`) has no hand-written
entry: its `tools/list` name, description and `inputSchema` are generated from
the catalog entry (`mcp_tools/listing.rs`); only the session-scoped
`workspace_id` / `session_id` (defaulted from the calling session, never
required) are the session server's own. 30 of them are also *dispatched*
through the outward `route_for` (`ROUTED_TWINS`, `mcp_tools/dispatch.rs`):
friendly references are resolved first, the session's workspace / calling
session / PR-number alias is bound, `route_for` builds the call, and the
native answer shape and caps are applied after. The others keep their own arm,
each for a stated reason: the directory lists (served by `/refs/directory`,
which the outward executor reaches in-process), `otto_list_repos` (this
session's workspace first) and the API-client tools (name resolution and the
upsert merge happen before the write). `ottod`'s `twin_tests` pin what each
session source lists and what every twin sends, and `routing_tests` fail when
a control-plane tool is missing from a session's listing or a twin's schema
differs from its spec.

**UI-control tools follow the grant.** In classic sessions, the `otto_ui_*` tools are listed
only while the session holds the per-session "Allow UI control" grant
(`ui_granted` on `GET /mcp/otto-server/enabled`); without it each would answer
`pending_grant`, yet they made up ~40% of the tool-schema context. Ungranted,
one stub — `otto_ui_request_control` — stands in for them: calling it runs the
read-only `otto.ui_state`, which raises the person's Allow prompt. When the
grant flips (either way) the bridge sends `notifications/tools/list_changed`
(advertised as `capabilities.tools.listChanged`), so the client re-lists. A
UI tool called by name still works exactly as before (grant-gated
server-side). The reply to a UI tool's governed call carries the session's grant
after the call (`ui_granted` on CP26), so the bridge re-lists without a second
request. In [Code Mode](#code-mode-v2), the two advertised tools stay fixed. Repeat `otto_search` after a grant change.

### Daemon restart while the local helper stays open

After its first listing, an updated local session helper (`ottod mcp-tools`)
watches the daemon's startup marker. If a restart interrupts a catalog read,
the helper retries with increasing delays
from 300 ms to a per-process ceiling of 2.5–3 seconds in the first minute.
Longer outages back off to 30 seconds. Network response time is additional.
When the available listing changes, the bridge
asks the client to list tools again. This works while the bridge process and
its standard streams are still alive. The retry loop reads the catalog only.
It does not repeat the interrupted tool call.

Check the list in the affected client. In three offline tests an idle Codex
app-server 0.177.4 thread still showed the old list about four to six seconds
after a test helper announced a change. A notification alone cannot confirm
that a client refreshed its list.

The local and paired `ottod mcp-server` bridges and direct HTTP clients
use [different connection paths](remote-mcp.md#separate-a-client-restart-from-host-downtime).
They do not use this watcher.

### Recover a local MCP connection

In **MCP → Connections → Connect a client → Connection troubleshooting**,
choose **Local stdio bridge** if the client starts a helper to reach Otto
on the same Mac. Check the affected client before
changing anything. A successful catalog read in Otto only describes Otto's
own view. A timeout or a missing tool alone cannot tell you the helper exited.

| What you observed | What to do |
| --- | --- |
| Otto is updating or unavailable, and the helper is still running | Leave the client open. When Otto is ready, check the connection and tool list in the client. An updated session helper can retry catalog reads. |
| Tools are listed but the connection failed | The list can be cached. Check the connection in the affected thread. A different client can have its own working helper. |
| The client reports that the helper exited or its standard stream ended (EOF) | Choose **Bridge closed after update**. The client that launched the helper needs to start a fresh one. Refreshing the catalog cannot reopen a closed pipe. |
| A tool was in progress when the connection failed | Check **Requests** and the destination for its outcome before deciding whether to repeat it. Reconnecting cannot establish whether the action completed. |

#### Helper exited or its stream closed

Wait for Otto to be ready. Check pending approvals and leave working clients
alone. In Threads, open **⋯ → MCP servers** on the affected thread.
**Added** means Otto supplied the server at launch. The agent has yet to
confirm a connection. Only Codex offers **Reconnect Otto…** in Threads.

| Client | What an exit means | What you can do |
| --- | --- | --- |
| Codex in Threads | A failed server can still show cached tools. Manual reload recovered the original idle thread in local tests. | Choose **Reconnect Otto…**, review the warning and confirm **Reconnect**. Check for **Connected**. |
| [Standalone Codex CLI](https://learn.chatgpt.com/docs/developer-commands?surface=cli) | A fresh list can appear alongside `failed`. Manual resume by saved ID worked in local tests. | After work finishes, exit the affected CLI with Ctrl-C. Run its printed [`codex resume <id>` command](remote-mcp.md#resume-standalone-codex-after-a-local-helper-exits) in the same project. Check `/mcp verbose` for `connected` and the expected tools. |
| Interactive Claude Code | A startup check can succeed just before a helper exits. Recovery in an open conversation remains unverified. | Open `/mcp`, select the Otto server and choose [**Reconnect**](https://code.claude.com/docs/en/mcp#stdio-servers-that-exit-or-fail-to-start). |
| Claude in Threads | Startup status cannot establish continued availability after an exit. | Check the server in a new Claude thread. |
| Antigravity in Threads | The agent reports no live connection state. | Start a new Antigravity thread if a separate conversation is suitable. |
| Grok in Threads | The agent reports no live connection state. | Start a new Grok thread if a separate conversation is suitable. |
| opencode in Threads | The agent reports no live connection state. | Start a new opencode thread if a separate conversation is suitable. |
| Muse in Threads | The agent reports no live connection state. | Start a new Muse thread if a separate conversation is suitable. |
| pi in Threads | pi 0.x cannot register MCP servers. Same-thread recovery on supported versions remains unverified. | Check the version first. On a version with MCP support, use a new pi thread if a separate conversation is suitable. |

**New thread** starts a separate conversation. Keep the original open and
select the same workspace and provider in **Threads → New thread**. This
allows a fresh launch. It does not transfer active work or pending approvals.
See [MCP support by provider](threads-structured-runtime.md#mcp-in-a-thread-every-provider).

**Reconnect Otto…** requires the thread owner to have edit access, an idle
running Codex process and Otto MCP enabled. Finish queued work and resolve
pending approvals first. Confirm only when other MCP helpers in this process
can also restart. Otto asks Codex to reload MCP settings, then checks the
connection and tool list on the same thread. A connected server can have
zero tools. A timeout leaves the outcome unconfirmed. Check the thread before
trying again. Reconnecting never submits a prompt or repeats an interrupted
tool call. It cannot start a stopped Codex process.

#### Local helper compatibility across an update

Check which helper the **affected client** launched. Replacing the app on
disk leaves the code in a surviving process unchanged. Keep the client's
launch path stable across updates. If it points into a versioned folder
that no longer exists, correct the launch path before reconnecting.

| Local helper | Daemon | What to expect |
| --- | --- | --- |
| Already running from v0.7.25 | Updated daemon | The older helper lacks the idle restart watcher. Check the connection in the affected client. If the helper exited, use the recovery steps above. |
| Freshly launched from the updated app | Updated daemon | After the first tools listing, the helper watches the local startup marker. It retries catalog reads on interruption and requests a new listing after restart. The client decides whether to refresh. |
| Updated helper | v0.7.25 after rollback | Both daemon versions write the same startup marker. Mixed-version operation remains unverified. Check the client and relaunch the helper from the installed version if needed. |
| Any version with a closed stream | Either version | The owning client must start a new helper. The old stream cannot be reused. A working sibling connection can stay open. |

The watcher applies only to the configured local port at `127.0.0.1`
with the same Otto data directory. A direct LAN HTTP connection uses no
local helper. The **Reconnect Otto…** action requires the updated Threads
UI and daemon. On v0.7.25 use the affected client's own recovery controls.

**What has been verified locally.** After a real helper exit, Codex 0.177.4
app-server recovered the original idle thread in three trials after explicit
reload and a status check. In three separate trials, the standalone CLI
resumed its original saved conversation by ID with a new persistent helper.
Both tests used a synthetic catalog and zero model turns. The Threads UI
was checked separately with a simulated runtime. The Claude Code 2.1.346
checks covered startup only. Automatic recovery and continuity of pending
approvals remain unverified.

The fixture below uses scripted clients. Both launch modes recovered from
service downtime with their original helpers. After one helper exited, its
owner launched a replacement. The other helper kept working. Neither vendor client ran in this
test. Replacing the executable at the same path used the **same build**.
It does not establish compatibility between different releases or through
a signed desktop update.

To reproduce this locally with a debug build, run the following from the
repository root. The script uses two bridge subprocesses and an isolated
loopback catalog. It stops and restarts the catalog on the same port, waits
for both clients to receive a change notification, and checks clean shutdown.
It never starts a real agent or invokes a tool. Add `--extended` for a
12-second unavailable service, a five-second recovery budget after it
returns, and a separate process exit. The test checks that the other client
keeps working, relaunches the exited process explicitly and verifies that a
denial stops retries. The test owner performs that relaunch. A real client
must restart its stdio connection after EOF. This fixture does not exercise
the signed updater or a direct LAN client.

Use `--idle` to check a restart between catalog reads. After the first
tool listing, a local helper checks the daemon's startup marker every
three to four seconds. A change prompts fresh catalog reads and a tool-list
notification, even if the names stayed the same. This adds no periodic
HTTP request while Otto is idle. The marker applies to the configured
local loopback address and port. A client may ignore notifications, and
a stopped helper cannot see them. The fixture checks two listed helpers
and a third that has never requested a list.

In lifecycle mode, the fixture stops the two helpers in turn. It checks the
surviving helper after each exit and launches a replacement for the stopped
helper. The second exit tests whether the first replacement stays usable.

Use `--lifecycle` to check the process and pipe outcomes. The harness
replaces a temporary copy of the helper with another copy of the same build.
Both running helpers must answer a ping before and after replacement. It
then verifies that stopping one helper closes its pipes, while the other
continues to respond. The client fixture starts a fresh helper and both
must exit cleanly when the owner closes their input during an outage.
The JSON records elapsed times and local client labels without process
IDs, addresses or configuration. Use `--long-outage` to include these
checks and keep the service unavailable for 72 seconds. This reaches the
slower retry interval after the first minute.

Use `--independent` to give each helper its own loopback service. The test
closes one helper and its service, then checks that the other still reads
its own catalog after cache expiry. It also interrupts each service in turn
and measures the time from restoration to a fresh tool list. These are
local stdio helpers. A direct HTTP client connects to the host without
launching a helper. Testing that path through a host update, network
interruption or sleep still requires a separate client and host.

```sh
OTTO_E2E_BIN="$PWD/target/debug/ottod" node scripts/test-mcp-restart.mjs
OTTO_E2E_BIN="$PWD/target/debug/ottod" node scripts/test-mcp-restart.mjs --lifecycle
OTTO_E2E_BIN="$PWD/target/debug/ottod" node scripts/test-mcp-restart.mjs --long-outage
OTTO_E2E_BIN="$PWD/target/debug/ottod" node scripts/test-mcp-restart.mjs --independent
```

<a id="saved-review-counts"></a>

### Compare saved review counts

Use the same Otto account and completed report throughout. Project and
folder access determine what each person can see. A decision made between
reads can change the totals. Display filters and grouping leave them unchanged.

1. In IDE → Security, open **Saved views → Compare CI policies**.
   The line below the earlier report selector shows the current totals.
2. With **MCP → View**, expand **Compare these counts with MCP**.
   This is a local preview. Choose **Show report IDs** to reveal the current
   report’s `project_id` and `scan_id`, even if you selected an earlier
   comparison. Choose **Hide report IDs** before sharing a screenshot.
3. Check **MCP → Access** for `otto.security_review_status`.
   From your MCP client, call that tool with the two displayed arguments.
   Compare the result’s content with the preview. Only this step calls MCP.
   A workspace-pinned client can use the export workflow below instead.
4. Close the dialog and choose **⋯ (More actions) → Export review counts (JSON)**.
   This works without MCP viewing access. Match the scan ID in the downloaded
   filename. The JSON contains counts and coverage flags only.

If either report is incomplete, the dialog shows the reason and hides
totals and IDs. For an incomplete earlier report, choose **None** under
**Earlier report for comparison** to see the current report again.
For an incomplete current report, use the JSON export to check coverage.

To check a download saved as `counts.json`, run this from the repository root.

```sh
node ui/scripts/security-review-status.mjs --max-open 1 counts.json
```

For a complete report with one open item, this passes with exit code 0.
Changing the limit to zero gives `policy_failed` and exit code 1.
Incomplete reports return 2 and invalid input returns 3. See the
[offline CI check](../testing/security-review-ci.md#exit-status) for the full contract.

The tool is opt-in. Narrow review and draft jobs omit it from their
listings. The IDE route requires Agents Edit and checks project access and
which folders the user can still see. Workspace-pinned connections cannot
use the tool because the project has no verifiable workspace binding.
Existing tool governance and call auditing apply. Reading counts cannot
start a scan, change a decision, post evidence or approve another action.

One response covers all authorized pages. It has no cursor, detail list,
dedicated resource or prompt. Open,
in-progress and not-relevant counts add up to the total. Explicit false
positives are a subset of not relevant. Older reports can omit that
subset, which the offline check represents as unknown. Paths, report text,
review reasons, assignees and pull-request references are excluded.
If `scope_changed` or `truncated` is true, or `skipped_engines` is
positive, treat the result as incomplete. The CI preview withholds a
decision until complete counts are available.

**Per-source listing.** A narrow session (source `review`,
`review_summarizer`, `pr-draft`, `commit-draft`, `skillreview`, `skilleval`)
is not shown the AWS, Kubernetes, Kafka-broker, canvas and browser tools; a
call to one by name still works. Repeated reference descriptions (repo,
account, workspace…) are kept to one short line. A byte-budget test pins the
default and the review listing sizes.

**Bridge audit.** Each native tool call's audit row (`mcp_tool_calls`) is
appended through the daemon (`POST /mcp/tool-calls`, stamped with the calling
session and its workspace); the bridge opens no database connection.

**Bridge performance.** The bridge runs requests **concurrently** (up to 8)
behind one stdout writer — a governed call waiting on an approval no longer
queues every other call, or `ping`, behind it; replies are matched by JSON-RPC
id. The enable list (+ grant) is cached for 5 s and the gateway tool list for
30 s (refetched once on an unknown gateway tool); neither cache can widen
access, because the daemon re-checks the enable list, the grant and the
gateway authorization on every call. The bridge never opens the daemon's
database: everything goes through the daemon's HTTP API, so a session start
runs no repair `UPDATE`s or migrations. A governed call that waits on an approval
resumes on the `mcp_approval_changed` event (5 s fallback re-read), not on a
1 s poll.

**The gateway.** The inward server *also* surfaces the workspace's **governed
downstream tools** — fetched from `GET /mcp/gateway/tools?workspace_id=` and
namespaced `mcp__<server>__<tool>` — and proxies each such call through
`POST /mcp/gateway/invoke`, which runs the **same `McpService::invoke` pipeline**
(`caller_kind='gateway'`). This is what puts the control plane in the path of a live
agent's every downstream MCP call, so the audit/approval/policy guarantees hold for
Otto's own agents, not just the UI tester and the outward tools. (In the shipped
code the gateway tools are surfaced **additively**; there is no separate
`mcp_gateway_enabled` toggle — a drift from the design doc, which proposed one.)

**Native servers are not governed.** A governed server is never written into a
session's `.mcp.json`; only a **native** one is (§3.1.1), and the gateway never
surfaces a native one. Calls an agent makes to a native server never reach Otto:
the Activity audit covers governed calls only.

---

## 10. Security & permissions

- **Restricted outward token.** The outward server authenticates with a **`kind='mcp'`
  token**, not a full PAT. Server-side, an `mcp`-scoped token sets an `mcp_only` flag,
  and the auth/feature guard authorizes it only for the MCP transport and legacy
  outward status/invoke routes — **every other route returns 403** (enforced in the
  guard, before the general policy table). So even if the external agent reads the
  token from its `.mcp.json`, it can reach only the governed choke point. The token is
  long-lived (10 years) and not slid; rotating a selected token revokes that old
  secret immediately without affecting other tokens.
- **Two-axis + IDOR.** Routes are gated by `Feature::Mcp` (reads = View, mutations =
  Edit, posture = Admin) **and** every flat `/mcp/{servers,tools,approvals}/{id}`
  handler resolves the entity's workspace and re-checks the caller's role there.
- **stdio = Admin.** Registering or re-commanding a `stdio` server (a command run as
  the daemon) requires MCP Admin in the handler — `http` requires Edit.
- **SSRF for remote servers.** Every `http` URL passes `otto_netguard::check_url`, and
  the per-op client **pins the vetted IP** (`.resolve`) so a DNS rebind can't redirect
  the connect — or the auth header — to loopback/metadata; redirects use the netguard
  policy. Auth headers go only to the pinned address.
  Exception: an owner-typed LOCAL literal (`http://localhost:…`, loopback,
  RFC1918/ULA, CGNAT) connects unguarded with same-origin redirects only — setting a
  URL already needs the owner's own credential, and the same person can register a
  stdio server. Metadata/link-local stay refused, and a hostname is always vetted at
  connect time (`otto_netguard::is_explicit_local_target`).
- **Secrets.** `secret_env` / `secret_headers` values live solely in the Keychain
  (`mcp-{id}`); the DB stores only key names; responses mask them. Otto's governed
  outbound client resolves them at call time. The legacy direct `.mcp.json` merge
  writes only the plaintext `env` — secret values are intentionally not written there.
- **Redaction + caps.** Every tool result is `redact_json`'d and capped at 500 rows /
  1 MiB; audited args + error text are redacted.
- **Injection-safe capability endpoints.** `code-search` is **pure Rust** (no
  subprocess → no flag injection) and confines `path` to the workspace root (absolute
  / `..` rejected); `proof-pack` shells `git` only with a fixed argv + validated ref;
  `context-packet` reuses the confined search. All three live under
  `/workspaces/{wid}/mcp/...`.
- **Fail closed everywhere** — unknown route → Deny (RBAC default); unknown tool →
  dangerous + disabled; audit-insert failure → no execution; `deny` beats `allow`.

---

## 11. REST API reference

All routes are under `/api/v1`; authoritative contract: `docs/contracts/api.md`
(MCP Control Plane). RBAC is `Feature::Mcp` unless noted; flat by-id routes also check
the workspace role.

**Control plane — registry, tools, governance**

| Method & path | Purpose | RBAC |
|---|---|---|
| `GET /workspaces/{wid}/mcp/servers` | List a workspace's servers (`McpServerDetail[]`) | View |
| `POST /workspaces/{wid}/mcp/servers` | Register a server | Edit (stdio → **Admin**) |
| `GET /mcp/servers/{id}` | Server + its tools | View |
| `PATCH /mcp/servers/{id}` | Update server config; `runs: "native" \| "governed"` switches the run mode (§3.1.1); `all_workspaces` / `shared_workspace_ids` set where it is available (§3.1.2) | Edit (stdio command → Admin; `runs`, scope → owner) |
| `DELETE /mcp/servers/{id}` | Delete a server (+ keychain secret) | Edit |
| `POST /mcp/servers/{id}/health` | Probe health now | Edit |
| `POST /mcp/servers/{id}/discover` | Re-discover the tool catalog | Edit |
| `GET /mcp/servers/{id}/tools` | List discovered tools (`McpTool[]`) | View |
| `PATCH /mcp/tools/{tool_id}` | Per-tool: enable / require-approval / risk override | Edit |
| `POST /mcp/servers/{id}/tools/{name}/invoke` | Governed invoke (`{arguments, dry_run?}` → `InvokeResp`) | Edit |
| `GET /workspaces/{wid}/mcp/allowlist` | Get allow/deny entries | View |
| `PUT /workspaces/{wid}/mcp/allowlist` | Bulk-set the allowlist | Edit |
| `GET /mcp/policies` (`?workspace_id=`) | List policies | View |
| `POST /mcp/policies` | Create a policy | **Admin** |
| `PATCH /mcp/policies/{id}` · `DELETE …` | Update / delete a policy | **Admin** |
| `GET /mcp/policies/export` | Export the ruleset as JSON | View |
| `POST /mcp/policies/import` | Import (`{policies, replace?}`) | **Admin** |
| `POST /mcp/policies/evaluate` | Preview the decision for a tool | View |
| `GET /mcp/approvals` (`?status=`) | The approval queue (ws-filtered) | View |
| `GET /mcp/approvals/count` (`?status=`) | **CP20a** — the badge count, same visibility as the list, uncapped | View |
| `POST /mcp/approvals/{id}/decide` | Approve/deny (`{approved, note?}`) | **Admin**, human credential (approver ≠ requester) |
| `GET /mcp/audit` (filters, `limit`, `offset`) | The call-log ledger (ws-filtered), paged | View |
| `GET /mcp/stats` | Per-tool aggregates (ws-filtered) | View |

**Outward server, gateway & capabilities**

| Method & path | Purpose | RBAC |
|---|---|---|
| `GET /mcp/otto-server` | Outward status + tool catalog + token prefix | View (or `mcp` token) |
| `GET /mcp/otto-server/enabled` (`?profiles=`) | **CP24a** — the light read the stdio bridges poll: enabled `otto.*` names, master switch, the calling session's `ui_granted`, and the resolved MCP profile filter when `?profiles=` is sent | View (or `mcp` token) |
| `PATCH /mcp/otto-server` | Enable/disable and per-tool allow; legacy-token rotation affects only `otto-mcp-server`-labelled tokens (prefer CP37) | **Admin** |
| `GET /mcp/auto-approve` | **CP40** — auto-approve rules + the categories / irreversible tools a rule can name | View |
| `POST /mcp/auto-approve` | **CP41** — create a rule (`{scope, workspace_id?, session_id?, target_kind, target, allow_irreversible?, name?, slack_as_me?}`) | **Admin** (human credential) |
| `PATCH /mcp/auto-approve/{id}` · `DELETE …` | **CP42/CP43** — rename / enable / flip `allow_irreversible`; delete | **Admin** (human credential); turning off or deleting your own Slack "as you" rule needs no MCP access |
| `GET /mcp/profiles` | **CP44** — MCP profiles + the tool groups they are built from + `default_id` | View |
| `POST /mcp/profiles` | **CP45** — create (`{name, description?, all_tools?, groups?, include_tools?, exclude_tools?}`) | **Admin** (human credential) |
| `PATCH /mcp/profiles/{id}` · `DELETE …` | **CP46/CP47** — edit / delete (the locked Full profile: `400`) | **Admin** (human credential) |
| `POST /mcp/profiles/{id}/default` | **CP48** — make it the one default | **Admin** (human credential) |
| `POST /mcp/otto-tools/invoke` | The governed choke point for the `otto.*` tools | Edit (or `mcp` token) |
| `POST /mcp/tool-calls` | **CP26a** — the stdio bridge's audit append, stamped with the calling session | session credential only |
| `GET /mcp/gateway/tools` (`?workspace_id=`) | Namespaced governed downstream tools | View |
| `POST /mcp/gateway/invoke` | Proxy a downstream call through the pipeline | Edit |
| `POST /mcp/tokens/{id}/rotate` | **CP37** — rotate only the selected token; returns its new secret once | **Admin**, and the token's owner or root |
| `GET /workspaces/{wid}/mcp/session-attach` | **CP38** — read whether new sessions receive Otto's built-in server | View + workspace Viewer |
| `PATCH /workspaces/{wid}/mcp/session-attach` | **CP39** — set `{enabled}` in the per-workspace settings map | **Admin** + workspace Editor |
| `GET /workspaces/{wid}/mcp/code-search` (`?q=&path=&max=`) | Pure-Rust confined code search | View |
| `POST /workspaces/{wid}/mcp/context-packet` | Assemble a context packet | Edit |
| `GET /workspaces/{wid}/mcp/proof-pack` (`?repo_id=&branch=&goal_loop_id=`) | Evidence bundle | View |

**Settings keys** (`settings` table, JSON): `otto_mcp_enabled` (per-workspace map;
unlisted workspaces default on), `mcp_otto_server_enabled` (default
`false`), `mcp_otto_server_tools` (default = read subset + the two scheduled-task
reads), `mcp_require_approval_dangerous` (default `true`),
`mcp_approval_exempt_tools` (legacy — imported into auto-approve rules by
migration 0146 and no longer read; auto-approve lives in the
`mcp_auto_approve_rules` table, CP40–CP43),
`mcp_trust_token_write_grant` (default `true` — a `kind='mcp'` token minted with
`allow_writes` skips the per-call prompt, except for `argocd_action`,
`jenkins_build` and `jenkins_build_action`, which ask unless an auto-approve
rule covers the call), `mcp_health_interval_secs`
(default `300`; `0` = off).

---

## 12. Capabilities & limitations

**Capabilities**

- Otto sits **in the call path**: every governed MCP call is allowlisted, policed
  (policy-as-code), risk-gated, optionally dry-run, executed, and **audited** with
  derived per-tool stats.
- Three transports — local `stdio`, remote `http` (Streamable HTTP) and the
  legacy `sse` (HTTP + event stream, protocol 2024-11-05; its message endpoint
  must stay on the stream's origin) — the remote two SSRF-guarded.
- Automatic risk + injection labeling (with human override that survives
  rediscovery), background health sweeps, and a single-use, hash-bound, approver≠requester
  approval queue.
- Otto-as-MCP-server: `otto.*` tools spanning **every Otto feature** (read + write)
  over a restricted token that can reach only the governed choke point; reads
  default-on, mutating tools off by default and approval-gated — unless an explicit
  **auto-approve rule** (per tool or category; global / workspace / agent session)
  covers them, with irreversible tools behind a second toggle and every such call
  audited.
- A **gateway** that brings Otto's own agents' downstream MCP calls under the same
  pipeline.
- Per-workspace governance with strict per-workspace authorization on flat routes.

**Limitations**

- **No long-lived stdio connection pooling** — Otto spawns one child **per operation**
  (discovery / health / invoke). Robust and stateless, but not the lowest-latency
  design.
- **Per-tool cost in USD is partial** — latency / bytes / errors are metered; true
  per-vendor cost is not (`cost_usd` is nullable/estimated).
- **OAuth sign-in for remote servers is per server, by a person at the Mac** (CP6a–c):
  a server row that answered 401 says "Needs sign-in" with a Sign in action (also in ⋯),
  which names the server and its authorization host before the system browser opens.
  The redirect is this Mac's loopback, so a phone can't sign in, and an agent never
  can. Pending sign-ins live in memory (a daemon restart drops them; sign in again).
  Native (not governed) servers sign in through their CLI, not Otto.
- **Dry-run is a pure simulation** — it never calls the downstream tool, so it cannot
  reflect a tool's own validation.
- **No `mcp_gateway_enabled` toggle** in the shipped code — the gateway surfaces
  governed downstream tools additively (a drift from the design doc).
- **No dedicated MCP WS event** — the gateway uses a generic `notice` nudge; the rest
  is poll/refresh.
- **Native servers are outside governance by design** (§3.1.1) — switch one to
  governed to put its calls under policy, approval and audit. A switch applies to
  sessions started afterwards; running sessions keep what they started with.
- **`stdio` registration runs arbitrary local commands** as the daemon — gated to
  MCP Admin, logged, and UI-warned, but inherently powerful.

---

## 13. Troubleshooting

**Discover finds no tools / Health is unhealthy.** For `stdio`, confirm the `command`
is on the daemon's `PATH` and exits cleanly on stdin close; check the **Audit** /
daemon logs for the spawn error. For `http`, the URL must be **public** — the SSRF
guard refuses loopback/private/metadata and a host that resolves only to blocked
addresses. A 20 s timeout applies to connecting and to each discovery request.

**A tool call returns `pending_approval`.** It hit the risk/approval gate (a
`dangerous` tool with approval on, a `require_approval` policy, or a per-tool
require-approval) and nobody answered within 5 minutes. From a thread the card
waits in the thread's attention dock (and in **MCP → Requests** / the
Triage bar); answered in time, the agent's call runs on it. Answered later,
re-invoke — the approval is **single-use** and bound to the exact arguments, so
changing the args invalidates it.

**A thread's agent doesn't have a server.** Thread ⋯ → **MCP servers** lists
every server the agent has — Otto's tools, this workspace's servers, the CLI's
own config — with a status word and, when it isn't connected, why (not on the
daemon's PATH, not supported by that provider or mode, needs sign-in, failed to
start, pi 0.x). A server turned on after the agent started shows "MCP servers
changed · Restart agent to apply" in the thread.

**An agent says a tool "is not in the MCP profile …".** The session runs under
an MCP profile that leaves that tool out — the error names the profile. Open the
session's ⋯ → **MCP tools…**, add a profile that includes it (or pick Full) and
*Save & restart*: the profile is captured when the agent starts. For an outside
connection, attach one with a wider `--profile` / `?profile=`, or drop it for
every enabled tool. A profile never hides a tool from a session that has no
stored profile while the default is Full.

**`otto_create_pr` still asks for approval although I enabled it.** Enabling a
mutating `otto.*` tool only makes it callable; the per-call approval is a separate,
opt-in setting. Select it in **MCP → Access** and turn on **Run without asking in all
workspaces**, or add a rule there for the `Git` category or just this workspace /
session (MCP Admin). Calls stay audited (`auto_approved`). If it still asks, a
workspace rule only covers calls landing in that workspace (for PRs, the repo's
workspace), a session rule only that session's own calls, and `merge_pr` is
irreversible — no category rule covers it; it needs its own rule with the second
toggle. The workspace is always the OBJECT's: a workflow, scheduled task or swarm
named by bare id is looked up first, so an agent in Sandbox calling
`run_workflow` on a Prod workflow is never covered by a Sandbox rule (and its card
is filed under Prod). Tools that act outside any one workspace — the vault library,
Kubernetes / AWS / Jira / Confluence, improvement edits, work items, the Assistant's
memory — take no workspace rule at all (creating one is refused); use a global or
session rule for them.

**An agent says a repo "doesn't exist" / asks you to search again.** Repos are
registered in exactly one workspace. `otto_list_repos` now lists every workspace you
can read, and git tools accept a repo name, path or `owner/repo`; an unknown one
fails listing the closest matches. If the repo is in no list at all, it isn't
registered — add it under **Git → Add repository**.

**An agent can't find a workflow / connection / cluster / Jira account.** The
list tools span every workspace you can read (`otto_list_workflows`,
`otto_list_connections`, …) and every tool accepts a name where it takes an id;
`otto_list_workspaces` and `otto_list_issue_accounts` list the two ids agents
used to have no source for. An unknown name fails listing what IS available. If
an object is in no list, you lack access to its workspace (or the feature).

**A workspace-pinned MCP token is denied "cannot establish which workspace".**
Expected for tools whose target carries no workspace Otto can check (findings,
swarm tasks, improvement-edit actions): use a token without a workspace pin for
those. Everything else is checked against the target's real workspace.

**New tools don't appear for an external client.** An install that saved its
MCP → Access list keeps it — tick the new tools
(`list_workspaces`, `list_issue_accounts`, …) there. Otto's own sessions have
native twins of the discovery tools regardless.

**A tool is `denied`.** Walk the pipeline: is the server enabled + managed? Is there a
workspace **deny** in the Allowlist (deny wins)? Is the per-tool **Enabled** switch
off? Does a **policy** deny it? The **Audit** row's `decision_reason` names the stage.

**The external agent gets 403 on everything but two routes.** Expected — the
`kind='mcp'` token is restricted to `POST /mcp/otto-tools/invoke` and
`GET /mcp/otto-server`. Drive all `otto.*` tools through `tools/call` (which the
`ottod mcp-server` forwards to the invoke route), not by calling other API routes
directly.

**The outward server "isn't there".** It is **off by default** — enable it in **MCP →
Access → Outside clients**, open **Connections → Connect a client**, mint a token, paste the snippet into
the external agent's `.mcp.json`, and confirm `OTTO_API_TOKEN` is set and
`OTTO_MCP_BASE` (if used) points at the daemon. A disabled server returns `denied` to
every invoke from an outside client (Otto's own sessions keep the enabled tools).

**Rotating a token disabled my other tokens.** This defect is fixed: the row-level
**Rotate** action uses CP37 and replaces only the selected token. Minted tokens for
the same or another user remain valid. If a client still fails, make sure it received
the new one-time secret for the token you intentionally rotated.

**`otto.query_db_readonly` rejected my statement.** It permits a **single read-only**
statement (`SELECT/SHOW/DESCRIBE/EXPLAIN/WITH`); writes, DDL, and multi-statement
input are rejected server-side regardless of the connection's write-guard. For a
write, enable the approval-gated `otto.query_db`.

**`otto.query_db` was refused with `write_blocked:` / `read-only connection` /
`review_required:`.** The connection is marked Read-only or its environment is
Production. That is the connection's own setting, honoured exactly as in the
Database Explorer: change it in the connection's settings, run the write yourself in
the Explorer, or (production, access-enforced) submit a reviewed change.

**Stats show no cost.** By design — Otto meters latency/bytes/errors; per-vendor USD
cost is not tracked.

---

## 14. Related docs

- **[Scheduled Tasks](./scheduled-tasks.md)** — its 8 `otto.*` tools ride on the
  outward surface and are governed by this pipeline.
- **[Daemon HTTP API](./daemon-http-api.md)** — auth, tokens, and calling `/mcp/*`.
- **Design (internal):** [`mcp-control-plane-design.md`](./mcp-control-plane-design.md)
  (threat model, §14 review resolutions) and
  [`mcp-control-plane-plan.md`](./mcp-control-plane-plan.md).
- **Contracts (authoritative):** `docs/contracts/api.md` (MCP Control Plane).
- **Source:** `crates/otto-mcp/`, `crates/otto-server/src/{mcp_outward,mcp_capabilities}.rs`,
  `crates/otto-server/src/routes/mcp_cp.rs`,
  `crates/ottod/src/{mcp_server,mcp_tools}.rs`,
  `crates/otto-state/migrations/0077_mcp_control_plane.sql`, `ui/src/modules/mcp/`.
