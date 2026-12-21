# Workspace context, memory review and thread consent

Paths are relative to `/api/v1`. The role column gives the minimum workspace role checked by the handler. Feature permissions also apply. Successful calls return JSON with HTTP 200. Handler errors use `{code, message}`, including 401 for missing authentication and 403 for insufficient access. Times are RFC 3339. These calls add no WebSocket messages.

## Context and references

| Method and path | Role | JSON request | Response and effects |
| --- | --- | --- | --- |
| `GET /workspaces/{id}/context/request-budget` | Viewer | None | `{request_budget}` contains the workspace reservation or `null`. |
| `PUT /workspaces/{id}/context/request-budget` | Admin | `{request_budget}` with nonnegative integer `context_window_tokens`, `min_user_request_tokens` and `response_headroom_tokens` | Saves and echoes the reservation. `null` or an omitted field clears the override, including legacy flat settings. Invalidates cached context. |
| `GET /workspaces/{id}/context/launches` | Viewer | None | `ContextLaunchSnapshot[]` from the caller and shared scope, newest first. One per agent ID, with caller scope taking precedence. Includes workspace, provider, cwd, version, hashes, skills, memory IDs and capture time. |
| `POST /workspaces/{id}/context/conflicts/check` | Viewer | Optional `cwd` and `extra_context_md` in an object | `{report, owner_prompt, has_blocking, resolutions_applied}`. The report lists inspected sources and unresolved conflicts with IDs, severity, both origins and one-based lines. Blocking conflicts are returned in the result. |
| `POST /workspaces/{id}/context/conflicts/resolve` | Editor | `{resolutions}`, each with `conflict_id`, `chosen_source_path`, `resolved_by` and optional `note` | Merges by conflict ID in the caller’s workspace scope. Blank `resolved_by` uses the caller ID. Returns `{saved, resolutions}` with the **total** count and merged list. Invalidates cached context. A save failure returns 500. |
| `POST /workspaces/{id}/context/references/read` | Viewer | `reference` and optional `cwd`, `vault_root` | Reads UTF-8 text, saves a caller-specific read record and returns `{record, content}`. An unreadable or unresolvable reference returns 404. Saving the ledger can return 500. |
| `GET /workspaces/{id}/context/references/reads` | Viewer | None | `ReferenceReadRecord[]` for configured references in order. Compares the last read with current content. Status is `fresh`, `stale_content_changed`, `missing_now` or `never_read`. Unread entries use the Unix epoch and empty path and hash. |

`cwd` defaults to the workspace root. Overrides must resolve inside it. A `vault_root` override must resolve inside the workspace or a registered vault. An unresolvable override returns 400 and an out-of-scope override returns 403. Vault links such as `vault://Architecture` use the first resolved registered vault by default, falling back to the working directory. Other references are relative to `cwd`.

## Session decisions and one-turn omissions

A PTY or runtime session must exist (404), belong to the path workspace and have the effective user as its creator (403). Administrators cannot bypass ownership. A session-bound credential is valid only for its own session. Approval and deferral require the owner’s own human sign-in without impersonation.

Decision tracking starts at launch, with turn zero as the baseline. Decision history and scheduled omissions are held in daemon memory. Use the session ID belonging to the workspace in the path.

| Method and path | Role | JSON request | Response and effects |
| --- | --- | --- | --- |
| `POST /workspaces/{id}/context/sessions/{sid}/decision-delta/check` | Viewer | None | Compares decisions, repository rules, extra instructions and goal against the baseline. Returns `{pending, active_snapshot, history}`. An untracked session gives two nulls and an empty array. New edits can replace a pending approval. |
| `POST /workspaces/{id}/context/sessions/{sid}/decision-delta/approve` | Editor | `packet_id` | Returns the `DecisionDeltaPacket` marked `approved` with approver and time. The active version stays unchanged until delivery. Missing baseline or mismatched packet returns 400. |
| `POST /workspaces/{id}/context/sessions/{sid}/decision-delta/defer` | Editor | `packet_id`, optional `reason` | Returns the `deferred` packet and suppresses that target fingerprint. A missing baseline or mismatched packet returns 400. Recheck after a mismatch because the handler takes the pending packet before comparing IDs. |
| `POST /workspaces/{id}/context/sessions/{sid}/decision-delta/deliver-turn` | Editor | Nonnegative integer `turn_number` | Rechecks current rules. `outcome` is `unchanged` with active version and fingerprint, `needs_owner_consent` with a packet, or `delivered` with `update.packet` and `update.version_record`. Delivery advances history and returns the update to the caller. An untracked session returns 404. |
| `GET /workspaces/{id}/context/sessions/{sid}/decision-delta/history` | Viewer | None | `AppliedDecisionVersion[]` with turn, context version, fingerprint, application time and optional packet and approver IDs. Empty if untracked. |
| `POST /workspaces/{id}/context/sessions/{sid}/omit-next-turn` | Editor | `sections` string array | Replaces the pending omission for this workspace and session. Returns `{omission, rejected}`. Accepted IDs are trimmed, lowercased and deduplicated. Blank IDs are ignored. |
| `GET /workspaces/{id}/context/sessions/{sid}/omit-next-turn` | Viewer | None | Returns the pending `OneTurnOmission` or `null` without consuming it. |
| `POST /workspaces/{id}/context/sessions/{sid}/render-turn` | Editor | Optional `provider` (default `claude`) and `cwd` in an object | Consumes the pending omission and returns `workspace_id`, `session_id`, `provider`, `instructions_md`, `omitted_sections` and `applied_omission`. Uses the workspace budget and caller-visible memory when enabled. Saved context settings remain unchanged. |

The optional section IDs are `extra_context`, `workspace_memory`, `references`, `artifacts`, `claude_memory`, `memory_brief` and `repo_map`. Rendering and session provisioning share the pending omission. The first consumer uses it once.

### Example omission

Request to skip references while keeping required decisions in force

```json
{"sections":["references","workspace_decisions"]}
```

Response showing the required section was rejected

```json
{
  "omission": {
    "session_id": "sess-1",
    "workspace_id": "ws-1",
    "omitted_sections": ["references"],
    "scheduled_by": "alice",
    "scheduled_at": "2026-12-20T12:00:00Z",
    "consumed": false
  },
  "rejected": ["workspace_decisions"]
}
```

## Memory review and self-improvement

Memory reads include shared records and the caller’s private records. A hidden or missing memory returns 404. Here `{ws}` identifies the workspace and `{id}` after `memories` identifies the memory.

| Method and path | Role | JSON request | Response and effects |
| --- | --- | --- | --- |
| `GET /workspaces/{ws}/memory/quarantined` | Viewer | None | Returns `Memory[]` filtered to `quarantined` after loading up to 500 active visible rows. |
| `POST /workspaces/{ws}/memory/freshness/sweep` | Editor | None | Checks up to 1,000 active visible rows, skips contradicted records and counts existing quarantines separately. Writes newly detected quarantines. Returns `{checked, fresh, already_quarantined, quarantined}` with each affected memory ID, title and reasons. Missing workspace root or execution away from the memory host returns 400. |
| `POST /workspaces/{ws}/memories/{id}/quarantine/release` | Editor | Optional `code_refs` array in an object. Each snapshot requires `path` and `content_hash` and accepts `symbols` and `endpoints` arrays. | Returns the updated `Memory` with state `accepted`. Locally removes quarantine provenance and replaces code references when supplied. A remote client updates state only. |
| `POST /workspaces/{ws}/memories/{id}/transcript-correction/reject` | Editor | None | Returns the proposal `Memory` marked `contradicted`. Records `rejected`, reviewer and time in transcript-correction provenance. A non-proposal or execution away from the memory host returns 400. |
| `GET /workspaces/{id}/self-improvement/threads` | Viewer | None | Lists the caller’s eligible runtime threads as `ThreadOptInEntry[]`. Includes private threads with `opted_in: false`. `updated_at` is the thread’s last activity. A failed runtime listing yields an empty array. |
| `PUT /workspaces/{id}/self-improvement/threads/{thread_id}/opt-in` | Editor | Boolean `opted_in` | Only the thread owner can change consent. Saves the workspace preference and returns the effective `ThreadOptInEntry`. A missing thread returns 404, an ineligible background thread 400 and opting in a private thread 403. |

### Example thread preference

Request to include a thread in self-improvement

```json
{"opted_in":true}
```

Response for an eligible thread

```json
{
  "id": "th-ordinary",
  "title": "Ordinary Thread",
  "provider": "codex",
  "updated_at": "2026-12-20T12:00:00Z",
  "eligible": true,
  "private": false,
  "opted_in": true
}
```
