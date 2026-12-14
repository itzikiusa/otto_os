# Otto delivery and verification

> This is a historical planning snapshot. See the [0.8.0-rc.1 review](../reviews/0.8.0-rc.1/README.md) for the candidate scope, UI evidence and remaining verification.

14 December 2026 · Local work in progress on the [157-item active backlog](2026-12-14-otto-product-and-security-backlog.md) · Baseline v0.7.25 at `cb9336cd2`

## When to close an item

Each task stays open until both steps and its acceptance test are verified. Record the build or file hashes, environment, exact action, expected and actual outcome, test result, remaining limitations and reviewer. After changing a flow, repeat the affected checks on the new revision. Separate local verification from approval, merge and distribution.

For a visible change, exercise the user journey and capture the meaningful states in light and dark at desktop and narrow widths. Check real content, long values, empty, loading, failure and recovery states where applicable. Inspect screenshots for clipped or covered controls and readable contrast. Test focus, keyboard activation, Escape, scroll reachability, resizing, RTL and touch where supported. Check for unrelated errors and confirm that navigation preserves drafts and avoids repeated external actions. A screenshot of a successful result alone cannot establish data persistence, accessibility, performance or recovery.

Use an isolated daemon and disposable data. Label simulated responses, devices and accounts. Keep private reports and local paths out of public evidence. For work without a UI, retain machine-readable results and logs. Check the corresponding UI when users can observe the effect. Run the relevant integration gates on the exact candidate before release.

## Original estimates in active AI hours

The active backlog now contains 157 tasks. M5 was removed by the owner on 14 December. The original estimates below remain for historical comparison. The live dashboard and its estimates CSV track remaining work.

These are initial planning ranges for the original 142 tasks for a single worker to take each section in isolation, including local verification. Parallel sections overlap. Four available workers at a planning assumption of 2.5 effective workers give roughly 20–48 elapsed hours for the scoped local pass. This is a low-confidence forecast. Shared build resources, cross-module fixes and repeat visual review affect throughput. Re-estimate using accepted tasks, with a separate record of time spent waiting.

| Section | Tasks | Active hours |
|---|---:|---:|
| Protect current behavior | 5 | 1–2 |
| Security coverage and evidence | 18 | 4–9 |
| Independent quality comparisons | 10 | 2–5 |
| Review decisions and repeat alerts | 9 | 3–6 |
| Custom rules and team policy | 6 | 1–3 |
| Automation, integrations and release-scale reporting | 15 | 6–14 |
| B · Fewer clicks and less switching | 11 | 3–7 |
| E · Connect existing features | 10 | 4–9 |
| A · Visual clarity and density | 7 | 4–9 |
| C · Supervise several agents safely | 9 | 4–10 |
| D · Responsiveness, CPU and memory | 9 | 5–12 |
| F · Commercial polish and accessibility | 7 | 4–9 |
| MCP, update continuity and LAN reliability | 7 | 2–6 |
| Six original product proposals | 12 | 6–14 |
| Regression, rollout and continuing improvement | 7 | 2–5 |

The ranges cover the work described in the backlog, including review of saved reports, UI, evidence handling and quality measurement. Building new vulnerability discovery engines, waiting for matched external reports or human adjudication, and access to separate client machines, signed updates and live services are outside that estimate. A verified completion date for the entire product remains unknown.

## Decisions

- U5 keeps personal views, shared review policy and detection rules distinct. Preserve versions, provenance and an explicit owner for team policy.
- A4 and A5 retain existing defaults. Density and task layouts are explicit and reversible.
- C7 previews saved choices. Keep account and permission decisions with the user. Model guidance is advisory.
- X1 limits timeline entries to the current access scope. X3 records named actions only when explicitly started.
- X5 includes only selected evidence. X7 requires approval before saving or sharing memories.
- X9 keeps briefings opt-in. X11 extends existing tray and phone surfaces with explicit approval for actions.

## Evidence and limits

| Work | Local demonstration | Still open |
|---|---|---|
| B1–B5, E1–E2 | Restore sessions, files, a draft database query and navigation through a simulated story and pull request | Full cross-module history and real connector validation |
| B8–B9, A4–A5 | Browse unverified folders. Read eight synthetic local roots, refresh languages after manifest changes, keep a selected SDK and wrap a long module name. Restore density and layouts | Live SSH interruption, original checkout, SDK installation and native device coverage |
| B7 | Both command surfaces opened the intended nested repository and folder, then returned to the unsent shell draft | Native pop-out and a second device |
| A1, A7 | [Page inventory](../testing/visual-inventory-2026-12-14.md) with 36 destinations and seven variants. Settings filter totals, long queries, RTL, Escape, scope labels and keyboard access | Selected manual review. Real member settings and physical devices |
| E9, F1–F2 | Three first-use screens recovered from a missing workspace. An unrelated simulated API failure kept Retry and the unsent URL | Other connectors, membership changes and actual workspace creation |
| B11 | Navigate to terminal font and size controls via Settings or the command palette, return with unsaved edits intact | Other controls, accounts and native app |
| C3, C7 | Twenty sessions with two simulated waiting workers, usage retry, explicit preset preview and application | Real provider and long-running checks, cost and model comparisons |
| SEC13–16, U1–3 | Saved report grouping, filters and source-opening errors in Chromium and WebKit | Original report and ownership data, native desktop and physical device checks |
| Q1–Q8 | Private complaint register and [comparison checks](../testing/compare-review-reports.md) on stored lint exports | Equivalent independent Security exports and adjudication. Lint differences provide no estimate of vulnerability detection quality |
| I1, I3 | [CI contract](../testing/security-review-ci.md) and 15 tests of saved inputs, provenance and exit status | Standalone execution and live Jenkins integration are separate work |
| M1–M4 | Two real bridges against an isolated local service. One recovery comparison improved from 6,921 ms to 884 ms after a 12-second outage | The harness relaunched the terminated bridge. Signed upgrade and actual client relaunch remain unverified |
| D1–D2 | Six runs per build with five destinations each. First-open p95 was 56.1 ms on release and 57.5 ms on the candidate with the same daemon. Warm p95 was 32.1 and 32.4 ms respectively | No demonstrated speedup. Repeat on the final candidate with matched build profiles |
| D9 | Common search median for 100,000 local commands fell from 41.10 to 20.20 ms. In 3,024 comparisons, ordering, scores and highlights matched. Keyboard and recovery tests passed in Chromium and WebKit | A difficult miss still took 27.27 ms. Local matching remains synchronous. No live server measurement |
| M7 | Connection summary, clipboard, outage and retry with simulated catalog replies in two engines | Direct LAN client and real protocol timing |
| R1, R6, R8, I4, I13–14 | [Saved report tests](../testing/security-review-verification-2026-12-14.json) reloaded 170 reviewed rows, rejected a stale update, then reopened one row. The UI and export agreed on one open and 169 reviewed. The local zero-open check changed from pass to fail | Synthetic review records only. No live Jenkins or detection comparison |
| Z1 | Sixteen repetitions with four workers passed for hidden column persistence, with delayed responses and a reopen check | Original CI failure cause remains unconfirmed |


## Local verification snapshot

The production UI passed the unchanged size gates after separating the folder draft from language discovery, deferring saved-tab restoration, keeping file-opening logic with the report view, loading scroll preservation on demand and deferring workflow actions. Six workflow browser cases passed, including rename, duplicate and cancel before delete. Four database grid cases passed. A separate regression reproduced the loss of an active cell’s accessible name and ID when metadata arrived late. The fixed cell retained both after replacement in Chromium and WebKit.

Type checks passed with no warnings or errors. All 5,987 UI unit tests passed. The final combined production preview passed 52 Chromium checks across 11 specs. A separate run on a fresh daemon passed eight checks across Chromium and WebKit. Suites overlap. For the review UI, 21 cases passed per engine, with 96 focused unit tests. Accessibility checks covered eight report states per engine. Browser-computed colors on the 124 targets that required separate contrast checks had a minimum ratio of 6.71 to 1. Native rendering and spoken screen reader output remain untested. The agent inbox passed 24 Chromium cases, with four overview and preset cases also passing in WebKit. Workspace tasks and search passed 26 Chromium cases. These totals overlap across runs.

One Chromium project picker attachment check timed out waiting for the worker folder. All five WebKit cases passed and the affected Chromium case passed eight isolated repeats. Two controlled observations showed that refilling the parent field briefly cleared already discovered siblings. The revised test checks automatic discovery directly. Ten Chromium and five WebKit cases then passed. The cause of the original timeout remains unconfirmed. No full Rust workspace run, release signing, live connector write or remote publication is recorded here.


## Parallel verification

Four of the first 50 combined browser checks failed. Two used duplicate API fixtures. Unique request, environment and collection names fixed selection. Four-worker repetition then exposed a variable shared across workspaces. Separate variable names gave 12 passes in 12 attempts.

The other two failures revealed application races. A folder lookup could rewrite the selected path as the user pasted a replacement. The input now keeps the user's value while focused. Fourteen Chromium and seven WebKit picker cases passed. A previous WebKit run reloaded mid-test for an unknown reason. The repeat with Vite watching off passed.

An older library response could also send a database link back to Connections while the newer read was pending. Both response orders failed before the change and passed after it. The controlled overlap and edit checks passed six repeats, then all seven list-state cases passed together. The simulated connection failure can leave a transient toast after recovery.

The combined set grew to 52 with the two new race checks. It passed twice on production assets, including once after the final type correction. The local daemon build passed with a debug linker warning about the size of the unwind table. Scoped format and clippy checks passed. One origin policy test, six API client integration tests and 114 earlier MCP tests passed. No full Rust workspace test result is claimed.

## Review decisions, switching and recent work

These are local results from a later checkout snapshot. The production and full-suite figures above describe the preceding snapshot. Each item still needs the remaining acceptance checks before closure.

| Task | Evidence from an isolated run | Missing evidence |
|---|---|---|
| BASE2 | A disposable Git repository had a README on main and a Go module on develop. Both Chromium and WebKit showed the selected starting point. Cancelling created no branch. Starting a release from develop retained the module and the exact commit. Five prompt unit checks passed. | Native desktop and the wider regression matrix |
| B6 | Six artifact search cases passed per browser and 55 focused units passed. Both search surfaces used exact identifiers, retained the intended action on duplicate results, ignored a late workspace response and preserved a query draft. After waiting for the actual dashboard, two reload cases passed three consecutive runs each in each browser. | Provider-wide search, unmounted data, unopened files and the existing server limit |
| B10 | Four focused Chromium cases per theme and 68 unit checks covered returning to recent work, unavailable sources, clearing history without deleting originals and retaining a custom layout. Home and Connections passed the original bundle limits after deferring two imports. | Native mobile, live integrations and independent desktop review |
| C1 | Chromium and WebKit reproduced and then passed the two session handoff scenarios. Child process samples stayed stable across views and an event socket reconnect. Thirty-two units passed. | Restart and signed update, live providers and anchors across app launches |
| C2 and F3 | Eleven browser cases per engine checked delayed terminal focus, composition, selection, retries and the keyboard shortcut for find. | Native input methods and the rest of the keyboard matrix |
| R6 | After one reviewer changed a shared selection, the other reviewer kept only the remaining open rows. Dropping the successful write response did not replay the write. Both engines verified one history entry per selected item and none on the unselected row. | Independent devices, interrupted daemon and live users |
| R7 | Both browsers showed review history, a temporary dismissal, its reason and scope after reload, and restoration at desktop and phone widths. Rust checks cover persisted expiry, competing reads, report retention and additive migration compatibility. | An installed previous binary reading the upgraded database, and live team access |
| R8 | Saved report exports and the status endpoint count linked work apart from open work. Repeated locations retain their multiplicity. A stale legacy reason cannot suppress a linked item in SARIF. Removing a folder removes its decision annotations from current report output. | A real PR changing state, cross-device notification delivery, and all dashboard surfaces |

## Added application work

The first ten additions cover Connections (DB1–DB2), Git (G1–G4), remote computers (RC1–RC3) and shell jobs (ST1). Initial estimates in active AI hours are 1–3 for Connections, 2–5 for Git, 3–8 for remote computers and 1–2 for scheduled shell jobs. These add 7–18 active hours to the original plan. Time spent on shared builds counts only once in elapsed time.

BR1 adds local file previews to Otto Browser. Its initial estimate was 30–90 active minutes. The eleven additions bring the original 142 tasks to 153. Their combined initial estimate was 7.5–19.5 active hours. Current checks and remaining work are tracked separately from these initial estimates.

The [policy ownership matrix](../testing/report-policy-ownership.md) records the U4 and U5 distinction between local views, build decisions, shared approval and unverified authoring capabilities. No producer has an independent sign-off in that matrix.

The [review comparison](../testing/security-review-comparison.md) now includes decision outcomes and reminders. There are four lint reports and no matched independent security-engine report pairs in the available evidence. Import fidelity, correct policy decisions and display speed are separate measurements from detection quality. The scale test stored ten million invented records across 1,000 projects. The billion-row test checked batches in memory.

## Local verification on December 14 at 09:00 Israel time

The working copy is still changing. Results here refer to the tested snapshots.

| Area | Verified locally | Outstanding |
| --- | --- | --- |
| Review differences | Fifteen unit tests and four Chromium and WebKit cases covered comparison, saved explanations, draft cancellation, wrong-file rejection and narrow layouts. | The seven observations in the saved lint pair provide no independent Security accuracy measurement. |
| Review coverage | Eight coverage and scorecard tests included a 200-copy duplicate case, repeated blinded selection, disjoint partitions, disagreements and unavailable denominators. | All 80 planned project and reference combinations lack independent cases. |
| Work log | Twenty-eight focused units and four cases per browser covered changes, command outcomes, selected-turn interruption, child status and split focus. | Counts are limited to loaded events. They do not cover all background jobs. |
| Combined preview | 6,066 UI unit tests, 104 production browser checks and eight fresh-profile checks passed. One opt-in large-change case was skipped in this run and passed separately. | Additional issue handoff and stale Kafka link tests need a refreshed build. The initial Brokers size check failed and passed again with lazy loading and unchanged limits. |
| Database and Git | Edit and reread byte-backed JSON, select a schema, check the effective push address, narrow first publication to outgoing history, cancel and explicitly confirm a large manual commit and push. | Recheck against production driver versions and an approved external test remote. |
| Paired Macs | Separate WebKit profiles retained their own test markers through repeated process launches. | Real account expiry, revocation, sign-in persistence and remote-only creation need a live paired Mac. |
| Scheduled jobs | The opt-in background setting survived editing. Real shell jobs kept background children only after successful completion with the option enabled. | Verify in a signed desktop build. |
