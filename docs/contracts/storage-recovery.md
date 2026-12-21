# Archive recovery and storage previews

All paths are relative to `/api/v1` and require root. This extends the [state archive and storage contracts](api.md). Existing full JSON downloads and preview-confirm restores remain valid.

## Export and verification

`GET /state/archive?mode=full` (default) returns format-2 JSON. The daemon serializes each managed file to an unnamed private file, validates total size, then streams the response with a content length. The temporary file closes on disconnect. `mode=records` omits file assets and records the exclusion. `mode=estimate` returns the following inventory. The server reads and sanitizes the saved records but only stats managed files. Optional Design Hall content is counted by reference and excluded from estimated bytes.

```json
{
  "files": 1,
  "estimated_bytes": 93000000,
  "oversized": [["data-library/history.log", 69000000]],
  "sensitive_count": 1,
  "sensitive_documents": ["data-library/history.log"],
  "referenced_design_blobs": 0
}
```

Sensitive paths are heuristics by document type and managed root, capped at 100 display items. Oversized paths include bytes. An unreadable root or special file fails the request. A changed managed file invalidates the export.

The UI also supports a multipart representation of the same JSON stream. A `.manifest.json` contains `{otto_parts:1,parts:[{hash,size}],digest,base?}`. Each `<hash>.ottopart` is at most 8 MiB, named by its lower-case SHA-256. The manifest digest is the SHA-256 of the ordered UTF-8 lines `hash/size` joined by LF without a trailing LF. An incremental manifest names the previous manifest digest as `base` and can omit blocks already verified there. Verify each block before reassembly. These checks catch accidental corruption. They cannot establish who created an archive. The encoded 256 MiB and decoded 64 MiB per-file limits still apply.

## Preview

Preview and restore requests use `application/json`. After access checks, the daemon streams at most 257 MiB including the 1 MiB request envelope to an unnamed private file and parses the complete request off the async runtime. An interrupted upload never reaches the restore transaction. The decoded archive remains bounded to 256 MiB.

`POST /state/archive/preview` accepts one of the following requests.

- `{archive,conflicts}` returns the restore preview including `dependencies: [{child,parent,keys:[[childColumn,parentColumn]]}]` from installed SQLite foreign keys between included tables. A composite foreign key has multiple pairs. Up to the first 100 conflicts can include `differences: [{field,local,incoming}]` for safe metadata on a matching single text id. File contents and arbitrary configuration fields are excluded. Missing foreign keys block restore. Up to 30 failures identify child and parent tables and, for ordinary ID references, the child and missing parent IDs. This includes non-secret fields such as `created_by` that reference an `id` column. A known older schema must first reconstruct in isolation against the installed schema. Future schemas, unknown migrations, missing required values and unsupported columns fail closed. A preview token binds the current schema as well as the selected archive, policy and conflict outcomes.
- `{archive,rehearse:true}` returns `{source_schema,target_schema,inserted,skipped,verified_files,disabled_schedules,reconnect,missing_blobs}`. This operation uses a newly migrated in-memory database and a private temporary directory. It verifies foreign keys and file contents, reports missing design blob references, starts no services and issues no preview token. The daemon appends a normal audit event.
- `{check_bindings:["connections/<id>","git_accounts/<id>"]}` also requires a human credential. It accepts up to 100 identifiers in the form `table/id` for connections, Git or issue accounts, AWS accounts, web logins, Jenkins controllers, Argo CD connections, security authentication profiles and MCP servers. It resolves references from the local database and returns the subset with non-empty local Keychain values. It never returns secrets or references, connects to providers or enables schedules. The checklist checks direct credential notices automatically on request. MCP environment and header review notices remain manually checkable, even when a direct reference for the same server is present.

Selecting document copies or remapping path fields produces a distinct archive for preview and restore. Copies use the managed `data-library` root under `Recovered/` and contain no saved rows. No apply occurs until the user explicitly accepts the new preview.

## Retention

`GET /admin/storage` can include `measurement_note` on a category when SQLite table sizes or filesystem entries are unreadable. Check `usage_store_note` for ClickHouse. A missing data directory only affects categories measured from files. Independent table measurements remain available. A partial measurement is excluded from comparisons.

Review cleanup retains retry inputs, comments and proof packs for active reviews and those referenced by a finding or recorded occurrence. The selector applies to hourly and manual retention.

`POST /admin/storage/{id}/clean` with `dry_run:true` adds `survivors:{oldest:string|null,exceptions_total:number,exceptions:[{id,owner,reason,until}]}`. The oldest date is a review creation date, a flow completion/update date, a retained entry's latest modification, or the oldest known surviving partition date. A null date indicates no known survivor. The oldest 100 review/flow holds are listed. Expiry is a condition on the run or its linked evidence. Apply responses leave the preview-only summary empty.

The saved-policy forecast uses the same dry run and the category's current retention days. The cleanup audit export uses the latest 500 `storage.clean` events from `GET /audit-log`. The output contains `{total,events:[{date,category,automatic,retention_days,groups,count,bytes}]}`. Count sums reported rows and files. Older events can have null counts. No actor identifiers, IPs, paths or original details are exported.
