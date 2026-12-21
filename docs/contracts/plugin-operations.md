# Plugin iframe sessions and host access

Add the `/api/v1` prefix to the token, admin and host routes below. The two
`ANY` routes start at the daemon origin and use the exact paths shown. The
[user proxy and plugin lifecycle](api.md#custom-plugins-runtime-out-of-process)
remain available. These operations use HTTP.

| Method & path | Caller | Request | Result |
|---|---|---|---|
| `GET /plugins/{slug}/iframe-token` | Human with plugin view or higher, including root | No body | Mint a `ScopedPluginTokenResp` using the caller's current grant. An editor receives edit scope even on GET. |
| `POST /plugins/{slug}/iframe-token` | Human with plugin edit or higher, including root | No body required | Mint a `ScopedPluginTokenResp` with edit scope. |
| `ANY /plugins/{slug}/api` | Iframe bearer for this slug | Sidecar method, query and optional body | Proxy to the sidecar root `/` and relay its status, content type and body. |
| `ANY /plugins/{slug}/api/{*rest}` | Iframe bearer for this slug | Sidecar method, query and optional body | Proxy to `/{rest}` with the same response rules. |
| `POST /plugin-admin/{slug}/revoke` | Human root with Settings admin access | Optional `RevokePluginReq` | Apply live denials and return `{slug, revoked_capabilities, revoked_iframe_sessions}`. Unknown plugin returns 404. |
| `POST /plugin-host/jira/proxy` | Sidecar bearer with Jira proxy permission | `{account, path, method?, query?, body?}` | Otto calls Jira with the account's credentials. Inspect `{status, content_type, body}` for the upstream result, including Jira failures. |

## Iframe sessions

Minting requires an enabled plugin. Invalid slugs return 400, unknown plugins
404 and disabled plugins or insufficient grants 403. The shell tries POST
with `{}` and falls back to GET on 403 or 405. Example response with a redacted
token and RFC 3339 expiry follows.

```json
{
  "token": "otto_pf_REDACTED",
  "slug": "ro-demo",
  "api_base": "/plugins/ro-demo/api",
  "scope": "view",
  "expires_at": "2026-12-20T14:30:00+00:00"
}
```

The shell sends the scoped token, absolute `apiBase`, `tokenScope` and
`tokenExpiresAt` in the frame's `otto:init` message. Send the token as
`Authorization: Bearer <token>` to that base. View permits GET, HEAD and
OPTIONS. Other methods require edit (403). Scope is fixed at issuance.
Tokens expire after 30 minutes. The daemon keeps up to 512 in memory across
plugins and evicts the earliest expiry at capacity. Stopping or restarting
a sidecar invalidates its sessions.

The proxy returns 401 for an absent, expired, revoked, wrong-slug or ordinary
Otto bearer, or a disabled plugin. It forwards the viewer's ID and display
name in `X-Otto-User` and `X-Otto-User-Name` and supplies the sidecar's
`X-Otto-Plugin-Token`. It passes through Content-Type, Accept and If-None-Match.
Request bodies over 16 MiB return 413. A missing sidecar, transport failure or
reply over 64 MiB returns 502. A timeout returns 504.

## Host capabilities and revocation

Sidecars authenticate with `Authorization: Bearer $OTTO_PLUGIN_TOKEN` (401 on
failure). An absent, invalid or empty manifest capability list grants no host
access. Missing or revoked access returns 403 and records
`plugin.capability_denied`. The following names apply to existing host routes
as well as the Jira proxy.

| Operation | Required capability | Also granted by |
|---|---|---|
| List repositories | `repos:read` | `repos` |
| Read pull requests, commits and diffs | `repos:prs:read` | `repos` |
| List Jira accounts | `jira:accounts:read` | `jira` |
| Read via Jira proxy | `jira:proxy:read` | `jira:proxy` or `jira:proxy:write` |
| Write via Jira proxy | `jira:proxy:write` | `jira:proxy` |
| Export raw Jira credentials | `jira:credentials` | Explicit declaration only |
| Run an agent | `agents:run` | `agents` |

An omitted revoke body or `{}` denies all host operations and invalidates
current iframe sessions. The `capabilities` field defaults to `["*"]` when
absent or null. Use `[]` to revoke sessions alone. The boolean
`revoke_iframe_sessions` defaults to true. For example, to block Jira proxy
calls while keeping open frames connected, send the following request.

```json
{"capabilities":["jira:proxy"],"revoke_iframe_sessions":false}
```

The response echoes the requested names and counts the tokens removed.

```json
{"slug":"ro-demo","revoked_capabilities":["jira:proxy"],"revoked_iframe_sessions":0}
```

Revocations accumulate in daemon memory and log `plugin.access_revoked`.
They apply to the exact operation or its parent (`repos`, `jira` for account
listing, `jira:proxy` for both proxy operations, `agents` for agent runs).
Revoking write alone still allows proxy reads when the manifest grants them.
Explicit enable clears the live denials. A sidecar restart preserves them.
Session revocation leaves the plugin enabled and allows eligible users to mint
fresh tokens.

## Jira proxy

Supply a Jira account ID and a relative `/rest/` path of at most 1,024 bytes.
Pass query parameters separately as string pairs. Paths containing `..`, `//`,
backslashes, `@`, `?`, `#` or ASCII control characters are rejected. The
method defaults to GET and accepts POST, PUT and DELETE for writes. A non-null
`body` is sent as JSON. Otto adds Basic authentication and does not follow
redirects. Example request and matching response follow.

```json
{"account":"jira-demo","path":"/rest/api/3/search","query":{"jql":"project=OTTO"}}
```

```json
{"status":200,"content_type":"application/json","body":{"issues":[{"key":"OTTO-1"}]}}
```

A completed Jira exchange returns HTTP 200 and records `plugin.jira_proxy`.
The inner `status` is Jira's HTTP code. The body contains parsed JSON or
text for a non-JSON reply. Invalid paths or methods return 400, missing
Jira accounts or credentials 404, secret-store failures 500, upstream
transport or response read failures and replies over 8 MiB 502, and
timeouts awaiting Jira's response headers 504.
