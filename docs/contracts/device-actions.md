# IDE actions and phone handoffs

Paths are relative to `/api/v1`. These routes require authentication. Successful requests return HTTP 200 with JSON except for the binary download. A trailing `?` marks an optional input. See [the wire types](../../ui/src/lib/api/types/device-actions.ts) for the complete field lists and tagged variants.

IDE routes require `Agents:Edit` and enforce the target or session checks below. An IDE `target` includes a project `root` and a `kind` of `local` or `ssh`. Use an absolute local root. The phone routes accept a person's own credential or their paired phone. Impersonation, agent, MCP and share credentials return 403. Phone records belong to the authenticated owner and live in daemon memory.

## API methods

| Method and path | Request | Response and behavior |
| --- | --- | --- |
| `GET /ide/debug/sessions/{id}/source-binding` | Debug session ID. Session owner or root. | Checks stack frames and breakpoints against the build fingerprint and records the report for the current stop. Returns `session_id`, `fingerprint`, `overall_status` (verified, stale or unverifiable), per-file `files`, `stale_files`, optional `rebuild_prompt` and `checked_at_ms`. Missing session returns 404. |
| `GET /ide/debug/sessions/{id}/source-revision` | Session owner or root. Query `path` and `revision` for a local target. | Reads the Git blob without checking it out. Returns `path`, `revision` and UTF-8 `content` with replacement characters for invalid bytes. Invalid revision syntax, out-of-workspace paths or SSH targets return 400. Missing blob or session returns 404. |
| `POST /ide/debug/sessions/{id}/source-binding/ack` | Session owner or root. No body required. | Returns `{"ok":true}`. Acknowledges stale sources for this stop only. The client must request the step separately. A later stop can block stepping again with 409 and `stale_source_binding`. |
| `POST /ide/environments/ci-repro/plan` | `target`, `fixture` with required `job_name` and `command`, optional `available_services` array of name, host, optional port and reachable flag. | Inspects the environment and returns an unsaved plan with `run_config`, `revision_status`, `toolchain_matches`, `service_checks`, `env_mappings`, `secret_bindings`, `blocking_issues`, `warnings` and `ready_to_run`. Empty job or command returns 400. |
| `POST /ide/environments/ci-repro/save` | Writable `target` (root required locally), returned `plan`, `review`, `launch?` and `confirm_prod_targets?` (both default false). | Incomplete reviews return 400. Saves the configuration before optional launch. Returns `run_config`, key name arrays `keychain_secret_bindings` and `runtime_only_secret_keys`, and `run` if launched. A failed launch can leave a saved configuration. |
| `POST /ide/history/recover-folder` | Local `root` or `target.root`, nonempty `folder_rel_prefix`, `selected_rel_paths?`, `force_overwrite_rel_paths?`, `dry_run?`. Explicit nonblank root wins. | **Defaults to writing files.** Set `dry_run: true` for a read-only preview. Returns `folder_prefix`, `dry_run`, `items`, `restored_count`, `skipped_collision_count` and `missing_blob_count`. SSH targets and empty roots or prefixes return 400. |
| `POST /ide/lsp/check-root` | Local `target`, `lang`, `file_path`, `active_lsp_root?` (defaults to the resolved root). | Records or clears the mismatch for that language and file. Returns `file_path`, `active_lsp_root`, `expected_project_root`, `mismatch_kind`, `is_mismatched` and `reason`. SSH targets and failed root inspection return 400. |
| `POST /ide/lsp/format-config` | `target`, absolute or root-relative `path`, `user_tab_size?`, `user_indent_style?`, `user_eol?`. | Reads formatter settings without formatting the file. Returns `layers` with scope, source and settings, plus `conflicts` with effective value, winning scope and overridden pairs. SSH returns two empty arrays. |
| `POST /ide/notebooks/active-kernels` | Local `target`, `memory_budget_bytes?` (4 GiB when omitted or zero). | Lists the caller's kernels across projects, or all owners for root. Returns counts, memory budget, total RSS, utilization, `pressure_level`, `kernels` sorted by RSS and optional `recommended_action`. The 12-slot threshold informs pressure. This call evicts nothing. |
| `POST /ide/notebooks/verify-reproducibility` | Root with write access to local `target`. Send `notebook_path`, serialized JSON string `raw_ipynb`, `kernel_id?`, `interpreter?`, `trust_kernel?`, `cell_timeout_secs?`, `strict_output_match?`. | Runs notebook code in a fresh session. Returns `verdict`, `safe_to_share`, `summary`, `cells`, order issues, hidden-state and nondeterministic indices, first failure when present, original output preservation flag, notebook digest and elapsed time. An unavailable kernel returns 404. An untrusted project kernel requires explicit consent or returns 403. |
| `GET /phone/uploads/{id}/content` | Upload ID. No query or body. | Returns currently stored bytes as `application/octet-stream`, including partial or empty content. A completed upload can include `X-Otto-Upload-Sha256`. Check completion before using the bytes as a finished file. Missing or unowned uploads return 404. |
| `POST /phone/handoffs/resolve` | Send the binding directly with `machine_id`, `workspace_id`, `entity_kind` (session, thread or approval), `entity_id` and `revision`. | Looks up the exact binding. Returns the [handoff snapshot](phone-operations.md) with route, drafts, divergence flag, expiry, optional answer and optional `evidence`. Creates no handoff or answer. Invalid identifiers return 400. Missing, expired or unowned bindings return 404. |
| `POST /phone/notification-preview` | `action_title`, `prompt_text`, `machine_name?` (blank or omitted uses the current Mac). | Applies the saved `policy` and returns it with `preview` containing `title`, `body` and `redacted`. Hidden prompts use a fixed message. Visible prompts are trimmed to 160 UTF-8 bytes. Sends no notification and leaves the policy unchanged. |

## Review and execution

A CI fixture can include `provider` (default `generic`), `run_id`, `url`, `args`, `working_dir`, `revision`, `branch`, `toolchains`, `env_vars` and `services`. Review the command, working directory and target before saving. For each requested secret, supply a `review.secret_resolutions` entry with action `bind_keychain`, `provide_runtime_only` or `omit`. Runtime-only values enter the optional launch payload and are excluded from the saved overrides. Resolve missing ordinary values through `supplied_env_values` or `omitted_env_keys`. Toolchain problems can use `override_sdk_path`. The `acknowledged_blockers` array accepts blocker kinds. An unsafe working directory always blocks saving.

Folder recovery selects the newest deletion per relative path under the prefix. Omit `selected_rel_paths` to consider all candidates, or send an empty list to select none. Each item reports `clean_restore`, `collision_exists` or `missing_blob` and a separate `restored` boolean. Existing paths are skipped unless explicitly included in `force_overwrite_rel_paths`. Recovery proceeds file by file. Preview again after an error before retrying.

Notebook verification accepts a request body up to 16 MiB. The per-cell timeout defaults to 60 seconds and is clamped to 1–600 seconds. Setting `strict_output_match` requests a second pass. A supplied `kernel_id` takes precedence over the interpreter. Setting `trust_kernel` can record trust for a project kernel. Replay preserves the original notebook outputs and interactive kernel state. Code in a replay can still write files or contact services.

## Examples

Preview a deleted folder before selecting files to restore.

```json
{
  "root": "/work/demo",
  "folder_rel_prefix": "src/generated",
  "dry_run": true
}
```

A preview with one recoverable file leaves the restored count at zero.

```json
{
  "folder_prefix": "src/generated",
  "dry_run": true,
  "items": [
    {
      "entry_id": "entry-42",
      "path": "/work/demo/src/generated/model.ts",
      "rel_path": "src/generated/model.ts",
      "timestamp_ms": 1800000000000,
      "size_bytes": 256,
      "status": "clean_restore",
      "restored": false
    }
  ],
  "restored_count": 0,
  "skipped_collision_count": 0,
  "missing_blob_count": 0
}
```

Preview a notification using a display name.

```json
{
  "machine_name": "Studio",
  "action_title": "Review requested",
  "prompt_text": "Review the draft."
}
```

The response reflects the owner's prompt privacy preference.

```json
{
  "policy": { "hide_prompt_text": true, "show_machine_name": true },
  "preview": {
    "title": "Studio · Review requested",
    "body": "Prompt hidden on lock screen — open Otto to review.",
    "redacted": true
  }
}
```
