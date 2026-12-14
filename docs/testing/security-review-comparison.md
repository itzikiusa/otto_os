# Security review comparison

## What the evidence supports

The current comparison covers saved reports and review workflows. We exercised
Otto locally and checked the other products' published documentation.
Of 32 claims in the December 14 review, 27 lacked supporting evidence and
five were inconclusive. Two claims refer to the same pair of Otto and CodeQL
exports. The accompanying notes name a common target, but the exports alone
do not establish identical inputs and scope. The differences have no
independent verdict. The evidence supports no ranking of accuracy, speed
or coverage.

The synthetic workload measures saved-report processing and bookkeeping.
It cannot establish how many real findings a reviewer would confirm.

Keep the saved occurrence total separate from the filtered row count, the
number of groups and the subset eligible for a breakdown. A reviewer may see
several locations in one group. None of these counts establishes whether
the reported issue is correct.

## Import and inventory checks

The [non-security lint fixture](../../examples/security-review/lint/README.md)
contains one pair of typescript-eslint reports (8.69.0 and 8.75.0) and one
standalone report each from ESLint and Biome. It tests import fidelity.
Otto used to merge two positions on line 6 of the earlier report. The
regression test now preserves all seven positions in that report and all
five in the later one. A same-line overlap still needs a reviewer's judgment.

The [dependency tree comparison](dependency-inventory.md) separates versions
from repeated paths and development from production. Neither measurement
grades a security engine. For an independent accuracy comparison, record
each report’s producer, rule configuration, repository, revision, included
roots and omitted checks. Use the [document comparison](compare-review-reports.md)
and adjudicate unresolved overlaps. Keep unreviewed differences separate
from confirmed errors.

## Evidence from the local build

The [decision table](review-decision-lifecycle.md) records the meaning of
confirmed, accepted risk, deferred and duplicate. In local run 117,
`desktop-ide-security-review-task.spec.ts`
covered assignment, snoozing and opening the intended report from the bell
while a second project stayed active. These cases passed in Chromium and
WebKit with an isolated local account. A handoff between two people remains
untested.

A separate review history test in `desktop-ide-security-scale.spec.ts`
initially failed in both browsers when a narrow resize detached the dialog.
All four follow-up cases passed without retries on a later build. That
result covers the tested reload and resize sequence only.

The [CI check](security-review-ci.md) reads saved review counts in JSON.
Display filters leave those totals intact. A policy preview estimates how
proposed limits would affect the result. The policy supplied to the build
determines its exit status.

Check the source report's `scan.status` and scope before interpreting zeros.
In one recorded case, a failed run exported empty SARIF without a failure
marker. Comparing two empty result lists can show agreement even when a run
failed. Empty SARIF results alone cannot establish that a run completed.

## What a reviewer gets

| Product | Documented workflow | Otto's local review workflow | Limits of the evidence |
| --- | --- | --- | --- |
| Snyk Code and Snyk Open Source | [Snyk Code results](https://docs.snyk.io/developer-tools/snyk-cli/scan-and-maintain-projects-using-the-cli/snyk-cli-for-snyk-code/view-snyk-code-cli-results) can be exported as JSON or SARIF. [Open Source results](https://docs.snyk.io/developer-tools/snyk-cli/scan-and-maintain-projects-using-the-cli/snyk-cli-for-open-source/review-the-snyk-open-source-cli-results) describe dependency paths and upgrade choices. [Ignore policies](https://docs.snyk.io/developer-tools/snyk-cli/commands/ignore) support reasons and expiry. | The IDE imports SARIF, shows supplied trace steps and distinguishes a module match from evidence of a call. A saved decision can follow an unchanged source span. | A dependency label or a call trace cannot tell us the full dependency installation chain. The local build supports expiring decisions. Retention across different producer identities still needs matched evidence. |
| Semgrep | [Platform triage](https://semgrep.dev/products/product-updates/new-triage-reason-workflows-filter-by-triage-reason-in-platform/) separates acceptable risk, false positives and other decisions and lets reviewers filter by reason. | A reviewer can mark one or many false positives and filter for them separately. Dismissing with an ordinary reason leaves that count unchanged. A linked PR stays in progress. | Accepted risk is now an explicit outcome in the local build. Review rules can move between devices via a local JSON file. They do not sync automatically. |
| SonarQube Server | [Issue management](https://docs.sonarsource.com/sonarqube-server/user-guide/issues/managing) distinguishes confirmed, accepted and false-positive issues, with assignees and comments. | The read-only CI check reports changes in open, dismissed, PR-linked and explicitly false-positive counts. | The review history records confirmed outcomes and assigned follow-up. The CI counts still combine confirmed and undecided open work. Precision cannot be inferred from these totals. |
| GitHub code scanning, including CodeQL alerts | [Dismissal and reopening](https://docs.github.com/en/code-security/how-tos/manage-security-alerts/manage-code-scanning-alerts/resolve-alerts) record a reason and optional context. Dismissals apply across branches. | A project-local decision can follow an unchanged occurrence across reports. New decisions on imported reports without stored occurrence keys stay within that report. | A project-local PR reference does not synchronize alert state between systems or prove that the PR merged. |
| Aikido | [Approval inbox](https://help.aikido.dev/getting-started/core-functionalities/approval-inbox-for-ignored-issues) supports a reasoned request to ignore or snooze an issue. The issue stays visible until someone with permission approves the request. | Otto checks the current decision before replacing it. A stale restore fails even when the reason is identical but the explicit false-positive flag has changed. | A conflict check protects another reviewer’s work. A separate person does not review or approve a suppression in this flow. |
| Mend AppSec | [Mend code finding triage](https://docs.mend.io/platform/latest/triage-your-code-security-findings) distinguishes a confirmed issue left for later from a suppression. It offers comments, suppression reports and Jira issue creation. | Otto offers an editable Jira draft and separates a PR in progress from a dismissal. A marked false positive counts as one dismissed occurrence. | The local build records confirmation and dated deferral as separate decisions. Its history is a decision record without a conversation thread. The aggregate alone cannot supply the denominator for a false-positive share among reviewed cases. |
| Dependabot | [GitHub’s alert workflow](https://docs.github.com/en/code-security/how-tos/manage-security-alerts/manage-dependabot-alerts/view-dependabot-alerts) includes bulk dismissal, reopening and optional comments on an alert timeline. Organization audit logs attribute actions to people. | In Otto, a stale item blocks the whole bulk action. The reviewer can restore an occurrence, inspect a linked PR and filter for explicit false positives. | Local decision history records changes. The counts export deliberately omits names, paths and free text. It cannot provide a history of who made a decision or why. |

The table compares published workflow descriptions with local Otto behavior.
It does not establish feature parity or rank the products. SonarQube
Server is included for documentation context only and had no claim in the
32-claim review.

The [Snyk CLI license](https://github.com/snyk/cli/blob/main/LICENSE) is Apache
2.0. [Snyk documents account authentication](https://docs.snyk.io/developer-tools/snyk-cli/authenticate-to-use-the-cli).
An open CLI license alone does not establish offline service availability.
[Semgrep Community Edition](https://github.com/semgrep/semgrep) is open source.
The Semgrep comparison above refers to the platform's triage workflow.

The local tests covered review continuity inside the IDE.
A reviewer can filter an existing report locally, prepare a review draft, add a
Jenkins build reference, track a PR and export a small counts file for CI.
The review did not measure token usage or the cost of agent actions.

## What to improve first

1. Check that confirmed, deferred and unreviewed counts stay distinct across
   the IDE and CI exports. A dismissal alone cannot establish an error.
2. Verify the decision timeline across two reviewers. Check who changed the
   decision, which revision was open and why an occurrence reappeared. Keep
   private comments out of build logs.
3. Verify that expiry requests reassessment while retaining the original
   rationale. Document which projects require a second approval.

## How to track review quality over time

1. Compare the same revision, roots, report scope and review window. Record
   each tool's version and report completeness with the comparison. Keep
   dependencies, source analysis and secret handling in separate rows.
2. Record groups and occurrences separately. Compare reviewer workload using
   unique decisions. A single decision on a nine-location group must not
   count as nine independently reviewed examples.
3. Distinguish confirmed, false positive, accepted risk, duplicate, in progress
   and undecided. Track reviewed and undecided counts together. The observed
   false-positive share among adjudicated examples is false positives divided
   by confirmed plus false positives. Leave it blank when that denominator is
   zero. This is a review-sample statistic. It cannot estimate missed cases.
4. Compare the time to a review decision, the number of previously reviewed
   occurrences shown again without a material change and the fraction of
   incomplete reports. Keep review time separate from import, search and
   scanner time. Record how many projects received comparable reports.
5. Add a synthetic report fixture when a presentation or review regression is
   confirmed. Include a nearby counterexample, such as moved text versus a
   changed version, a generic instruction versus a supplied upgrade, or a
   missing trace versus an explicit no-call report. Re-run the small fixtures
   on changes and the large ones on demand.

For CI, use [the saved-count check](security-review-ci.md) to compare the
open backlog from saved JSON. Pair it with [storage and search checks](security-report-scale.md)
and [mixed evidence checks](security-mixed-evidence.md). A lower open count
alone says nothing about detection quality or application safety.
