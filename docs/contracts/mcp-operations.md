# MCP client verification, catalog operations and diagnostics

Paths are relative to `/api/v1`. These operations use authenticated HTTP with
JSON responses. They add no WebSocket messages. The Access column lists the
required MCP permission. Admin operations also require a human
caller because they access shared daemon state. An agent receives 403 there.

A successful request returns 200, including a negative diagnostic or a refused
intent. Check the response decision before acting. Missing authentication
returns 401. Insufficient privileges return 403. A missing or undiscoverable
server returns 404. MCP handler errors carry `code` and `message`. Body inputs
are JSON objects. A trailing `?` marks an optional field. Rows without inputs
need only their path parameters.

## Clients and sessions

| Method and path | Access | Purpose and inputs | Response and effects |
| --- | --- | --- | --- |
| `GET /mcp/clients/verification` | Admin | Read verification evidence for this daemon boot. | Daemon version, boot ID, upgrade time, status counts, `all_verified` and `clients[]` with checks and optional repair advice. |
| `POST /mcp/clients/verify-all` | Admin | Recompute the verification summary from tracked evidence. | Same summary as the verification read. Performs no network probes. |
| `POST /mcp/clients/{id}/verify` | Admin | Register an unknown client or report probe results. Optional body described below. | One record with identity, status, handshake, catalog and read verification flags. A supplied outcome updates in-memory evidence. |
| `GET /mcp/clients/transport-health` | Admin | Summarize the last 1,000 transport samples. | `transports[]` with call counts, health, success rate, p95, tools and errors. Refusals are counted separately from executions. `helpers[]` lists only the effective user’s unexpired observations. |
| `POST /mcp/clients/diagnose-connectivity` | View | Classify `transport`, `tool_name`, `daemon_health_ok`, `helper_lease_id?`, `helper_alive?`, `helper_exit_code?`, `helper_signal?`, `error_message?`, `policy_denied?`. | `cause`, `tool_name`, `executed`, `title`, `explanation`, `next_steps[]`. A healthy diagnosis sets `executed` true. Without evidence of helper status, a reachable daemon alone yields `helper_state_unknown` for helper transports. |
| `POST /mcp/clients/cert-rotation-preview` | Admin | Supply `current_fingerprint`, `next_fingerprint`, `grace_window_secs?` (0), `confirmed?` (false). | `decision`, fingerprints, grace period, counts, per-client impact and summary. Immediate paired disconnects without confirmation give `refused_unconfirmed`. Even a confirmed preview leaves certificates unchanged. |
| `GET /mcp/clients/external-inventory` | Admin | Read configured external clients. | `current_revision` and `clients[]`, with manual updates first, then sorted by name. |
| `POST /mcp/clients/external-inventory` | Admin | Replace or add `client_id`, `client_name`, `config_path`, `transport?` (local stdio), `configured_revision?` (current, minimum 1), `pending_updates?` (empty). | Persists the entry in daemon settings. Returns it with `current_revision`, `needs_manual_update` and optional `last_confirmed_at`. Leaves external files alone. |
| `POST /mcp/clients/external-inventory/{id}/ack` | Admin | Acknowledge a manual update by client ID. | Returns the saved entry with revision current, updates cleared and confirmation time set. Unknown client returns 404. |
| `GET /mcp/settings/session-impact` | View | Look up when settings take effect. | Static `settings[]` with key, label, summary, `affects_policy_enforcement` and scope (`immediate`, `new_client_session` or `daemon_restart`). |
| `GET /mcp/sessions/stale-revisions` | Admin | Compare tracked sessions with the current configuration. | `current_revision`, `active_sessions_total`, `stale_count`, `stale_sessions[]` with revision lag, missed changes and `requires_restart`. Only registered sessions with live leases appear. A record may include an opaque `connection_id`. |
| `POST /mcp/sessions/{id}/retire` | Local helper with its original credential | Send the helper UUID as both `id` and `X-Otto-Client-Instance-Id`. No body. | `{session_id, retired}`. A missing lease returns `retired: false`. A missing or mismatched header or nonlocal caller receives 403. |

Each stdio process generates a fresh UUID and sends it in
`X-Otto-Client-Instance-Id` for catalog and invocation requests. Verification
keeps separate evidence for helpers with the same display name. The lease is
bound to the authenticated owner and credential origin. A helper can retire
only its own lease. The report uses an opaque ID distinct from the helper UUID.
Local helpers retire on shutdown. Paired helpers stay on `/mcp/http`.
Abandoned leases expire after 300 seconds without traffic. A new JSON-RPC
`initialize` request starts a connection on the current revision. Continuing
traffic keeps the revision from the start of that connection.

Each helper observation includes `owner_id`, `helper_lease_id`, `transport`,
`client_name`, `alive`, `observed_at` and optional `exit_code`, `signal` and
`error_message`. Helper requests refresh the observation for 300 seconds.
Local shutdown records the matching helper as stopped without inferring an
exit code. Direct HTTP has no helper. For diagnosis, explicit helper signals
or an error message take precedence. Otherwise the daemon matches the opaque
lease to the current effective user and transport. A missing match returns
`helper_state_unknown`. Omitting the lease selects a helper only when exactly
one unexpired observation matches.

The transport values are `local_stdio`, `direct_http` and `paired_remote`.
An unknown client ID defaults to its ID as the name and `direct_http` as the
transport. The optional registration fields are `client_name`, `client_version`,
`transport` and `peer_label`. Supplying any of `handshake_ok`, `catalog_ok`,
`read_ok` or `error` records an outcome. It may include `protocol_version`,
`catalog_tool_count`, `read_tool_name` and `latency_ms`. A current handshake
is needed before catalog and read successes count. A failure with an error
takes precedence over previous successes. An empty tracker has
`all_verified: false`.

## Catalog and review

Server-specific reads, comparisons and validations require discovery rights
and viewer access through a workspace that reaches the server. Named tool
checks also apply discovery rights to that tool. A refresh request needs
`configure` on the server in its home workspace (legacy workspace admin).

| Method and path | Access | Purpose and inputs | Response and effects |
| --- | --- | --- | --- |
| `GET /mcp/servers/alias-conflicts` | View | Compare aliases and targets across accessible workspaces or limit by query `workspace_id?` (viewer). | `checked_servers`, `has_conflicts` and `conflicts[]` with kind, canonical key, server IDs, aliases and remediation. |
| `GET /mcp/servers/{id}/capability-diffs` | View | Inspect pending capability reviews. | `server_id`, `pending_count` and `diffs` keyed by tool name, with hashes, changes, expansion and permission suspension flags. |
| `GET /mcp/tools/{tool_id}/capability-diff` | View | Compare one stored tool by ID with its reviewed baseline. | Tool ID, server ID, tool name, `capability_hash`, nullable `baseline_hash` and `diff`, and `standing_permissions_suspended`. Leaves the review pending. |
| `GET /mcp/servers/{id}/schema-provenance` | View | Read stored discovery metadata. | Optional `latest_handshake` and `tools` keyed by name with server version, protocol, transport, schema hash and capture time. |
| `GET /mcp/servers/{id}/tools/{name}/visibility` | View | Explain agent visibility in query `workspace_id?` (server home by default). Requires target workspace viewer. | `visible`, `can_invoke`, `decision`, `factors[]`, optional `blocking_stage` and summary. A missing catalog entry can yield a refusal. No tool call occurs. |
| `POST /mcp/servers/{id}/catalog-compare` | View | Compare `direct_tools?` (default empty) with stored governed tools by name. | `server_name`, `readiness`, counts and `entries[]` for matches, schema changes, restrictions or missing tools. This comparison does not evaluate live policy. |
| `POST /mcp/servers/{id}/tools/{name}/validate-args` | View | Check `arguments?` against the saved tool schema. Omission supplies null. | `valid`, `decision`, `executed: false`, tool, optional version, summary and `issues[]`. Invalid arguments return 200 with a refusal. Missing tool returns 404. |
| `GET /mcp/catalog/refresh-queue` | Admin | Inspect active turns and the last 200 queue entries. | `active_turns`, `pending_count`, `applied_count` and `items[]` with status and blocking sessions. |
| `POST /mcp/catalog/refresh-queue` | Admin | Request a refresh with `server_id`, `tool_name?`, `reason?`, `force_immediate?` (false). | Returns server, optional tool, `decision`, `executed`, blockers and summary. Idle requests attempt discovery immediately. Active turns cause queuing, or `refused_mid_turn` without enqueueing if forced. |
| `POST /mcp/catalog/refresh-queue/boundary` | Admin | Report `session_id` and `action` (`begin` or `end`), with an optional `turn_id` on begin. Any string except `begin` ends a turn. | Echoes session ID, normalized action and `snapshot`. End also returns `released[]`. Ending the last active turn releases queued items for discovery. |

Each direct catalog entry needs `name`. Optional fields are `description`,
`input_schema`, `enabled` (true), `require_approval` and `denied_by_policy`
(both false). The refresh queue records scheduling decisions in memory.
Released entries become `applied` after discovery persists the catalog or
`failed` if discovery fails. Runtime turn updates also associate allowed and
refused UI actions with the active turn for the session owner.

## Diagnostics

The authorization, tail latency and support export handlers apply audit
workspace and caller filters before the row limit, then check discovery
rights for server-backed rows. The latency and cost trackers instead cover
recent samples across the daemon.

| Method and path | Access | Purpose and inputs | Response and effects |
| --- | --- | --- | --- |
| `GET /mcp/diagnostics/authz-failures` | View | Group denials from up to 500 recent audit rows. | `total_denied`, `total_allowed`, `total_executed_on_denial` and `buckets[]` by rule and category. Denied rows with `ok: true` count as executed on denial. |
| `GET /mcp/diagnostics/costs` | Admin | Compare discovery and invocation payloads over up to 1,000 samples. | Call and byte totals, estimated tokens (bytes divided by four, rounded up), refusals, discovery share and `by_server[]`. |
| `GET /mcp/diagnostics/latency` | Admin | Filter up to 500 recent samples by query `server_id?` and `tool?` (exact match). | Newest-first `rows[]` with call, tool, decision, execution flag, approval wait, queue wait, execution and total milliseconds. |
| `GET /mcp/diagnostics/tail-latency` | View | Summarize up to 1,000 recent audit rows by server and tool. | `rows[]` with request volume, execution, refusal and error counts plus average, p50, p95, p99 and maximum milliseconds. Only allowed, approved or auto-approved calls contribute timings. |
| `GET /mcp/audit/{id}/support-export` | View | Look up one call ID in the latest 500 eligible ledger rows. | Versioned JSON with call metadata, scrubbed arguments, reason or error if available, redaction count and stripped field names. Missing, hidden or older calls return 404. Sends nothing externally. |

## Agent UI control

The daemon tracks intent and pane ownership in memory. A successful focus
intent records permission in this guard. It does not move the desktop focus.
An intent or driven pane can carry an optional `placement` such as `main` or
`side`. It describes the requested destination. Multiple sessions can drive
the same pane key. Use `session_id`, `pane_key` and `placement` together to
identify each entry. When a person reclaims control, the shell uses
`revoked_sessions` to disable the corresponding session grants.

| Method and path | Access | Purpose and inputs | Response and effects |
| --- | --- | --- | --- |
| `GET /mcp/ui-control/activity-trail` | Admin | Group up to 500 recent intent records by session and turn. | `groups[]` with panes, action counts, headline, times and allowed or refused `actions[]`. |
| `POST /mcp/ui-control/focus-intent` | Admin | Evaluate `session_id`, `agent_name`, `tool_name`, `target_route`, `turn_id?` (turn-1), `action_summary?` (tool name), `switches_focus?` and `policy_allowed?` (both true). | Records the decision and tracks allowed panes. Returns `intent_id`, target pane and route, `decision`, `reason`, `will_switch_focus`, `executed` and announcement time. |
| `GET /mcp/ui-control/selection-state` | Admin | Read the current human selection. | `has_active_selection`, `selection_length`, optional `selection_pane` and `updated_at`. |
| `POST /mcp/ui-control/selection-state` | Admin | Set `has_active_selection`, `selection_pane?` and `selection_length?` (0). | Returns the timestamped state. Active selection suspends subsequent focus-switching intents across panes. |
| `GET /mcp/ui-control/driven-panes` | Admin | List panes currently under agent control. | `panes[]` with pane key, session, agent, last tool, target route and acquisition time. |
| `POST /mcp/ui-control/reclaim-all` | Admin | Reclaim all tracked panes. | Clears the pane map and blocks subsequent intents from affected sessions in this guard. Returns `reclaimed_count`, `reclaimed_panes`, `revoked_sessions`, actor, shortcut, time and summary. |

## Examples

For a tool named `deploy_release`, send this validation request to check
the saved inputs against the refreshed schema.

```json
{
  "arguments": { "env": "staging", "limit": 10 }
}
```

A successful validation can return the following result.

```json
{
  "tool_name": "deploy_release",
  "server_version": "2.4.1",
  "valid": true,
  "executed": false,
  "decision": "allowed",
  "summary": "Saved arguments for 'deploy_release' match the refreshed schema.",
  "issues": []
}
```

To release a session's turn, send this boundary request.

```json
{ "session_id": "session-7", "action": "end" }
```

With no queued refreshes or other active turns, the response includes an
empty release list.

```json
{
  "action": "end",
  "session_id": "session-7",
  "released": [],
  "snapshot": {
    "active_turns": [],
    "pending_count": 0,
    "applied_count": 0,
    "items": []
  }
}
```
