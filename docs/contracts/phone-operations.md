# Phone operations and simulator evidence

Paths are relative to `/api/v1`. Successful requests return HTTP 200 and JSON. A question mark marks an optional field. Phone timestamps ending in `_epoch` count Unix seconds and timestamps ending in `_ms` count Unix milliseconds. The wire types live in [phone-operations.ts](../../ui/src/lib/api/types/phone-operations.ts).

## Access and lifetime

Phone requests require a person's own credential or that person's paired device token. **Owner only** excludes paired devices. Protected phone routes reject impersonation and agent, MCP or share credentials with 403. Pairing diagnosis is public. The two simulator requests require **Browser Edit** and a booted device.

For phone writes that change state, send the expected destination in any combination of `X-Otto-Expected-Machine`, `X-Otto-Expected-Origin` and `X-Otto-Expected-Fingerprint`. The daemon checks each supplied value. A mismatch, including a requested fingerprint the host cannot provide, returns 409 with `code: "machine_identity_mismatch"`. Omitting the headers skips this check. A machine ID in a handoff or desktop-open body alone does not enforce the destination. Triage packing, scrollback trimming, excerpt generation and public diagnosis skip the check.

Phone handoffs, verified connections, desktop-open receipts, upload progress, notification preferences and diagnostic records live in daemon memory. A restart clears them. The daemon evicts the oldest handoff at 512 records. The connection, receipt, upload and diagnostic maps can each clear at 256 entries. Treat retries as idempotent only while the corresponding record exists.

## API methods

| Method and path | Request | Response and behavior |
| --- | --- | --- |
| `GET /phone/identity` | No parameters | `machine_id`, `origin`, optional `fingerprint` and `label`. Uses the serving URL or a loopback origin. Records the calling phone's connection. |
| `GET /phone/reachability` | Query `peer?`, `offline_for_secs?`, `error?` | Matches a Tailscale name or DNS name, defaulting to the first peer. Returns `kind`, `distinguishable`, `title`, `explanation`, `remediation` and available peer timing. `likely_asleep` is an estimate. |
| `GET /phone/hostname-change` | Query `previous_origin?`, defaults to current origin | Compares hostnames. Returns previous and current origins and hosts, `changed`, `requires_repairing`, `summary` and ordered `steps`. Leaves pairing intact. |
| `POST /phone/pair/reachability` | Tailnet peer with a pending `pairing_id` and `poll_secret`. Optional `peer`, `offline_for_secs` and `error`. | `PhonePairReachabilityResp` returns Tailscale login, peer presence and reachability without consuming the pairing. An invalid or expired handle returns 404. |
| `POST /phone/pair/diagnose` | Public. `phase`, `http_status?`, `code_valid?`, `has_poll_secret?`, `detail?`, `remaining_secs?`, `estimated_setup_secs?` | Classifies the supplied failure in `diagnosis` with stage, cause, recovery and `preserves_pending_state`. The flags default to false. Giving remaining time adds `expiry_forecast` with a 90-second default setup estimate. Does not claim a code. |
| `GET /phone/devices/verified` | Owner only | Object keyed by device ID for listed devices with recorded connections. Values contain `device_id`, `verified_at_epoch`, nullable `peer_ip`, `transport`, `machine_id`, `machine_name` and `origin`. |
| `GET /phone/devices/{id}/revoke-preview` | Owner only. Device ID | Returns `device_id`, `device_name`, `recently_active`, `active_sessions`, `pending_handoffs`, `total_affected` and `summary`. No revocation. 404 for a missing or unowned device. |
| `GET /phone/remote-diagnostics` | Owner only | Latest record per saved origin, sorted by origin. |
| `POST /phone/remote-diagnostics` | Owner only. `origin`, `status`, `machine_id?`, `latency_ms?`, `last_error?`, `reconnect_count?` | Replaces the record for the normalized origin and returns it with `checked_at_epoch`. Missing machine, latency and error become null, reconnect count defaults to 0. Invalid origin returns 400. |
| `POST /phone/handoffs` | `binding`, `prompt_summary?`, `desktop_draft?` | Creates and audits a 30-minute handoff. Returns a snapshot with `handoff_id`. Trims the summary to 400 characters. Invalid binding returns 400. |
| `GET /phone/handoffs` | No parameters | Array of the owner's unexpired snapshots, newest first, including answered handoffs. |
| `GET /phone/handoffs/by-entity` | Query `entity_kind` (session, thread or approval), `entity_id`, optional `revision` | Returns the calling owner's most recently created unexpired matching snapshot, including an accepted answer if present. A nonblank revision must match exactly. Invalid kind returns 400. No matching record returns 404. |
| `GET /phone/handoffs/{id}` | Handoff ID | One snapshot. Missing, expired or unowned handoffs return 404 here and on draft and answer writes. |
| `POST /phone/handoffs/{id}/draft` | `text`, `base_revision`, `surface?` | Replaces only that surface's draft and returns the updated snapshot. Validates revision syntax without checking equality with the binding. |
| `POST /phone/handoffs/{id}/answer` | Nonblank `text`, `expected_revision`, `idempotency_key`, `surface?` | Records and audits one answer per owner and binding across all link IDs. Returns `{snapshot, idempotent_replay}`. Same key returns the original answer. Stale revision or another key after acceptance returns 409. |
| `GET /phone/triage` | Query `mode?`, `budget?`, `include_history?` | Builds a triage bundle from the owner's active handoffs. Pending drafts supply evidence and accepted answers supply history. |
| `POST /phone/triage/pack` | `mode?`, `budget_bytes?`, `include_history?`, `decisions?`, `history?` | Packs the supplied arrays into a triage bundle. Both arrays default to empty. Creates no handoffs. |
| `POST /phone/scrollback/trim` | `lines` string array, `mode?`, `max_lines?`, `max_bytes?` | Returns the newest lines, `mode`, total and omitted line counts, transferred, full and saved byte counts and `can_load_older`. Defaults to `low_data` (120 lines, 16,384 bytes). `standard` uses 5,000 lines and 2,000,000 bytes. Counts one extra byte per line. |
| `POST /phone/approvals/excerpt` | Unified `diff`, `max_bytes?` (4,096), `max_lines?` (24) | Returns `files` with paths and change counts, totals, `excerpt`, shown and omitted lines, `byte_len`, `full_bytes` and `truncated`. Clamps limits to 256–32,768 bytes and 4–200 lines. Makes no approval decision. |
| `POST /phone/open-on-mac` | `machine_id`, `workspace_id`, `route`, `idempotency_key`, `file_path?`, `line?`, `anchor?` | Queues the location and records a calling phone's connection. The receipt includes location fields, `request_id`, `desktop_url`, `queued_at_epoch` and `idempotent_replay`. Reusing an owner/key returns the same request. Invalid route or key returns 400. A receipt confirms queueing only. |
| `GET /phone/open-on-mac` | Optional boolean `pending`, default false | Returns the owner’s receipts, newest first. Set `pending=true` to omit consumed requests. Reading leaves the queue intact. |
| `POST /phone/open-on-mac/{id}/ack` | No body. Send the request ID after navigating on the paired desktop. | Marks the receipt consumed. Returns the receipt with `consumed` and optional `consumed_at_epoch`. Repeating the acknowledgement does not navigate again. An unknown ID returns 404. |
| `POST /phone/uploads` | `file_name`, positive `total_bytes`, `chunk_size?` (65,536) | Creates a pending upload record. Clamps chunk size to 4,096–4,194,304 bytes. Returns 400 for zero total or a trimmed name that is empty, exceeds 256 bytes or contains `..`. |
| `GET /phone/uploads` | No parameters | Owner's upload records by latest update, including completed uploads. |
| `POST /phone/uploads/{id}/chunk` | `offset`, `chunk_bytes` | Advances progress up to the total and returns the record. A fully acknowledged range is a no-op. Otherwise the offset must equal `uploaded_bytes` or the response is 409. |
| `POST /phone/uploads/{id}/resume` | Optional body with `network_switched?` (false) | Returns progress at the same offset. True increments the switch count and pauses unfinished work as `paused_network_switch`. False sets unfinished work to `uploading`. Completed work stays completed. |
| `GET /phone/notification-policy` | No parameters | Returns `policy` and `sample_preview {title, body, redacted}`. Defaults to visible prompt text and machine name. |
| `PUT /phone/notification-policy` | Both booleans `hide_prompt_text` and `show_machine_name` | Replaces the user's preview policy and returns it with a formatted sample. Sends no notification. |
| `POST /simulators/devices/{id}/evidence` | Optional capture body with fixture options, `fixture_id?`, `url?`, `auto_forward_localhost?`, `include_image_b64?` | Optionally opens a URL, then captures a screenshot. Returns evidence metadata, `url?`, `effective_url?`, `forwarded_ports`, `image_mime`, `image_sha256`, `image_bytes_len` and, only on request, `image_b64`. |
| `POST /simulators/devices/{id}/replay` | Nonblank `fixture_id`, ordered `steps` and optional fixture settings | Executes device actions. Returns evidence metadata, `fixture_id`, step outcomes, `unsupported_count` and optional zero-based `first_divergent_step_index`. Blank fixture ID returns 400. |

## Phone payloads

The existing pairing creation body also accepts `handoff` with the binding below. The daemon derives `next` or verifies it matches, creates a snapshot and appends `m`, `w`, `k`, `e`, `r` and `h` to the QR fragment for the five binding values and handoff ID. A conflicting route returns 400. Pairing approval accepts an optional `name` (alias `device_name`). A usable name appears in the approval response and the server attempts to apply it when the phone collects its token. Successful collection records a verified connection.

Revocation previews estimate impact. The desktop host lists distinct live terminal sessions owned by this user and attached through this phone token. It uses generic labels and omits workspace IDs and views without a terminal socket. Pending handoffs include those with a phone draft from this device, or all pending handoffs for the owner if a device name matched activity in the last ten minutes.

A desktop thread looks up the current revision only when a single live request is pending. A captured link takes precedence. The dock checks the machine, workspace, thread and revision before showing a draft. A missing record leaves ordinary desktop approvals available. The client keeps the credential-selected surface and never submits a runtime response for an already accepted answer or an idempotent replay.

Draft and answer `text` remain strings. Single text answers use plain text. For multiple text fields the dock saves a JSON object with an `answers` map keyed by question ID in the draft string. On submission, a multi-field or choice answer uses a JSON object with the runtime's typed `answers` array. The server treats this string as opaque. Clients must validate each required field before submitting. A handoff receipt records acceptance. The runtime still receives its own separate response request.

### Handoff example

Create a handoff for a thread. Sessions use `agents/<id>` and both threads and approvals use `threads/<id>`.

```json
{
  "binding": {
    "machine_id": "ts:mac.tail1.ts.net:7700",
    "workspace_id": "ws-billing",
    "entity_kind": "thread",
    "entity_id": "T-88",
    "revision": "turn-12"
  },
  "desktop_draft": "Check the totals"
}
```

The initial snapshot includes the merged preview. Optional drafts and the accepted answer appear only when present.

```json
{
  "handoff_id": "01JH1GCVW00000000000000001",
  "binding": {
    "machine_id": "ts:mac.tail1.ts.net:7700",
    "workspace_id": "ws-billing",
    "entity_kind": "thread",
    "entity_id": "T-88",
    "revision": "turn-12"
  },
  "route": "threads/T-88",
  "desktop_draft": {
    "surface": "desktop",
    "text": "Check the totals",
    "base_revision": "turn-12",
    "updated_at_ms": 1736899200000
  },
  "merged_draft": "Check the totals",
  "has_divergent_drafts": false,
  "expires_at_ms": 1736901000000
}
```

The binding requires all five fields. Use 1–64 ASCII letters, digits, underscores or hyphens for `entity_id`. Machine ID, workspace ID, revisions and answer keys also allow dots and colons but reject `..`. Their limit is 128 bytes, or 64 for workspace ID. Invalid identifiers or blank answers return 400. Draft and trimmed answer text over 64 KiB return 413. The default surface is `phone` for device tokens and `desktop` otherwise. Distinct nonempty drafts remain separate and both appear in the preview.

### Transfer accounting

Both triage methods default to `compact` with a 250,000-byte target clamped to 16,384–2,000,000 bytes. Compact mode considers the first 12 decisions, trimming evidence before adding up to 12 history items if requested. A large first decision can exceed the target. Full mode includes all decisions and history regardless of the target or `include_history`.

Supply each decision with `id`, `title`, `prompt`, the five binding fields at the same level and optional `required_evidence`. Each evidence item requires `kind`, `title`, `summary`, `excerpt`, `byte_len`, `full_bytes` and `truncated`. History entries take `id`, `summary` and optional `body`. The response includes both arrays, `remaining_budget_bytes`, `deferred_decisions_count`, `deferred_history_count` and `can_load_full_details`. The headers `X-Otto-Triage-Mode`, `X-Otto-Budget-Bytes`, `X-Otto-Transfer-Bytes` and `X-Otto-Deferred-Bytes` mirror `mode`, `budget_bytes`, `transferred_bytes` and `deferred_bytes`.

Upload methods track progress only. They receive byte counts and store no file content. The record carries `upload_id`, `owner_id`, `machine_id`, `file_name`, `total_bytes`, `uploaded_bytes`, `chunk_size`, `status`, `network_switches`, `last_acked_chunk` and `updated_at_epoch`. Chunk and resume requests return 404 for missing or unowned records.

## Simulator evidence and replay

Use a device ID from the simulator list. Invalid IDs return 400, missing devices return 404 and unbooted devices or missing Android serials return 409. Tool failures can return 502. Both methods accept `fixture_version`, `app_version`, `locale`, `deterministic_seed`, `format` (`png` by default or `jpeg`) and `masked_regions`. Locale and seed are recorded metadata. Opening a URL enables automatic Android localhost forwarding by default.

Both responses include `evidence_id`, `surface` (`simulator`), supplied fixture and version fields, `device_profile`, `viewport`, `captured_at`, `masked`, `redactions`, `masked_regions` and `reproducibility` with a device capability snapshot. Saving the response to a design artifact is a separate operation.

**The image contains the original pixels.** Each region records `x`, `y`, `width`, `height`, `label` and `reason`. Supplying regions can set `masked` to true without altering the image. The daemon masks recognized credentials in returned URL and input metadata. It sends original values to the device.

Each step uses `name`, `action`, optional `capture_screenshot` and optional `expected_state` at the same level as its parameters. The daemon echoes `expected_state`. Only `capture_screen` compares an optional `expected_sha256` to the screenshot digest.

| Action | Parameters |
| --- | --- |
| `open_url` | `url`, `auto_forward_localhost?` |
| `tap` | `x`, `y`, `normalized?` |
| `swipe` | `x1`, `y1`, `x2`, `y2`, `duration_ms?`, `normalized?` |
| `input_text` | `field`, `text`, `sensitive?` to mask the returned value |
| `key_event` | `key` |
| `capture_screen` | `expected_sha256?` |
| `hover`, `right_click`, `file_upload` | `selector?`. Always unsupported. |
| `keyboard_shortcut` | `keys` string. Always unsupported. |

For example, replay this fixture to check whether a desktop interaction is supported.

```json
{
  "fixture_id": "help",
  "steps": [{ "name": "Help tooltip", "action": "hover", "selector": "#help" }]
}
```

The corresponding item in the response's `steps` array can look like this.

```json
{
  "index": 0,
  "name": "Help tooltip",
  "action": "hover",
  "status": "unsupported",
  "unsupported_label": "unsupported_interaction:hover",
  "unsupported_reason": "Mobile simulators do not support desktop pointer hover interactions",
  "actual_state": "unsupported",
  "viewport": { "width": 1179, "height": 2556, "orientation": "portrait" },
  "sensitive": false
}
```

Check the outcomes even after HTTP 200. Replay continues after `failed`, `diverged` and `unsupported` steps and records the first such index. Successful steps report `passed`. A failure to take an explicit `capture_screen` screenshot aborts the request. Additional step screenshots are best effort and return only `screenshot_sha256`.
