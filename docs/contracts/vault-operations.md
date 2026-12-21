# Vault operations and workspace knowledge search

These HTTP paths are relative to `/api/v1`. Send the bearer token described in the [API contract](./api.md). `{ws}` is the workspace ID, `{id}` is the numeric vault ID and `{entry}` is the conflict ID. Note paths are relative to the vault root. Repository scans use a directory on the daemon host.

## Access and responses

By default the table requires Product View and workspace Viewer. **Editor** requires Product Edit and workspace Editor. Two operations have separate rules.

- Recording a read requires Product Edit and workspace Viewer. Each call records another event. Users with only Product View can open notes and inspect orphans, but their opens do not contribute to readership counts.
- Template upgrades require Product Edit. A dry run requires workspace Viewer. Applying the upgrade requires workspace Editor.

GET inputs are query parameters. POST inputs are JSON objects. `?` marks optional fields. Success is HTTP 200 with JSON unless indicated. Engine errors return `{code, message}`. Typical failures include 400 for invalid input, 401 for missing authentication, 403 for insufficient access, 404 for a missing resource, 409 for a write conflict and 500 for an internal failure. Send the current note's `hash` as `if_hash` when saving changes based on a previous read. On a mismatch, reload the note before retrying.

The [TypeScript declarations](../../ui/src/lib/api/types/vault-operations.ts) mirror the [HTTP handlers](../../crates/otto-vault/src/http.rs) and [wire types](../../crates/otto-vault/src/types.rs). `VaultNoteMeta` and `VaultSearchIndexStatus` are in [vault.ts](../../ui/src/lib/api/types/vault.ts). These operations add no WebSocket events.

## API methods

| Method and path | Request | Result and effects |
|---|---|---|
| `POST /workspaces/{ws}/vault/knowledge/search` | `query?`, `vault_id?`, `sources?` (array), `include_superseded?` (true), `limit?` (30, maximum 100) | Search across sources. Returns `hits`, `searched_sources` and optional `restricted_sources`. A trimmed query shorter than two bytes yields no hits. |
| `POST /workspaces/{ws}/vault/vaults/{id}/search/scoped` | `query?`, `scope?` (all, headings, code or prose), `verification?`, `path_prefix?`, `limit?` | Each segment matching all terms yields `path`, `title`, `scope`, `line`, `snippet`, `verification` and optional `heading` and `code_lang`. The limit defaults to 50. Zero and values above 200 also select 50. |
| `POST /workspaces/{ws}/vault/vaults/{id}/note/read` | `path`, `at?` (defaults to server time) | Append one readership record. Returns 204 with an empty body. |
| `GET /workspaces/{ws}/vault/vaults/{id}/orphans` | `days?` (30, clamped to 1–365) | Notes with no incoming links, ordered by recent reads then total reads. Includes `path`, `title`, `total_reads`, `recent_reads`, optional `last_read_at`, `archive_caution` and `recommendation`. |
| `GET /workspaces/{ws}/vault/vaults/{id}/note/provenance` | `path` | Array of paragraphs with `paragraph_index`, line range, `excerpt`, attribution `level` and optional heading, source resource, revision and generation metadata. |
| `POST /workspaces/{ws}/vault/vaults/{id}/okf/impact` | `changed_paths?`, `changed_symbols?` (string arrays) | Match changes to claims. Returns normalized paths, nonempty symbols, `checked_notes`, `impacted_docs` with `affected_claims` and optional `unaffected_verified_sections`, and `unaffected_verified_notes`. |
| `POST /workspaces/{ws}/vault/vaults/{id}/okf/config-audit` | `deleted_keys?` (array), `replacements?` (key to replacement map), `path_prefix?` | Returns `checked_notes` and `findings` with path, line, key, excerpt, `in_code_block` and optional replacement and heading. |
| `POST /workspaces/{ws}/vault/vaults/{id}/api-diff` | `before_content` or `before_path` and `after_content` or `after_path`. Inline Markdown takes precedence on each side. | Returns `breaking_count`, `non_breaking_count` and field `changes` by scope, kind and breaking status. Missing either side gives 400. |
| `POST /workspaces/{ws}/vault/vaults/{id}/bulk-write` | **Editor**. `writes` array of `{path, content, base_hash?, base_content?, author?}` | Reconcile Markdown notes in order. Returns `applied`, `merged`, `conflicts`, `unchanged` and per-note `outcomes`. A queued conflict is a successful HTTP response. |
| `GET /workspaces/{ws}/vault/vaults/{id}/conflicts` | `path?` (exact note path) | Newest first, including resolved entries. Each has `id`, `path`, `created_at`, `author`, hashes, `resolved` and optional section lists and `resolved_at`. |
| `GET /workspaces/{ws}/vault/vaults/{id}/conflicts/{entry}` | No query | Returns the same entry fields at the top level plus `external`, `incoming` and optional `base` document text. |
| `POST /workspaces/{ws}/vault/vaults/{id}/conflicts/{entry}/resolve` | **Editor**. `choice` (external, incoming or custom), `if_hash`, `content` required for custom | Write the chosen document, mark the entry resolved and retain history. Returns `VaultNoteMeta`. Invalid choice or missing custom content gives 400. |
| `POST /workspaces/{ws}/vault/vaults/{id}/rename/preview` | `from`, `to` | Simulate a move. Returns `is_dir`, `moved_notes` as old/new pairs, `affected_backlinks`, `internal_rewrites` and `missing_targets`. Identical paths give 400 and a missing source gives 404. |
| `GET /workspaces/{ws}/vault/vaults/{id}/links/ambiguous` | `path?` (blank covers the vault) | Array of `src_path`, `raw_target`, nullable `anchor` and `alias`, and ranked `candidates` with path, project, qualified wikilink, score and reason. |
| `POST /workspaces/{ws}/vault/vaults/{id}/links/qualify` | **Editor**. `path`, `raw_target`, `chosen_path`, `if_hash?`, `preserve_alias?` (accepted but unused) | Rewrite matching wiki links and embeds. Returns `path`, `qualified_target`, nullable `resolved_path`, `missing_target`, `hash` and `links_rewritten`. No match gives 400. An unresolved target can still be saved. |
| `POST /workspaces/{ws}/vault/vaults/{id}/graph/move-impact` | `from`, `to`, `rewrite_links?` (false), `previous_snapshot?` | Simulate a move with or without link rewrites, or compare a previous graph with the indexed graph after a move. Returns `components_before`, `components_after`, `newly_disconnected_clusters` and `broken_edges` as source and raw target pairs. |
| `POST /workspaces/{ws}/vault/vaults/{id}/graph/expand` | `focus_path`, `depth?` (1, clamped to 1–4), `relationships?` (empty means all) | Walk incoming and outgoing edges. Returns `focus_path`, `depth`, `allowed_relationships`, `nodes` and `edges` with `from`, `to`, `relationship`, `resolved`. Missing focus gives 404. |
| `POST /workspaces/{ws}/vault/vaults/{id}/template/upgrade` | `path`, `new_template`, `if_hash?`, `dry_run?` (false) | Preserve handwritten annotations and **save by default**. Returns `path`, `upgraded_content`, `preserved_annotations`, `applied` and `hash` (original on preview, saved on apply). |
| `POST /workspaces/{ws}/vault/vaults/{id}/frontmatter/repair-preview` | `path`, `content_override?`. Accepts but ignores `if_hash`. | Compute repairs for the supplied draft or the saved note. Returns `path`, `needs_repair`, `changes`, `repaired_content` and `body_intact` without saving. |
| `POST /workspaces/{ws}/vault/vaults/{id}/frontmatter/repair-apply` | **Editor**. `path`, `if_hash?`. Ignores `content_override`. | Recompute repairs from disk and save if needed. Returns `VaultNoteMeta`. An unchanged note skips the hash check. |
| `GET /workspaces/{ws}/vault/vaults/{id}/reviews/disagreements` | No query | Group open disagreements by document. Each group has `path`, `title`, `open_count` and `items` with reviewers, summary, source and optional section. |
| `POST /workspaces/{ws}/vault/vaults/{id}/note/retry-section` | **Editor**. `path`, `heading`, `replacement_body`, `if_hash?`, `section_index?` | Save the selected section text. Returns `path`, `heading`, `hash`, `untouched_sections` and `section_replaced`. Ambiguous or inconsistent selectors give 400. A missing section or out-of-range index gives 404. |
| `POST /workspaces/{ws}/vault/vaults/{id}/decisions/supersede` | **Editor**. `archived_path`, `replacement_path`, `reason?`, `if_hash?` for the archived note | Mark the old note superseded and add the reverse reference to the replacement. Returns both paths, `archived_hash`, `replacement_hash` and `replacement_exists`. Both notes must exist. |
| `GET /workspaces/{ws}/vault/vaults/{id}/runbooks/duplicates` | No query | Suggest shared sections. Each suggestion includes `fingerprint`, `heading`, `occurrences`, `suggested_shared_path`, `suggested_embed`, `saved_lines` and `preview`. Creates no files. |
| `POST /workspaces/{ws}/vault/vaults/{id}/incidents/link-runbook` | **Editor**. `incident_path`, `runbook_path`, `step_heading`, `incident_id?`, `summary?` | Write incident metadata then the runbook reference. Returns `VaultRunbookStepIncident`. Empty heading gives 400. A missing step still saves the link with `step_exists: false` and `missing_target`. |
| `GET /workspaces/{ws}/vault/vaults/{id}/runbooks/incidents` | `path` of the runbook | Recheck current headings. Returns an array of `incident_path`, `incident_id`, `runbook_path`, `step_heading`, `summary`, `step_exists` and optional `missing_target`. |
| `POST /workspaces/{ws}/vault/vaults/{id}/export/validate-assets` | `paths` (note array) | Returns `export_ready`, `checked_notes`, `resolved_assets` and `broken_assets`. Missing source notes and broken links appear as findings with `source_path`, `line`, `raw_link` and `error`. |
| `POST /workspaces/{ws}/vault/vaults/{id}/export/offline-bundle` | `paths` (nonempty note array), `include_linked_depth?` (1, maximum 3), `title?` | Returns `title`, `generated_at`, `documents`, `missing_targets`, `asset_validation`, `markdown` and `printable_html` inline. Zero depth limits inclusion to selected notes. Empty selection gives 400. |
| `POST /workspaces/{ws}/vault/vaults/{id}/coverage/packages` | `repo_root` | Compare package files with documentation sources. Returns `repo_root`, `overall_coverage_pct` and `packages` with file counts, coverage, linked notes, verification counts and undocumented files. Missing directory gives 404. |
| `POST /workspaces/{ws}/vault/vaults/{id}/scan/classify-files` | `repo_root`, `paths` (repository-relative files) | One result per path with `outcome`, `reason` and optional `language` and `symbols`. Parsed files return `parsed_with_symbols` or `parsed_no_symbols`. An unrecognized extension gives `unsupported_parser`. A supported file that cannot be read as UTF-8 gives `read_failed`. Missing directory gives 404. |
| `GET /workspaces/{ws}/vault/vaults/{id}/scan/explain` | `path` relative to the vault | Returns `path`, `excluded`, `metadata_only`, `rule_code`, `explanation` and `remediation` for the scan decision. |

## Search and graph filters

Knowledge search requests `vault`, `memory` and `design` by default. Vault and memory use Product View. Design also requires Design View. A restricted source contributes its name to `restricted_sources` and no hits. The vault filter applies to vault results. Current results rank ahead of superseded results. Each hit includes `source`, `uri`, `id`, `title`, `snippet`, `status`, `updated_at` and `score`, with optional vault and supersession references.

Scoped search accepts `human_verified`, `machine_verified`, `changed_since_verified`, `stale` and `unverified`. Use `verified` for either human or machine verification. Graph relationships are `wiki`, `md`, `embed`, `supersedes`, `incident`, `source` and `tag`.

Existing search index status responses may include `serving_previous_complete`, `active_index_at` (RFC3339), `active_index_age_secs` and numeric `generation`. While `serving_previous_complete` is true, searches still use the previous complete index. `indexed` measures progress on the replacement index.

## Move impact

For a move preview, supply the original and proposed paths as `from` and `to`. After a move and rescan, send the same paths. If the old path is gone and the new one is indexed, Otto compares the current graph with a saved pre-scan graph or reconstructs the original paths. An explicit `previous_snapshot` always selects comparison with the current graph. Its `nodes` array contains note paths and its `edges` array contains pairs of source and destination paths. Only a simulation uses `rewrite_links`.

## Section selection

To retry one section, send a unique `heading` or its full path, such as `Endpoint B > Response`. For repeated paths, use a one-based occurrence suffix such as `API > Response#2`. Alternatively, send a zero-based `section_index` across all headings in document order. With an index, send `heading` as an empty string or the matching title or full path without an occurrence suffix. An empty heading without an index gives 400.

## Bulk write example

Set `base_hash` to the original SHA-256 for an existing note or an empty string for an expected new note. Identical content returns `unchanged`. Otherwise, Otto derives a missing or empty hash from `base_content` when supplied. A nonempty hash that disagrees with the supplied base text gives 400.

If disk content changed, Otto uses `base_content` or attempts to recover the base from history. Independent sections can merge. Overlap or a missing base queues a conflict and leaves the disk version in place. This includes an existing note with different content when both base fields are omitted. Use `outcomes[].conflict_id` to fetch both versions.

A client creating `checkout.md` sends this body.

```json
{
  "writes": [
    { "path": "checkout.md", "base_hash": "", "content": "# Checkout\n" }
  ]
}
```

When the note was absent, the response reports one applied write.

```json
{
  "applied": 1,
  "merged": 0,
  "conflicts": 0,
  "unchanged": 0,
  "outcomes": [
    {
      "path": "checkout.md",
      "status": "applied",
      "disk_hash": "b28230f39814ac1e31bb9f15a97dfb0d7d7a22baf3c3541f09598df0cc46df66",
      "incoming_hash": "b28230f39814ac1e31bb9f15a97dfb0d7d7a22baf3c3541f09598df0cc46df66"
    }
  ]
}
```

Bulk writes, superseding decisions and linking incidents save notes sequentially. A later failure can leave earlier writes in place. Recheck the affected files before retrying.

## API diff example

This request compares inline Markdown tables under the same heading.

```json
{
  "before_content": "## Order Response\n| Field | Type | Required |\n|---|---|---|\n| order_id | string | yes |\n",
  "after_content": "## Order Response\n| Field | Type | Required |\n|---|---|---|\n| order_id | uuid | yes |\n"
}
```

The field type changed, so the result reports one breaking change.

```json
{
  "breaking_count": 1,
  "non_breaking_count": 0,
  "changes": [
    {
      "scope": "Order Response",
      "field": "order_id",
      "kind": "type_changed",
      "breaking": true,
      "before_type": "string",
      "after_type": "uuid",
      "before_required": true,
      "after_required": true
    }
  ]
}
```
