# Skill review, library recovery and evaluation

All paths are relative to `/api/v1`. These calls use authenticated HTTP and return JSON directly. There are no additional WebSocket messages. Send a JSON object for every POST or PUT, including `{}` when accepting all defaults. A trailing `?` marks an optional input. The shared [API contract](api.md) covers authentication and errors. Missing records generally return 404 and insufficient access returns 403.

## Review improvements

These methods require SelfImprovement access and a role in the edit's workspace. Reads require View and workspace Viewer. Approval requires Edit and workspace Editor. Changing privacy requires Admin in both. Both writes require a person.

| Method and path | Purpose and input | Response and effects |
| --- | --- | --- |
| `GET /improvement/edits/{eid}/hunks` | Split the stored proposal into contiguous line changes. | `HunkReviewPlan` with `edit_id`, `target_ref`, `before_sha256`, `after_sha256` and ordered `hunks`. Each hunk has an ID, zero-based index, summary, before/after lines and inclusive one-based ranges. An absent side has range 0–0. |
| `POST /improvement/edits/{eid}/approve-hunks` | Apply `{approved_hunk_ids: string[]}` from that plan. Global library changes additionally require root. | `{edit, partial}` marks the edit applied and writes the selection. `partial` reports approved and skipped IDs, `merged_content` and `merged_sha256`. 400 for a nonpending edit, empty list or no matched IDs. A changed target before approval marks the edit conflicted and returns 409. |
| `GET /improvement/edits/{eid}/provenance` | Match evidence to workspace sessions and structured threads. | `MemoryRewriteProvenance` includes `target_type`, `target_ref`, `rationale`, `motivating_sessions` and `unresolved_evidence`. Matches carry `source_id`, `source_kind`, title, provider, timestamp, cwd and `matched`. Unavailable source lists count as empty. |
| `GET /workspaces/{id}/improvement/rejected-memory` | Combine rejection history in workspace settings with rejected edits, skipping previously seen fingerprints from the edit list. | `RejectedSuggestionEntry[]` with fingerprint, target reference, kind, rationale summary, edit ID, reviewer and time. The settings entries still return if the edit query fails. |
| `GET /workspaces/{id}/self-improvement/privacy` | Read effective sampling exclusions. | `ImprovementPrivacyConfig` with `private_project` and `excluded_projects`. Missing or malformed settings default to false and an empty list. |
| `PUT /workspaces/{id}/self-improvement/privacy` | Replace exclusions with `{private_project?: boolean, excluded_projects?: string[]}`. Omitted fields reset to defaults. | Returns the saved `ImprovementPrivacyConfig`. Trims list entries and removes empty strings. The private flag excludes the whole workspace. Entries match workspace IDs, names, path prefixes at directory boundaries or final directory names. |

Use the server's hunk IDs for the current edit. A mixed selection applies matching IDs and ignores unknown IDs. Unselected changes retain their original lines. Read `partial.merged_content` for the written text. The decision closes the proposal, including any skipped hunks.

For example, sending this privacy update keeps the workspace eligible while excluding one directory.

```json
{"private_project":false,"excluded_projects":["  /work/private  ",""]}
```

The saved configuration comes back with the normalized list.

```json
{"private_project":false,"excluded_projects":["/work/private"]}
```

## Inspect and restore library skills

Inspection requires Skills View. Only rollback mutates the library. Unsafe names return 400. Reads of an installed `SKILL.md` through the capped file reader can return 403 for a symlink or 413 above 1 MiB.

| Method and path | Purpose and input | Response and effects |
| --- | --- | --- |
| `POST /library/skills/preview-collisions` | Compare `{name, body, revision_id?, category?, sample_prompt?}` to installed skills, excluding the same name. | `TriggerCollisionReport` with candidate name, revision, triggers, `has_collisions` and `collisions`. Each match includes shared phrases and keywords, overlap, severity, a sample prompt and whether an exclusion mitigates it. |
| `POST /library/skills/explain-selection` | Rank candidates for `{task_prompt, input_id?, candidates?}`. Input ID defaults to `task-input`. Each candidate has `name`, `body`, optional `revision_id` and `category`. An empty or omitted list uses installed skills. | `SkillSelectionExplanation` with ranked traces, summary, winning rule and evidence. If nothing matches, `winning_rule` is `none` and both `selected_skill` and `selected_revision` are omitted. |
| `GET /library/skills/{name}/verify-scripts` | Check script references in the installed skill without running them. | `ScriptVerificationReport` includes per-path existence, confinement, executable flag and nullable issue. `ok` depends on empty `missing_scripts` and `escaping_scripts`. A missing skill returns 404. |
| `GET /library/skills/{name}/obsolete-examples` | Check installed examples for missing scripts, missing references and deprecated patterns. | `ObsoleteExamplesReport` with `obsolete_count` and `findings` listing example location, reason, stale reference and suggested replacement. A missing skill returns 404. |
| `GET /library/skills/{name}/upgrade-preview` | Compare installed tool requests to the bundled version. An absent or empty installed body uses `from_revision: "not-installed"`. | `UpgradePermissionsDiff` lists added, removed and unchanged tools and medium/high risk escalations. Any added tool sets `requires_review`. A missing bundle returns 404. |
| `GET /library/skills/{name}/upstream-diff` | Compare installed files to the bundled tree. | `UpstreamCustomizationReport` includes revisions, body hashes, file status and line previews, changed rules and `has_local_customizations`. A missing bundle or installed directory returns 404. |
| `GET /library/skills/{name}/backups` | List recoverable revisions in descending capture time and ID order. | `SkillBackupsResp` includes `skill_name`, current semver and hash when readable, and `backups` with IDs, hashes, timestamps, reasons and verification flags. An empty list is valid. |
| `POST /library/skills/{name}/rollback` | Restore `{backup_id?, reason?}`. Requires Skills Admin and a root human. | `RollbackSkillResp` reports withdrawn and restored revisions, optional retained copies, `affected_runs` and active/completed counts. Backs up the current skill if present, replaces its tree, refreshes provider copies and records an audit entry. Unsafe IDs return 400. Missing backups or missing backup `SKILL.md` return 404. |

An omitted or blank backup ID prefers the newest verified backup with different content, then the newest verified backup, then the newest available backup. An explicit ID selects that backup regardless of verification. The withdrawn copy is marked unverified. A 500 during activation or provider refresh can follow a filesystem change. Inspect the library before retrying. Affected runs are estimates from content hashes, timing, skill history and thread items. The operation leaves running sessions alone.

For example, this selection request restricts the comparison to a single candidate.

```json
{"task_prompt":"/audit","candidates":[{"name":"audit","revision_id":"v2","body":"Review the patch."}]}
```

The explicit mention supplies the winning evidence.

```json
{
  "input_id": "task-input",
  "task_prompt": "/audit",
  "selected_skill": "audit",
  "selected_revision": "v2",
  "winning_rule": "explicit_slash_mention",
  "winning_evidence": ["/audit"],
  "summary": "Selected `audit` (v2) via `explicit_slash_mention`: Selected via explicit mention `/audit` in task prompt.",
  "candidates": [{
    "skill_name": "audit", "revision_id": "v2", "matched_rule": "explicit_slash_mention",
    "score": 100, "excluded": false, "matched_evidence": ["/audit"],
    "explanation": "Selected via explicit mention `/audit` in task prompt."
  }]
}
```

## Evaluate and reproduce

The paired comparison needs SkillEval Edit and workspace Editor. The other reports need SkillEval View and workspace Viewer. For evaluation-specific methods, the evaluation determines the workspace.

| Method and path | Purpose and input | Response and effects |
| --- | --- | --- |
| `POST /workspaces/{id}/skill-evaluations/blinded-pair` | Compare `{candidate_a, candidate_b, examples, seed?, criteria?, run_judge?, judge_provider?}`. Blank labels or fewer than 1 or more than 64 examples return 400. | `BlindedPairReport` includes seed, per-example judgments, mean B minus A, variance, standard deviation and error, win and tie counts, stability, reasons and verdict. `winner` is omitted when `winner_withheld` is true. The optional judge runs agents in the workspace. |
| `POST /workspaces/{id}/skill-evaluations/diagnostics` | Analyze supplied `training_tasks?`, `eval_tasks?`, `repeated_runs?` and `language_samples?` arrays. `similarity_threshold?` defaults to 0.75 and is clamped to 0.1–1. | `SkillEvalDiagnosticsResp` returns `duplicates` with exact and near matches, `score_ranges` grouped by input and revision, and `language_task_breakdown` with grouped score deltas. Missing arrays default to empty. |
| `POST /skill-evaluations/{id}/iterations/{iter_id}/minimal-failure` | Extract failure evidence using `{repro_command?}`, defaulting to the configured test command or an empty string. | `MinimalFailingInput` includes a shortened prompt, failing check, locations, failure class and command. Returns JSON `null` without failure evidence or 404 for an unknown iteration. The command is never executed. |
| `POST /skill-evaluations/{id}/export-recipe` | Build a recipe from `{examples?, revisions?}`. Empty lists use the evaluation task and its iteration revisions. Each supplied example includes `id`, `prompt`, `language`, `task_type`, optional `private` and `test_cmd`. | `ReproducibleEvalRecipe` contains the benchmark pin, criteria, fixture details, hashes, included examples and `redacted_private_count`. Private examples are omitted. Review the recipe before sharing because criteria can retain original commands and rubric text. |

Each comparison example requires `example_id`. Optional `task` and `forward_x_is_a` specify the prompt and presentation order. Supply `seed` as a safe integer for repeatable ordering in JavaScript. Without it, the daemon chooses a time-based unsigned 64-bit value. The comparison uses the first applicable mode below.

1. A recorded `forward` judgment takes precedence. Supply `score_x`, `score_y`, `winner` (normally `x`, `y` or `tie`) and optional `rationale`. A `reversed` judgment uses the opposite order.
2. With `run_judge: true`, the provider (default `claude`) receives the task, criteria and masked outputs twice in opposite orders. Use `candidate_a_output` and `candidate_b_output` or reference runs with `eval_a_id` and `eval_b_id` for missing summaries. A failed or malformed forward result returns 502. An unusable reverse result leaves only the forward judgment.
3. Otherwise the daemon projects referenced run scores into both orders, using zero for missing scores. Raw output text alone does not generate scores. Referenced runs resolved in either mode must belong to this workspace or the call returns 403.

An order reversal that changes the winner yields `unstable`. The report can also withhold a winner for a tie or conflicting evidence. A paired comparison does not promote a skill. The existing promotion gate accepts optional `iteration_id`, `source` (`tested` by default or `improved`) and target `name` query parameters and returns `PromoteGate`.

For example, these recorded judgments consistently prefer the second revision.

```json
{
  "candidate_a": "baseline", "candidate_b": "revision", "seed": 7,
  "examples": [{
    "example_id": "one", "forward_x_is_a": true,
    "forward": {"score_x": 70, "score_y": 90, "winner": "y"},
    "reversed": {"score_x": 90, "score_y": 70, "winner": "x"}
  }]
}
```

The response expresses both judgments in candidate order.

```json
{
  "candidate_a": "baseline", "candidate_b": "revision", "seed": 7,
  "verdict": "winner_b", "winner": "revision", "winner_withheld": false,
  "mean_delta": 20, "variance": 0, "std_dev": 0, "std_error": 0,
  "a_wins": 0, "b_wins": 1, "ties": 0, "unstable_count": 0, "stability_rate": 1,
  "reasons": [],
  "examples": [{
    "example_id": "one", "task": "", "forward_winner": "b", "reversed_winner": "b",
    "order_unstable": false, "position_bias_detected": false, "score_a_mean": 70,
    "score_b_mean": 90, "paired_delta": 20, "order_flip_gap": 0
  }]
}
```
