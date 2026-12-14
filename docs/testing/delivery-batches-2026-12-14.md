# Protecting the shared checkout

> This is a historical planning snapshot. See the [0.8.0-rc.1 review](../reviews/0.8.0-rc.1/README.md) for the candidate scope, UI evidence and remaining verification. Earlier batch boundaries and counts have been superseded by one release PR. References to local review packets describe the original audit. Those temporary files are outside the repository.

The BASE5 inventory compares the main working directory with
`cb9336cd21960723b055eb3d7e1d5422f8b58986`. The 136 paths in the
starting inventory are **excluded from all proposed batches**.
A matching digest identifies earlier work. A different digest identifies a
file containing overlapping changes. Neither establishes who wrote a line.
Source areas below are proposed reviewers.

## Review boundary on 14 December

The current snapshot covers the shared `main` checkout. Its HEAD matches
`v0.7.25`. The earlier approval for that version does not authorize a new
branch, pull request, merge, signature, tag, publication or rollout.
All proposed batches are **review only**. There is no selected release set.
No files were staged.

| Measure | Earlier review | Reconciled review |
| --- | ---: | ---: |
| Changed paths | 743 | 919 |
| Untracked paths included above | 358 | 458 |
| Earlier local paths still matching their starting content | 77 | 65 |
| Earlier local paths with overlapping changes | 59 | 71 |
| Paths proposed for review | 607 | 783 |
| Review groups | 64 | 86 |
| Largest group | 18 | 18 |

Of the earlier 743 paths, 586 retained their digest and 157 changed.
All 176 additional paths are present in the review inventory. No earlier
path disappeared. The following 12 starting paths first showed an overlap
after the earlier review. Their owners need the original content to
separate edits.

- `docs/testing/security-mixed-evidence.md`
- `ui/e2e/desktop-home.spec.ts`
- `ui/scripts/compare-review-reports.mjs`
- `ui/src/modules/ide/security/SecurityResults.svelte`
- `ui/src/modules/ide/security/SecurityScanScopePicker.svelte`
- `ui/src/modules/ide/security/compareReports.d.mts`
- `ui/src/modules/ide/security/compareReports.mjs`
- `ui/src/modules/ide/security/projectSecurityData.ts`
- `ui/src/modules/ide/security/securityReportExport.ts`
- `ui/unit/compareReviewReports.test.ts`
- `ui/unit/ideSecurityReview.test.ts`
- `ui/unit/ideSecurityUi.test.ts`

The review includes 61 daemon paths, 8 native paths, 6 migrations,
10 API mirrors, 439 UI paths, 148 test paths, 169 browser test paths,
46 guides, 13 fixtures and 19 tooling paths. These totals include the
protected paths. A newer edit invalidates the corresponding snapshot.

The expanded review covers Home and Threads reloads, CI fixtures, Jenkins
receipts, Jira drafts, connection preview return, idle work, test fixture
ownership, updated Help chapters and saved report history and source
metadata. The `report-status` group includes the policy ownership guide.
The `report-return` group pairs Back and Forward navigation with its saved
state and tests. Review the picker’s keyboard selection and delayed layout
changes together in `folders-ui` and `ide`.

The compatibility exchange used the schema through 0293. The
0294 migration has a separate three-test check. Repeat the exchange with
the complete schema before relying on rollback.

## Read the inventory

Use the local evidence directory `run/base5-final/verified/`. Compare with
`run/base45-more/verified/` using the recorded full path and digest. Group
names have changed because the new inventory groups by feature and
dependencies. Related changes may still share one physical file.

| Evidence | Use |
| --- | --- |
| `manifest.json` | Check the snapshot time, commit, counts by layer and number of proposed review batches. |
| `all.csv` | Find a relative path, original Git status, owner area, layer and SHA-256. |
| `protected.csv` | Inspect earlier local edits separately. `unchanged-start` still matched the starting digest. `overlap` needs the original content and a hunk review. |
| `batches.csv` | Look up each proposed batch, dependencies, initial check and recovery procedure. |
| `batches/<batch>.csv` | Check exactly which paths and digests belong to one review. |
| `delta.csv` | Compare added and modified paths with the earlier 743-path review. |
| `entry-delta.csv` | Identify concurrent changes since the start of this reconciliation, including this note. |
| `new-overlap.csv` | Find the starting files that changed after the earlier review. |
| `blockers/<area>.csv` | Inspect the excluded paths in an affected owner area. Keep those paths out of the proposed batch. |

The evidence is local to this run. A new path since the starting inventory
is a **candidate for review**, with no implication of authorship or permission
to publish. Hashes identify a snapshot. They cannot restore a missing file.

## Review order

Start with the prerequisites in `batches.csv`. Each listed prerequisite
appears earlier in the review order. Review adjacent consumers together
where needed. The order is a reading aid. No isolated batch was compiled
against a clean checkout. Resolve every required protected hunk first.
Treat new files, shared files and changes without an established owner as
pending explicit review. Never treat the inventory as a staging list.

| Dependency | Review together | Remaining decision or check |
| --- | --- | --- |
| Storage | `upgrade`, `report-model`, `schedule-model`, `report-source` | Migration 0289 is protected. Follow 0290 through 0294 in order. Verify the previous reader can still edit old columns. |
| Scheduled work | `schedule-server`, `quota-model`, `quota-server`, `schedule-ui`, `quota-ui` | Confirm disabled defaults and separate authorization for any real unattended run. |
| Local and remote windows | `native`, `remote`, `remote-panes`, `mcp` | Verify native reopening and logout with an approved device. The browser mock covers only preference handling. |
| Navigation | `controls`, `shell`, `routes`, `tasks`, `navigation`, `session-search`, `artifact-search` | Coordinate shared command and shell edits. Compare delayed routes, stale finds and keyboard return. |
| Saved reports | `report-server`, `report-open`, `report-display`, `report-reviews`, `report-assign`, `report-status` | The contract, report implementation and UI mirror have protected edits. Confirm field compatibility and separate unrelated changes before proposing a release. |
| External actions | `receipts`, `issues`, `git-model`, `git-outgoing`, `build-detail`, `report-links` | Validate against synthetic targets. A local review does not grant authority to send or retry anything. |
| Data views | `connections`, `db-schema`, `db-grid`, `db-cells`, `db-edit`, `database` | Check target, query, representation and draft persistence before considering edits. |

| Reviewers | Files to consider together | What to check |
| --- | --- | --- |
| State and API owners | `state`, `otto-state`, `api-types`, the protected contract and prior migration | Review the sequence from 0289 to 0294, defaults for older clients, mirrored types and handlers. Keep schema changes append-only. |
| Daemon owners | Each `otto-*` crate, route glue and protected daemon entry points | Check workspace dependencies and package tests. Tie database changes to review and scheduler callers. |
| Desktop and remote maintainers | `macos`, `remote`, `desktop`, `mcp`, server routes and shell integration | Verify optional activation, private defaults, switching back to Local and restart behavior on disposable profiles. |
| Shell and shared UI | `shell`, `navigation`, `runtime`, `settings`, `tasks`, `receipts`, panels and API mirrors | Review storage scope, keyboard routing, navigation, retained views and callers of shared controls. |
| Workspace owners | Agents, Threads, Home, IDE, Skills Lab and saved reports | Review task destinations with their source modules. Match view changes to fixtures, unit tests and browser evidence. |
| Integration owners | Git, CI, Product, Workflows and Scheduled Tasks | Check explicit action boundaries, retry handling and receipts in local fixtures. Keep owned application work separate from external sends. |
| Data and infrastructure owners | Connections, databases, API, brokers, AWS, Kubernetes, Containers and Browser | Confirm identity, scope changes and preservation of draft and selection state. Use synthetic services. |
| Documentation and verification | Build, planning, guides, samples, fixtures and verification | Match claims to evidence, run the appropriate shared checks and keep unrelated test or build changes separate. |

Use `scripts/check.sh --dry-run` to see the affected scope. The initial
check per batch is a starting point. It does not replace the full integration
gates or browser and native verification. No publication follows from this
inventory.

Use `cargo test --offline -p otto-state --test it migration_compat::` for
the migration checks. The tests are part of the `it` integration target.
The current review observed a stale SQLite schema on first edit after an
upgrade and includes a regression check for both writer connections.
The previous binary still needs a full packaged restart check.

## Saved report metadata

From the checkout root, set `R` to the local evidence directory containing
`run/`. Check the inventory and then the three paths in `report-source`.
The migration test checks compatibility and the browser case uses synthetic
saved reports on a disposable daemon. Use a free test slot, two free loopback ports and the debug binary built
for this checkout. The slot isolates test files. Set both ports explicitly
when running other suites at the same time.

```sh
python3 "$R/run/base5-final/verify.py" verified
python3 "$R/run/base5-final/verify.py" verified report-source
cargo test --offline -p otto-state --test it migration_compat::
(
  cd ui
  export OTTO_E2E_SLOT=43 OTTO_E2E_PORT=17843 OTTO_E2E_PW_PORT=15443
  export OTTO_E2E_UI="http://localhost:$OTTO_E2E_PW_PORT"
  OTTO_E2E_BIN="$PWD/../target/debug/ottod" npm run test:e2e -- \
    --project=desktop-browser --project=desktop-webkit --retries=0 e2e/desktop-provenance-import.spec.ts
)
```

Compare `run/i12-source/migration-suite.log` with the browser evidence
in `run/combined72/dark.log` and `run/combined72/light.log`. These checks
are specific to stored metadata and its display. An installed upgrade
and a complete rollback exercise remain open.

## Evidence and release gaps

The local `run/z5-final/` packet records a proposed release note, API
review scope, evidence pointers, pending checks and recovery for each
group. A pointer to a related feature does not certify that each path was
tested. Separate per-batch builds and product approval remain open.
Consult `run/z4-matrix/verification.md` for comparable measurements and
known recovery gaps and `run/z7-final/verification.md` for follow-up
criteria. No new production data was collected.

## Recovery

1. Recheck Git status and each file digest immediately before preparing a
   patch. If a file changed after the inventory, review it again. Never use
   a stale manifest to overwrite a newer file.
2. Keep the protected paths out of automated staging. A starting checksum
   alone cannot isolate an earlier hunk. Obtain the starting content or
   have the owning reviewer separate the edits. Do not treat a whole-file
   diff against HEAD as a patch for the latest task.
3. Keep each reviewed patch and its tests together. To back out an applied
   batch, review the inverse of that patch or isolated commit against the
   current tree. Work from dependants toward shared dependencies. Stop on
   conflicts. Preserve other changes and newly created user files.
4. Keep applied migrations and user data. Return to a compatible binary or
   append a corrective migration. Review remote outcomes separately.
   Reverting local code neither retracts a sent action nor establishes that
   a retry is safe.
