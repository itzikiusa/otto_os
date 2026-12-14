# Reviewing a saved occurrence

The report records what the producer originally supplied. The review queue records what a person has decided about it. A label such as **Confirmed** is a reviewer statement. It adds no new evidence from a producer.

## What each choice changes

| Choice in Otto | Default list and editor | Primary JSON and CI bucket | SARIF review label | Additional outcome |
|---|---|---|---|---|
| No decision or restored | Eligible | open | open | none |
| Confirmed | Eligible | open | open | confirmed |
| Linked pull request | Hidden | in_progress | in_progress | none |
| Deferred until a date | Hidden until expiry | not_relevant | not_relevant | deferred |
| Accepted risk | Hidden | not_relevant | not_relevant | accepted_risk |
| Duplicate | Hidden | not_relevant | not_relevant | duplicate |
| Ordinary dismissal | Hidden | not_relevant | not_relevant | none |
| Explicit false positive | Hidden | not_relevant | false_positive | none |

Eligibility still depends on normal scope, severity, evidence and editor location filters. **Include reviewed findings** shows the hidden rows. Review status filters operate on the primary groups. A duplicate needs a reason identifying the original item. It leaves the original untouched. Accepting risk records a local review decision and grants no organizational approval.

Each visible occurrence contributes once to the primary count, even when several rows share a decision. The sum of open, in progress and not relevant equals the total. Only a false positive explicitly marked by a reviewer also contributes to the false-positive subset. A legacy dismissal with a reason containing the words “false positive” remains an ordinary dismissal. A linked PR takes precedence over any older suppression. Manual restore changes no external issue or PR.

## Interoperability

The saved CI summary contains aggregate counts. It excludes reasons, paths, linked repository IDs and outcome labels. JSON report details can include reasons and PR references in annotations. The JSON report and Markdown report treat only open, applicable rows as actionable. Their raw totals retain every visible row. SARIF uses properties.ottoReview and the optional properties.ottoReviewOutcome. Only dismissals emit an external suppression. A producer importing a report cannot establish an Otto review by supplying either property.

Otto writes the original decision representation plus a separate label on the history event. A previous client can continue to read the open, linked or dismissed decision. An old binary cannot evaluate new review deadlines. Resume on a current daemon to apply due dates. Avoid editing a project concurrently with different daemon versions.

## Occurrence identity and legacy/imported scope

| Saved record type | Key scope | Continuity behavior |
|---|---|---|
| Local SAST finding with unique non-empty reported span | `occurrence` (Matching occurrence) | Carries across line shifts, unrelated edits, and project root reordering; reopens if the span or recorded evidence changes. |
| Local SCA finding with package and installed version | `occurrence` (Matching occurrence) | Carries when root, manifest, installed/fixed versions, and evidence match; reopens on version, dependency scope, or evidence change. |
| Imported SARIF report | `report` (This report only) | No stable occurrence keys are stored. Reimports stay open and never silently hide results; reviewers can inspect **⋯ → Review continuity…** to confirm unambiguous same-root proposals. |
| Legacy report created before occurrence keys | `report` (This report only) | New decisions apply only to that report. Earlier `ide_security_suppressions` rows stay visible with their original **Project suppression** scope until restored. |
| Identical repeated blocks, missing spans, DAST, Edge, or Secrets | `report` (This report only) | Ambiguous or non-span findings never auto-match across reports so two similar occurrences cannot inherit one another’s decision. |

Identical file names in two different repository roots never share a suppression or continuity proposal.

## Verification

Run the focused checks in an isolated environment.

```sh
cargo test -p otto-state --test it migration_compat::
cargo test -p otto-security --lib triage::
cargo test -p otto-security --lib report_export::
cargo test -p otto-ide --lib review_status_contains
cargo build -p ottod
cd ui
OTTO_E2E_BIN="$PWD/../target/debug/ottod" npx playwright test e2e/desktop-ide-security-scale.spec.ts --project=desktop-browser --project=desktop-webkit --workers=1 -g 'explicit review outcomes|linked work stays|review history retains|review selection'
```

The tests exercise a saved local example and simulated PR reference. They do not create a PR, run a producer, or establish external sync. Native upgrade and rollback still require an installed-build test.
