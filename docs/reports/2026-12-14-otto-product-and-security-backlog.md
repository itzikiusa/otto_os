# Otto product and Security backlog

> This is a historical planning snapshot. See the [0.8.0-rc.1 review](../reviews/0.8.0-rc.1/README.md) for the candidate scope, UI evidence and remaining verification.

14 December 2026 · Main working directory · Baseline v0.7.25 (`cb9336cd2`)

[Delivery estimates, accepted decisions and verification criteria](2026-12-14-otto-delivery.md)

## 1. Where the work stands

**Otto still needs an end-to-end product improvement program.** The previous pass demonstrated a handful of changes within each area. It left the largest questions open. Can someone resume a task without rebuilding their context? Do two clients stay connected through an update? Can a reviewer trust a finding and avoid reviewing it again?

The first delivery should prove three journeys. Keep the current routes, permissions, keyboard behavior and user data intact. Existing users should be able to ignore optional additions. Start Security quality work alongside the B and E journeys.

| Journey | What the reviewer should see | What would fail it |
| --- | --- | --- |
| Interrupt and resume | Start from an issue with agents, files, a query, a request and a build. Switch tasks, relaunch and return. | Lost draft, wrong workspace, repeated selection or an action executed again |
| Review once | Open a grouped report, inspect evidence, record a decision or PR, then compare an unchanged and a changed report. | Repeat alert for unchanged work, hidden unrelated item or an unexplained count |
| Restart and reconnect | Test local bridges and a remote connection across separate interruption scenarios. | A dead bridge presented as healthy, lost session, duplicate action or one client disconnecting another |

### What was actually verified

| Evidence level | What exists | Remaining gap |
| --- | --- | --- |
| Tagged in 0.7.25 | Folder selection and LAN setup changes in #284. Existing saved reports, grouping, suppressions and SARIF exchange. | A release tag cannot demonstrate the current working changes or a specific customer environment. |
| Local changes | Session shortcuts, Settings search, Home and inbox fixes, report navigation, comparison, review history, draft handoff, aggregate checks and bridge catalog recovery. | Integration, signed update, provider and rollout evidence must be collected per change. |
| Local verification | 5,941 UI unit tests, 112 Chromium cases, 29 Security WebKit cases and 404 focused Rust tests in recorded runs. Workspace all-target compilation passed. | Suites overlap. These runs cover selected snapshots and do not certify a new signed build or every product workflow. |
| Document fidelity | Four ordinary lint configurations produced 7, 5, 3 and 1 observations. All 16 positions round-tripped after the importer fix. | These inputs do not measure independent Security detection. There is no paired competitive scorecard yet. |
| Process recovery | Two surviving local bridges regained a mock catalog in about 1.1 seconds in one run. | Actual process exit, signed replacement and standalone Claude Code over LAN are separate cases. |

Task counts do not measure completion. A small label fix and a reliable update path carry very different effort and risk. The earlier overnight session stopped at the first checkpoint. A quota reading and an intention to continue do not establish that work ran afterward.

## 2. What to start first

The priorities below are proposed sequencing. Owner labels identify proposed roles. Individual assignments remain open. Parallel work should use the same agreed baseline, isolated test profiles and separate ownership of shared files. A blocked connector should not hold up unrelated UI work.

| Parallel work | Tasks to start once prerequisites are met | First review artifact |
| --- | --- | --- |
| Baseline and protection | BASE1 → BASE2 → BASE3 and BASE4 | Two comparable builds, preserved journeys and measured click counts |
| Security trust | SEC1 → U1 → U5 and Q1 → Q2 → Q3 | Coverage matrix, private complaint register, paired-report availability and rule capability decision |
| B and E together | B1 → E1, B5 and B8 | One interruptible issue, its repository and a working return route |
| Reliability | M1 and D1 | Process timeline, performance baseline and a repeatable failure case |

### Delivery sequence

1. **Establish evidence.** Preserve the existing profile. Record which capabilities are tagged, local, partial, blocked or unverified. Reproduce complaints before changing defaults.
2. **Fix trust and continuity.** Address wrong destinations, lost drafts, unexplained omissions, invalid comparisons, repeated decisions, partial CI passes and connection loss. Demonstrate one complete B and E journey.
3. **Connect the work.** Deliver durable Jira, Git and Jenkins references, shared attention state, safe agent summaries, scope-aware evidence and repeatable quality reports. Test each provider separately.
4. **Expand deliberately.** Roll out common controls, accessibility fixes, resource limits, richer policy and the optional proposals after the relevant decision. Each batch keeps a rollback path.
5. **Ship in slices.** Apply the Z tasks to every proposed release. Record the exact build, blocked cases, owner and rollback decision. Never use success on a later retry as the sole evidence that a flake was fixed.

### Reading each task

**P0** starts the first work above. **P1** protects the core journey or delivery. **P2** expands coverage or quality. **P3** is a larger optional proposal. A decision can be urgent even if implementing the resulting feature takes longer. Release checks apply to every batch regardless of the priority of its features.

**Partial** means there is a starting implementation or a limited demonstration. **Open** means the stated outcome still needs work or evidence. **Decision** identifies a behavior, scope or ownership choice. **Blocked** identifies missing external evidence or an environment. All checkboxes describe remaining work. Do not mark a task done until its verification has an artifact. Use the stable short ID in tickets and reviews.

## 3. Security product acceptance

**The open product requirement is competitive SCA, SAST and DAST quality, useful reachability and custom rules.** A better display alone cannot close it. The backlog specifies the required outcomes, data contracts, governance and evaluation of existing reports. Independent detector development, vulnerability-discovery procedures and live testing instructions are outside this document. No product comparison is claimed without comparable evidence.

| Capability | Required answer in Otto | Evidence needed to close the gap |
| --- | --- | --- |
| SCA | Which package, version, dependency path, scope, affected projects and reported fix? | Reviewed direct, transitive, multiple-version and unresolved cases, with complete input provenance |
| SAST | What did the producer report, where, with which confidence and supplied reasoning? | Reviewed correct and incorrect reports, source locations, test context and failure modes per language |
| DAST | Which approved environment and observation period does this result describe? | Existing authorized reports with scope, freshness, completion and independent reviewer decisions |
| Reachability | Is this a package match, dependency path, reported call, conditional flow, no call within scope, or unknown? | A labelled evidence set with deep paths, conflicting evidence and explicit uncertainty. A missing trace is inconclusive. |
| Custom rules | Is this a saved filter, a build decision policy or producer-owned detection behavior? | Separate ownership, supported versions, change preview, independent acceptance and rollback for each |
| Standalone operation | Can CI request a new job and identify the exact report it evaluates? | A headless job contract and separate verification of fresh execution. Today's aggregate checker consumes saved JSON. |

### Competitive comparison register

Every entry currently lacks a verified, matched pair in this project. The questions assume no particular vendor capability or license. Compare only overlapping product areas and equivalent configurations. Keep unavailable exports explicitly unavailable.

| Requested comparator | Proposed comparison question | Record separately |
| --- | --- | --- |
| Snyk | Which dependency or source claims are shared, disputed or unique? | Product mode, package paths, evidence and suggested upgrades |
| Semgrep | Which source observations and rule contexts line up? | Ruleset, exclusions, occurrence grouping and reviewer outcome |
| Aikido | How do reported priorities, grouping and actionable work differ? | Suppressed items, policy, coverage and underlying producer where disclosed |
| Mend | Which dependency identities, scopes and remediation decisions differ? | Ecosystem, resolution status, policy and project inventory |
| CodeQL | What reported source evidence and coverage are comparable? | Language, configuration, analysis status and supplied paths |
| Dependabot | Which dependency records and update proposals correspond? | Manifest, package version, update status and dismissal reason |

For each reviewed discrepancy record both report references, revision, rule or advisory aliases, scope, evidence, reason, disagreement, reviewer decision, owner, change needed and retest. Keep **both**, **Otto only**, **other only**, **ambiguous** and **incomparable** distinct. A hit unique to Otto could be valid or incorrect. A hit unique to another tool could reflect missing coverage, scope or reporting loss.

## 4. Measurement and examples

### Quality measures

| Measure | Definition and limits |
| --- | --- |
| Reviewed precision | Confirmed correct ÷ (confirmed correct + confirmed false positives). Publish numerator, denominator and sampling method. |
| Incorrect share | Confirmed false positives ÷ the same adjudicated denominator. Accepted risk, duplicates and undecided rows are separate. |
| Recall | Independently confirmed positives reported ÷ all independently known positives in matched scope. Leave unavailable without a reference set. |
| Evidence coverage | Eligible occurrences with the requested evidence ÷ eligible occurrences. Break out unknown, partial and unsupported. |
| Unwanted repeats | Unchanged reviewed occurrences re-announced as new ÷ comparable unchanged reviewed occurrences. Target zero in the regression set. |
| Delivery quality | Median and p95 time to decide, actions per journey, recovery time, memory, CPU, disk and model calls. Report product and hardware context. |

**Known regression examples.** An importer merged two positions at columns 16 and 47 on one line. An upstream lint change removed two separate false positives. A workspace manifest restored to a local npm inventory reduced extraneous occurrences from 85 to zero even though the full distinct version count stayed at 1,991. Another inventory reported 59 invalid paths involving two distinct versions. These cases explain why counts need context.

A local Go sample had a root checksum file and 74 of 102 declarations without an exact matching entry. This is a metadata observation. It does not establish the selected build versions or diagnose the original failure. Keep customer paths, private project names and raw diagnostics in the private evidence register.

**Scale.** The prior tests covered a 10,000-row interactive report, separate storage exercises up to ten million cumulative occurrences, and synthetic lookup work up to a billion rows across batches. They establish neither one billion unique cases nor the throughput of a security engine. Keep performance, data fidelity and accuracy in separate scorecards.

### Proposed performance targets from the original discussion

| Interaction | Target for validation on an agreed machine |
| --- | --- |
| Warm launch to usable window | Under 1 second |
| Loaded module or active thread switch | Under 100 ms each |
| Command palette open | Under 50 ms |
| Local search results | Under 100 ms |
| Typing response | Under 16 ms |
| Settled idle CPU | Under 1% under a documented idle workload |
| Scrolling | Sustain 60 fps on the reference 60 Hz display |

Treat these as proposals until D1 establishes distributions and test hardware. Use at least 30 comparable samples as a proposed starting point for repeatable interactions. Measure cold launches separately. Set memory and energy budgets after collecting the baseline.

## 5. Trace the original problems to a demonstration

Use these cases at the first review and after every relevant change. Each demonstration needs a starting state, build and revision, expected and observed behavior, an artifact and a named reviewer. An unavailable original case stays open even when a similar example passes.

| Reported problem | Demonstration to require | Tasks |
| --- | --- | --- |
| Project discovery misses a Go utilities folder | Select a folder beyond entry 1,024 with discovery unavailable. Confirm language and roots after opening. Repeat after a manifest change. | B8, B9, Z1 |
| Context disappears between tools | Interrupt a Jira task with two agents, unsaved text, query, request and build. Restore after relaunch and confirm that no action runs again. | BASE3, B1–B4, E1–E3, E10 |
| Test data and unrelated markup warnings | Show context and masked evidence for an existing report. Record an independent relevance decision or a specific reason it cannot be made. | SEC8, SEC12, Q1, Q7 |
| Evidence fails to open | Test a moved file, unavailable revision, inaccessible folder and valid position. Preserve filters and the selected item on return. | SEC13, B4, F2 |
| Go checksum or dependency labelled unknown | Show the affected root, version, path and missing information. Reconcile the number of groups against individual locations. | SEC4–SEC7, SEC15 |
| Unassessed or hidden items | Show supported, incomplete and inapplicable evidence separately. Reveal excluded severities and the Secrets category with a visible reset. | SEC9–SEC14 |
| The same issue keeps returning | Save a disposition, link a draft PR, insert unrelated lines, then change the reviewed evidence. Show the reason for the one justified reopening. | R1–R8, I8 |
| A filter is mistaken for a custom rule | Demonstrate the effects of view, build policy and rule ownership separately. Record unavailable capabilities. | SEC18, U1–U6 |
| CI can appear green with stale inputs | Present an incomplete job, an earlier revision and a valid current artifact. Verify status, exit code and Jenkins link for each. | I1–I4 |
| Local clients disappear on update | Replace the signed app with active sessions, preserve pending approvals and verify each client's next read. | M1–M4 |
| Remote connection interrupted | Distinguish a local restart from an outage on the remote host. | M6–M7 |
| Hidden column test fails intermittently | Preserve the failing trace, reproduce under delay and verify both the assertion and the underlying saved preference after reopening. | Z1, Z3 |
| Agents appear idle or work ends early | Reconcile every agent with its last action, blocked reason, allowance reading, checkpoint and stopping decision. | C3, C8, C9 |

### Review and release rule

Review the smallest changed journey on the same data as the baseline. Attach failures and skipped cases as well as successes. Keep a change local if it loses work, duplicates an external action, hides an incomplete result or has no safe reversal. A feature stays open until its owner can demonstrate its acceptance test on the proposed build.

## 6. Task directory

**157 active tasks · 314 action steps · 25 areas**

Security has 58 tasks. The six app areas have 53, with B and E first. Six cover MCP. Task 121 was dropped on 14 December. IDs remain stable. Twelve cover the six original product proposals, each with a separate decision or validation step. Twelve protect existing behavior and govern delivery. Sixteen additions cover Connections, Git, remote computers, local browser files, scheduled shell tasks, IDE changes, Kubernetes, Agents and CI/CD.

**Initial breakdown · 100 open · 45 partial · 10 decisions · 2 blocked**

Q3 needs matched independent exports. M4 needs an isolated signed upgrade. Their dependent work can be prepared, but the affected claims remain unverified.

| Area | IDs | Tasks | Start first |
| --- | --- | --- | --- |
| [Protect current behavior](#area-base) | BASE1–BASE5 | 5 | BASE1, BASE2, BASE3, BASE4 |
| [Security coverage and evidence](#area-sec) | SEC1–SEC18 | 18 | SEC1 |
| [Independent quality comparisons](#area-qual) | Q1–Q10 | 10 | Q1, Q2, Q3 |
| [Review decisions and repeat alerts](#area-rev) | R1–R9 | 9 | — |
| [Custom rules and team policy](#area-rule) | U1–U6 | 6 | U1, U5 |
| [Automation, integrations and release-scale reporting](#area-int) | I1–I15 | 15 | — |
| [B · Fewer clicks and less switching](#area-b) | B1–B11 | 11 | B1, B5, B8 |
| [E · Connect existing features](#area-e) | E1–E10 | 10 | E1 |
| [A · Visual clarity and density](#area-a) | A1–A7 | 7 | — |
| [C · Supervise several agents safely](#area-c) | C1–C9 | 9 | — |
| [D · Responsiveness, CPU and memory](#area-d) | D1–D9 | 9 | D1 |
| [F · Commercial polish and accessibility](#area-f) | F1–F7 | 7 | — |
| [MCP, update continuity and LAN reliability](#area-mcp) | M1–M4, M6–M7 | 6 | M1 |
| [Six original product proposals](#area-ideas) | X1–X12 | 12 | — |
| [Regression, rollout and continuing improvement](#area-ship) | Z1–Z7 | 7 | — |
| [Connections and database editing](#area-db) | DB1–DB2 | 2 | — |
| [Git push and operation clarity](#area-git) | G1–G4 | 4 | — |
| [Remote computers in Sessions and Threads](#area-remote) | RC1–RC3 | 3 | — |
| [Scheduled shell tasks](#area-st) | ST1 | 1 | — |
| [Browser · Local files](#area-br) | BR1 | 1 | — |
| [IDE · Changes](#area-ide1) | IDE1 | 1 | IDE1 |
| [Kubernetes · Configuration](#area-k1) | K1 | 1 | K1 |
| [Agents · Rendering](#area-ag1) | AG1 | 1 | AG1 |
| [Connections · Search](#area-db3) | DB3 | 1 | DB3 |
| [CI/CD · Accounts](#area-ci1) | CI1 | 1 | CI1 |

### How to use this backlog

Start with the 16 P0 entries. Check each prerequisite before starting a dependent task. Record a build, test result, reviewer, unresolved risk and evidence link for each acceptance decision. Section 7 groups tasks into suggested delivery batches. The owner is the proposed responsible team. Each area lists the first files to inspect.

The A–F app areas describe current usability problems. X1–X12 preserve a separate set of original product ideas. New behavior requires an explicit decision and a way for users to keep their current workflow.

## 7. Delivery batches and decisions

The table groups work for review. Several batches can proceed together once their prerequisites are available. Tasks can appear in more than one review. Check the dependency list on each task before assigning work.

| Proposed review | Include | Required handoff |
| --- | --- | --- |
| Baseline | BASE1–BASE5, D1, Z1 | Isolated build pair, current workflow recordings, open regressions and protected local edits |
| Security clarity | SEC1–SEC18, Q1–Q2 | One report with reconciled counts, actual scope, actionable unknowns and a verified route to evidence |
| Independent comparisons | Q3–Q10 | Paired reports, independent decisions, uncertainty and a prioritized discrepancy list. Keep unsupported comparisons open. |
| Persistent decisions | R1–R9, U1–U6 | Before and after history, policy preview, undo and a separate decision record for custom capabilities |
| Reporting and integrations | I1–I15 | CI status artifacts, provider-specific receipts, round-trip test and scale results. Review each provider separately. |
| Daily work | B1–B11, E1–E10 | Recorded interrupt and resume, fewer actions, keyboard parity and no duplicate writes |
| App-wide consistency | A1–A7, F1–F7 | Module-by-module review with light, dark, keyboard, narrow layout and accessibility evidence |
| Agents and resource use | C1–C9, D1–D9 | Parallel session log with usage decisions and a reproducible latency and resource comparison |
| Update continuity | M1–M4, M6–M7 | Separate timelines for surviving bridges, exited bridges and a remote connection, including the signed update |
| Optional experiences | X1–X12 | Six individual decisions, opt-in boundaries, prototypes and evidence that existing workflows still work |
| Every release | Z1–Z7 | Exact candidate, test record, known gaps, rollback, delivery evidence and post-release owner |

### Decisions with the largest impact

- Keep the current route and layout by default. Offer explicit task context and optional work modes. Confirm the default and migration before broader rollout.
- Decide whether “all” includes every accessible project or only roots of the current named project. Always preview the actual scope.
- Establish who owns shared policies, custom detection capabilities and exception expiry. Local filters must remain reversible and independent from team policy.
- Identify approved test destinations, matched exports, a signed candidate and the client versions for real integration checks. A fixture-only result remains labelled as such.
- For unattended work, choose which allowance governs stopping and how simultaneous workers share it. Inability to verify remaining capacity must be visible before offering an extension.

<a id="area-base"></a>

## Protect current behavior

Make it possible to prove that existing work, preferences and shortcuts survive each change.

**Proposed owner** · Product, QA and release engineering

**Starting points** · [`docs/RELEASE.md`](../../docs/RELEASE.md) · [`docs/design/guidelines/review-checklist.md`](../../docs/design/guidelines/review-checklist.md) · [`docs/contracts/api.md`](../../docs/contracts/api.md)

<a id="task-base1"></a>

### Task 1: BASE1 · Establish a reproducible comparison build

**P0 · Partial**

Prerequisites · None

- [ ] Record the tag, commit, local file inventory and versions of the daemon, UI and desktop shell.
- [ ] Keep v0.7.25 and the candidate in isolated test profiles. Record identical starting data for both.

**Verify:** A reviewer can reproduce the same starting screen and identify which binary handled each request.

<a id="task-base2"></a>

### Task 2: BASE2 · Protect the daily workflows

**P0 · Open**

Prerequisites · [BASE1](#task-base1)

- [ ] Capture the current keyboard, click and Back sequences for opening projects, switching agents, reviewing a PR, querying a table and opening a saved report.
- [ ] Turn those journeys into repeatable tests with selection, scroll, draft, permission and return-state assertions.

**Verify:** Both builds complete every existing route. Document every intentional visible difference with before and after evidence.

<a id="task-base3"></a>

### Task 3: BASE3 · Measure switching before redesigning it

**P0 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Record actions, module changes, repeated selections and time for interruption and return, failed build to responsible change, and finding to draft.
- [ ] Repeat with keyboard only, pointer only and a narrow window. Record wrong destinations separately.

**Verify:** Each journey has a reproducible baseline with its start, end, median, slow cases and lost state.

<a id="task-base4"></a>

### Task 4: BASE4 · Separate enhancements from behavior changes

**P0 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] List each proposed default, shortcut, view, persisted field and outbound action that could change a current habit.
- [ ] Keep the old route available. Place genuinely new behavior behind explicit activation and describe how to turn it off.

**Verify:** An existing profile opens unchanged. Disabling the new option preserves its original projects, files, sessions and shortcuts.

<a id="task-base5"></a>

### Task 5: BASE5 · Protect the main working directory during delivery

**P1 · Open**

Prerequisites · [BASE1](#task-base1)

- [ ] Inventory changes by owner and dependency, including new files, API mirrors, migrations, tests and docs.
- [ ] Define small, reversible review batches. Record unrelated local edits separately and keep them out of each batch.

**Verify:** Each batch has a file manifest, a test command and a rollback method that leaves other work intact.

<a id="area-sec"></a>

## Security coverage and evidence

Let a reviewer understand exactly what an existing report covers, where its evidence came from and which questions remain unanswered.

**Proposed owner** · Security product, IDE and report maintainers

**Starting points** · [`docs/features/security-scans.md`](../../docs/features/security-scans.md) · [`crates/otto-security/src/types.rs`](../../crates/otto-security/src/types.rs) · [`crates/otto-ide/src/http/security.rs`](../../crates/otto-ide/src/http/security.rs)

<a id="task-sec1"></a>

### Task 6: SEC1 · Publish an honest coverage matrix

**P0 · Open**

Prerequisites · [BASE1](#task-base1)

- [ ] Create a row per repository, language, selected check family and producer. Record requested scope, version, availability and completion.
- [ ] Distinguish SCA, SAST, DAST, secrets, configuration, history and edge reports. Separate unavailable, skipped, partial, failed and complete.

**Verify:** An unsupported Java check and a completed Go check with zero results have visibly different states and different JSON.

<a id="task-sec2"></a>

### Task 7: SEC2 · Reconcile one repository, a subset and all repositories

**P1 · Partial**

Prerequisites · [SEC1](#task-sec1)

- [ ] Save expected root IDs for a multi-folder project with duplicate folder names, exclusions and an offline root.
- [ ] Compare the scope preview, queued job, progress, saved result, history, export and CI summary.

**Verify:** Each selected root appears once. Empty selection starts nothing. An inaccessible root remains visible as incomplete.

<a id="task-sec3"></a>

### Task 8: SEC3 · Define what “all” means beyond one project

**P1 · Open**

Prerequisites · [SEC2](#task-sec2)

- [ ] Distinguish all eligible folders in one project from all permitted projects in a workspace. Preview exclusions and duplicate roots.
- [ ] Specify one child result per project and a rollup for cancellation, retry and partial completion.

**Verify:** A project shared by two views is counted once. A failed child remains visible and retry targets only that child.

<a id="task-sec4"></a>

### Task 9: SEC4 · Explain the Go checksum complaint

**P1 · Partial**

Prerequisites · [SEC1](#task-sec1)

- [ ] Keep absent file, absent version entry, metadata-only checksum, workspace checksum and permission failure distinct in saved diagnostics.
- [ ] Attach the reported repository, package, version if supplied, and original diagnostic. Never rewrite a user's module files during review.

**Verify:** A present go.sum with a missing entry is labelled correctly. Duplicate lines count once and other repositories keep their own status.

<a id="task-sec5"></a>

### Task 10: SEC5 · Separate dependency identity from impact

**P1 · Partial**

Prerequisites · [SEC1](#task-sec1)

- [ ] Show ecosystem, manifest, resolved version, dependency scope and available upgrade independently when supplied.
- [ ] Explain unresolved version, unrecognized severity, unavailable evidence and missing fix separately. Preserve the producer's original values.

**Verify:** A known version with unknown severity still shows its version. A recommendation without a specific upgrade stays under guidance.

<a id="task-sec6"></a>

### Task 11: SEC6 · Account for deep and repeated dependency paths

**P1 · Partial**

Prerequisites · [SEC5](#task-sec5)

- [ ] For supplied dependency trees, distinguish direct, nested only, both, multiple versions and repeated paths. Keep production and development views separate.
- [ ] Provide a path drill-down with counts, omitted branches and source metadata. Keep aliases and separate roots distinct.

**Verify:** A ten-level saved path remains traceable. Two versions of one package stay separate and 59 repeated rows for two versions can be explained.

<a id="task-sec7"></a>

### Task 12: SEC7 · Expose inventory completeness by ecosystem

**P1 · Open**

Prerequisites · [SEC6](#task-sec6)

- [ ] Record the exact inputs behind Go modules and workspaces, Maven and Gradle, npm workspaces, Svelte and Angular lockfiles, and Cargo workspaces.
- [ ] Classify declaration-only, resolved, partial and inconsistent snapshots. Preserve which modules and profiles were included.

**Verify:** Omitting a workspace manifest visibly changes completeness even when distinct package totals are unchanged. A declaration alone never becomes a runtime claim.

<a id="task-sec8"></a>

### Task 13: SEC8 · Show what source evidence actually establishes

**P1 · Partial**

Prerequisites · [SEC1](#task-sec1)

- [ ] Separate rule match, reported flow, reported call, partial trace, no call in recorded scope and unavailable evidence.
- [ ] Display the producer, revision, relevant root, original impact and explanation of confidence independently.

**Verify:** A source location alone has no invented chain. A truncated report identifies the last supplied step and why its evidence is partial.

<a id="task-sec9"></a>

### Task 14: SEC9 · Make reachability useful for every eligible row

**P1 · Partial**

Prerequisites · [SEC8](#task-sec8)

- [ ] Define the denominator for each check family. Give each unknown an explicit reason such as unsupported producer, incomplete build, missing input or unspecified evidence.
- [ ] Map existing supplied evidence to the row. Display unresolved cases as a review queue with the missing information named.

**Verify:** A sample mixing dependencies, source rows and secrets reconciles exactly. Lack of evidence never becomes an assurance of safety.

<a id="task-sec10"></a>

### Task 15: SEC10 · Preserve long, conditional and cross-repository traces

**P1 · Partial**

Prerequisites · [SEC9](#task-sec9)

- [ ] Use recorded examples with nested dependencies, conditional steps, repeated symbols, partial chains and reordered roots.
- [ ] Show the reported condition, step order, producer and scope. Disable jumps when the original destination is unavailable.

**Verify:** A 60-step report retains order after export and folder reorder. A missing target cannot open a same-named file in another repository.

<a id="task-sec11"></a>

### Task 16: SEC11 · Separate dynamic evidence from source and dependency evidence

**P1 · Open**

Prerequisites · [SEC1](#task-sec1)

- [ ] For existing authorized DAST reports, display environment label, time, coverage status and recorded limitations independently of static results.
- [ ] Keep sensitive request content out of lists, shared exports and follow-up drafts. Preserve existing confirmation and target boundaries.

**Verify:** A skipped or stale dynamic result cannot mark current coverage complete. Opening a saved report initiates no live activity.

<a id="task-sec12"></a>

### Task 17: SEC12 · Make test and historical secret reports reviewable

**P1 · Partial**

Prerequisites · [SEC1](#task-sec1)

- [ ] Separate test, helper, fixture, generated, history and current-file context. Show why each label was assigned and where it came from.
- [ ] Keep values masked in lists, snippets by default, exports, clipboard summaries, logs, agent context and tickets. Keep an explicit review path.

**Verify:** A harmless fixture and a similarly named production file remain independently reviewable. No blanket dismissal follows from a path label.

<a id="task-sec13"></a>

### Task 18: SEC13 · Open the correct location or explain why it is unavailable

**P1 · Partial**

Prerequisites · [SEC10](#task-sec10), [SEC12](#task-sec12)

- [ ] Recreate each reported open error with moved, deleted, historical, renamed, permission-limited and multi-root examples.
- [ ] Show revision, file, position and a clearly labelled current-checkout action. Keep the report open if the requested location fails.

**Verify:** A missing historical file stays readable as report metadata. Returning from a valid location restores the exact occurrence.

<a id="task-sec14"></a>

### Task 19: SEC14 · Keep filters from silently hiding work

**P1 · Partial**

Prerequisites · [SEC9](#task-sec9), [SEC12](#task-sec12)

- [ ] Test the initial view, reopened views, Needs review, Secrets shortcuts, severity exclusions, relevance, search, grouping and reset.
- [ ] Surface hidden counts and removable filters. Define view-only exclusions independently from project policy or CI decisions.

**Verify:** Secrets remain discoverable after a reachability filter. Hidden rows cannot be selected by accident. Export totals stay complete.

<a id="task-sec15"></a>

### Task 20: SEC15 · Reconcile groups, locations and actionable work

**P1 · Partial**

Prerequisites · [SEC14](#task-sec14)

- [ ] Reconstruct the reported 20-group case from saved counts where available. Label missing samples explicitly.
- [ ] Expose saved, visible, grouped, open, reviewed and in-progress totals separately. Show mixed evidence and fixes per child.

**Verify:** One group with eight occurrences and two distinct fixes can be expanded, reviewed and reconciled without inflating incident counts.

<a id="task-sec16"></a>

### Task 21: SEC16 · Give each finding a plain-language first view

**P2 · Open**

Prerequisites · [SEC15](#task-sec15)

- [ ] Show what was reported, why it may matter here, evidence limits, next decision and owner before raw metadata.
- [ ] Keep exact identifiers, source attribution, guidance and full report details one action away. Separate severity from confidence.

**Verify:** A reviewer can explain the row and its uncertainty without reading raw JSON. Expert detail remains available.

<a id="task-sec17"></a>

### Task 22: SEC17 · Protect results across refresh, cancellation and retry

**P2 · Open**

Prerequisites · [SEC2](#task-sec2)

- [ ] Model queued, running, partial, cancelled, failed and completed states per repository. Identify the specific selected report while a newer one runs.
- [ ] Keep the last complete result accessible. Preserve per-root errors and interrupted work after relaunch.

**Verify:** A delayed response cannot attach old findings to a new report. Cancelling one job leaves unrelated history usable.

<a id="task-sec18"></a>

### Task 23: SEC18 · Make rule and data freshness visible

**P2 · Open**

Prerequisites · [SEC1](#task-sec1)

- [ ] Expose the active rule package, advisory data revision, source, last successful refresh and stale or offline state in report metadata.
- [ ] Specify the CDN update lifecycle, provenance, compatibility, atomic activation and rollback to last known good content.

**Verify:** Offline, interrupted and incompatible updates retain a named usable version or a clear unavailable state. Old reports retain their original versions.

<a id="area-qual"></a>

## Independent quality comparisons

Establish which differences survive independent review on the same revision, and what action each discrepancy warrants.

**Proposed owner** · QA, report maintainers and independent reviewers

**Starting points** · [`docs/testing/security-review-comparison.md`](../../docs/testing/security-review-comparison.md) · [`docs/testing/compare-review-reports.md`](../../docs/testing/compare-review-reports.md) · [`examples/security-review/lint/README.md`](../../examples/security-review/lint/README.md) · [`docs/testing/dependency-inventory.md`](../../docs/testing/dependency-inventory.md)

<a id="task-q1"></a>

### Task 24: Q1 · Turn the original complaints into review cases

**P0 · Open**

Prerequisites · [BASE1](#task-base1)

- [ ] Create a private case register for test secrets, inaccessible evidence, unassessed rows, missing checksums, unknown dependencies, hidden categories and the HTML relevance question.
- [ ] Record observed state, expected behavior, source report ID, missing evidence, reviewer and disposition. Use scrubbed equivalents in public tests.

**Verify:** Every complaint links to a reproducible case or an explicit missing artifact. The HTML case remains undecided until its reported context is available.

<a id="task-q2"></a>

### Task 25: Q2 · Separate reporting fixtures from accuracy evidence

**P0 · Partial**

Prerequisites · [Q1](#task-q1)

- [ ] Catalogue the three pinned public repositories, four lint outputs and private manifest summaries. Record license, provenance and permitted use.
- [ ] Label each as inventory, report fidelity, adjudicated lint or adjudicated Security. Keep synthetic throughput data in a separate set.

**Verify:** The 16 imported lint observations count toward fidelity only. No security precision or recall is derived from them.

<a id="task-q3"></a>

### Task 26: Q3 · Obtain comparable existing Security reports

**P0 · Blocked**

Prerequisites · [Q2](#task-q2)

- [ ] Set minimum evidence, acceptable uncertainty and regression thresholds before reviewing results. Register independent saved exports from Otto, Snyk, Semgrep, Aikido, Mend, CodeQL and Dependabot where available. Track access and export gaps separately for each product.
- [ ] Require comparable repository identity, revision, roots, scope, tool version, rule snapshot, date, completion and suppression policy. Record unavailable comparisons as blocked.

**Verify:** At least one independently produced, comparable pair is present for each claimed comparison. An Otto re-export of another tool's report cannot qualify.

<a id="task-q4"></a>

### Task 27: Q4 · Create a representative evidence register

**P1 · Open**

Prerequisites · [Q2](#task-q2)

- [ ] Separate everyday project reports from independently labelled reference cases. Partition both by Go, Java, Angular, Svelte, Rust, single and multi-repository projects, production, test, generated and historical code.
- [ ] Include reviewed positive and negative decisions, uncertain cases, direct and transitive dependencies, alternative versions and deep conditional evidence where provided.

**Verify:** The register shows counts, missing cells and independent labels. Hundreds of copies of one row contribute one unique case.

<a id="task-q5"></a>

### Task 28: Q5 · Reconcile the documents before judging disagreements

**P1 · Partial**

Prerequisites · [Q3](#task-q3)

- [ ] Preserve producer IDs, rule, file, columns, counts, status and priority. Keep CVE aliases distinct from CWE categories. A shared category alone cannot establish a match. Account for omitted roots and unsupported result shapes.
- [ ] Partition precise matches, same-line ambiguities, one-sided entries, multiplicity changes and unmatched metadata. Never pair rows by order.

**Verify:** Input totals balance for both sides. Conflicting revisions stop the comparison and missing provenance remains explicitly unverified.

<a id="task-q6"></a>

### Task 29: Q6 · Explain why each one-sided observation differs

**P1 · Open**

Prerequisites · [Q5](#task-q5)

- [ ] Add a review row with both source references, human explanation and one reason from scope, version, policy, suppression, grouping, import loss, evidence quality, confirmed disagreement or unknown.
- [ ] Separate documented causes from hypotheses. Link the decision, evidence and follow-up owner.

**Verify:** Every one-sided occurrence has a supported cause or an unresolved label. The screen never calls an unmatched row a miss automatically.

<a id="task-q7"></a>

### Task 30: Q7 · Adjudicate disagreements independently

**P1 · Open**

Prerequisites · [Q4](#task-q4), [Q6](#task-q6)

- [ ] Assign two reviewers to a stratified sample with product names hidden where practical. Record decisions and evidence independently.
- [ ] Reconcile conflicts and preserve the disagreement history. Distinguish confirmed issue, false positive, accepted risk, duplicate, irrelevant and undecided.

**Verify:** The same reviewed sample can be reconstructed from the record. An accepted risk cannot count as a false positive.

<a id="task-q8"></a>

### Task 31: Q8 · Publish a defensible scorecard

**P1 · Open**

Prerequisites · [Q7](#task-q7)

- [ ] Report counts and denominators by ecosystem and family for confirmed precision, incorrect share, unresolved share, evidence completeness and repeat alerts.
- [ ] Report recall only with an independent known-positive denominator. Include sample sizes, intervals, time to decision, runtime, CPU, memory and model calls as separate measures.

**Verify:** A zero denominator displays unavailable. A second reviewer reproduces each number. Comparisons outside matched scope remain blank.

<a id="task-q9"></a>

### Task 32: Q9 · Keep quality improvements from regressing

**P2 · Open**

Prerequisites · [Q8](#task-q8)

- [ ] Split development and held-out cases by repository and incident family. Freeze labels and record additions by reason.
- [ ] Turn each verified reporting discrepancy into a regression case with an owner. Show before and after counts per slice on each candidate.

**Verify:** An intentionally reintroduced duplicate or lost column fails the appropriate test. A faster import alone cannot improve the accuracy grade.

<a id="task-q10"></a>

### Task 33: Q10 · Set a commercial quality decision for each claim

**P2 · Open**

Prerequisites · [Q8](#task-q8)

- [ ] Apply the thresholds recorded in Q3. Preserve failed comparisons and record any proposed change to the criteria for a future evaluation.
- [ ] Publish stronger, weaker, inconclusive and unsupported areas with examples and next owner. Include review cost and repeat-alert rate.

**Verify:** A release note can cite paired results for each claim. No ranking appears for a product with unavailable evidence.

<a id="area-rev"></a>

## Review decisions and repeat alerts

Ask for a decision once per relevant occurrence. Preserve the reasoning and explain any reopening.

**Proposed owner** · Security UX, state and IDE

**Starting points** · [`crates/otto-security/src/triage.rs`](../../crates/otto-security/src/triage.rs) · [`crates/otto-security/src/triage/tests.rs`](../../crates/otto-security/src/triage/tests.rs) · [`crates/otto-state/migrations/0289_ide_security_reviews.sql`](../../crates/otto-state/migrations/0289_ide_security_reviews.sql) · [`ui/src/modules/ide/security/SecurityFindingGroup.svelte`](../../ui/src/modules/ide/security/SecurityFindingGroup.svelte)

<a id="task-r1"></a>

### Task 34: R1 · Document the decision lifecycle

**P1 · Partial**

Prerequisites · [SEC15](#task-sec15)

- [ ] Map current open, in-progress, not-relevant and false-positive states across UI, editor, JSON, SARIF and CI.
- [ ] Add separate confirmed, deferred, accepted-risk and duplicate semantics with an explicit compatibility mapping for old clients.

**Verify:** Every occurrence has one primary state. Only an explicit incorrect-report decision increments the false-positive count.

<a id="task-r2"></a>

### Task 35: R2 · Carry decisions across irrelevant edits

**P1 · Partial**

Prerequisites · [R1](#task-r1)

- [ ] Build regression fixtures for inserting lines, editing an unrelated function, moving an unchanged unique span and reordering project roots.
- [ ] Verify suppressions and PR associations follow the same supported occurrence after restart. Preserve project isolation.

**Verify:** Reopening an unchanged location creates no new badge, notification, editor item or ticket. Another project remains independent.

<a id="task-r3"></a>

### Task 36: R3 · Reopen when the basis of a decision changes

**P1 · Partial**

Prerequisites · [R2](#task-r2)

- [ ] Record cases for changed evidence, changed installed version, different dependency scope, altered reported span and identical repeated blocks.
- [ ] Explain which recorded field changed. Show the prior decision alongside the reopened item without reusing an ambiguous match.

**Verify:** A changed item returns once, with a reason. Two similar occurrences cannot inherit one another's decision.

<a id="task-r4"></a>

### Task 37: R4 · Handle moves and cosmetic changes conservatively

**P2 · Open**

Prerequisites · [R3](#task-r3)

- [ ] Define reviewer-confirmed continuity for a file rename, a formatting-only edit and a surrounding change that affects interpretation.
- [ ] Present uncertain carryovers for review with old and new references and an undo action. Keep ambiguity visible.

**Verify:** A confirmed move preserves the reason and prior owner. A different meaning or uncertain identity leaves review open.

<a id="task-r5"></a>

### Task 38: R5 · Protect imported and legacy report history

**P1 · Partial**

Prerequisites · [R3](#task-r3)

- [ ] Document which records lack stable occurrence keys. Add a reviewable continuity proposal for reimported reports with sufficient provenance.
- [ ] Keep older project suppressions visible with original scope. Explain why an unmatched import requires review.

**Verify:** Identical file names in two roots do not share a suppression. Reimport without trustworthy identity never silently hides a new result.

<a id="task-r6"></a>

### Task 39: R6 · Make bulk decisions safe under concurrency

**P1 · Partial**

Prerequisites · [R1](#task-r1)

- [ ] Exercise selected rows, displayed groups, all matching groups, hidden severities and off-page selections.
- [ ] Race two reviewers, refresh during submission and retry after a lost response. Return a recoverable conflict and preserve the original selection when possible.

**Verify:** A stale member causes no partial write. Retry cannot duplicate an event or alter an unselected occurrence.

<a id="task-r7"></a>

### Task 40: R7 · Keep a decision history reviewers can inspect

**P2 · Open**

Prerequisites · [R1](#task-r1)

- [ ] Persist actor, time, scope, reason, source report, external link and previous state for each transition with an additive migration.
- [ ] Add history, restoration and optional time-limited exceptions. Keep sensitive reasons out of aggregate CI logs.

**Verify:** Expiry requests reassessment once. Restoring an item preserves the earlier record and survives restart and rollback.

<a id="task-r8"></a>

### Task 41: R8 · Align every surface with the same decision

**P1 · Partial**

Prerequisites · [R2](#task-r2), [R6](#task-r6)

- [ ] Compare the inbox, IDE diagnostics, badges, review panel, Home, exports and notifications after suppression, PR creation and restore.
- [ ] Give in-progress work a discoverable queue with owner and link. Deduplicate repeated delivery across devices.

**Verify:** A linked PR removes the item from new work without erasing it. Refreshing or reopening the project does not resurface it as new.

<a id="task-r9"></a>

### Task 42: R9 · Record ownership and response expectations

**P2 · Open**

Prerequisites · [R7](#task-r7)

- [ ] Add optional assignee, due date, snooze and reason to review tasks. Define team visibility and handoff.
- [ ] Use the existing notification inbox to surface overdue work once and link to the recorded evidence.

**Verify:** Reassignment removes stale reminders. The new owner sees only items they can access.

<a id="area-rule"></a>

## Custom rules and team policy

Let people predict whether their change affects their own view, a team decision or the information a producer can supply.

**Proposed owner** · Security product, IDE settings and CI

**Starting points** · [`ui/src/modules/ide/security/reviewRules.ts`](../../ui/src/modules/ide/security/reviewRules.ts) · [`ui/src/modules/ide/security/SecurityReviewRules.svelte`](../../ui/src/modules/ide/security/SecurityReviewRules.svelte) · [`examples/security-review/otto-review-rules.json`](../../examples/security-review/otto-review-rules.json) · [`examples/security-review/review-policy.json`](../../examples/security-review/review-policy.json)

<a id="task-u1"></a>

### Task 43: U1 · Separate three meanings of a rule

**P0 · Partial**

Prerequisites · [SEC1](#task-sec1)

- [ ] Name the existing saved view, a CI decision policy and a producer-supplied detection rule separately across onboarding, settings and help.
- [ ] Describe the input, output, owner, version and possible side effect of each. Show which capabilities are unavailable.

**Verify:** A user can tell whether saving an item changes a view, changes a build decision, or requires a distinct producer capability.

<a id="task-u2"></a>

### Task 44: U2 · Make local review rules reusable

**P1 · Partial**

Prerequisites · [U1](#task-u1)

- [ ] Verify create, edit, duplicate, delete, preview, apply, reset and JSON round-trip on multiple projects and devices.
- [ ] Keep explicit preview totals for all pages, hidden severities and reviewed rows. Explain invalid conditions and name collisions.

**Verify:** The exported examples reproduce the same view on an equivalent report. Applying a rule changes no stored decision.

<a id="task-u3"></a>

### Task 45: U3 · Support richer filters on saved evidence

**P2 · Open**

Prerequisites · [U2](#task-u2)

- [ ] Specify optional producer, repository, path context, package, exact identifier, review state and owner filters for saved reports.
- [ ] Add a readable preview with exclusions, missing fields and expected counts. Preserve compatibility with the four-field format.

**Verify:** A reviewer can isolate test-context rows for one producer without changing the project default or hiding other rows permanently.

<a id="task-u4"></a>

### Task 46: U4 · Govern shared rule collections

[Proposed ownership, inheritance, rollback and approval matrix](../testing/report-policy-ownership.md)

**P2 · Open**

Prerequisites · [U2](#task-u2)

- [ ] Define personal, project and organization scope, inheritance, overrides, ownership, draft review and immutable versions.
- [ ] Preview a proposed change against existing saved reports. Record who promoted it and keep rollback available.

**Verify:** Two projects can pin different versions. An unauthorized edit is rejected and rollback recreates the prior preview.

<a id="task-u5"></a>

### Task 47: U5 · Define custom detection as an unmet product requirement

**P0 · Decision**

Prerequisites · [U1](#task-u1)

- [ ] Document expected supported languages, authoring audience, responsible producer, review ownership and version provenance at product level.
- [ ] Separate producer capabilities from Otto's local view editor. Require independently supplied acceptance evidence before advertising custom detection.

**Verify:** A signed-off capability matrix identifies supported, missing and unverified cells. A filter or import demo cannot close the detection requirement.

<a id="task-u6"></a>

### Task 48: U6 · Explain policy changes before adoption

**P2 · Open**

Prerequisites · [U4](#task-u4)

- [ ] Define exclusions, severity thresholds, unknown handling, exception expiry and new-work versus total-work policies.
- [ ] Add a read-only comparison of old and proposed decisions with versioned reasons. Preserve the current default until explicitly adopted.

**Verify:** The same report yields repeatable old and new results. A display preference never changes the build outcome.

<a id="area-int"></a>

## Automation, integrations and release-scale reporting

Keep the same status and provenance across CI, issue tracking, code review, MCP and large saved reports.

**Proposed owner** · CI, integrations, platform and performance

**Starting points** · [`docs/testing/security-review-ci.md`](../../docs/testing/security-review-ci.md) · [`docs/testing/security-report-scale.md`](../../docs/testing/security-report-scale.md) · [`ui/scripts/security-review-status.mjs`](../../ui/scripts/security-review-status.mjs) · [`ui/src/modules/ide/security/SecurityHandoff.svelte`](../../ui/src/modules/ide/security/SecurityHandoff.svelte)

<a id="task-i1"></a>

### Task 49: I1 · Define a stable CI result contract

**P1 · Partial**

Prerequisites · [SEC2](#task-sec2), [R1](#task-r1)

- [ ] Keep the current aggregate command compatible. Specify schema version, run ID, scope, revision, policy version, completion, timestamps and artifact references in a companion manifest.
- [ ] Test pass, policy failure, incomplete and invalid input with exit codes 0, 1, 2 and 3. Reject malformed or inconsistent totals.

**Verify:** An empty incomplete report cannot turn green. Existing consumers keep reading the original counts format.

<a id="task-i2"></a>

### Task 50: I2 · Separate a standalone job from a saved-count check

**P1 · Open**

Prerequisites · [I1](#task-i1)

- [ ] Specify a noninteractive job contract for a single project or explicit project set, independent of an open desktop view. Distinguish a new job from evaluating existing artifacts.
- [ ] Track queued, active, cancelled, timed out, partial and finished states. Keep machine JSON on standard output and human diagnostics separate.

**Verify:** A clean CI runner without the desktop starts, follows and cancels a job by ID. A completed run supplies a fresh report for that revision. Simulated jobs only verify the contract.

<a id="task-i3"></a>

### Task 51: I3 · Prevent stale or mismatched CI passes

**P1 · Open**

Prerequisites · [I1](#task-i1)

- [ ] Bind artifact identity to repository, revision, project set, producer configuration, freshness and expected build ID.
- [ ] Check swapped inputs, stale results, missing projects on both sides, duplicate roots and incompatible baselines.

**Verify:** Only a complete comparable pair produces a change verdict. Every other result explains why it is incomplete or invalid.

<a id="task-i4"></a>

### Task 52: I4 · Prove the Jenkins workflow end to end

**P1 · Partial**

Prerequisites · [I2](#task-i2), [I3](#task-i3)

- [ ] Prepare an isolated Jenkins acceptance job using saved fixtures and the versioned contract. Include cancellation, timeout, artifact retention and retry.
- [ ] Map the result to the build summary and a link back into the correct Otto report. Keep private comments and code out of logs.

**Verify:** An approved test controller demonstrates all four result classes. A build reference pasted into a draft is insufficient evidence.

<a id="task-i5"></a>

### Task 53: I5 · Make Jira follow-up durable

**P1 · Partial**

Prerequisites · [R8](#task-r8)

- [ ] Preview project, issue type, required fields, audience and sanitized content. Bind the confirmed ticket to the report and occurrence after creation.
- [ ] Recover a lost response, update an existing issue and reconcile closure, permissions loss and deletion.

**Verify:** Two submissions and one restart create a single issue in an approved test project. The same link appears after relaunch.

<a id="task-i6"></a>

### Task 54: I6 · Make suggested fixes reviewable

**P1 · Partial**

Prerequisites · [R8](#task-r8)

- [ ] Separate producer guidance, a known upgrade and an agent-drafted change. Show affected files, branch, author, test evidence and remaining uncertainty.
- [ ] Require review of the actual diff before publishing. Preserve dirty files and support abandoning the draft.

**Verify:** Opening a suggestion changes no files or remote state. A rejected suggestion leaves the original review item untouched.

<a id="task-i7"></a>

### Task 55: I7 · Verify repository and branch selection on each forge

**P1 · Partial**

Prerequisites · [I6](#task-i6)

- [ ] Test GitHub, GitLab and Bitbucket separately for exact workspace, root, permissions, fork, base branch, head branch and existing PR or MR.
- [ ] Exercise preview, explicit confirmation, posting failure and retry using approved test destinations. Record unsupported connection types.

**Verify:** Each provider has its own pass or blocked entry. A nested repository never selects the outer repository accidentally.

<a id="task-i8"></a>

### Task 56: I8 · Keep ticket and PR status synchronized

**P1 · Open**

Prerequisites · [I5](#task-i5), [I7](#task-i7)

- [ ] Persist durable correlation IDs for project, occurrence, branch, issue and PR. Reconcile already-created work after interruption before offering to create it again.
- [ ] Model open, draft, merged, closed without merge, reopened, deleted and temporarily inaccessible states. Require appropriate review evidence for resolution.

**Verify:** Late or repeated updates do not duplicate tickets. A merged PR remains pending verification when the result is unknown.

<a id="task-i9"></a>

### Task 57: I9 · Connect Jenkins, Jira and Git in one review trail

**P2 · Open**

Prerequisites · [I4](#task-i4), [I8](#task-i8)

- [ ] Show the source report, ticket, proposed change, build, review and final disposition together with freshness and access state.
- [ ] Restore the exact report occurrence when returning from any linked destination.

**Verify:** A reviewer follows the entire journey without reselecting a project or exposing an inaccessible issue title.

<a id="task-i10"></a>

### Task 58: I10 · Make MCP report access consistent with the UI

**P2 · Partial**

Prerequisites · [I1](#task-i1), [R8](#task-r8)

- [ ] Inventory current outward resources, tools and prompts against the UI and CLI. Define a scoped read-only result summary and stable paging for existing reports.
- [ ] Check role visibility, workspace identity, redaction, audit and existing approval requirements for any state change.

**Verify:** The same user sees the same counts in UI, CI and MCP. A read request cannot modify decisions or share evidence.

<a id="task-i11"></a>

### Task 59: I11 · Make import and export loss measurable

**P1 · Partial**

Prerequisites · [SEC15](#task-sec15)

- [ ] Reconcile received, excluded, unsupported, duplicate and saved rows. Exercise indexed rules, multiple producers, same-line columns, missing roots and failed runs.
- [ ] Preserve partial status on re-export and verify suppression and priority accounting. Document any unsupported fields and size limits.

**Verify:** The four stored lint configurations round-trip 7, 5, 3 and 1 positions. A partial empty import remains incomplete in CI.

<a id="task-i12"></a>

### Task 60: I12 · Retain comparable provenance on export

**P2 · Open**

Prerequisites · [I11](#task-i11)

- [ ] Specify how to preserve revision, original producer, column units, root mapping and run identity without exposing private checkout URLs.
- [ ] Distinguish reported identity, verified identity and missing metadata. Test conflicting revisions and multi-root reorder.

**Verify:** An independent reviewer can reproduce a match. Missing identity remains visible and a conflicting revision is refused.

<a id="task-i13"></a>

### Task 61: I13 · Define storage and scale limits truthfully

**P2 · Partial**

Prerequisites · [I11](#task-i11)

- [ ] Measure 10,000-row interactive work, million and ten-million stored occurrences, and 100-million and billion-row cumulative lookup separately.
- [ ] Record peak memory, disk growth, cold and warm latency, concurrency, timeout, deduplication, recovery and unique case counts. Separate generated from recorded data.

**Verify:** Every chart names its denominator, units and operation. No cumulative workload is presented as one report or a count of validated issues.

<a id="task-i14"></a>

### Task 62: I14 · Design larger-than-current report handling

**P2 · Open**

Prerequisites · [I13](#task-i13)

- [ ] Document current per-report and file limits. Define user-visible paging, chunk progress, durable continuation, cancellation and duplicate handling.
- [ ] Test boundary sizes, interrupted batches, storage pressure and readers using an earlier completed result.

**Verify:** The last valid page and one entry beyond it have explicit outcomes. No partial import appears complete or silently replaces history.

<a id="task-i15"></a>

### Task 63: I15 · Keep routine review free of unnecessary model calls

**P2 · Open**

Prerequisites · [I13](#task-i13)

- [ ] Instrument search, grouping, comparison, filters, status and export with request counts, elapsed time and local resource use.
- [ ] Separate any optional generated explanation from deterministic processing and show its scope and cost before use.

**Verify:** The ordinary review journey records zero model requests. An optional draft has a separate visible invocation and can be cancelled.

<a id="area-b"></a>

## B · Fewer clicks and less switching

Let someone leave a task and come back to the same context with fewer repeated actions.

**Proposed owner** · Shell, IDE and workspace teams

**Starting points** · [`ui/src/lib/router.svelte.ts`](../../ui/src/lib/router.svelte.ts) · [`ui/src/lib/commandSearch.ts`](../../ui/src/lib/commandSearch.ts) · [`ui/src/lib/components/FloatingBar.svelte`](../../ui/src/lib/components/FloatingBar.svelte) · [`ui/src/shell/Palette.svelte`](../../ui/src/shell/Palette.svelte) · [`docs/features/ide.md`](../../docs/features/ide.md)

<a id="task-b1"></a>

### Task 64: B1 · Save a task within the current workspace

**P0 · Open**

Prerequisites · [BASE3](#task-base3), [BASE4](#task-base4)

- [ ] Define a stable task identity with optional issue, branch and worktree references. Keep task membership editable and a task-free path available.
- [ ] Add a persistence test for two tasks sharing a repository and two workspaces sharing a ticket label.

**Verify:** Switching tasks cannot mix workspace identities. No new mandatory setup precedes opening an existing project.

<a id="task-b2"></a>

### Task 65: B2 · Restore files, tabs and agent sessions

**P1 · Open**

Prerequisites · [B1](#task-b1)

- [ ] Capture session IDs, active view, open files, selections, pane sizes and unsaved-draft references through existing stores.
- [ ] Restore the selected item first and recover missing or changed resources individually. Preserve local and remote target identity.

**Verify:** Switch from task A to B, relaunch, return to A and verify three files, two agent providers, the correct selection and an unsaved draft.

<a id="task-b3"></a>

### Task 66: B3 · Restore supporting tools without replaying actions

**P1 · Open**

Prerequisites · [B2](#task-b2)

- [ ] Store safe references to saved queries, API requests, connections, Jenkins builds, Jira tickets, PRs and logs. Omit secret values, raw result bodies and transient tokens.
- [ ] Restore read-only destinations and explain unavailable access or expired context. Never re-execute a query, request, build or approval on restore.

**Verify:** An interrupted task reopens all available references with zero new mutations and a recoverable message for each missing item.

<a id="task-b4"></a>

### Task 67: B4 · Unify Back and Forward across surfaces

**P1 · Partial**

Prerequisites · [B2](#task-b2)

- [ ] Extend route history with typed anchors for scroll, filter, selected record, tab and focus. Respect each editor's own undo and navigation controls.
- [ ] Exercise thread → file → PR → build log → report, including browser Back, keyboard navigation and a deleted destination.

**Verify:** Back retraces the exact sequence and Forward replays navigation only. A new branch of navigation clears the obsolete forward trail.

<a id="task-b5"></a>

### Task 68: B5 · Make command search consistent everywhere

**P0 · Partial**

Prerequisites · [BASE3](#task-base3)

- [ ] Compare the desktop bar, palette sheet, pop-out and compact layouts for query ranking, permissions, keyboard selection and result actions.
- [ ] Expose loading, partial failure, retry and more results per source. Preserve custom shortcuts, history and ranking.

**Verify:** The same scoped query resolves the same accessible first hit in every surface. A failed source is distinguishable from no matches.

<a id="task-b6"></a>

### Task 69: B6 · Extend search across the task's artifacts

**P2 · Open**

Prerequisites · [B5](#task-b5)

- [ ] Inventory existing hits and fill gaps for conversations, files, symbols, PRs, issues, builds, saved query names, API requests, Vault and memory.
- [ ] Add source filters, safe previews, exact identifiers, continuation and cancellation of stale searches. Avoid storing private query text in search history.

**Verify:** A shared issue ID finds each connected artifact once. A late response from the previous workspace never replaces current results.

<a id="task-b7"></a>

### Task 70: B7 · Jump directly from a session to the right destination

**P1 · Partial**

Prerequisites · [B5](#task-b5)

- [ ] Test session title, folder, provider and repository lookup from both command surfaces. Include nested Git roots and spaces, Unicode and ampersands in names.
- [ ] Preserve foreground, hidden and remote visibility rules. Offer a disambiguation choice for multiple eligible destinations.

**Verify:** One command reaches the intended folder or deepest eligible repository. Returning preserves the live session and draft.

<a id="task-b8"></a>

### Task 71: B8 · Finish unrestricted IDE folder picking

**P0 · Partial**

Prerequisites · [BASE2](#task-base2)

- [ ] Verify All folders and discovered projects from an empty state and a live named project. Include hidden, arbitrary, non-Git and initially unverified folders.
- [ ] Exercise empty intermediate pages, later pages, cancellation, refresh, denied access, disconnected remote roots and a delayed project-store refresh.

**Verify:** A folder beyond the former cutoff can be selected after discovery fails. Saving then reopening never drops the new project.

<a id="task-b9"></a>

### Task 72: B9 · Detect languages after the folder opens

**P1 · Partial**

Prerequisites · [B8](#task-b8)

- [ ] Check Go utilities, nested Java modules, Angular, Svelte, Rust, Python, mixed projects and a folder with no language metadata.
- [ ] Show exactly which roots were recognized. Re-evaluate after manifest creation or change without overriding manual selections.

**Verify:** An arbitrary folder opens immediately. Adding a recognized manifest updates the relevant project without requiring a new project.

<a id="task-b10"></a>

### Task 73: B10 · Make Recent and Continue work across modules

**P2 · Open**

Prerequisites · [B3](#task-b3)

- [ ] Extend Home Recent with accessible files, saved queries, connections, PRs, interrupted tasks and completed work. Keep existing design entries and dashboard layouts.
- [ ] Deduplicate recent items and support removing history per device or workspace. Omit private request contents.

**Verify:** Continue returns to the last usable task and disabled sources explain why. Clearing history leaves original artifacts untouched.

<a id="task-b11"></a>

### Task 74: B11 · Move directly to a specific setting

**P2 · Open**

Prerequisites · [B5](#task-b5)

- [ ] Map individual setting names, synonyms and migrated links to stable control anchors. Preserve the caller and its current filter.
- [ ] Handle sheet mode, phone Back, disabled options, hidden roles and unsaved changes.

**Verify:** Searching for Terminal font focuses the exact field. Back restores the caller without saving or discarding pending edits.

<a id="area-e"></a>

## E · Connect existing features

Carry a task from issue to change to build to review, keeping its identity across tools.

**Proposed owner** · Shell, integrations and workflow teams

**Starting points** · [`docs/features/git.md`](../../docs/features/git.md) · [`docs/features/jira-confluence.md`](../../docs/features/jira-confluence.md) · [`docs/features/ci.md`](../../docs/features/ci.md) · [`docs/features/workflows.md`](../../docs/features/workflows.md) · [`docs/features/home.md`](../../docs/features/home.md) · [`docs/features/database-explorer.md`](../../docs/features/database-explorer.md)

<a id="task-e1"></a>

### Task 75: E1 · Define the identity of a linked work item

**P0 · Open**

Prerequisites · [B1](#task-b1)

- [ ] Map workspace, repository, branch, revision, worktree, issue, build, session, environment and report identifiers to existing canonical objects.
- [ ] Specify what happens on rename, deletion, same-name collision and lost access. Let people inspect, correct or remove inferred links.

**Verify:** Two repositories named alike cannot exchange links. Manual corrections survive refresh and workspace changes.

<a id="task-e2"></a>

### Task 76: E2 · Connect a Jira story to development and review

**P1 · Open**

Prerequisites · [E1](#task-e1), [B7](#task-b7)

- [ ] Allow a selected story to open its linked branch, IDE, agent sessions, diff and PR with the correct workspace preselected.
- [ ] Keep branch creation, worktree creation, sending prompts and posting updates explicit. Preserve a return link at every step.

**Verify:** A story with existing links reaches its review without reentering issue or repository names. A story without a branch opens a draft only.

<a id="task-e3"></a>

### Task 77: E3 · Connect failed builds to the exact change

**P1 · Open**

Prerequisites · [E1](#task-e1), [B4](#task-b4)

- [ ] Carry the Jenkins or provider build ID, revision, failed step, retained log position and related PR between existing views.
- [ ] Handle rebuilds, force-updated branches, expired logs and missing permissions. Mark suspected associations visibly.

**Verify:** Two builds of the same branch lead to their own revisions and logs. Returning never triggers a rebuild.

<a id="task-e4"></a>

### Task 78: E4 · Connect runtime evidence across tools

**P2 · Open**

Prerequisites · [E3](#task-e3)

- [ ] Support scoped links from logs and Kubernetes, cloud, container and API views to deployment, revision and time window.
- [ ] Preserve account, region, cluster, namespace and environment cues. Explain mismatched or missing joins.

**Verify:** A staging investigation cannot silently switch to production. Changing the active connection invalidates stale context.

<a id="task-e5"></a>

### Task 79: E5 · Standardize connection and environment selection

**P1 · Open**

Prerequisites · [BASE4](#task-base4)

- [ ] Inventory selectors in SSH, databases, brokers, API, cloud and CI. Reuse existing identity and permission checks in a consistent selector.
- [ ] Keep explicit environment indicators, last valid choices, favorites and reconnect options. Handle deleted, renamed and expired connections.

**Verify:** Two connections with the same label are distinguishable by scope. No fallback chooses a different environment silently.

<a id="task-e6"></a>

### Task 80: E6 · Make agent handoffs inspectable

**P2 · Open**

Prerequisites · [E1](#task-e1)

- [ ] Offer the selected file range, diff, log window, issue or finding as an editable context preview with source and freshness.
- [ ] Show included and withheld material, target agent, workspace and estimated cost when available. Keep drafts local until sent.

**Verify:** Cancelling sends nothing. A stale target or revoked source is rechecked before submission.

<a id="task-e7"></a>

### Task 81: E7 · Unify attention across Home, Agents and notifications

**P1 · Partial**

Prerequisites · [BASE2](#task-base2)

- [ ] Define one event identity for approvals, failures, blocked work, review requests and completed tasks. Reconcile source freshness and task ownership.
- [ ] Support resolve, retry and snooze with pending, denied and stale states. Preserve existing dashboard configuration and default landing page.

**Verify:** One approval arriving through three channels appears once. Resolving it elsewhere clears all active badges without a page reload.

<a id="task-e8"></a>

### Task 82: E8 · Return from an external action with a durable receipt

**P2 · Open**

Prerequisites · [E1](#task-e1)

- [ ] Record target, intended action, outcome, timestamp and a safe link for tickets, builds, reviews and workflow actions.
- [ ] Distinguish a confirmed failure from an unknown result, reconcile prior success and keep unsent changes editable.

**Verify:** A lost response followed by retry produces at most one outward action and a recoverable local receipt.

<a id="task-e9"></a>

### Task 83: E9 · Define graceful behavior when a connector is unavailable

**P2 · Open**

Prerequisites · [E5](#task-e5), [E7](#task-e7)

- [ ] Model offline, expired, forbidden, rate-limited, partial and retired sources per module. Preserve unaffected portions of a task.
- [ ] Show last update time, stale state and source-specific retry. Avoid indefinite spinners and global page resets.

**Verify:** Disconnecting Jira leaves the branch, file and build usable. Reconnection restores only that source and retains the selection.

<a id="task-e10"></a>

### Task 84: E10 · Prove the improvement on real daily journeys

**P1 · Open**

Prerequisites · [E2](#task-e2), [E3](#task-e3), [E7](#task-e7)

- [ ] Repeat the BASE3 journeys and compare actions, module changes, repeated selections, latency, failure recovery and lost drafts.
- [ ] Publish a per-journey result and undo changes that increase friction without a verified benefit.

**Verify:** Each priority journey removes at least one redundant action or selection, preserves every prior action and introduces no unintended writes.

<a id="area-a"></a>

## A · Visual clarity and density

Make the next action and the relevant information easier to see without removing commands.

**Proposed owner** · Design systems and module leads

**Starting points** · [`docs/design/guidelines/README.md`](../../docs/design/guidelines/README.md) · [`ui/src/lib/workspaceLooks.ts`](../../ui/src/lib/workspaceLooks.ts) · [`ui/src/shell/RightPanel.svelte`](../../ui/src/shell/RightPanel.svelte) · [`ui/src/lib/stores/rightPanel.svelte.ts`](../../ui/src/lib/stores/rightPanel.svelte.ts)

<a id="task-a1"></a>

### Task 85: A1 · Inventory visual friction across the whole product

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Capture representative screens in the shell, Home, Agents, Threads, IDE, Security, Git, CI, databases, API, infrastructure, product tools and Settings.
- [ ] List duplicate controls, permanent low-use actions, misleading state colors, dense text and competing panels with an owner per module.

**Verify:** Every current sidebar module appears in the inventory or has a recorded reason for exclusion. Each change has a before image.

<a id="task-a2"></a>

### Task 86: A2 · Simplify toolbars without losing commands

**P2 · Open**

Prerequisites · [A1](#task-a1)

- [ ] Apply the shared header and body, one main action, consistent overflow and explicit selection actions to the highest-friction pages first.
- [ ] Map every displaced action to a keyboard, pointer and touch path. Retain dangerous-action confirmations.

**Verify:** The original action inventory reconciles exactly after the change. No action depends on hover alone.

<a id="task-a3"></a>

### Task 87: A3 · Make hierarchy consistent in dense views

**P2 · Open**

Prerequisites · [A1](#task-a1)

- [ ] Align type scale, spacing, icon weight, selection, dividers, badges, truncation and semantic colors across tables and detail panes.
- [ ] Check light and dark themes, high contrast, increased text size and reduced motion. Keep data backgrounds opaque.

**Verify:** The same status has the same word, icon and token across modules. Text remains readable without relying on color.

<a id="task-a4"></a>

### Task 88: A4 · Offer reversible density choices

**P2 · Decision**

Prerequisites · [A3](#task-a3)

- [ ] Prototype compact and comfortable list density with the current layout as the initial default.
- [ ] Preserve row identity, selection, scroll and touch targets while changing density. Respect existing workspace looks and per-page choices.

**Verify:** Changing density and changing it back restores the same content and layout. A narrow display keeps controls reachable.

<a id="task-a5"></a>

### Task 89: A5 · Adapt existing workspace looks to the current task

**P2 · Decision**

Prerequisites · [B2](#task-b2), [A1](#task-a1)

- [ ] Prototype Develop, Supervise, Investigate, Plan and Focus presets as optional arrangements of existing modules.
- [ ] Store rail, panel, tabs, widths and selections separately from explicit favorites, hidden modules, order and theme.

**Verify:** Switching presets twice restores the prior view. Existing workspace looks and custom arrangements remain available.

<a id="task-a6"></a>

### Task 90: A6 · Reuse the shared inspector across modules

**P2 · Open**

Prerequisites · [E1](#task-e1), [A1](#task-a1)

- [ ] Extend the existing side panel registration to a file, thread, PR, issue, table and pod with identity, relationships, history and allowed actions.
- [ ] Lazy-load details, clear stale context on selection changes, support collapse and restore focus, and avoid duplicate detail panes.

**Verify:** Rapid changes never show the previous item's details. Closing the inspector returns focus to its originating row.

<a id="task-a7"></a>

### Task 91: A7 · Make Settings and navigation easier to scan

**P2 · Partial**

Prerequisites · [B11](#task-b11), [A2](#task-a2)

- [ ] Verify search labels, group counts, focus, long queries and clear actions. Keep role and workspace scope explicit.
- [ ] Offer contextual shortcuts to related settings and progressive disclosure without reordering explicit favorites.

**Verify:** A search begun at the bottom reveals the top match. Escape clears the filter without losing keyboard focus.

<a id="area-c"></a>

## C · Supervise several agents safely

Show who is working, what changed, where a person must intervene and why work paused.

**Proposed owner** · Agents, Threads, usage and session teams

**Starting points** · [`docs/features/threads.md`](../../docs/features/threads.md) · [`docs/features/threads-structured-runtime.md`](../../docs/features/threads-structured-runtime.md) · [`docs/features/thread-flows.md`](../../docs/features/thread-flows.md) · [`ui/src/modules/agents/AgentsInbox.svelte`](../../ui/src/modules/agents/AgentsInbox.svelte) · [`crates/otto-server/src/routes/handover.rs`](../../crates/otto-server/src/routes/handover.rs)

<a id="task-c1"></a>

### Task 92: C1 · Unify session identity across views

**P1 · Partial**

Prerequisites · [BASE2](#task-base2)

- [ ] Map terminal, conversation, structured thread, worker and parent identities across list, tiles, history, Home and reconnect.
- [ ] Keep provider-specific abilities explicit. Preserve draft, queue, active worker, split layout and scroll when switching supported views.

**Verify:** One session appears once in counts. Switching views never sends a second prompt or creates another process.

<a id="task-c2"></a>

### Task 93: C2 · Keep inbox ordering and keyboard focus trustworthy

**P1 · Partial**

Prerequisites · [C1](#task-c1)

- [ ] Repeat parent and worker search, grouping, needs-only, bulk selection and delayed terminal mount. Exercise IME and arrow navigation.
- [ ] Verify match counts and Enter against the first visible result. Keep focus in the list until deliberate activation.

**Verify:** A late terminal mount cannot steal input. A selected worker outside the filtered set cannot receive an unintended action.

<a id="task-c3"></a>

### Task 94: C3 · Supervise twenty simultaneous tasks

**P1 · Open**

Prerequisites · [C1](#task-c1), [E7](#task-e7)

- [ ] Show task, provider, state, elapsed activity, blockers, dependencies, next decision, cost and evidence freshness using existing views.
- [ ] Group children without burying a blocked worker. Distinguish user decisions from passive progress and stale updates.

**Verify:** A fixture with twenty active tasks exposes all blocked tasks, including child approvals, without opening each conversation.

<a id="task-c4"></a>

### Task 95: C4 · Produce evidence-linked completion summaries

**P1 · Open**

Prerequisites · [C3](#task-c3)

- [ ] Define a common summary for changed files, additions, removals, tests run, skipped and failed, cost, uncertainty and next actions.
- [ ] Link claims to diffs, command outcomes or source events. Distinguish reported, verified and unavailable evidence.

**Verify:** A stopped test run never appears passed. Review changes, verify and continue open the correct session and revision.

<a id="task-c5"></a>

### Task 96: C5 · Warn about overlapping edits

**P2 · Open**

Prerequisites · [C1](#task-c1), [E1](#task-e1)

- [ ] Compare recorded edit ownership across agents in the same checkout. Distinguish shared files, overlapping ranges and separate worktrees.
- [ ] Offer compare, coordinate and existing isolation actions. Withdraw stale warnings and never move work automatically.

**Verify:** Two agents changing the same range produce one warning. Equal paths in unrelated repositories produce none.

<a id="task-c6"></a>

### Task 97: C6 · Make checkpoints safe to inspect and restore

**P2 · Open**

Prerequisites · [C5](#task-c5)

- [ ] Reuse Local History, conversation branching and workflow checkpoints to record before and after references and agent ownership.
- [ ] Preview selected restoration, detect later user edits, preserve unrelated files and explain irreversible external effects.

**Verify:** Restoring one approved change leaves a later user edit, another agent's work and remote actions untouched.

<a id="task-c7"></a>

### Task 98: C7 · Offer reusable agent presets and model advice

**P2 · Decision**

Prerequisites · [C1](#task-c1)

- [ ] Map current provider, model, permissions and advanced preferences into named, editable presets.
- [ ] Compare speed, cost, quality, second opinion and remaining capacity when supported. Explain uncertainty and honor explicit choices.

**Verify:** Selecting a preset previews the effective configuration. Missing cost or quota stays unknown. No provider changes silently.

<a id="task-c8"></a>

### Task 99: C8 · Respect budgets for unattended work

**P1 · Open**

Prerequisites · [C3](#task-c3)

- [ ] Define an opt-in stop time, timezone, reserve percentage and check interval. Distinguish subscription windows, credits and token counts.
- [ ] Test the requested 30-minute checks, 40% reserve, 02:00 renewal decision, stale information, restarts, sleep and concurrent workers. Surface unsupported scheduling intervals.

**Verify:** A simulated 41% to 40% transition blocks further starts. Missing fresh data pauses extensions. The user can see the last reading and why work stopped.

<a id="task-c9"></a>

### Task 100: C9 · Expose a trustworthy work log

**P2 · Open**

Prerequisites · [C4](#task-c4), [C8](#task-c8)

- [ ] Show active, idle, waiting, done and failed workers, their assignments, last verified output and next checkpoint.
- [ ] Distinguish scheduled, actually running and stopped work. Provide safe individual and group pause, resume and cancel operations.

**Verify:** A closed session never appears to be still working. A blocked worker cannot make all siblings appear complete.

<a id="area-d"></a>

## D · Responsiveness, CPU and memory

Reduce measured delays and resource use while preserving live updates and working state.

**Proposed owner** · Performance, daemon and frontend teams

**Starting points** · [`docs/features/application-telemetry.md`](../../docs/features/application-telemetry.md) · [`ui/src/modules/agents/paneMountQueue.ts`](../../ui/src/modules/agents/paneMountQueue.ts) · [`ui/src/modules/threads/runtime/timelineWindow.svelte.ts`](../../ui/src/modules/threads/runtime/timelineWindow.svelte.ts) · [`docs/testing/security-report-scale.md`](../../docs/testing/security-report-scale.md)

<a id="task-d1"></a>

### Task 101: D1 · Define a repeatable performance baseline

**P0 · Open**

Prerequisites · [BASE3](#task-base3)

- [ ] Record machine, OS, architecture, power mode, display rate, app build, dataset and active windows. Separate cold, warm and cached runs.
- [ ] Measure from user input to usable content and stable focus. Record sample counts, median, p95, peak and steady memory, CPU and failed trials.

**Verify:** Two runs on the reference setup produce comparable traces. A microbenchmark is labelled separately from end-to-end timings.

<a id="task-d2"></a>

### Task 102: D2 · Measure startup and navigation costs

**P1 · Open**

Prerequisites · [D1](#task-d1)

- [ ] Capture desktop launch, daemon ready, first usable page, loaded-module switch, palette open, local results and thread switch.
- [ ] Attribute delays to startup, storage, network, rendering and focus. Retest the slowest segment after one targeted change.

**Verify:** The timing report includes first interaction and stale-data state. A blank shell cannot count as usable.

<a id="task-d3"></a>

### Task 103: D3 · Reduce idle work without losing updates

**P1 · Open**

Prerequisites · [D1](#task-d1)

- [ ] Inventory timers, duplicate subscriptions, hidden tabs, tray listeners, background refresh and battery behavior. Record steady idle CPU and wakeups.
- [ ] Coalesce equivalent reads, prioritize visible work and reconcile once after resume. Preserve necessary notifications and running jobs.

**Verify:** A hidden module stops redundant reads. One real approval still arrives and waking the app creates no request burst.

<a id="task-d4"></a>

### Task 104: D4 · Bound caches and retain the right views

**P2 · Open**

Prerequisites · [D2](#task-d2)

- [ ] Measure editor, terminal, thread and inspector memory over repeated open and close cycles. Set per-view retention budgets from measurements.
- [ ] Retain low-cost state, release inactive renderers safely, prefetch only likely permitted destinations and invalidate on identity change.

**Verify:** A dirty editor and terminal process survive view eviction. Memory stabilizes over repeated switches and no old workspace data flashes.

<a id="task-d5"></a>

### Task 105: D5 · Exercise large sessions and long histories

**P1 · Partial**

Prerequisites · [D1](#task-d1), [C2](#task-c2)

- [ ] Use deterministic local fixtures for 100 active sessions, 100,000 messages, nested workers, concurrent terminal streams and rapid event delivery.
- [ ] Measure input, scrolling, search, selection, active pane latency, memory and anchor restoration while other panes update.

**Verify:** The selected pane stays usable, the message anchor is stable and no event is dropped or duplicated after reconnect.

<a id="task-d6"></a>

### Task 106: D6 · Protect large data and code views

**P2 · Open**

Prerequisites · [D1](#task-d1)

- [ ] Create representative large diffs, folders, query results, multiline cells and report lists. Record row count, bytes and visible range.
- [ ] Measure paging, cancellation, copying, scrolling, resizing, keyboard navigation and reopen behavior. Avoid eager rendering of all rows.

**Verify:** The last row is reachable. Cancellation stops obsolete work. Hidden columns remain hidden after reopen.

<a id="task-d7"></a>

### Task 107: D7 · Make slow interactions diagnosable after the fact

**P2 · Open**

Prerequisites · [D1](#task-d1)

- [ ] Extend existing telemetry with an opt-in bounded recent-event history for latency, queue delay, CPU, memory and rendering stalls.
- [ ] Set size and retention limits. Exclude prompt bodies, queries, source, credentials and sensitive request fields. Provide local preview and clear.

**Verify:** A controlled stall is visible with timing and component context. The recorder remains bounded and clearing removes its local history.

<a id="task-d8"></a>

### Task 108: D8 · Keep performance gains across releases

**P1 · Open**

Prerequisites · [D2](#task-d2), [D3](#task-d3), [D5](#task-d5)

- [ ] Record reference measurements and agreed regression tolerances in the performance job. Separate local debug results from packaged WebKit results.
- [ ] Archive slow samples and hardware metadata. Assign regressions to a component and allow explicit time-bounded exceptions only with evidence.

**Verify:** A deliberately delayed interaction is reported by the correct test. Removing the delay restores the prior range.

<a id="task-d9"></a>

### Task 109: D9 · Measure search cost on misses and partial sources

**P2 · Open**

Prerequisites · [B6](#task-b6), [D1](#task-d1)

- [ ] Measure a common hit, rare hit, no result, cancelled query and delayed remote source over large real-shaped indexes.
- [ ] Bound work per source and expose continuation. Preserve ranking, permissions and fresh results during rapid typing.

**Verify:** A miss cannot block the next query. The last input owns the displayed results and every permitted page remains reachable.

<a id="area-f"></a>

## F · Commercial polish and accessibility

Make every supported journey usable with a keyboard, long content, disrupted connections and different displays.

**Proposed owner** · Design QA, shared UI and desktop teams

**Starting points** · [`docs/design/guidelines/accessibility.md`](../../docs/design/guidelines/accessibility.md) · [`docs/design/guidelines/review-checklist.md`](../../docs/design/guidelines/review-checklist.md) · [`ui/e2e/helpers.ts`](../../ui/e2e/helpers.ts) · [`ui/e2e/a11y-baseline.json`](../../ui/e2e/a11y-baseline.json)

<a id="task-f1"></a>

### Task 110: F1 · Design the full lifecycle of every page

**P1 · Open**

Prerequisites · [A1](#task-a1)

- [ ] List loading, first use, empty filter, success, stale, partial, permission loss, offline and retry states for each module.
- [ ] Give each empty page one useful next step. Keep populated details visible during recoverable failures.

**Verify:** A failed source never masquerades as an empty list. Retrying one card preserves other selections and drafts.

<a id="task-f2"></a>

### Task 111: F2 · Make errors actionable and safe to share

**P1 · Open**

Prerequisites · [F1](#task-f1)

- [ ] Replace raw errors in high-frequency paths with what failed, affected scope, preserved work and recovery. Retain scrubbed diagnostics on demand.
- [ ] Distinguish denied access, unsupported capability, bad input, lost connection and stale data. Avoid duplicate alerts.

**Verify:** A reviewer can recover from each sample with one clear action or explain why intervention is needed. Copying diagnostics excludes sensitive fields.

<a id="task-f3"></a>

### Task 112: F3 · Make keyboard navigation and focus predictable

**P1 · Partial**

Prerequisites · [C2](#task-c2), [A2](#task-a2)

- [ ] Walk every priority journey with Tab, Shift-Tab, arrows, Escape, Enter, Back and platform shortcuts. Check composition and terminal key ownership.
- [ ] Fix delayed mounts, dialog stacking, popovers, focus return and offscreen selections. Preserve native editor and terminal commands.

**Verify:** Each action remains keyboard accessible. A delayed child cannot capture focus and cancelling a dialog returns to the exact caller.

<a id="task-f4"></a>

### Task 113: F4 · Establish accessibility coverage with evidence

**P1 · Open**

Prerequisites · [F3](#task-f3)

- [ ] Capture route-specific serious and critical violations, including dialogs, menus, partial errors and dynamic search states. Review the empty baseline explicitly.
- [ ] Correct blockers, test VoiceOver names and announcements, and record reviewed exceptions with owners. Avoid hiding regressions by widening baselines.

**Verify:** Critical issues fail on every covered route. A newly introduced serious issue is caught on each baselined route.

<a id="task-f5"></a>

### Task 114: F5 · Fit real content on small and large displays

**P1 · Partial**

Prerequisites · [A3](#task-a3)

- [ ] Exercise phone, tablet, desktop, landscape, zoom, RTL, long unbroken paths, localized text and large menus in light and dark themes.
- [ ] Clamp overlays into the viewport, bound their height and retain scroll to the last item. Verify label contrast and reduced motion.

**Verify:** Viewport assertions pass for every priority menu. No horizontal page overflow or unreachable action appears at the narrowest supported width.

<a id="task-f6"></a>

### Task 115: F6 · Protect editing continuity through interruption

**P2 · Open**

Prerequisites · [B3](#task-b3)

- [ ] Cover unsaved text, selections, pending forms, partial uploads, modal drafts, editor previews and disconnected remote targets.
- [ ] Expose recovery and conflict choices explicitly. Restore safe state after crash or update without replaying outbound actions.

**Verify:** A forced interruption of a test profile loses no acknowledged draft. A changed external object requires reconciliation.

<a id="task-f7"></a>

### Task 116: F7 · Finish copy, discoverability and onboarding

**P2 · Open**

Prerequisites · [F1](#task-f1), [B11](#task-b11)

- [ ] Unify names for projects, workspaces, sessions, threads, reports, groups, occurrences and review states. Match help, shortcuts and visible controls.
- [ ] Check first project, first agent, first connection and first saved report. Preserve skip and return paths for existing users.

**Verify:** A new profile reaches each first task through visible controls. Updated screenshots and help links match the installed build.

<a id="area-mcp"></a>

## MCP, update continuity and LAN reliability

Distinguish local bridge loss, daemon interruption and remote connection failure, then prove recovery for each.

**Proposed owner** · Desktop, daemon, MCP and QA

**Starting points** · [`docs/features/mcp-control-plane.md`](../../docs/features/mcp-control-plane.md) · [`docs/features/remote-mcp.md`](../../docs/features/remote-mcp.md) · [`crates/ottod/src/mcp_tools/reconnect.rs`](../../crates/ottod/src/mcp_tools/reconnect.rs) · [`scripts/test-mcp-restart.mjs`](../../scripts/test-mcp-restart.mjs)

<a id="task-m1"></a>

### Task 117: M1 · Identify which process disappears during an update

**P0 · Open**

Prerequisites · [BASE1](#task-base1)

- [ ] Record a redacted timeline for desktop, daemon, session, per-session bridge, standard streams, client and remote host in an isolated installation.
- [ ] Separate window close, app restart, daemon restart, sleep and actual application replacement. Mark which processes survive.

**Verify:** Every interruption has an expected lifecycle and an observed process outcome. An unavailable service is distinguishable from a terminated bridge.

<a id="task-m2"></a>

### Task 118: M2 · Verify recovery while local bridges survive

**P1 · Partial**

Prerequisites · [M1](#task-m1)

- [ ] Repeat the isolated two-client restart check with short and extended interruptions. Verify bounded retry, notifications, denied access and clean shutdown.
- [ ] Observe a real supported local client refreshing its tool list after the daemon returns. Preserve session identity and pending approvals.

**Verify:** Both clients regain the correct catalog without an unrelated user call. No write is replayed and revocation still takes effect.

<a id="task-m3"></a>

### Task 119: M3 · Preserve local client continuity when a bridge exits

**P1 · Open**

Prerequisites · [M1](#task-m1)

- [ ] Evaluate a stable client-owned launch path and a supported reconnect path using the observed lifecycle. Document compatibility with old and new versions.
- [ ] Restore only supported connections. Where a client needs manual reconnection, expose that state and one precise recovery action.

**Verify:** A killed bridge test records automatic recovery or an explicit remaining limitation for each client. A catalog retry alone cannot pass this task.

<a id="task-m4"></a>

### Task 120: M4 · Verify the signed desktop update on a real Mac

**P1 · Blocked**

Prerequisites · [M2](#task-m2), [M3](#task-m3)

- [ ] Prepare an approved isolated old-to-candidate update with two active local sessions, one pending approval and an interrupted read.
- [ ] Record actual reconnection times, tool availability, session identity, pending actions, rollback and prior-version compatibility.

**Verify:** Evidence includes the installed build IDs and a continuous client timeline. Both sessions remain usable with no repeated side effect.

<a id="task-m5"></a>

**Task 121 · M5 removed from scope on 14 December 2026.** The owner dropped concurrent direct Claude Code LAN reproduction. No acceptance or verification is claimed. M6 still covers the effect of local and remote interruptions separately.

<a id="task-m6"></a>

### Task 122: M6 · Separate LAN and local interruption behavior

**P1 · Open**

Prerequisites · [M1](#task-m1)

- [ ] Test a local app-only restart while the remote host remains available, then separately observe a host update, network interruption and host sleep.
- [ ] Show reconnecting, unavailable, changed configuration and denied states per connection. Preserve existing network and approval defaults.

**Verify:** The LAN client remains connected through an unrelated local restart. Host downtime is visible and recovery is measured independently.

<a id="task-m7"></a>

### Task 123: M7 · Keep onboarding instructions and diagnostics current

**P2 · Partial**

Prerequisites · [M2](#task-m2)

- [ ] Compare the shared client ZIP, built-in setup, hostname guidance and help across installed versions. Explain which machine each address refers to.
- [ ] Offer a copyable redacted status summary with transport, phase, elapsed time and last successful connection. Include recovery for unsupported client behavior.

**Verify:** A new tester can distinguish setup, connection, negotiation and catalog failures without copying a token or changing listener defaults.

<a id="area-ideas"></a>

## Six original product proposals

Keep each new capability optional and separately approved. Preserve the current route for every existing workflow.

**Proposed owner** · Product, design, workflows and platform

**Starting points** · [`docs/features/workflows.md`](../../docs/features/workflows.md) · [`docs/features/thread-flows.md`](../../docs/features/thread-flows.md) · [`docs/features/home.md`](../../docs/features/home.md) · [`docs/features/phone-access.md`](../../docs/features/phone-access.md) · [`crates/otto-memory/src/lib.rs`](../../crates/otto-memory/src/lib.rs)

<a id="task-x1"></a>

### Task 124: X1 · A · Define a cross-tool work timeline

**P3 · Decision**

Prerequisites · [E1](#task-e1)

- [ ] Map existing per-session, workflow, conversation, git and PR histories to one permission-aware event format with source identity, time and actor.
- [ ] Prototype a chronological view filtered by task, repository, person and agent. Decide retention and behavior when sources disappear.

**Verify:** An issue-to-merge sample has one event per action, a traceable source and no cross-workspace leakage.

<a id="task-x2"></a>

### Task 125: X2 · A · Resume a timeline entry

**P3 · Open**

Prerequisites · [X1](#task-x1), [B4](#task-b4)

- [ ] Integrate timeline links with task restoration, including missing objects and access changes. Support time windows and progressive loading.
- [ ] Verify late and duplicate events, local timezone changes and return from a source view.

**Verify:** A week of activity can be reviewed without losing position. Repeated notifications never duplicate a durable event.

<a id="task-x3"></a>

### Task 126: X3 · B · Define user-started workflow recording

**P3 · Decision**

Prerequisites · [BASE4](#task-base4)

- [ ] Define the allowlisted user actions that can become steps. Show an unmistakable recording state with pause, cancel and discard.
- [ ] Prototype capture of semantic actions from a failed build to an evidence draft. Exclude raw keystrokes, secrets and private payloads.

**Verify:** Nothing is recorded before opt-in. Stopping produces a local reviewable draft and performs no action.

<a id="task-x4"></a>

### Task 127: X4 · B · Convert a recording into an editable workflow

**P3 · Open**

Prerequisites · [X3](#task-x3), [E8](#task-e8)

- [ ] Reuse the workflow editor to expose parameters, conditions, unsupported actions and required permissions. Remove incidental navigation.
- [ ] Allow a preview with recorded inputs and preserve existing approvals for every outward effect.

**Verify:** A second build ID can replace the first. Replay stops for required approvals and cancellation leaves no scheduled workflow.

<a id="task-x5"></a>

### Task 128: X5 · C · Save an investigation from a symptom

**P3 · Decision**

Prerequisites · [E4](#task-e4), [E6](#task-e6)

- [ ] Prototype an investigation containing a question, time range, environment and selected log, terminal, CI or API evidence.
- [ ] Show related deployments, commits, issue references and earlier incidents with source timestamps and clearly marked missing links.

**Verify:** A user can reopen an investigation and distinguish immutable observations, links to live data and hypotheses.

<a id="task-x6"></a>

### Task 129: X6 · C · Hand off an investigation safely

**P3 · Open**

Prerequisites · [X5](#task-x5)

- [ ] Prepare an editable summary with source references, excluded material, unanswered questions and attributed agent suggestions.
- [ ] Preview access for the intended audience and reconfirm before creating a ticket or sharing externally.

**Verify:** A restricted observer sees only permitted evidence. No external message is produced when the preview is cancelled.

<a id="task-x7"></a>

### Task 130: X7 · D · Define reviewable personal engineering memory

**P3 · Decision**

Prerequisites · [BASE4](#task-base4)

- [ ] Distinguish personal preferences, workspace decisions, project conventions, persona notes and Vault content. Define who can read each.
- [ ] Preview a suggested memory with provenance, why it matters and the exact scope. Make capture and cross-workspace use explicit.

**Verify:** Rejecting the suggestion stores no new memory. Approving it changes only the selected scope.

<a id="task-x8"></a>

### Task 131: X8 · D · Inspect, correct and forget remembered material

**P3 · Open**

Prerequisites · [X7](#task-x7)

- [ ] Surface the existing memory inspector across relevant contexts. Show where each item was applied and how conflicting instructions were resolved.
- [ ] Support edit, expiry, forget and recovery from unavailable references. Check indexes and derived context refresh.

**Verify:** After forgetting an item it no longer appears in a fresh search or newly assembled context. Original source documents remain intact.

<a id="task-x9"></a>

### Task 132: X9 · E · Compose a morning briefing from existing sources

**P2 · Decision**

Prerequisites · [E7](#task-e7), [C4](#task-c4)

- [ ] Extend existing Home, personal-agent routine and Insights data with changes since last visit, completed work, ready PRs, failed builds, incidents and remaining usage.
- [ ] Link each line to its evidence. Distinguish unavailable quota, stale sources and items resolved overnight. Keep optional generation off by default.

**Verify:** The same overnight fixture produces one actionable line per unresolved event. A missing source cannot appear as a clean slate.

<a id="task-x10"></a>

### Task 133: X10 · E · Make the briefing actionable and quiet

**P2 · Open**

Prerequisites · [X9](#task-x9)

- [ ] Offer review, snooze, dismiss and source-specific retry. Preserve timezone, quiet hours, device preferences and existing opening route.
- [ ] Reconcile changes made elsewhere and avoid sending the same notice through multiple channels.

**Verify:** Opening the briefing twice does not create duplicate tasks. A completed review disappears after refresh.

<a id="task-x11"></a>

### Task 134: X11 · F · Define a lightweight companion experience

**P3 · Decision**

Prerequisites · [E7](#task-e7), [C4](#task-c4)

- [ ] Map the existing tray, floating bar and phone features to progress, review, approval, start task, summaries and screenshot handoff.
- [ ] Specify which capabilities work with the main window closed and how offline or expired permissions appear. Preserve desktop defaults.

**Verify:** A prototype distinguishes closing the window from stopping the daemon. Each action has a visible target and safe cancel path.

<a id="task-x12"></a>

### Task 135: X12 · F · Verify the companion's resource and privacy budget

**P3 · Open**

Prerequisites · [X11](#task-x11), [D3](#task-d3)

- [ ] Measure idle cost with the main window closed. Confirm opening an item reuses the correct session and wakes only necessary views.
- [ ] Test stale approvals, sensitive notification previews, screenshot review, device loss and repeated delivery on tray and phone.

**Verify:** Two devices cannot approve the same request twice. The companion remains within its measured budget and never shares an image automatically.

<a id="area-ship"></a>

## Regression, rollout and continuing improvement

Require reproducible evidence for the exact candidate and a tested way back before rollout.

**Proposed owner** · QA, maintainers and release engineering

**Starting points** · [`AGENTS.md`](../../AGENTS.md) · [`docs/RELEASE.md`](../../docs/RELEASE.md) · [`docs/contracts/api.md`](../../docs/contracts/api.md) · [`docs/contracts/ws.md`](../../docs/contracts/ws.md) · [`ui/e2e/desktop-db-grid-range.spec.ts`](../../ui/e2e/desktop-db-grid-range.spec.ts)

<a id="task-z1"></a>

### Task 136: Z1 · Retire known flaky tests with a cause

**P1 · Partial**

Prerequisites · [BASE2](#task-base2)

- [ ] Track the hidden database column, responsive Settings resize, delayed terminal focus and delayed project reload as separate failure records.
- [ ] Preserve original assertions. Use controlled delays, isolated profiles and trace attachments. Repeat each failure mode under normal and loaded conditions.

**Verify:** Each fix has a pre-fix reproduction, root cause, post-fix repeat count and owner. Rerunning CI alone never closes the defect.

<a id="task-z2"></a>

### Task 137: Z2 · Protect API and data compatibility for each batch

**P1 · Open**

Prerequisites · [BASE5](#task-base5)

- [ ] Verify changed API and WebSocket shapes against documentation and TypeScript mirrors. Test old responses, optional fields and malformed data.
- [ ] Review additive migrations, rollback boot and a previous client against new state. Verify user decisions remain readable.

**Verify:** Compatibility tests pass in both directions where promised. No personal data, access setting or unrelated edit is overwritten.

<a id="task-z3"></a>

### Task 138: Z3 · Run the integration matrix for the exact release candidate

**P1 · Open**

Prerequisites · [Z1](#task-z1), [Z2](#task-z2)

- [ ] Run the repository's scoped checks, changed crates and dependent tests, UI type checks, units, build and bundle budgets. Record failures and skipped targets separately.
- [ ] Run changed journeys on Chromium and WebKit, mobile layouts and the packaged macOS shell. Verify theme, RTL, keyboard, reduced motion and offline recovery.

**Verify:** The record names a single candidate commit, platform, commands, outcomes and test artifacts. Earlier local results are labelled by their own snapshot.

<a id="task-z4"></a>

### Task 139: Z4 · Validate performance, recovery and integrity together

**P1 · Open**

Prerequisites · [Z3](#task-z3)

- [ ] For each affected slice, rerun the baseline journeys with a slow source, interrupted network, sleep and app restart. Include concurrent changes from another session.
- [ ] Compare latency, memory, lost state, unexpected external actions and data consistency. Publish known limitations and remaining blocked checks.

**Verify:** A release reviewer can identify exactly which workflows improved and which remain unverified. Any lost data or duplicate write blocks the affected change.

<a id="task-z5"></a>

### Task 140: Z5 · Prepare reviewable delivery batches

**P1 · Open**

Prerequisites · [Z3](#task-z3)

- [ ] Split work along the dependency map. Include release notes, visible behavior changes, before and after evidence, API changes and rollback steps for each batch.
- [ ] Confirm the intended branch and authorization for each external operation. Keep unapproved proposals and unrelated changes out of the release.

**Verify:** A reviewer can evaluate one batch without accepting every feature. The previous release approval is never treated as authorization for a new release.

<a id="task-z6"></a>

### Task 141: Z6 · Verify merge, signing and updater delivery

**P1 · Open**

Prerequisites · [Z4](#task-z4), [Z5](#task-z5)

- [ ] After the required approvals, check the exact merged main build and its tests before starting release packaging. Record any failure and rerun sequence.
- [ ] Verify signed artifacts, version identity, clean installation, update from the previous build, rollback and updater visibility before declaring shipment.

**Verify:** A second installation receives the intended build and retains existing state. Record separate merged, signed, published and updated evidence.

<a id="task-z7"></a>

### Task 142: Z7 · Close the loop after each release

**P2 · Open**

Prerequisites · [Z6](#task-z6)

- [ ] Compare reopen rates, lost context, crash and stall reports, incomplete reviews, duplicate alerts, support reports and time to decision with the prior release.
- [ ] Assign follow-up owners, deadlines and regression tests for material changes. Keep collection opt-in and aggregate where possible.

**Verify:** The next backlog revision identifies what shipped, what regressed and what remains open with links to supporting evidence.

<a id="area-db"></a>

## Connections and database editing

Proposed owner · Database and UI

<a id="task-db1"></a>

### Task 143: DB1 · Read and edit JSON stored as bytes

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Show intact UTF-8 text, including JSON, while identifying opaque or clipped binary data.
- [ ] Apply valid edits through the existing binary format and preserve NULL and untouched bytes.

**Verify** Round-trip Unicode and large JSON numbers, test invalid and truncated values and verify cancellation.

<a id="task-db2"></a>

### Task 144: DB2 · Select the query target with a double-click

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Run the existing Use for queries action for an eligible schema or database.
- [ ] Preserve single-click navigation, keyboard operation and the context menu.

**Verify** Verify the query target and draft after switching. Exercise failure and recovery without running a query.

<a id="area-git"></a>

## Git push and operation clarity

Proposed owner · Git and UI

<a id="task-g1"></a>

### Task 145: G1 · Respect stable push URL rewrites

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Resolve Git’s effective push destination once and bind it to the review.
- [ ] Keep revalidation, conflict, explicit approval and force lease behavior intact.

**Verify** Test an SSH alias and a disposable bare destination. A second rewrite or changed destination must block.

<a id="task-g2"></a>

### Task 146: G2 · Limit first publication to outgoing history

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Use the destination’s fetched branches to identify shared history.
- [ ] Keep the preview and preflight consistent and process large output in bounded batches.

**Verify** Verify a single outgoing change on a long history, another fork, an empty destination and an oversized change.

<a id="task-g3"></a>

### Task 147: G3 · Make commit review readable

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Summarize existing checks and separate their details from the message.
- [ ] Preserve explicit acknowledgement and never discard drafts or retry a commit silently.

**Verify** Exercise clean, warning, blocked and retry paths at wide and narrow widths.

<a id="task-g4"></a>

### Task 148: G4 · Unify Git operations

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Give frequent operations one predictable row and keep overflow reachable.
- [ ] Use consistent busy, unavailable, cancel and result states.

**Verify** Exercise keyboard and pointer in both themes. Check narrow windows and repeated activation.

<a id="area-remote"></a>

## Remote computers in Sessions and Threads

Proposed owner · Desktop and sessions

<a id="task-rc1"></a>

### Task 149: RC1 · Remember remote sign-in on this Mac

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Offer an opt-in persistent profile isolated by account, address and pairing.
- [ ] Keep private access available and support forgetting a profile. Honor remote logout and expiry.

**Verify** Reopen and restart with valid and expired sign-in. Confirm isolation across accounts, computers and changed pins.

<a id="task-rc2"></a>

### Task 150: RC2 · Open a remote computer inside Sessions

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Offer a computer selector next to the workspace filter. Preserve separate windows.
- [ ] Show remote workspaces, sessions and the normal new-session flow with a visible machine name.

**Verify** Verify remote-only creation, cancellation, reconnect, return to local drafts and two computers with identical workspace names.

<a id="task-rc3"></a>

### Task 151: RC3 · Use the selected computer in Threads

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Offer the same computer and workspace selection in Threads.
- [ ] Keep remote work and drafts separate. Switching to another module returns to local content.

**Verify** Exercise remote threads and creation, keyboard navigation, return, sign-out, isolation, theme and narrow widths.

<a id="area-st"></a>

## Scheduled shell tasks

Proposed owner · Automation and UI

<a id="task-st1"></a>

### Task 152: ST1 · Allow intentional background work after a successful exit

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Add an opt-in setting for shell tasks. Keep existing tasks unchanged and preserve the owner checks.
- [ ] Release the process group only on success. Keep failure, Stop, cancellation and timeout cleanup.

**Verify** Verify persistence and provider change, then observe disposable child jobs with the setting off and on, after failure, timeout and Stop.

<a id="area-br"></a>

## Browser · Local files

Proposed owner · Desktop and Browser

<a id="task-br1"></a>

### Task 153: BR1 · Open and preview local files in Otto Browser

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Open an explicit file URL, absolute path or chosen file. Preserve normal web navigation and keep file contents local.
- [ ] Render HTML and Markdown, format JSON without changing number values, and offer original text, reload and clear error recovery.

**Verify** Open the status dashboard, Markdown, JSON and a text file. Check escaped paths, reload, source switching, missing files, narrow windows and both themes. Verify no file content is sent to a server.

<a id="area-ide1"></a>

## IDE · Changes

Proposed owner · IDE

<a id="task-ide1"></a>

### Task 154 · IDE1 · Show exactly which files changed

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Expose nested paths behind the repository indicator. Keep normal tree expansion available.
- [ ] Open a file from the change list and provide an appropriate destination for deleted and renamed files.

**Verify** Collapsed folders, duplicate file names, long paths, renames and removals lead to the intended repository and path. Truncated data is labelled.

<a id="area-k1"></a>

## Kubernetes · Configuration

Proposed owner · Kubernetes and AWS

<a id="task-k1"></a>

### Task 155 · K1 · Update saved kubeconfig files and refresh EKS

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Offer a file and context change on a saved cluster. Show the intended target before applying it.
- [ ] Regenerate an Otto-managed EKS configuration in place for the saved cluster and invalidate stale state.

**Verify** Successful updates preserve identity and settings. Failed updates leave the working configuration intact. Test with local fixtures only.

<a id="area-ag1"></a>

## Agents · Rendering

Proposed owner · Terminal

<a id="task-ag1"></a>

### Task 156 · AG1 · Keep sessions readable with BiDi off

**P0 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Reproduce overlapping characters and visible escape sequences during sustained terminal output.
- [ ] Check rendering after a delay, resize and pane changes with BiDi both on and off.

**Verify** Text remains legible and control sequences stay invisible in repeated synthetic redraws. Verify the native Mac separately.

<a id="area-db3"></a>

## Connections · Search

Proposed owner · Connections

<a id="task-db3"></a>

### Task 157 · DB3 · Make search results easy to find and open

**P0 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Reproduce missed double-clicks and preserve the single-click preview and keyboard workflow.
- [ ] Improve multi-term matching and show what identifies each destination.

**Verify** A double-click anywhere on the same result opens it once. Separate rows, filters and action buttons never open the wrong target.

<a id="area-ci1"></a>

## CI/CD · Accounts

Proposed owner · CI/CD

<a id="task-ci1"></a>

### Task 158 · CI1 · Edit every saved CI/CD account

**P1 · Open**

Prerequisites · [BASE2](#task-base2)

- [ ] Review the Jenkins, Argo CD and GitHub Actions connection editors for missing edit paths.
- [ ] Edit settings on existing accounts without losing their identifiers, related history or unchanged sign-in settings.

**Verify** All three providers can be edited from CI/CD. Cancel and failure preserve the previous account. Saved credentials are never displayed.
