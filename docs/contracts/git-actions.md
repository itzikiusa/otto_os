# Git inspection, recovery and review actions

Paths are relative to the [HTTP API](api.md). GET inputs are query parameters.
Send JSON bodies for POST and PUT where shown. A trailing `?` marks an optional
field. The full response types are in `ui/src/lib/api/types/git-actions.ts`.

Workspace Viewer access is sufficient for reads, recovery planning and delegated
inspection. All other actions require Editor access, including rehearsal and PR
comment preview. Multi-repository operations check each repository separately.
An unknown resource can return 404 and insufficient access can return 403.

## API methods

| Method and path | Purpose and inputs | Response, limits and effects |
|---|---|---|
| `GET /repos/{id}/bisect/insights` | Estimate remaining bisect rounds. | `active`, `live_candidates`, `active_skipped_shas`, `total_skipped_refs` and `estimate`. Only skips in the live range affect the estimate. No bad ref yields an inactive report. |
| `GET /repos/{id}/branches/squash-matches` | Check local branches against `base?` (default branch, falling back to `main`). | Map keyed by landed branch with `mechanism`, matching commit when available, `reason` and `safe_to_delete`. Checks up to 50 non-base branches and omits failed checks. Deletes nothing. |
| `GET /repos/{id}/commit-identity` | Resolve the next commit identity with `amend?` (default false). | Author, source, committer, signing configuration and `warnings`. Creates no commit. |
| `GET /repos/{id}/compare/cherry-aware` | Compare `base` and `head` with `exclude_cherry_picks?` (default true). | `comparison` lists unique and equivalent commits. When excluding matched picks, `diff` covers only `unique_head_paths` in the two-dot range. Otherwise it uses the three-dot range. |
| `GET /repos/{id}/conflicts/ancestor` | Explain the merge base for `path`. | Operation, ancestor and criss-cross flags, available ancestor details and index stage blob SHAs, plus `explanation`. |
| `GET /repos/{id}/file-history/renames` | Follow `path` with `limit?` (default 200, clamped to 1–500). | `current_path`, history `steps`, `distinct_paths`, `rename_count` and `folder_move_count`. |
| `GET /repos/{id}/issues/{number}` | Read a numbered issue from the repository's forge. | `number`, `title`, `body`, `url` and `state`. Provider setup and lookup errors propagate. |
| `GET /repos/{id}/reflog/reachability` | Inspect the reflog with `limit?` (default 200, clamped to 1–300). | `scan` contains entries, counts and recovery commands. `reachable_shas` lists up to 5,000 commits from branches, tags, remotes and HEAD. Runs no recovery commands. |
| `GET /repos/{id}/remote-ref` | Look up `branch` on `remote?` (default `origin`) without updating local refs. | Returns `remote`, `branch`, `sha` and `source`. A missing ref or failed lookup gives `null` and `unavailable`. A resolved SHA gives `forge`. Invalid refs are rejected. |
| `GET /repos/{id}/staged-patch` | Export index changes. | `patch`, `staged_files`, excluded unstaged and untracked file lists, `byte_len`, `line_count` and `is_empty`. |
| `GET /repos/{id}/stashes/{sha}/analysis` | Compare the selected stash with its original base and current HEAD. | Nullable `removed` path report, `dual` comparison, `base_patch`, `current_patch` and `truncated`. Each patch is capped at 512 KiB. Invalid or unresolved refs fail. |
| `GET /repos/{id}/submodules/checkout-preflight` | Check `target` (blank means HEAD) before checkout. | Dirty and unavailable flags, `blocking_paths`, `unavailable_paths`, individual `submodules` and `guidance`. Leaves checkout unchanged. |
| `GET /repos/{id}/submodules/pointer-preview` | Supply `base` and `head` for a range, or `staged?` for index or working changes. Omit all to combine both. | Array with path, old and new SHAs, direction, staged flag, nested commits, count and summary. |
| `GET /repos/{id}/worktrees/disk-usage` | Measure build output in each worktree. | Array with path, branch when known, `is_main`, `total_build_bytes`, categories and percentage of total. Removes nothing. |
| `POST /repos/{id}/worktrees/delegated-inspect` | Inspect `meta` containing `worktree_path`, `branch`, `base_sha`, `parent_repo`, `created_at`, `base_branch?` and `relative_cwd?`. Top-level `max_diff_bytes?` defaults to 256 KiB, capped at 512 KiB. | Returns metadata, existence, available HEAD, dirty summary, diff stat and patch, truncation and any removal risks. A path outside the registered worktree list returns 403. |
| `POST /git/multi-repo/rehearse` | Send 1–64 `items` with `repo_id`, `branch`, `expected_base_sha`, `target_ref_or_sha`, `strategy` (`fast_forward`, `merge` or `rebase`) and `label?`. | `entries` record pins, checks and outcomes. The report includes counts, `all_clean`, `can_apply_atomically` and `summary`. Rehearsal leaves branch tips in place. |
| `POST /git/multi-repo/apply` | Send the rehearsal `report`, matching ordered `repo_ids`, `confirmed: true` and `allow_partial?` (default false). | Updates eligible branches. Returns per-repository outcomes, counts and `all_succeeded`. Missing confirmation or inconsistent lengths are invalid. Path mismatch returns 403. Blockers or drift normally return 409 before updates. Inspect every outcome for later failures. |
| `GET /repos/{id}/recovery/interrupted` | Inspect the current operation. | `interrupted`, `operation_kind`, branch and HEAD details, markers, optional journal and stash, staged diff and truncation flag, working changes and unresolved paths. |
| `POST /repos/{id}/recovery/plan` | Preview restoration with the recovery options below. | `inventory`, readiness and blocking flags, target, pending abort, paths to restore, `steps` and `warnings`. Leaves the repository unchanged. |
| `POST /repos/{id}/recovery/restore` | Apply recovery options against freshly inspected state. | May abort an operation, switch branches, reset files, replay changes and clear the journal. Returns restored HEAD, branch when available, stash disposition, recovered and remaining paths and notes. Default handling rejects unresolved paths or conflicting live edits with 409. |
| `GET /repos/{id}/review-scope-hygiene` | Read the generated-file review cap. | `policy` and `prior_counts` by path. The initial cap is one review. |
| `PUT /repos/{id}/review-scope-hygiene` | Replace the policy with `max_reviews_per_generated_file`, `always_review_globs?` (default empty) and `manual_force?` (default false). | Saves and returns `policy` alongside retained `prior_counts`. Zero skips generated files unless an override applies. |
| `GET /reviews/{review_id}/source-branch-status` | Check the optional `branch` or the review’s recorded source branch. PR reviews query the configured remote. Local reviews use local and remote-tracking refs. | `source_branch` (nullable), `source_repo?`, `status` (`active`, `disappeared`, `unavailable` or `unknown`), `checked_remote` and `detail?`. A failed remote check returns `unavailable`. |
| `GET /reviews/{review_id}/coverage` | Load or build the review coverage snapshot. | `review_id`, `coverage` by file and reviewer with totals, `content_classification`, `generated_cap_decisions`, `failed_reviewer_indices` `omitted_file_ranges`, `head_file_line_counts` and `base_file_line_counts`. Each revision map reports measured line counts for up to 128 text paths when available. Classification separates reviewed and unseen text from skipped binaries. |
| `POST /reviews/{review_id}/resume-gaps` | Retry missing coverage. No body. | A running review or an empty retry plan returns 409. Updates prompts and launches one reviewer retry. Returns `review`, `retried_agent_indices`, `targeted_omitted_paths` and `preserved_completed_reviewers`. Retry failures propagate to the caller. |
| `POST /findings/{id}/link-test` | Save a nonblank `linked_test`. Optional `command`, `snippet` and `fails_on_revision` are audit details. | Returns the updated `Finding`. Linking does not execute a test. Blank references are invalid. |
| `POST /findings/{id}/reopen` | Optional body with `reason?` and `review_date?`. | Returns the `Finding` with status `open`. Supplying a review date labels the audit event `risk_expired_reopened`, even when the finding was already open. |
| `POST /reviews/{review_id}/post/preview` | Preview the comment batch below. | Returns review and PR identifiers, available reviewed and live head SHAs, `head_moved` and per-item text, anchors and status. Live PR and diff reads are best effort. Sends no comments. |
| `POST /reviews/{review_id}/post/batch` | Submit the confirmed comment batch to the forge. | Reconciles matching threads and records delivery per comment. Returns counts, `interrupted` and `items` with state, outcome, posted flag, anchor and optional receipts or errors. Provider setup can fail before delivery. Check individual results for partial success. |

## Recovery options

Both recovery bodies accept `{}`. Defaults are `handling: "refuse_if_unresolved"`,
`restore_untracked: true` and `drop_stash_after_restore: false`. Supply
`explicit_stash_oid` to select a stash. The `preserve_unresolved` mode backs up
conflicting content. The `reset_and_replay_from_backup` mode can discard live
tracked edits. Review the plan before restoring.

## Review policy example

To cap automated reviews of each generated file at two, send this policy.

```json
{
  "max_reviews_per_generated_file": 2,
  "always_review_globs": ["schema/generated.sql"]
}
```

The response includes the existing review counts and the effective defaults.

```json
{
  "policy": {
    "max_reviews_per_generated_file": 2,
    "always_review_globs": ["schema/generated.sql"],
    "manual_force": false
  },
  "prior_counts": { "schema/generated.sql": 1 }
}
```

## Comment batches

Preview and submit accept the same body. Use comment IDs from this review.
Each item can override `line`, `side` (`old` or `new`), `old_line`, `old_path`
and `commit_id` directly. Set `allow_general_fallback` on an item or the batch
only after confirming that a rejected inline comment may be posted as a general
PR comment. Both flags default to false. An outdated anchor needs re-anchoring.

This preview request targets a deletion.

```json
{
  "items": [
    { "comment_id": "c1", "side": "old", "line": 42, "old_line": 42 }
  ]
}
```

A preview can omit unavailable head SHAs. In that case `head_moved: false`
does not establish that the live revision matches the review.

## Finding events

Both finding actions attempt an audit entry and emit the existing
[`finding_updated` WebSocket event](ws.md) with `workspace_id`, `review_id`,
`finding_id` and `status`. Clients can refresh the finding when the status stays
the same.
