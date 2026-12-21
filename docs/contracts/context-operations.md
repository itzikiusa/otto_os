# Workspace context, memory and browser recovery

REST paths are relative to `/api/v1`. Each request needs authentication and
workspace access. The feature permission and workspace role are separate checks.
Unless specified otherwise, success returns JSON with status `200`. Send an
object for a JSON request even when every field is optional. Handler errors
include `code` and `message`. Expect `401` for missing authentication, `403` for
insufficient access and `404` for missing records.

## Inspect workspace context

All four operations require Context View and workspace Viewer. They do not
change the stored configuration or launch an agent. For provider comparison
and audit, `cwd` defaults to the workspace root. Both `cwd` and `vault_root`
overrides must resolve on the daemon host (`400` otherwise) and stay inside the
canonical workspace root (`403` otherwise).

| Method and path | Request | Result and behavior |
| --- | --- | --- |
| `POST /workspaces/{id}/context/compare-providers` | `left_provider`, `right_provider` and optional `cwd` | `SideBySideOrderPreview` includes `workspace_id`, `left`, `right` and `differences`. Each provider reports delivery mode, ordered instructions, token and line totals, version and bundle hash. A missing section has a null index on that side. Uses the caller's memory brief when enabled and available. |
| `POST /workspaces/{id}/context/audit` | All optional. `provider` defaults to `claude`. `providers` defaults to `claude`, `codex`, `agy` and `gemini` when empty. Also accepts `cwd`, `vault_root`, `budget_tokens`, `min_user_request_tokens`, `named_codex_account` and `agy_pty_mode`. | `AuditContextResp` returns `token_breakdown`, `vault_references`, `reference_contributions`, `duplicate_skill_rules`, `provider_skips`, `ignored_files` and `bundle_comparison`. Compares the provider preview with the bundle on disk. The default budget reserves 4,096 request and 4,096 response tokens out of 128,000. An explicit budget takes precedence. |
| `POST /workspaces/{id}/context/cost-estimate` | `workspace_id`, `file_path`, `byte_size`, `turns_per_session`, `sessions_per_week`, `input_price_per_million_usd`, `cache_read_multiplier`, `cache_hit_rate` and optional `content_sample` | `RepeatedInjectionCostEstimate` projects tokens and session, weekly and monthly USD costs, severity and a recommendation. The path overrides the required body workspace ID. The estimate uses the supplied sample or byte count without reading the file. |
| `POST /workspaces/{id}/context/drift` | `parent` and `child` fingerprints, each with `agent_id`, `workspace_id`, `cwd`, `provider`, `context_version`, `bundle_hash`, `decisions_hash` and RFC 3339 `captured_at`. Optional `parent_agent_id`, `soul`, `skills` and `memory_ids`. | `ContextDriftReport` includes the parent workspace, both agent IDs, `drifted`, `cross_workspace_mismatch`, `version_lag`, `severity`, field differences and `recommended_action`. Compares supplied values only. A workspace mismatch returns `cross_project_violation` in the report. |

### Cost estimate example

For workspace `ws1`, the first turn pays the full input rate. The two repeat
turns each pay 75% of that rate with the following cache assumptions.

```json
{
  "workspace_id": "ws1",
  "file_path": "rules.md",
  "byte_size": 2000,
  "turns_per_session": 3,
  "sessions_per_week": 10,
  "input_price_per_million_usd": 4,
  "cache_read_multiplier": 0.5,
  "cache_hit_rate": 0.5
}
```

The response includes the weekly cost with caching disabled for comparison.

```json
{
  "workspace_id": "ws1",
  "file_path": "rules.md",
  "tokens_per_injection": 500,
  "uncached_tokens_per_session": 1500,
  "effective_billed_tokens_per_session": 1250,
  "estimated_session_cost_usd": 0.005,
  "estimated_weekly_cost_usd": 0.05,
  "estimated_monthly_cost_usd": 0.2165,
  "uncached_weekly_cost_usd": 0.06,
  "severity": "low",
  "recommendation": "`rules.md` has low repeated-injection cost (~500 tokens/turn)."
}
```

## Rehearse recall and curate memory

Scratch listing and rehearsal require Product View and workspace Viewer.
Saving scratch notes requires Product Edit and workspace Viewer. Other writes
require Product Edit and workspace Editor. Nomination, endorsement and
correction acceptance require a human caller. Write operations here must run
on the memory host (`400` when the service delegates memory to a remote host).
A returned `Memory` stores its provenance as a JSON **string** in
`provenance_json`. Save operations can reuse a matching record.

| Method and path | Request | Result and behavior |
| --- | --- | --- |
| `POST /workspaces/{ws}/memory/rehearse` | Optional `prompt`, `language`, `repository`, `cwd`, `token_budget` (default 1,500), `k` (default 10, maximum 100), `include_stale` and `landed_releases`. The caller identity overrides `viewer`. | `RecallRehearsalResult` returns the prompt, workspace, extracted terms, scored `selected` and `skipped` hits with explanations, `total_tokens_used`, `token_budget` and `rendered_preview_md`. Checks up to 500 visible records without updating them. Scratch and quarantined entries stay excluded. |
| `GET /workspaces/{ws}/memory/scratch` | No body | `Memory[]` from the 500 most recently updated visible active records, filtered to the caller's own entries excluded from injection. This includes entries marked `no-inject`. |
| `POST /workspaces/{ws}/memory/scratch` | `title`, `body` and optional `tags` | Saves a private `Memory` with `scratch-private` and `no-inject` tags, the owner and `exclude_from_injection` in provenance. |
| `POST /workspaces/{ws}/memory/propose-task` | `memory` (`NewMemory`), `task_id`, `task_title` and optional `session_id`, `task_url` | Returns a `suggested` memory with a task reference and `source_task` provenance. Defaults a blank source reference to `task:{task_id}`. Blank task ID returns `400`. |
| `POST /workspaces/{ws}/memories/{id}/canonical/nominate` | `rationale` and optional `required_endorsements` (default 2, minimum 1) | Returns the updated `Memory`. Sets a new `canonical` nomination with the nominator's vote. A threshold of one promotes immediately. A private memory or blank rationale returns `400`. |
| `POST /workspaces/{ws}/memories/{id}/canonical/endorse` | No body | Returns the updated `Memory`. Counts each identity once. At threshold the memory is tagged `canonical` and becomes `accepted`. Missing nomination returns `400` and a revoked nomination returns `409`. |
| `POST /workspaces/{ws}/memories/{id}/temporary` | `until_release` and optional `reason` | Returns the updated `Memory` with a `temporary_until_release` policy and release tags. Blank target returns `400`. |
| `POST /workspaces/{ws}/memory/releases/expire` | `landed_release` | Scans up to 500 active records, marks matching temporary decisions `stale` and returns `ReleaseExpiryReport` with `workspace_id`, `landed_release` and `expired` entries. Matches labels case-insensitively or compares numeric major, minor and patch components, ignoring release suffixes. |
| `POST /workspaces/{ws}/memory/transcript-corrections` | `proposed_title`, `proposed_body`, `rationale` and `transcript_ref`. Optional `target_memory_id`, `kind` (default `decision`) and `tags`. | Saves a shared `suggested` memory with pending `transcript_correction` provenance and the supplied quote. A blank body or quote returns `400`. A missing target returns `404`. |
| `POST /workspaces/{ws}/memories/{id}/transcript-correction/accept` | No body. Use the proposal memory ID. | Returns the `accepted` memory with reviewer and review time. When the target is available, copies its history and attempts to mark it stale. A memory without a correction proposal returns `400`. |

`transcript_ref` requires `session_id`, `turn_index`, `speaker` and `quote`.
It can also include `message_id`. The quote comes from the caller.

### Release example

A temporary decision set to expire at `v2.3.0` qualifies when this request arrives.

```json
{ "landed_release": "v2.3.1" }
```

The response lists decisions expired by this request.

```json
{
  "workspace_id": "ws1",
  "landed_release": "v2.3.1",
  "expired": [
    {
      "memory_id": "m1",
      "title": "Keep the compatibility flag",
      "until_release": "v2.3.0",
      "landed_release": "v2.3.1"
    }
  ]
}
```

## Verify browser sources and recover live tabs

Reading a recovery plan requires Browser View and workspace Viewer. The other
operations require Browser Edit and workspace Editor. Live recovery and cached
reader pages are scoped to the workspace and authenticated user.

| Method and path | Request | Result and behavior |
| --- | --- | --- |
| `POST /workspaces/{wid}/browser/annotations/{id}/verify` | `{}` fetches the current page. Optional `fresh` defaults to true. Supply `current_text` and optionally `current_fetched_at` to skip fetching. Either mode accepts `current_selector_text`. | `ProvenanceComparison` compares the saved quote and page hash with current content. Returns `verified`, `page_changed_quote_intact` or `excerpt_changed` plus source details, excerpts and `diff_lines`. Leaves the saved mark unchanged. Missing or wrong-workspace mark returns `404`. Fetch errors include blocked URL `400`, page too large `413` and upstream failure `502`. |
| `GET /workspaces/{wid}/browser/live/recovery` | No body | `SessionRecoveryPlan` returns `workspace_id`, `owner_id`, crashed `tabs` with recovery decisions, `safe_restorable_count`, `blocked_form_count` and `preserved_annotation_count`. Adds available annotation IDs by tab or matching URL. |
| `DELETE /workspaces/{wid}/browser/live/recovery` | No body | Clears the caller's recovery snapshots in that workspace and returns `204` with no body. |
| `POST /workspaces/{wid}/browser/live/contain` | No body | Invalidates cached reader pages and closes matching live sessions and Chromium processes. Returns `{ closed_sessions: number }`, including zero when the runtime is inactive. |
| `POST /browser/tabs/{id}/live/recover` | Empty body or optional `profile` (default `ephemeral`) and `viewport` (`width`, `height`, optional `device_scale_factor`, default viewport 1280 × 800 at 1×). | Returns `session` and `recovery`. Opens or reattaches a session and removes the snapshot on success. Invalid input or blocked URL returns `400`, missing tab or snapshot `404`, conflict or missing engine `409`, session cap `429` and engine failure or timeout `502`. |

The recovery decision carries `action`, `tab_id`, nullable `restore_url`,
`title`, `scroll`, `annotation_ids`, `resubmit_blocked`, optional `pending_form`
and `reason`. Actions are `restore_safe_get`, `restore_safe_hold_form` and
`skip_unsafe_url`. Recovery never submits a pending form. An unsafe location
has a null restore URL.

### Reader evidence

The page query accepts `preserve_cache=1` or `true` for a one-off refresh
that leaves the cached copy intact. Page responses include `fetched_at`,
`content_sha256`, `provenance`, `from_cache`, `last_successful_at`,
`preserved_cache`, `canonical_url`, `diagnostics` and `auth_status`.
Diagnostics cover omissions, JavaScript rendering, embedded documents, partial
loading and redirects. Authentication expiry is an estimate.

Annotation creation accepts `title`, `fetched_at`, `content_sha256` and
`quote_anchor` (`exact` with optional `prefix` and `suffix`). Creation and
listing include `provenance`. Comment updates return the base annotation.
For legacy marks without stored provenance, verification uses the creation
time and a hash of the selected text or excerpt.

### Verification example

A caller can compare a saved mark against a local copy.

```json
{
  "current_text": "Read only",
  "current_fetched_at": "2026-12-20T10:10:00Z"
}
```

If the saved page contained the same text and quote, the response looks like this.

```json
{
  "status": "verified",
  "url": "https://example.org/guide",
  "title": "Guide",
  "selector": "h1",
  "saved_fetched_at": "2026-12-20T10:00:00Z",
  "current_fetched_at": "2026-12-20T10:10:00Z",
  "saved_content_sha256": "8ac767353080eae75227c457c3e6dc0a438f6d0c2593940355842685e3a548e3",
  "current_content_sha256": "8ac767353080eae75227c457c3e6dc0a438f6d0c2593940355842685e3a548e3",
  "saved_excerpt": "Read only",
  "current_excerpt": "Read only",
  "diff_lines": []
}
```

## Live browser WebSocket additions

On `WS /ws/browser/{tab_id}/live`, a visible client with driving permission
can send the following JSON frame to set the guard for this session.

```json
{ "type": "set_guard", "guard_spa_mutations": true }
```

`BrowserLiveSettings.guard_spa_mutations` defaults to true. Agent control
enables the guard unless the user explicitly disabled it for the session.
The guard holds eligible main-frame Fetch and XHR writes for approval,
excluding GET, HEAD, OPTIONS and recognized analytics beacons. A change
broadcasts the updated `state` with `session.guard_spa_mutations`.
An `approval` frame may also include `resource_type` and `body_preview`.

On a renderer crash the daemon sends `recovery_available` with a
`TabRecoverySnapshot` before the crashed state and `closed` frames. The
snapshot includes the safe location, scroll position, annotation IDs and
optional form metadata. Binary screencast framing is unchanged.

```json
{
  "type": "recovery_available",
  "snapshot": {
    "tab_id": "tab1",
    "workspace_id": "ws1",
    "owner_id": "user1",
    "safe_url": "https://example.org/guide",
    "title": "Guide",
    "method": "GET",
    "scroll": { "x": 0, "y": 100 },
    "annotation_ids": [],
    "safety": "safe_read_only",
    "crashed": true,
    "updated_at": "2026-12-20T10:12:00Z"
  }
}
```
