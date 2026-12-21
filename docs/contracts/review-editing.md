# Review comment delivery and Local History retention

This supplement describes fields on four existing operations in the [HTTP API](api.md). The method and path entries remain in that document.

## Preview, approve and retry a comment

Workspace editors can send an optional `ApproveCommentReq` body to the approval operation at `/pr-review-comments/{cid}/approve`. Omit the body for ordinary approval. All three flags default to false.

| Field | Meaning |
|---|---|
| `line`, `side` | Override the stored line and choose `old` for a deletion or `new` for an addition or context line. |
| `old_line`, `old_path` | Supply the original line for deletion or context and the original path for a rename. |
| `commit_id` | Supply the reviewed head SHA. The server uses the stored review head when available if omitted. |
| `preview` | For a PR, resolve the anchor and look for a matching thread without approving or posting. |
| `reconcile` | Before a retry, look for an existing delivery on the PR. A match records the delivery without creating a new thread. If the lookup fails or finds no match, the server can still attempt the post. |
| `allow_general_fallback` | Allow a general comment after the forge rejects an inline anchor. Send only after explicit confirmation. A moved-head conflict still requires re-anchoring. |

**Local reviews** use PR number zero. Calling approval on a local review records a local decision even with `preview: true`. It never calls the forge.

For example, preview a deletion on the left side of the diff.

```json
{
  "preview": true,
  "line": 42,
  "side": "old",
  "old_line": 42,
  "commit_id": "f37132c8aa14ec3d89ad1eb8907b927c39ca33ff"
}
```

The response retains the original `ReviewComment` fields at the top level. A preview can leave the comment in draft state.

```json
{
  "id": "c17",
  "review_id": "r4",
  "path": "src/cache.rs",
  "line": 42,
  "severity": "warn",
  "body": "Keep the invalidation when a key expires.",
  "state": "draft",
  "posted": false,
  "created_at": "2026-12-20T10:00:00Z",
  "anchor": {
    "path": "src/cache.rs",
    "line": 42,
    "side": "old",
    "old_line": 42,
    "commit_id": "f37132c8aa14ec3d89ad1eb8907b927c39ca33ff",
    "outdated": false
  }
}
```

A resolved `anchor` always includes `outdated`. It can include `outdated_reason`, the path and the available inline coordinates. Preview uses live PR information when available. Recheck the response when submitting. The preview does not reserve a line or revision.

### Interpret the response

A successful HTTP response can describe an undelivered comment. Inspect `posted` and any `post_error` before advancing a batch. Optional outcome flags are omitted when false.

| Outcome | What the caller should do |
|---|---|
| `posted: true` | Keep the receipt's `external_id` and `thread_id` when present. Skip the item on retry. `matched_existing` identifies a thread match and `posted_as_general_fallback` identifies a confirmed fallback. A preview can report a match before local delivery is recorded. |
| `needs_fallback_confirmation: true` | The inline anchor was rejected. The comment remains unposted and also carries `outdated_needs_reanchor`. Offer re-anchoring or ask before retrying with `allow_general_fallback: true`. |
| `outdated_needs_reanchor: true` alone | Review the current diff and provide fresh coordinates. A stale preview can report this flag without a `post_error`. |
| `state: "approved"` and `posted: false` with `post_error` | The forge operation failed. Check for a delivery before retrying. Use `reconcile: true` on the retry. |

Approval rejects a declined comment with **409**. The edit operation at `/pr-review-comments/{cid}` accepts `line` alongside `body` and `restore_draft`. It returns the updated `ReviewComment` without contacting the forge. For example, restore a declined, unposted comment and move it to a new line.

```json
{"restore_draft": true, "line": 47}
```

Line edits require an unposted draft after any restoration. Invalid state returns **409**. An empty edit, blank body or combining `mark_posted: true` with an edit returns **400**. Use `mark_posted` alone only after finding an approved, unposted comment's copy on the PR.

## Inspect Local History retention

The list operation at `/ide/history/list` returns `entries`. The snapshot operation at `/ide/history/snapshot` returns `entry`. Either can include an optional `retention` object. If it is absent, the caller has no retention report. Keep showing the returned history.

- List accepts `root` and optional `path`, `q`, `include_deleted` and `limit`. A path filter narrows the expiration counts and file summaries. Retained usage covers authorized entries in the scanned roots, including entries outside the current result page.
- Snapshot accepts a local `root` or `target`, a `path`, optional text `content` and a `label`. The optional `local_history_retention_days` accepts the alias `retention_days`. The retention window defaults to 14 days and is bounded to 1–365 days. The default per-root limits are 250 entries and 32 MiB of unique blob data. Under budget pressure, the policy favors keeping two recent checkpoints per file when possible.
- A snapshot with an SSH target, `local_history_enabled: false`, binary content or more than 2 MiB of file content returns **400**. A path outside the authorized roots returns **403**.

For example, a list filtered to a file can return no entries while explaining which checkpoints expired.

```json
{
  "entries": [],
  "retention": {
    "retention_days": 14,
    "max_entries_per_root": 250,
    "max_bytes_per_root": 33554432,
    "min_protected_entries_per_file": 2,
    "retained_entries": 2,
    "retained_files": 1,
    "used_bytes": 2048,
    "pruned_count": 1,
    "pruned_reason": "retention_window",
    "pruned_by_retention_window": 1,
    "pruned_by_entry_budget": 0,
    "pruned_by_byte_budget": 0,
    "expired_files": [
      {
        "path": "/project/src/cache.rs",
        "rel_path": "src/cache.rs",
        "pruned_count": 1,
        "pruned_bytes": 1024,
        "pruned_reason": "retention_window",
        "reasons": ["retention_window"],
        "oldest_expired_ms": 1760000000000,
        "newest_expired_ms": 1760000000000,
        "retained_count": 0
      }
    ],
    "explanation": "One checkpoint for src/cache.rs expired after 14 days."
  }
}
```

Use `explanation` for display. Use the counts for decisions. The optional `pruned_reason` gives the dominant cause, one of `retention_window`, `entry_budget` or `byte_budget`. Empty `expired_files` and per-file `reasons` lists are omitted. The oldest and newest expired timestamps are optional Unix milliseconds.
