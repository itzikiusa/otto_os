# Runtime provider and terminal session actions

Paths are relative to `/api/v1`. Send JSON for POST and PUT. A trailing `?` marks optional input. The TypeScript contracts live in `ui/src/lib/api/types/runtime-actions.ts`.

Runtime session IDs require workspace Viewer access and the session owner, workspace admin or root. Workspace settings require Viewer for GET and Editor for PUT. Human-only actions reject agent session, MCP and share credentials. Expect 401 for missing authentication, 403 for denied access and 404 for a missing session. Runtime application errors carry `code` and `message`.

## Provider choices and session history

These calls do not start a turn, switch providers or spawn a child. Omitting the account keeps the current login on the same provider and selects the default on a new provider. An empty account ID selects the default login explicitly.

| Method and path | Access | Request | Result |
| --- | --- | --- | --- |
| `POST /runtime-sessions/{id}/switch-preview` | Agents View | `provider?`, `account_id?`, `model?`, `effort?`, `incoming_text?`, `transfer?` | `handoff` includes payload text, token budget, omissions, image decisions and `can_transfer`. Check `control_check`, `billing_flag` and any `workspace_pin_decision` separately. |
| `POST /runtime-sessions/{id}/switch-check` | Agents View | Prompt fields including `provider?`, `account_id?`, `model?` and `effort?`. Text defaults to empty. | HTTP 200 with `status` of `compatible` and checked requirements or `interrupted` with `unmet_controls` and `preserved_conversation`. Invalid provider or unsupported named account returns 400. |
| `GET /runtime-sessions/{id}/lineage` | Agents View | None | Account history from projected items. Includes current provider and account label, `segments`, `hops`, `distinct_accounts` and summary. |
| `GET /runtime-sessions/{id}/reasoning-acks` | Agents View | None | Live array of per-turn reasoning acknowledgements with provider, status, summary and any requested or acknowledged level. |
| `GET /runtime-sessions/{id}/in-place-selection` | Agents View | None | Live model and effort capabilities, supported and active choices, `process_generation` and any `pending_change`. |
| `POST /runtime-sessions/{id}/fallback-billing` | Agents View | `target_provider`, `target_account_id?` | Compares `from_billing` and `to_billing`. Reports boundary crossing, severity, fallback availability and explanation. |
| `POST /runtime-sessions/{id}/children/compare-tools` | Agents View | `requirements` object and optional `candidates` array | Reports availability, compatibility and missing required or optional tools per candidate, with an optional provider and account recommendation. |

The preview's `transfer` accepts `excluded_turn_numbers`, `excluded_turn_ids`, `reattach_image_ids` and `confirmed_effort`. Tool requirements accept `required_tools`, `optional_tools` and the flags `requires_mcp`, `requires_shell`, `requires_file_edit` and `requires_web`. Each candidate has a built-in `provider` and optional `provider_slug` and `account_id`. An empty list compares all built-ins.

For a live Codex thread, a switch check that keeps the current provider can send an empty body object.

```json
{}
```

The response identifies both providers and the checks performed.

```json
{"status":"compatible","from_provider":"codex","to_provider":"codex","checked_requirements":[]}
```

## Adapters and models

| Method and path | Access | Request | Result |
| --- | --- | --- | --- |
| `GET /runtime-sessions/adapters/active` | Settings Admin (human) | None | Array of active versions, capabilities, activation times and any previous version or receipt. Empty when the activation gate is absent. |
| `GET /runtime-sessions/adapters/executables` | Settings Admin (human) | None | Per-adapter requested program, resolution source, availability and any resolved path or error. Lookup uses the daemon's PATH. |
| `POST /runtime-sessions/adapters/rehearse` | Settings Admin (human) | `provider`, `candidate_version`, `executable_path`, `probe_live_binary?` (true), `activate?` (false) | The default probe can execute the candidate even during a dry run. Returns fixture results, mismatches, any receipt and outcome `passed_dry_run`, `activated` or `rejected`. Rejection keeps the active version. Missing gate returns 400. |
| `GET /runtime-sessions/providers/latency` | Settings Admin (human) | None | Array of first useful response statistics per provider and account, with availability, useful and error sample counts, and optional median, p90, minimum, maximum and last times in ms. |
| `POST /runtime-sessions/models/suggest-equivalent` | Agents View | `required_modalities`, `preferred_tier`, `catalog`, `min_context_window?` (0), `excluded_model_id?` | Ranks the supplied models. Returns `suggestions` with matching and extra modalities and `disqualified` candidates with reasons. |

Each catalog entry supplies `provider`, optional `account_id`, `model_id`, `display_name`, `modalities`, `context_window`, `tier` and `provider_available`. Tiers are `fast`, `balanced` and `frontier`.

## Account records and workspace settings

| Method and path | Access | Request | Result |
| --- | --- | --- | --- |
| `GET /runtime-sessions/accounts/quotas` | Settings Admin (human) | Query `stale_after_ms?` (300000) | Array of account readings with freshness, summary and any remaining percentage, last success time and probe error. |
| `POST /runtime-sessions/accounts/quotas/probe` | Settings Admin (human) | `provider`, `label`, `account_id?`, `provider_available?` (true), `remaining_pct?` (0), `used_units?` (0), `limit_units?` (100), `resets_at_ms?`, `error?` | Records a supplied reading and returns its snapshot. No outbound probe. Percentage is capped at 100. On error the previous reading and success time remain, marked stale when previously successful and available. |
| `GET /runtime-sessions/accounts/by-alias/{alias}` | Settings Admin (human) | Stable alias in path | Account ID, provider, stable alias, display name, any previous names and update time. Unknown alias returns 404. |
| `POST /runtime-sessions/accounts/{account_id}/impact` | Settings Admin (human) | `provider`, nested `action` object such as `{"action":"retire"}` or `{"action":"rename","new_display_name":"Team"}` | Previews registered jobs and live queued prompts. Returns `affected_jobs`, `unaffected_job_count` and `blocks_immediate_retirement`. |
| `POST /runtime-sessions/accounts/{account_id}/rename` | Settings Admin (human) | `display_name` | Updates the label and returns previous and new names with the stable alias unchanged. Missing account, invalid length or a case-insensitive duplicate within a provider returns 400. |
| `POST /runtime-sessions/accounts/{account_id}/retire` | Settings Admin (human) | `target_account_id` | Migrates pending registered jobs and retires the source, preserving history. Receipt includes `migrated_jobs` and `migrated_to_account_id` (null when none). Returns 409 for missing or retired source or an invalid target when migration is needed. |
| `GET /runtime-sessions/accounts/{account_id}/login-failure` | Settings Admin (human) | Query `provider` | Latest recorded failure or JSON `null`. |
| `POST /runtime-sessions/accounts/{account_id}/login-failure` | Settings Admin (human) | `provider`, `account_label?`, `profile_home_dir`, `cli_executable`, `exit_code?`, `raw_stderr` | Records and returns the failure with `sanitized_error`, category, timestamp and remediation. |
| `PUT /runtime-sessions/accounts/{account_id}/billing` | Settings Admin (human) | `provider`, `billing` object. Use path ID `default` for the default login. | Sets the billing classification used in fallback checks and returns `{"ok":true}`. |
| `GET /workspaces/{id}/runtime-sessions/account-pins` | Agents View | None | Policy with workspace ID and approved accounts. An unset policy has an empty list, allows the default CLI and disables strict enforcement. |
| `PUT /workspaces/{id}/runtime-sessions/account-pins` | Agents Edit (human) | Required `workspace_id` overridden by path, `approved_account_ids?` ([]), `allow_default_cli?` (false), `enforce_strict?` (true) | Replaces and returns the policy. Omitted flags differ from the unset policy. |
| `GET /workspaces/{id}/runtime-sessions/accounts/{account_id}/settings-diff` | Settings Admin (human) | Query `provider` | Returns `override_count` and entries with workspace defaults, native profile values, effective values, source files and explanations. |
| `PUT /workspaces/{id}/runtime-sessions/accounts/{account_id}/settings-diff` | Settings Admin (human) | `provider`, string maps `workspace_defaults?` and `profile_settings?`, `profile_home?` and `source_file?` (empty strings) | Replaces supplied maps after sanitization and returns the updated diff. Omitted maps stay unchanged. Defaults belong to the workspace, profile settings to the provider and account across workspaces. Native files stay unchanged. |

Billing uses `kind` with `subscription` and `plan_name`, `api_pay_per_token` and `billing_org`, `enterprise_contract` and `tenant`, or just `local_free` or `unknown`.

## Terminal sessions

The session owner or an administrator needs workspace Viewer for reads and Editor for writes. The credential guard also restricts process inspection, input history and all three writes to people.

| Method and path | Access | Request | Result |
| --- | --- | --- | --- |
| `GET /sessions/{id}/processes` | Agents View (human) | None | Live `target`, `snapshots` and stop `plan` with affected and preserved ports. Attached owned processes start selected, detached owned processes are opt-in, unrelated processes are protected. |
| `POST /sessions/{id}/stop-processes` | Agents Edit (human) | `selected_pids` array | Rechecks ownership and sends SIGTERM to selected owned processes. Returns stopped, skipped, protected and failed PID lists plus per-process `outcomes`. Stopping the root removes the PTY and marks the session exited. |
| `GET /sessions/{id}/input-trail` | Agents View (human) | None | `entries` contains up to 100 recent in-memory input records with best-effort preview redaction. |
| `GET /sessions/{id}/stay-awake` | Agents View | None | `scope` with mode `off`, `pinned` or `until_build_exits`, plus `keeps_awake`. A build scope includes ID, command and `armed_at_ms`. |
| `POST /sessions/{id}/stay-awake` | Agents Edit (human) | `mode` of `off` or `until_build_exits`, `build_id?`, `command?` | Clears or arms a build hold and returns the updated scope and `keeps_awake`. Missing or blank values use a generated ID and `Current build`. Other modes return 400. |
| `POST /sessions/{id}/stay-awake/build-exit` | Agents Edit (human) | `build_id?`, `exit_code?` (0) | Releases a matching build hold regardless of exit code. Omit the ID to match any current build. A mismatch or no build hold returns `released: false` with current scope and `keeps_awake`. |

For example, report the completion of a specific build.

```json
{"build_id":"build-7","exit_code":0}
```

A matching active hold produces this response.

```json
{"released":true,"scope":{"mode":"off"},"keeps_awake":false}
```

### Terminal WebSocket

On attach or reconnect, `/ws/term/{session_id}` replays nonempty input history in an `input_trail` frame with `entries`. A live `input_origin` frame carries one `entry`. Each record has `seq`, `session_id`, server-assigned `origin` (desktop, phone, room or agent), nullable `device_label`, `byte_count`, `preview` and `timestamp_ms`. Deduplicate by session ID and sequence. When the socket observes PTY exit it releases the active build hold before sending the exit frame.
