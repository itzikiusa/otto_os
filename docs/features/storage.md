# Storage

Open **Settings → Storage** as a root administrator. The page shows how much
of the Mac's disk Otto uses, split into categories, and offers a clean-up for
the categories where deleting old data is safe.

## What you see

Sizes are measured when you open the page (and when you press **Refresh**);
nothing measures in the background, at start-up or for another page. The
daemon reads three things off its request thread and keeps the result until
the next refresh or clean-up:

- **State database** (`otto.db`): bytes per table from SQLite's `dbstat`, with
  each table's indexes counted with it. The heading shows the file size and how
  much of it is free pages (given back by compaction, see
  [Backup, restore, and Git snapshots](./backup-restore.md)).
- **Usage data** (the embedded ClickHouse store): bytes per table from
  `system.parts`. Opening the page leaves a sleeping store alone. Refresh wakes it once. When the store is not installed or not answering, the page
  says so and counts its folder under "Usage store files".
- **Files**: every entry of Otto's data folder, sized by the space it takes on
  disk. Symlinks are counted as links, never followed.

| Group | Categories |
|---|---|
| State database | Code reviews, Thread Flows, Run history, Self-improvement, Vault index, Memories, Activity trail, Audit & event logs, CI/CD build history, Other tables |
| Usage data | Usage history, Kubernetes monitoring, Telemetry, Usage store files |
| Files | Database snapshots, Caches, Logs, Toolchains & SDKs, Tools & binaries, Design assets, Provider accounts, Updates, CI/CD deploy repositories, CI/CD build logs, CI/CD saved answers, Other files |

Every table and folder is counted once. What no category claims lands in the
group's "other" category, whose details list its largest pieces.

**Refresh** compares categories with the previous successful measurement in this session. Incomplete usage breakdowns have no growth estimate. Open **Vault index** to identify derived search data that can be rebuilt from source while idle.

## Cleaning up

Open a category with a clean-up, pick **Clean up older than** (7 days to a
year) and press **Preview**. The preview lists exactly what would go — rows per
table, ClickHouse partitions, folders and files, with their sizes — and comes
from the same selection the delete runs. **Delete…** asks once more and then
removes what the selection finds.

| Category | What "older than N days" removes |
|---|---|
| Code reviews | Finished reviews before the window can be deleted with their retry data, comments and proof packs only if no finding or review observation points at them. Running and linked reviews keep their evidence. |
| Thread Flows | Completed, failed and cancelled runs that finished before the window and whose worktree is already gone, with all their rows and their evidence folder. |
| Usage history | Whole months of usage events and machine metrics. The daily totals the dashboards read stay. |
| Kubernetes monitoring | Whole partitions of monitoring samples. Each cluster's own retention (its monitoring settings) keeps working too. |
| Telemetry | Whole days of Otto's own performance data. |
| Database snapshots | Copies of `otto.db` taken before upgrades. |
| Caches | Build outputs, downloads and scratch folders. |
| Logs | Log files not written to within the window. |
| CI/CD deploy repositories | The Environments tab's git copy of a deploy repository not fetched into within the window (fetched again on the next read; a fetch in progress finishes first). |
| CI/CD build logs | A Jenkins console (and its parsed outline) in `<data_dir>/jenkins-logs`, per controller folder, with no build fetched within the window (read from Jenkins again when next opened, also when it was held in memory). |
| CI/CD saved answers | What the CI/CD pages read from Jenkins, kept so a page opened before shows at once (`<data_dir>/jenkins-kept`, one folder per controller identity, capped at 256 MB and 14 days): an identity with nothing read within the window (read from Jenkins again when next opened). |

A ClickHouse partition goes only when its newest row is older than the window;
a folder or file only when nothing inside it changed within the window. After
rows are deleted from `otto.db`, the space is given back with the existing
compaction: at once when the file was compacted before, otherwise at the next
daemon start (the "Compact at next restart" option of Database storage).

Every other category is shown for its size only. Otto never deletes
repositories, workspaces, vault notes, connections, secrets or live sessions
from this page.

Expand **Vault index** to identify rebuildable search data, including current and legacy Vault FTS tables and code symbol, node and edge indexes. Rescan when idle and keep your original notes.

The preview separates potential disk recovery from reusable SQLite pages. **Database storage** in Backup & Restore estimates space to budget for a temporary copy. Previews show the oldest known surviving date and explain protected review and flow evidence by owner and release condition.

**Export cleanup audit** saves dates and counts for the latest 500 cleanup events without usernames, paths or network addresses. See [recovery and storage response fields](../contracts/storage-recovery.md).

### Automatic clean-up

Each category with a clean-up has **Automatic clean-up**: Off (the default for
every category) or "Keep N days". Switching it on asks first. The daemon then
runs the same clean-up once an hour, together with its other data retention.
Use **Forecast cleanup** to preview a saved rule without deleting anything. For Kubernetes monitoring this is the retention of all samples across clusters.

## API

`GET /admin/storage`, `POST /admin/storage/{id}/clean` and
`PUT /admin/storage/{id}/retention` — see "Storage" in
[the API contract](../contracts/api.md). Clean-ups, manual and
automatic (`detail.automatic`, no user), are audited as `storage.clean`,
retention changes as `storage.retention`.

## For developers: adding a category

Categories are one registry, `CATEGORIES` in
`crates/otto-storage/src/lib.rs` (the `/admin/storage*` handlers are
`crates/otto-server/src/storage.rs`; the host glue is `StorageCtx`). A cache in a folder of the data dir
needs one entry:

```rust
Category {
    id: "jenkins-logs",
    label: "Jenkins logs",
    group: "files",
    hint: "Console logs of finished builds, fetched again when opened.",
    sources: &[Source::Paths(&["jenkins/logs"])],
    clean: Clean::OldEntries,
},
```

The registry test fails when two categories claim the same path.

## Troubleshooting

- **"The usage store is not running."** ClickHouse is not installed or failed
  to start; its tables cannot be listed, so Usage history, Kubernetes
  monitoring and Telemetry show 0 and the folder is counted under "Usage store
  files".
- **The database file did not shrink.** On a database that was never
  compacted, the space comes back at the next daemon start. See Database
  storage under Backup & restore.
- **A flow run stays after a clean-up.** Its worktree is still on disk; the
  flows remove worktrees through git at the next start, after which the run can
  be cleaned.
