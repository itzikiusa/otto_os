# Story, issue and design review operations

Paths are relative to `/api/v1`. Send JSON bodies with `Content-Type: application/json`.
A question mark marks an optional input. Responses are JSON with status 200 unless
listed otherwise. The [TypeScript declarations](../../ui/src/lib/api/types/review-operations.ts)
include nested report fields and distinguish omitted properties from explicit nulls.

These routes require authentication and the corresponding Product, Issues or
Design permission. Workspace roles are additional checks. Handler errors carry
`{code, message}`. Expect 401 for missing credentials, 403 for denied access,
404 for a missing resource, 400 for invalid values and 502 for upstream errors.
Malformed bodies can fail in the HTTP extractor before handler validation.

## Story review

Story checks require Product View and workspace Viewer access. Recording a
provenance decision requires a person with Product Edit and workspace Editor access. Only the merge preview reads a live tracker.
Where a check defaults to the latest story body, it selects the highest version
number among `source`, `draft`, `suggested` and `published`, or empty text.

| Method and path | Purpose and inputs | Result, errors and side effects |
|---|---|---|
| `GET /product/stories/{sid}/plan/impact` | Compare the newest plan's baseline with the latest body. The baseline is the last body at or before the plan, falling back to the first body. | `PlanImpactReport` lists requirement changes, affected tasks, latest-run tests, attachments, approval preservation and unmapped additions. Missing plan returns 404. |
| `POST /product/stories/{sid}/plan/impact` | Preview a revision with optional `PlanImpactReq` containing `base_version_id?`, `target_version_id?` and `updated_body_md?`. Inline text takes precedence over the target version. | Same report and defaults. A missing plan, missing version or version from another story returns 404. Leaves versions and approvals unchanged. |
| `GET /product/stories/{sid}/provenance` | Classify criteria using the story, answers, notes, attachments, plan and analysis. | `ProvenanceReport` includes `items`, `summary`, `ready_to_start` and `blocking_assumption_ids`. Mandatory assumptions awaiting confirmation block readiness. |
| `POST /product/stories/{sid}/provenance/confirm` | Record `criterion_id`, `decision_note`, optional `criterion_text` and `confirmed` (defaults true, false rejects). | Saves a decision note attributed to the caller, attempts a story event and recomputes `ProvenanceReport`. Blank ID or note returns 400. |
| `GET /product/stories/{sid}/intelligence` | Analyze the saved draft, related stories, answers, notes, tests and attachments. | `StoryIntelligenceReport` includes requirement conflicts, delivery splits, test gaps, discussion, review changes, dependencies, status mapping, source gaps and readiness. `external_update_sent` is false. |
| `POST /product/stories/{sid}/intelligence` | Supply optional `StoryIntelligenceReq` overrides listed below. | Same local report. Includes `release_notes_traceability` only when release notes are supplied. |
| `POST /product/stories/{sid}/format-preview` | Preview Jira conversion with optional `markdown?` (latest body) and `remote_revision_md?`. Body optional. | `FormattingLossPreview` details dropped or degraded constructs, round-trip Markdown and the preserved local text. |
| `POST /product/stories/{sid}/redacted-preview` | Preview `draft_md?` (latest body) plus story notes excluding owner decisions. Optional body accepts `custom_terms?` as strings to mask. | `RedactedDiscoveryPreview` returns `redacted_markdown`, redaction counts and spans. Leaves the original intact. |
| `POST /product/stories/{sid}/terminology-check` | Check `candidate_rewrite_md` against `original_draft_md?` (earliest draft or source) and `explicit_terms?`. | `TerminologyPreservationResult` returns protected terms, drifts and `preserved_rewrite_md`. Saves nothing. |
| `POST /product/stories/{sid}/release-notes-trace` | Match bullets in `release_notes_md` to completed outcomes, or active ones if none are complete. Accepts `local_draft_md?` and `remote_revision_md?`. | `ReleaseNotesTraceabilityReport` lists links, unlinked notes, undocumented outcomes, withdrawn claims and coverage percentage. |
| `POST /product/versions/{vid}/merge-preview` | No body. Requires access to the bound account. Compare the saved sync base, selected version and live Jira issue or Confluence page. | `StoryMergeResult` includes merged fields, field decisions, optional title conflict, body segments and conflicts, `requires_review` and `can_auto_publish`. Overlapping edits return a report. An unconfirmed prior Jira publish returns 409. Unsupported sources return 400. No publication or local revision. |

Every intelligence override is optional. Use `local_draft_md`, `remote_revision_md`,
`reviewed_body_md` and `reviewed_label` for the comparison. The default review
baseline is the earliest body. Supply `remote_status`, `links` and `transitions`
for tracker checks, `glossary_terms` and `custom_redaction_terms` for language
checks, and `release_notes_md` for delivery coverage. Each `source_refs` entry has
`kind`, `reference`, `accessible`, `http_status?` and `error_reason?`. Without these
entries, the source check uses the presence of draft text. Review the full report
as private data because several sections preserve original text.

### Example of a redacted preview

A caller can supply an unsaved draft.

```json
{ "draft_md": "Show the delivery date." }
```

With no additional notes or recognized sensitive values, the response preserves the text.

```json
{
  "redacted_markdown": "Show the delivery date.",
  "total_redactions": 0,
  "redactions": [],
  "original_draft_preserved": true,
  "external_update_sent": false
}
```

## Issue preflight

Both checks require Issues View. Neither sends updates to a tracker.

| Method and path | Purpose and inputs | Result, errors and side effects |
|---|---|---|
| `POST /issue/preflight/format-loss` | Preview Jira formatting locally with `markdown` and `remote_markdown?`. | `FormattingLossPreview` includes `losses`, counts, `roundtrip_markdown`, `adf_valid`, `safe_to_publish_lossless` and optional `remote_revision_differs`. Missing or non-string Markdown returns 400. |
| `POST /issue/{account_id}/{key}/transitions/preflight` | Check `fields?` over `current_fields?`. Use inline `transition` for a local check, or `transition_id` to list available transitions with the authorized account. Inline takes precedence. | `TransitionPreflightResult` reports required, missing, invalid and satisfied fields with `ready_to_submit`. Invalid descriptor or missing selector/token returns 400. An unavailable transition returns 404. Never submits a transition. |

### Example of a transition with one required field

The inline descriptor lets a caller check staged values without a tracker call.

```json
{
  "transition": {
    "id": "41",
    "name": "Ready for Dev",
    "to_status": "Ready for Dev",
    "required_fields": [
      { "key": "customfield_10016", "name": "Story Points", "required": true, "schema_type": "number" }
    ]
  },
  "fields": { "customfield_10016": 3 }
}
```

The response includes the field definition with its default flag.

```json
{
  "transition_id": "41",
  "transition_name": "Ready for Dev",
  "to_status": "Ready for Dev",
  "ready_to_submit": true,
  "required_fields": [
    { "key": "customfield_10016", "name": "Story Points", "required": true, "schema_type": "number", "has_default_value": false }
  ],
  "missing_fields": [],
  "invalid_fields": [],
  "satisfied_field_keys": ["customfield_10016"],
  "external_update_sent": false
}
```

## Artifact review and trace history

Design reads, mirror comparisons and evidence comparisons require Design View
and workspace Viewer access. Persisting trace data, exceptions, evidence or
checkpoints and resuming jobs require Design Edit and workspace Editor access. Artifact metadata has a shared
32 KiB limit. A write that would exceed it returns 413.

| Method and path | Purpose and inputs | Result, errors and side effects |
|---|---|---|
| `GET /design/artifacts/{id}/review/story-refs` | Resolve outgoing story and attachment links against up to 200 versions. | `StoryAttachmentVersionRef[]` lists policy, referenced, head and approved versions, prior sequences and `is_behind_head`. Sequences can be null. |
| `GET /design/artifacts/{id}/review/approval-readiness` | Inspect feedback for query `version_id?` (defaults to head). | `ApprovalReadinessReport` gives target version, open, resolved and carried thread counts, `unresolved_threads` and `can_approve_cleanly`. Leaves approval unchanged. |
| `POST /design/artifacts/{id}/review/mirror-divergence` | Compare `working_content` with `source_content?` (defaults to head text). | `MirrorDivergenceReport` returns source identity, both hashes, changed lines, severity, warning and recommended action. Leaves the artifact unchanged. |
| `GET /design/artifacts/{id}/trace` | Read the artifact's saved trace history. | `DesignTraceState` contains optional `baseline` and `latest_report`, plus `reports` newest first. Initially `{"reports":[]}`. |
| `POST /design/artifacts/{id}/trace/baseline` | Capture the approved version with `viewports?` and `dynamic_rules?`. An empty object derives phone and desktop snapshots for HTML and Otto sites. | 201 `DesignBaseline` with approved ID and sequence, hashes, timestamps and snapshots. Replaces the baseline in metadata. Missing approval returns 409. Other formats need explicit viewports or return 400. |
| `POST /design/artifacts/{id}/trace/compare` | Compare `implementation_ref` and `viewports` with the saved baseline. Accepts `implementation_artifact_id?`, `policy?` and `extra_dynamic_rules?`. | `DeviationReport` includes per-viewport results, deviations and ignored changes. Saves the latest report and up to eight reports in metadata. Material findings trigger a best-effort critique signal. Missing baseline returns 409. Blank reference returns 400. |

Each viewport requires `name`, `width` and `height`. Optional `elements` have
`id`, `kind` and optional fields such as `label`, `bounds` and `tokens`.
A dynamic rule requires a `reason` and matches by `target_id`, `id_prefix` or
`role`. The default policy allows 4 pixels of position or dimension variation
and a 0.05 dimension tolerance ratio, checks required actions and flags visual
hash drift. Supply all five policy fields when overriding it.

## Brand exceptions and propagation

Here `id` identifies an `otto-brand` kit. Another format returns 400.
Changes to exceptions and propagation require a signed-in person with Design
Edit permission, including a propagation preview. The existing impact response
also exposes `propagation_plan` and per-consumer `approved_exception`,
`overridden_tokens`, `propagated_tokens`, `propagation_action` and `requires_approval`.

| Method and path | Purpose and inputs | Result, errors and side effects |
|---|---|---|
| `GET /design/artifacts/{id}/brand/exceptions` | Read the kit's approved overrides. | `ApprovedBrandException[]` with target, tokens, override values, reason, approver, timestamp and optional kit version. |
| `PUT /design/artifacts/{id}/brand/exceptions/{artifact_id}` | Set or replace an exception. Requires Editor on kit and target. Send `reason`, `tokens?` and `override_values?` (token to string). Empty tokens and overrides cover the entire target. | Saves an `ApprovedBrandException` in kit metadata and attempts a brand correction signal. Blank reason returns 400. |
| `DELETE /design/artifacts/{id}/brand/exceptions/{artifact_id}` | Remove one target's exception from kit metadata. Requires kit Editor. No body. | 204 with no content, or 404 if absent. |
| `POST /design/artifacts/{id}/brand/propagate` | Send `content?` as a kit object or JSON text (defaults to head), `apply?` (false), `artifact_ids?` and `commit_message?`. Preview requires kit Viewer. Application requires Editor on the kit and each changed artifact. | `BrandPropagateResp` includes `applied`, full `plan`, `updated_artifacts`, `preserved_exceptions` and `skipped_pinned`. Invalid kit content returns 400. |

Applying a plan commits selected consumer versions in sequence, marks them for
review and preserves prior approvals. A later error can leave earlier commits
in place. The proposal does not save a new kit version. The subset filter
affects execution and the returned ID lists, while the plan covers all visible
consumers. Commits use the existing `design_artifact_updated` and, for
`follow_latest` consumers, `design_link_updated` WebSocket events. These
operations add no WebSocket message types.

### Example of a per-token exception

A dark theme keeps its own primary color during propagation.

```json
{
  "tokens": ["color.primary"],
  "override_values": { "color.primary": "#171717" },
  "reason": "Keep the dark launch theme"
}
```

The response identifies who approved the exception and the kit version in use.

```json
{
  "artifact_id": "screen-dark",
  "tokens": ["color.primary"],
  "override_values": { "color.primary": "#171717" },
  "reason": "Keep the dark launch theme",
  "status": "approved_exception",
  "approved_by": "reviewer-1",
  "approved_at": "2026-12-12T10:00:00Z",
  "kit_version_id": "kit-v3"
}
```

## Browser and simulator evidence

| Method and path | Purpose and inputs | Result, errors and side effects |
|---|---|---|
| `GET /design/artifacts/{id}/evidence` | Filter by query `fixture_id?`, `version_id?` and `surface?` (`browser` or `simulator`). | `ReviewEvidenceRecord[]`, newest capture first. Returns an empty array if no records match. |
| `POST /design/artifacts/{id}/evidence` | Attach `surface`, `fixture_id`, `device_profile` (platform and name) and `viewport` (width and height). Optional `version_id` defaults to approved then head. See capture options below. | 201 `ReviewEvidenceRecord`. Stores the record, optional image blob and a metadata index of up to 24 recent attachments. Blank fixture ID or invalid base64 returns 400. No available version returns 409. |
| `POST /design/artifacts/{id}/evidence/compare` | Supply `browser_evidence_id` and `simulator_evidence_id` for the same fixture. Requires workspace Viewer. | `ReplayComparisonReport` includes `matched`, optional `first_divergent_step`, `unsupported_interactions`, viewports and mask counts. Compares stored steps without running devices. Missing record returns 404. |

`AttachEvidenceReq` accepts `fixture_version`, `url`, `captured_at`, `image_b64`
or `image_sha256`, `image_mime` (default `image/png`), `masked`, `redactions`,
`masked_regions`, `reproducibility` and `steps`. Each step specifies `index`,
`name`, `action` and `status` (`passed`, `diverged`, `failed` or `unsupported`).
The server masks recognized sensitive URL fields and step inputs. Mask screenshot
pixels before uploading. Bytes are stored as supplied. The handler rejects
decoded images over 16 MiB with 413. HTTP body limits can reject smaller uploads.
A metadata error can occur after the blob and record have been written.

## 3D job checkpoints

| Method and path | Purpose and inputs | Result, errors and side effects |
|---|---|---|
| `GET /design/3d/jobs/{id}/checkpoints` | Read the job's workspace checkpoint ledger. | `JobCheckpointLedger` includes job, workspace and provider IDs, initial and reused stages, stage map, previous job ID and update time. Returns an empty ledger when the job exists without checkpoints. |
| `POST /design/3d/jobs/{id}/reconcile` | Register a completed `provider_job_id`. Accepts `stage?` (generate), `output_b64?`, `output_format?`, `artifact_id?`, `version_id?` and `manifest?`. | `StageCheckpoint` includes input hash, output digest, size, format and verification time. Persists bytes and ledger and attempts to update the job manifest. Blank ID, bad stage or unverifiable output returns 400. An artifact read outside the job workspace returns 403. |
| `POST /design/3d/jobs/{id}/resume` | Optionally override `provider_job_id`, `prompt`, `poly_budget`, `seed`, `params`, `then_stages`, `export_relative_path` and `auto_save_artifact` (true). Body optional. | 202 `Media3dJob` with a new ID and queued status. Reuses verified stages where inputs still match. Remaining work may invoke a provider, save an artifact or export a file. A queued or running original job or a disabled provider returns 409. |

Reconciliation checks supplied output bytes first, then the supplied or job
artifact, then an indexed provider job in the same workspace. The request body
limit is 24 MiB. Resume accepts up to three follow-up stages chosen from
`gameready`, `rig` and `animate`. Invalid chains, unsafe export paths or invalid
`params` (JSON object, up to 64 KiB) return 400. Resume reconstructs the
request without original image bytes and defaults omitted parameters to an
empty object. Check the new job for completion and export errors.
