# Backup, restore, and Git snapshots

Open **Settings → Backup & Restore** as a root administrator. The page offers
three different ways to move data: an Otto data archive, portable Git snapshots,
and connection exports for other applications. The older settings transfer
controls remain available below them.

## Otto data archive

**Download data archive** creates a format-2 JSON archive of saved Otto records
and managed files. It includes workflow definitions/versions, scheduled tasks,
connection profiles, MCP profiles (and the default), API collections/requests/environments/automations, saved
session/history records, and other supported persisted feature data. Managed
Canvas/Product assets and registered Vault documents travel with it.

The download reports record/file counts, exclusions, and reconnect requirements.
Stored credentials, authentication sessions, and active authorization bindings
are excluded. Live processes, PTYs, repository working trees, external database
contents, external provider transcript directories, and disposable indexes are
not copied. Documents and historical text can contain private information; keep
the archive private even though stored credentials are filtered.

The database records share one SQLite snapshot. Files are read and verified
individually; the archive is not a filesystem-wide snapshot of simultaneous
external edits. An unreadable/missing registered root, unsupported special file,
or size overflow fails explicitly instead of silently returning a complete-looking
partial archive. Individual files are limited to 64 MiB and encoded archives to
256 MiB. A known older format-2 schema must pass a rehearsal against the installed database schema.

**Estimate size** checks managed file metadata, highlights files over 64 MiB and flags document paths that may contain private history. The document check treats uppercase and lowercase extensions alike. If a file exceeds the limit, **Other download options** opens automatically. **Download records only** omits all managed files. Keep a separate copy of your originals.

Under **Other download options**, choose **Download in parts** for individual files up to 8 MiB and an ordered manifest. Keep the manifest and all the matching files together. To save an incremental backup, select your previous manifest with its parts first. Once verified, it becomes the base for **Save changes since…** until you leave the page. Keep the base. A later restore needs both sets of parts. Select the base first, then select the newer manifest with the new parts. Missing or damaged files stop verification before preview.

### Restore

1. Choose a data archive.
2. Open **Restore options** to map saved paths between Mac home folders, or recover selected documents under new names in `library/Recovered`. Document recovery excludes all other records and files.
3. **Rehearse offline** reconstructs into a fresh temporary database and folder. Check the reported references, file read-back, missing credentials and disabled schedules. Rehearsal issues no approval token.
4. Choose **Keep existing; restore only new items**, or stop on any conflict.
5. Select **Preview restore**. Review included records, conflicting items,
   exclusions, and reconnect requirements.
6. Confirm that you reviewed the preview, then select **Restore new items**.

Existing records and files are preserved. This is an additive restore, so it is
suitable for recovering missing data or moving it to a new installation; it does
not overwrite an existing workflow with an older version. Preview tokens bind
apply to the reviewed archive and relevant target conflicts. Changes that affect
the preview require another preview.

The preview follows database relationships to group records by workspace and compares matching record names, dates and status fields. Changing the selection clears approval. The after-restore checklist groups follow-up by feature. The Keychain check verifies local presence for [supported accounts](../contracts/storage-recovery.md). Check other accounts and external access manually. No schedule starts during verification.

Imported automatic activity stays inactive. Reconnect accounts and connection
credentials, review paths, and explicitly enable schedules/services you want to
run. Imported users cannot authenticate until configured. Vault files relocate
under Otto's managed restore area and their derived index is rebuilt. Owned
Canvas/Product files use the normal feature asset layout.

## Git snapshots

Choose an **existing local repository** with Browse, then **Check repository**.
The shared picker offers navigation, Favorites, and Recents. Configure a remote
through Git if you want remote synchronization; Otto does not create or publish
a remote implicitly.

**Preview snapshot** shows the managed files that will change. **Write snapshot**
writes portable configuration and documents under `.otto-sync/`. Each configuration
area has a readable JSON file and managed documents keep separate files. Stored
credentials, active authorization grants, and runtime history are excluded from
the portable profile. Review document content before pushing it to a remote.

Enter a commit message and choose **Commit snapshot** when ready. The commit
contains only the snapshot files and preserves unrelated staged work. Repeated
exports of unchanged data are stable; capture timestamps do not manufacture diffs.
Local edits to managed files are detected before replacement. Files unrelated to
the manifest remain untouched.

Remote actions are separate:

- **Fetch** refreshes remote references.
- **Pull fast-forward** requires a clean repository and refuses diverged history.
- **Push current branch** sends the entire current branch history to the selected configured remote without force, including other commits in the repository.

None of these operations imports changes into Otto automatically. **Preview Git
restore** verifies the snapshot and uses the same additive restore rules as an
archive: missing items can be imported, and existing items remain unchanged.
A repository with updated versions of existing Otto records therefore reports
those records as conflicts instead of overwriting them.

Snapshot publication writes the manifest last but is not one atomic filesystem
operation across all files. If interrupted, inspect the uncommitted Git changes
before retrying; the source Otto data is unaffected by export/sync.

## Connection exports

Choose **All workspaces** or selected workspaces, then an export format. JSON
and CSV cover all connection kinds. Selected workspaces also include global connections. Application-specific formats include only
the connection kinds supported by that application; the result lists skipped
connections and import instructions.

Passwords are excluded by default. **Include saved passwords and credentials**
explicitly requests readable credentials for the prepared export. Download its
files individually, then clear the prepared export if you no longer need it.
Prepared contents are not persisted in browser storage. Keep credential-bearing
files private and out of Git.

| Destination | Export |
|---|---|
| General-purpose transfer | JSON or CSV |
| MySQL Workbench | Connection XML; optional separate credentials file |
| DBeaver, MySQL | Custom connection CSV |
| DBeaver, MongoDB | Custom connection CSV |
| NoSQLBooster 9+ | MongoDB URI list |
| RedisInsight | Native connection JSON |

Native import instructions and unsupported-option warnings appear with the
prepared export. Workbench stores passwords outside its connection XML, so its
password option generates a separate credential file. See the connection guide
for format details and source documentation: [Connection exports](connections-ssh-sftp.md#exporting-connections-to-another-tool).

## Older settings backups

**Export settings** contains daemon settings only. **Download settings backup**
adds workspace names/count, daemon version, migration level, and timestamp to
those settings. Its format-1 manifest does not contain workflows, tasks,
connections, or workspace records. **Restore settings** merges settings and
reloads the relevant provider configuration; it is separate from data restore.

## Data retention

The audit/event tables (plus notifications and room messages) are append-only and used to grow for the life of an
install (one real `otto.db` reached 514 MB). The daemon prunes them **hourly**
(first pass at startup):

| Table | Kept |
|---|---|
| `work_events` (Mission Control item history) | every row younger than **30 days**, AND each *active* item's newest **500** events regardless of age — a row of an active item is deleted only when it is both older than the window and outside its newest 500. An item with no event for **90 days** (`work_events_idle_days`) is idle: its rows older than the window are deleted like any other table's (the item itself stays) |
| `mcp_tool_calls` (first-party MCP tool ledger) | **90 days** |
| `mcp_call_log` (MCP control-plane call log) | **90 days** |
| `audit_log` (security audit trail) | **90 days** |
| `review_agent_prompts` + `review_diffs` (per-agent review retry data) | **14 days** after the artifact was written, and only for a finished review (`done` / `error` / `cancelled`, or the review row is gone). A running review keeps them. A review linked to a finding or observation keeps all retry evidence. Other expired retries fall back to "prompt unavailable" |
| `notifications` (notification center) | read notices **30 days**, unread notices **90 days**, and never more than the newest **5 000** rows overall |
| `agent_room_messages` (Agent rooms) — **off by default** (`room_messages_keep_per_room: 0` = keep every message). Opt in with a per-room cap, floored at 500 | When enabled: each room keeps its newest N messages; over-cap rooms are found from the stored `agent_rooms.message_count` (no hourly count over every message), and the count is recomputed after a trim |
| Run history (`run_history_days`) — **off by default** (`0` = keep forever). Opt in by setting a window; values are floored at 14 days | When enabled: `otto_runs` + `otto_run_events` (Run with Otto): terminal runs (`completed` / `failed` / `rejected` / `cancelled`) last updated before the window, unless a Proof Pack is attached. `swarm_runs`: terminal runs (`done` / `error` / `stopped`) finished before the window — first added to the swarm's `pruned_runs` / `pruned_cost_usd` rollup (migration `0161`), so `max_total_runs` / `max_cost_usd` budgets still count them. `swarm_messages`: older than the window. `goal_loop_iterations`: every iteration but the last of a loop that finished (terminal) before the window. Live runs and loops are never touched |

Rows younger than their window are never touched. The policy lives in the
`data_retention` setting and is re-read every pass. **Run history** has a
control in the UI: **Settings → Backup & restore → Database storage → Run
history** (root only) offers *Keep forever* (the default) or a window of 14–365
days; choosing a window asks first and lists what will be pruned. Everything
else is set through the API with `PUT /settings` (root), whose body is a map of
setting keys:

```json
{"data_retention": {"enabled": true, "work_events_days": 30, "work_events_keep_per_item": 500,
                    "work_events_idle_days": 90, "mcp_audit_days": 90, "audit_log_days": 90,
                    "review_retry_days": 14, "notifications_read_days": 30,
                    "notifications_unread_days": 90, "notifications_max_rows": 5000,
                    "room_messages_keep_per_room": 0, "run_history_days": 0}}
```

`POST /settings/import` works too, but its body wraps the map in `settings`:
`{"settings": {"data_retention": {…}}}` (the bare map above is a 422 there).
Either way the stored `data_retention` object is **replaced** by the one you
send, and a field you leave out falls back to its default (not to the value
stored before), so send every field you have customised. With nothing else
customised, `{"data_retention": {"run_history_days": 30}}` is enough to opt in.
The Settings control does this for you: it writes the stored object back with
only `run_history_days` changed.

`enabled: false` turns the job off. Floors a setting can't go below: 7 days
(30 for `audit_log`, 3 for `review_retry_days`), 50 events per item, and `work_events_idle_days` never
below `work_events_days`; `notifications_unread_days` never below
`notifications_read_days`, and at least 500 for `notifications_max_rows`.
`room_messages_keep_per_room` is opt-in: `0` (the default) keeps every room
message; a positive cap is floored at 500. `run_history_days` is opt-in: `0` (the default)
or a negative value keeps run history forever; any positive value is floored at
14 days. Deletes run in 1 000-row batches, each a bounded
range on an index, with a 25 ms pause between batches so the SQLite writer is
never held for long; the candidate items are found by reads on the read-only
pool (index `idx_work_events_ts`, migration `0144`). Freed pages are reused,
so the file stops growing; it only shrinks after a compaction (below).

Other retention passes:

- **Expired sign-ins** (hourly): login, API and impersonation credentials
  more than 7 days past `expires_at` are deleted (share links keep their own
  window). The auth cache drops each deleted token.
- **Workflow runs** (daily, first pass at startup): per workflow, the newest
  200 finished runs and every run younger than 30 days are kept. A run that is
  pending, running or waiting for approval, or that a Proof Pack or a
  scheduled-task run references, is never deleted. Each pruned run's
  checkpoints and `workflow-context/<run_id>/` folder go with it. Deletes run
  in 100-row transactions.
- **Orphaned workflow-context folders** (daily, first pass 10 minutes after
  start; `crates/ottod/src/context_sweep.rs`): a `workflow-context/<run_id>/`
  folder whose run row is gone (the workflow was deleted, a manual cleanup, a
  delete that failed) is removed once it has been untouched for
  `workflow_context_orphan_days` (default **30**, floored at 7, `0` = off).
  Only real directories named like a run id directly under `workflow-context/`
  qualify, never a symlink; the run is looked up in the database first and a
  query error ends the pass with nothing removed. At most 100 folders per pass,
  logged with counts.
- **Orphaned skill bundles** (same daily pass;
  `crates/ottod/src/context_sweep/bundles.rs`). Every agent launch writes a
  bundle for its working directory under
  `~/.otto/context/<provider>/<encoded cwd>/` (context file plus a copy of
  every active skill, about 2 MB), and each one names its real directory in a
  `.otto-cwd` marker, rewritten on every launch and resume. A pass deletes
  exactly these, and nothing else:
  - a bundle whose marker names an absolute directory that no longer exists
    (only a "not found" answer counts; any other error keeps it) and that
    nothing touched (the folder or a file directly in it) for
    `context_bundle_orphan_days` (default **7**, `0` = off);
  - a bundle **without** a marker (made before markers existed) only when it
    is untouched for 30 days (or the setting, if longer), its folder name is a
    workflow worktree's (`<encoded data dir>/workflow-runs-<run id>-…`) and
    that run's `workflow-runs/<run id>/` folder is gone. Your own repositories'
    unmarked bundles are never removed; they get a marker on their next launch.

  In both cases a bundle whose private Codex home (`codex-home/`) holds
  anything real that Otto did not write there (only `skills/` is Otto's; the
  rest are links into `~/.codex`) is **kept**: Codex saves what it creates
  later — a `sessions/` folder, `session_index.jsonl` — inside it, and for a
  first Codex run through Otto that is the only copy of the history. The log
  line counts them as "kept: holds agent history". The other providers'
  bundles hold no home of their own.

  Only real directories directly under `claude/`, `codex/`, `agy/`, `grok/`
  and `opencode/` are looked at (never a symlink, never `review-skills/` or
  `vault-docs-skills/`); the codex bundle's links into `~/.codex` are unlinked,
  never followed. At most 100 bundles per pass, logged with counts. Never in
  an isolated E2E daemon.

Both sweeps also stop when `data_retention.enabled` is `false`. Set either
grace with `PUT /settings` (root), e.g.
`{"workflow_context_orphan_days": 0, "context_bundle_orphan_days": 14}`.

**Busy machine.** The hourly pass (retention deletes, expired sign-ins and the
database maintenance below) first checks the admission gate's load and memory
thresholds (agent-sessions.md, "Machine resources"). While the machine is over
them the pass waits and looks again every 5 minutes; after 6 hours of waiting
it runs anyway. On 2026-11-12 the pass ran during an overnight overload and a
single retention delete took 29 s. Nothing is deferred while
`agent_admission_enabled` is `false`.

### Database maintenance

Every hour the daemon runs `PRAGMA optimize` (planner statistics) and a
`wal_checkpoint(TRUNCATE)` (PASSIVE when a reader still needs the log); the
WAL is capped at 64 MiB (`journal_size_limit`). **Settings → Backup & restore
→ Database storage** (root) shows the file size and reclaimable free space,
and offers two ways to run the one-time conversion to
`auto_vacuum=INCREMENTAL`; nothing is deleted either way:

- **Compact at next restart…** (recommended for a large file) — at the next
  daemon start, before anything opens the database, Otto writes a compacted
  copy (`VACUUM INTO`), checks it (`quick_check`, same schema, same row count
  in every table) and swaps it in. No write ever waits; that start takes about
  the shown estimate longer (≈ live data ÷ 150 MB/s — a few seconds for a
  600 MB file). The old file is kept as `otto.db.precompact` until the new one
  has opened and migrated; if that start fails, the next one restores the old
  file and does not retry on its own. **Cancel scheduled compaction** withdraws
  it (and opts out of the automatic run below).
- **Compact now…** — an in-place `VACUUM` on the running daemon. It blocks
  database writes while it runs, so it asks first.

The offline compaction also runs on its own at start when the file was never
converted and more than 20 % and 64 MiB of it are free pages (live data up to
4 GiB); the card then says "Scheduled for the next restart". A running daemon
only compacts a small file (≤ 128 MiB live) by itself, while no session is
live. After the conversion the hourly pass returns up to 4 000 free pages per
hour (`incremental_vacuum`). Each start logs one line with its phases —
`boot: ready in N ms (db_compact=… db_open=… maintenance=… modules=… restore=…
recovery=…)` — and plugin sidecars plus the launchd-job and run-worktree
sweeps start after the listener is serving.

The per-session activity trail (`agent_trail`, newest 1 000 rows per session)
is pruned by a separate hourly pass. After the first pass at startup it only
looks at sessions that received trail rows since the previous pass
(`idx_agent_trail_ts`), and it deletes each session's excess in 500-row index
ranges instead of re-ranking the whole table per chunk.

Separately, `mcp_tool_calls.args_json` and `mcp_call_log.args_redacted_json`
are shaped at insert: any string value over 1 024 characters is stored as its
first and last 512 characters around `…[truncated: N chars, sha256 H]…`, so a
padded payload's tail (say, a `DROP` after a kilobyte of comments) stays
visible and the full value stays verifiable by hash. The whole document is
capped at 16 KiB; past that the row holds
`{"_otto_truncated":true,"bytes":N,"sha256":H,"head":…,"tail":…}`. The JSON
always stays valid. The ledger records that a tool was called and with what
arguments' shape — not whole note or file bodies.
Migration `0142` also removes duplicate `artifact_added` work events left by an
older reconcile bug (keeping the earliest per item, actor and payload).

Implementation: `crates/otto-state/src/retention.rs` (policy + prune),
`crates/otto-state/src/mcp_audit.rs` (`cap_args_json`), the hourly task in
`crates/otto-server/src/boot/tasks.rs` (`spawn_data_retention`).

The archive engine lives in `crates/otto-storage/src/archive.rs` and `archive/{files,recovery}.rs`. The daemon owns publication and service refresh in `crates/otto-server/src/state_archive.rs`. See [recovery options](../contracts/storage-recovery.md).
The authoritative HTTP shapes are in [API contracts](../contracts/api.md).
The [archive inventory](state-archive.md) describes included tables and file roots.
