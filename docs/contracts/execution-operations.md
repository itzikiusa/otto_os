# Runtime queues, Thread Flows and CI operations

Paths are relative to `/api/v1`. Successful responses are HTTP 200 JSON.
In the tables, `?` marks an optional field. GET inputs are query parameters
and POST inputs are JSON bodies unless stated otherwise. See the shared
[HTTP conventions](./api.md) and [event envelopes](./ws.md).

## Runtime sessions

Reads require Agents View and workspace Viewer. Writes require Agents Edit,
workspace Editor and a signed-in person. Both require the session owner,
a workspace admin or root. Access failures return 403 and missing sessions
return 404.

| Method and path | Input | Result and behavior |
| --- | --- | --- |
| `GET /runtime-sessions/{id}/queue/dependencies` | None | Map of queued message ID to prerequisite ID array. Only nonempty lists appear. An empty map can still mean there are queued messages. |
| `POST /runtime-sessions/{id}/queue/{queued_id}/dependencies` | `{depends_on?: string[]}` | Replace the list. Either `{}` or an empty list clears it. Returns `{ok: true, sequence}`, emits a queue update and rechecks delivery. Self-links and cycles return 400. A message that left the queue returns 404. |
| `GET /runtime-sessions/{id}/submissions/{submission_id}` | Client submission ID in the path | Returns `{submission_id, status, sequence, queued_id?, turn_id?}`. Status is `queued`, `delivered` or `not_found`. An unknown submission in an accessible session returns 200 with `not_found`. |

The existing prompt body accepts `submission_id` and `depends_on` alongside
the prompt fields. Use a stable, nonblank submission ID for retries. The
daemon checks the current queue and keeps up to 256 recent receipts per
live session. Queued records persist across restarts. Receipts alone do
not survive restart or eviction, so a miss cannot prove the prompt never
ran. A receipt can still say `queued` after manual removal. Check the current
queue for membership and the turn itself for its outcome.

With `delivery: "queue"`, use **queued message IDs** as prerequisites.
The daemon trims and deduplicates IDs and ignores blanks. A prerequisite
blocks delivery while it remains in the queue, including after a delivery
failure. An unknown ID does not block. Removing a prerequisite explicitly
holds its dependents with an error. Rebinding or clearing the list clears
that particular error.

On `/ws/events`, the existing `agent_runtime_event` with `event.type`
`queue.updated` carries the public `queued_prompts` list. The write response
gives its sequence. Refresh the dependency map separately because the public
records omit prerequisite and submission IDs.

For example, to hold a verification prompt until the creation prompt leaves
the queue, send this dependency update.

```json
{"depends_on":["create"]}
```

The update acknowledges the queue change.

```json
{"ok":true,"sequence":42}
```

A submission lookup can then show that verification is still queued.

```json
{"submission_id":"sub-verify","status":"queued","sequence":42,"queued_id":"verify"}
```

## Thread Flows

Every route accepts the optional query `workspace_id`. A mismatched
workspace, session-share credentials or a different workspace pin return
403. Reads and the preview require Agents View and workspace Viewer.
Other POSTs require Agents Edit and workspace Editor. Deferral and verdict
contestation require a person and record their decision. Missing runs or targets return 404.
Replanning, deferral and contestation return 409 after a run has settled.

| Method and path | Input | Result and behavior |
| --- | --- | --- |
| `GET /thread-flows/{run_id}/insights` | None | `FlowInsightsReport` aggregates the run snapshot, integration journal and checkpoints. Includes `critical_path`, `capacity`, `findings_partition`, `time_breakdown` by step and agent, retry costs, saved reproductions, deferrals and plan history. |
| `GET /thread-flows/{run_id}/compact-report` | None | `SanitizedCompactReport` includes `run_id`, title, status, nullable revision, task and check counts, active and waiting seconds, `markdown`, `redacted_usernames_count` and `generated_at`. Scrubs local usernames and handles from the title and Markdown. No publication. |
| `GET /thread-flows/{run_id}/line-attribution` | `file?`, `line?` (unsigned integer) | One `LineAttribution` per matching file from its last landed journal entry. Includes task ID, sequence and title, worker session, provider, model, integration sequence and revision. Matches a full or repository-relative path. The line is echoed or null. Attribution is file-level. |
| `POST /thread-flows/{run_id}/direction-change/preview` | `{summary?, changed_files?, changed_task_ids?, changed_check_ids?}`, with string arrays for the changes | Read-only `DirectionChangePreview` with invalidated completed and pending tasks, preserved completed task IDs, invalidated and preserved check IDs, estimated rework tokens and checkpoint revision. Omitted fields default to empty values. |
| `POST /thread-flows/{run_id}/replan` | `{withdrawn_task_id, reason, replacement_tasks?}` | Skips the withdrawn task, resets non-skipped dependents to pending and links affected tasks to all replacements. Archives the previous plan. Returns affected, preserved and added IDs plus plan version and checkpoint revision. Blank reasons or replacement titles, unknown dependencies and cycles return 400. |
| `POST /thread-flows/{run_id}/contest-verdict` | `{target_kind, target_id, counterexample, expected_outcome?, command_or_input?}`, kind `finding` or `check` | Returns a saved `VerdictContestation` with reviewer, prior verdict, new status, counterexample, revision and time. Reopens a finding as `unverified` or a check as `pending` and clears its decision. Blank counterexample returns 400. |
| `POST /thread-flows/{run_id}/checks/{cid}/defer` | `{reason, followup_ref?}` | Marks the check `skipped` with a skip decision. Returns `CriterionDeferral` with check ID and title, `deferred_by`, reason, nullable follow-up and checkpoint revision, and `deferred_at`. Blank reason returns 400. |
| `POST /thread-flows/{run_id}/checks/{cid}/repro` | Optional `{round?}` (unsigned integer). Defaults to the latest failure. | Saves or replaces a JSON bundle and shell script for the check and round, without executing it. Returns `MinimalReproBundle` including revision, command, exit code, failing excerpt, `repro_script` and `artifact_path`. Missing evidence returns 404. An explicitly selected pass returns 409. |

A replacement task requires `title`. Optional fields are `description`,
`owned_files`, `depends_on` (existing task IDs) and `group`. For example,
this request replaces a prerequisite while preserving independent work.

```json
{
  "withdrawn_task_id": "schema",
  "reason": "Legacy schema table deprecated",
  "replacement_tasks": [{"title":"Add v2 schema view","owned_files":["schema_v2.sql"]}]
}
```

The response distinguishes tasks that must run again from tasks left intact.

```json
{
  "withdrawn_task_id": "schema",
  "reason": "Legacy schema table deprecated",
  "affected_task_ids": ["consumer"],
  "preserved_task_ids": ["docs"],
  "added_task_ids": ["schema-v2"],
  "superseded_plan_version": 1,
  "checkpoint_revision": null
}
```

Snapshot rows and `thread_flow_updated` payloads on `/ws/events` share the
same fields. Task rows carry `depends_on`. Check evidence may carry
`binding` with `inputs_digest`, optional `revision` and optional
`replay_baseline` containing `manifest_digest`, `baseline_revision` and
optional `cases_digest`. These identify which inputs and revision a result
covers. Checkpoint records stay internal. Refresh insights after saving a
reproduction or changing a decision to see the updated history.

## Jenkins and GitHub Actions

CI reads require CI View. They query provider data without starting jobs,
retrying runs or publishing changes. Missing resources return 404. Invalid
queries return 400. Upstream failures can return 502. Jenkins reads use
the full job name including folders. GitHub Actions reads require a
configured `owner/name` repository on the user's connection and a numeric
`run_id`. A malformed repository returns 400 and an unconfigured repository
returns 404. The optional numeric `attempt` defaults to the latest and is
clamped to the range from 1 through the latest attempt.

| Method and path | Input | Result and behavior |
| --- | --- | --- |
| `GET /jenkins/controllers/{id}/analysis` | `job`, `number` | `{job, number, failure_isolation, rerun_advisory}`. Combines stages, tests and recent local job history. Missing secondary data can produce a partial analysis. |
| `GET /jenkins/controllers/{id}/provenance` | `job`, `number` | `{job, number, artifacts}` from build details with optional test results and redacted inputs. |
| `GET /jenkins/controllers/{id}/resolve-renamed-job` | `job`, `remote?`, `revision?` | `{original_job, expected_remote?, expected_revision?, best_match?, candidates}`. Up to five candidates with full name, score, confidence, reasons and optional last build number and matched revision. A score of 50 or more qualifies the top candidate as the best match. Leaves saved links unchanged. |
| `POST /jenkins/controllers/{id}/queue/{item}/cancel` | Numeric queue ID and optional `{job?, confirm_name?}` | Requires CI Edit. Agent credentials return 403. Requests cancellation, checks for a build that already started and audits the outcome. Returns `{status, queue_id, task?}` for `cancelled` or `already_cancelled`. With `already_started`, also returns the task, `build_number`, `abort_available` and `message`. The build continues. A queue probe that still sees the item returns `still_queued`. If the probe cannot confirm cancellation, the result is `pending_recheck`. Both include `{status, queue_id, task?, message}`. Refresh the queue before retrying. |
| `GET /gha/connections/{id}/diagnose` | `repo`, `run_id`, `attempt?`, `job_id?` | `GhaDiagnoseContext` includes `provider`, `packet_digest`, workflow and job details, `head_sha`, steps, optional failed command and workflow excerpt, annotations, redaction counts, log and `guard`. Missing requested job or empty attempt returns 404. |
| `GET /gha/connections/{id}/run/analysis` | `repo`, `run_id`, `attempt?` | `{repo, run_id, run_number, run_attempt, failure_isolation, rerun_advisory, insights?, rate?}`. In insights, each flaky sample includes `image_available`. Blocking checks can omit `run_id`, `check_run_id` or `attempt` when the source does not establish that value. The check ID identifies a GitHub check and must never be used to rerun a workflow. Uses the workflow graph, jobs and available run history. |
| `GET /gha/connections/{id}/run/provenance` | `repo`, `run_id`, `attempt?` | `{repo, run_id, run_number, artifacts, rate?}`. Artifacts may carry an `artifact_id`. The list covers the run. The selected attempt supplies job and revision context. |

**Analysis.** `failure_isolation` separates `origins`, `independent_failures`
and downstream `cascades`, with counts and an optional `primary_origin`.
`rerun_advisory` includes the overall classification, comparisons,
`overall_suggest_rerun`, `suppress_blind_rerun` and `scoped_follow_ups`.

**Provenance.** Each `ArtifactProvenance` includes `artifact_name`, provider,
pipeline and run identifiers, stage role, `build_inputs` and available source,
test and digest metadata. Within an artifact, `run_id` is a string.
`digest_verified` reflects availability of a normalized digest. These reads
do not download and hash artifact contents.

**Diagnosis.** Without a job ID, GitHub Actions picks the first failing job,
then a completed job, then the first available job. `log_source` is `step`,
`job` or `pending`. The guard specifies read-only access, prohibits checkout
changes and PR publication, and requires approval for reproduction. The
existing Jenkins diagnosis also includes `provider: "jenkins"`,
`packet_digest`, `annotations` and optional `workflow_path` and `failed_command`.

**Queue cancellation.** The controller targets the queue ID. When a job is
supplied on a production controller, the trimmed confirmation must match
its full name or the request returns 400. For example, to cancel queue
item 91, send this body.

```json
{"job":"team/build","confirm_name":"team/build"}
```

A successful response can report that the queue item was cancelled.

```json
{"status":"cancelled","queue_id":91,"task":"team/build"}
```
