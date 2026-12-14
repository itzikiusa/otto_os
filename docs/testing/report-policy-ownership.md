# Who can change a report, a view or a build decision?

14 December 2026 · Shared count limits in local review · Custom authoring pending

A developer wants to hide low-priority rows while investigating a release.
A build owner wants the next build to fail if an open count exceeds a limit.
A reviewer wants an existing decision to follow a specific occurrence. All
three can use the same saved report, and each should change only the intended
surface.

## What is available in the local checkout

| Task | Who makes the choice | Version and evidence | Boundary |
| --- | --- | --- | --- |
| Focus the visible list | Person reviewing the project | [Saved views](../features/security-scans.md#save-and-share-report-views) support a device-local copy, preview, export, import and restore. | The report, other reviewers and CI counts stay unchanged. |
| Decide whether a row needs work | Reviewer with access to the project | [Review history](review-decision-lifecycle.md) records supported decisions. Check the occurrence and prior reason on return. | A decision has a specific subject. Applying a filter cannot resolve a row. |
| Check a completed report in CI | Build team | [Saved-count policy](security-review-ci.md) uses a versioned JSON format. Compare the old and proposed policy against the same counts. | A policy result describes those counts. It cannot establish a fresh result for the current commit. |
| Compare two existing documents | Reviewer | [Saved-file comparison](compare-review-reports.md) distinguishes reported, supplied and missing fields. Preserve the two input digests and the decision record. | A matching digest checks input identity. An independent reviewer must still evaluate a claim about quality. |
| Share limits across a single Otto server | A project owner or administrator proposes. A different administrator promotes. | The [shared limits API](../contracts/review-policy.md) records immutable versions, approvals, project pins and restorations. | Existing CI jobs keep using their supplied files. Changes on this server do not distribute limits to other servers. |
| Author custom detection in Otto | Proposed product owner and designated producer maintainer | No independently verified authoring workflow in this delivery. | Keep this claim out of product and release copy. |

The [offline command](security-review-ci.md#offline-command-contract)
evaluates a supplied policy once. Its `version: 1` identifies the JSON
format. Two different sets of limits can both use version 1. A successful
comparison records neither approval nor a change of the active policy.
Local saved-view versions preserve display preferences separately.

## Compare and share limits

In a project, open a completed report and choose **Compare CI policies**.
The manual comparison still works without contacting the shared collection.
Open **Shared limits** when you want to compare with other versions.

1. **Propose.** Fill in at least one limit under **Proposed**. Review the same saved totals under the effective and proposed limits. Growth requires an earlier report. Confirm **Propose limits** to share the thresholds with eligible projects on this server. The manual draft stays in the editor. The shared version contains no report rows.
2. **Approve.** A different administrator opens a completed report, selects the proposal and reviews its effect. **Promote to default** changes the default for unpinned projects. The same person cannot propose and approve a version. On a single-account server use the manual comparison and export until another authorized administrator is available.
3. **Choose a version.** A project owner or administrator can pin an approved version to the current project. **Follow default** removes that pin. Without a pin or a default there are no effective limits.
4. **Use the limits in CI.** Export the effective limits and review the JSON before changing the file supplied to the [offline command](security-review-ci.md). An existing job continues to use the original file. The export contains thresholds and a format version. Record the selected shared version separately.
5. **Restore.** Select a previously approved version. Compare it against the same input before restoring the default. The history records the new action and preserves earlier approvals. Existing pins remain in place. Administrators can see actor IDs. Other projects' pin events stay private.
6. **Handle a conflict.** If another user changes the collection, the server rejects the stale request. Refresh the shared limits and check the new comparison before resubmitting. The local draft remains in the open dialog.

### What has been verified locally

| Exercise | Evidence | Remaining boundary |
| --- | --- | --- |
| Independent project pins | Two projects held different approved versions across a default restore in router tests. The store retained history and pin state after closing and reopening SQLite. | A full desktop relaunch with two signed-in reviewers remains untested. |
| Read-only review | An eligible user on an unowned project saw shared limits and could not pin. Non-admin history omitted actor IDs. | Browser role changes use synthetic responses. |
| Stale approval | Two administrators read the same revision. The second administrative write returned 409 after the first promotion. Reloading allowed a fresh restore. | The browser does not update other users’ open previews automatically. |
| Restore and export | Browser tests with a simulated promotion and restoration reproduced the original decision and exported thresholds. | No external CI job was changed. |
| Incomplete input | The preview explains missing or incomplete counts and requires a reference report for growth limits. | The service records limits. It does not attest to which input the reviewer used. |

**Optional notes.** A proposal reason can explain the choice of thresholds.
Only the proposer and administrators can read it in person. Administrators
can also attach a review note when promoting or restoring a default. Only
administrators reading in person can see those notes. Each note stays with
its history entry and in database backups. Avoid sensitive data. Exported
limits exclude all notes. A pin or unpin never adds a note.

The local scope is saved count limits on one daemon. Cross-server distribution,
an impact list across projects and an approval tied to an
immutable input digest remain open. A policy revision does not establish
the quality or completeness of the underlying report.

## Product decision register

For shared review policy, the proposed audience is a project maintainer
authoring a team policy, a reviewer assessing the change and a build owner
consuming an approved version. For custom detection the intended author
is a designated rule maintainer. A separate reviewer would evaluate the
producer's evidence. The product owner must name that producer, identify
its release and record independent sign-off before approving any claim.
The language list below comes from the requested product scope.

### Custom rules and saved views

**Decision for this release** (14 December 2026). The supported workflow
is reviewing a compatible saved report. A saved view changes which rows a
reviewer sees. It cannot create additional results. Custom rule authoring
is missing in Otto for every requested project type. An installed tool,
an import or a paired TypeScript lint example does not verify this capability.

| Project type | Author | Review owner | Otto authoring | Producer and release | Independent evidence | Claim approval |
| --- | --- | --- | --- | --- | --- | --- |
| Go | Rule maintainer | Independent project reviewer | Missing | Unassigned | Unverified | Withheld |
| Java | Rule maintainer | Independent project reviewer | Missing | Unassigned | Unverified | Withheld |
| Angular and TypeScript | Rule maintainer | Independent project reviewer | Missing | Unassigned | Unverified | Withheld |
| Svelte | Rule maintainer | Independent project reviewer | Missing | Missing | Missing | Withheld |
| Rust | Rule maintainer | Independent project reviewer | Missing | Unassigned | Unverified | Withheld |

The product owner owns the release decision. No producer release has been
approved for these rows. **Missing** records an absent capability or producer.
**Unverified** means the independent evidence is incomplete. A named
reviewer must sign off before a claim can change to **Supported**.

For each claim, record the supported product version, owner, reviewer,
comparison report, input identities, limitations and approval date.
A producer label, a filter demonstration and an increase in displayed row
count each leave the independent approval column unchanged.
