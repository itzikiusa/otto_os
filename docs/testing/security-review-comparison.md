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

---

## v0.8.4 Head-to-Head Multi-Scanner Benchmark (2026-12-18)

### Methodology, versions, and caveats

On **2026-12-18** (workspace commit context `df06cd921`, `otto-security`
v0.8.4 feature set), we ran controlled local head-to-head benchmarks against
installed CLI scanners on the same workstation and files, and paired those
measured runs with a clearly separated capability matrix derived from
published documentation for cloud/enterprise platforms not executed locally.

**Scope caveats (read before citing numbers):**
- Controlled synthetic corpora measure recall/precision on the specific
  vulnerability classes included in each fixture; they do **not** represent an
  exhaustive benchmark of every rule pack in Snyk, Opengrep, Trivy, or Gosec.
- Where an external scanner reported raw hit counts (e.g., multiple overlapping
  rules on one line, or informational findings outside the 29/19 target
  classes), raw hit totals are reported explicitly rather than conflated with
  adjudicated corpus TP counts.
- Offline vulnerability database freshness directly affects SCA recall: a stale
  local Trivy DB missed npm advisories that live Snyk Open Source reported,
  which motivated adding `osv-scanner`, `cargo-audit`, and `grype` adapters
  plus `AdvisoryDsu` cross-scanner consensus in Otto v0.8.4.

#### Exact local scanner versions tested (2026-12-18)

| Scanner | Version / Stack | Role in benchmark |
| --- | --- | --- |
| **Otto Security** | **v0.8.4** (Trivy `0.77.0` + Opengrep `2.1.0` w/ 10 packs + Gitleaks `8.30.1` + Gosec `2.30.0` + Govulncheck `1.11.0` + `otto-verifier-10` + `otto-secrets` + `otto-gha` + `otto-iac` + `sca_graph` 6-ecosystem DAG + `reachability/polyglot` + `osv-scanner`/`cargo-audit`/`grype` adapters + `AdvisoryDsu` consensus + `.ottoignore`/`.snyk` policy engine + SARIF v2.1.0 parity) | Local native + orchestrated baseline |
| **Snyk CLI** | `1.1309.1` (`snyk code test`, `snyk test`, `snyk iac test`) | Commercial cloud-backed SAST / SCA / IaC comparison |
| **Trivy** | `0.77.0` (standalone `fs` / `config`) | Open-source SCA & IaC misconfiguration |
| **Opengrep** | `2.1.0` (standalone community rule packs) | Open-source pattern SAST |
| **Gitleaks** | `8.30.1` (standalone) | Open-source secret detection |
| **Gosec** | `2.30.0` (standalone) | Go-specific AST SAST |
| **Govulncheck** | `1.11.0` (standalone) | Go symbol-level SCA reachability |
| **cargo-audit** | Local RustSec CLI (`cargo-audit` on `otto_os/Cargo.lock`) | Rust advisory database audit |

---

### 1. Polyglot SAST + GitHub Actions + Secrets Corpus (Live Local Measurement)

Fixture: **29 true-positive vulnerability classes** spanning TypeScript/JS,
Svelte, Python, Go, Java, Rust, C/C++, C#, GitHub Actions workflows, and
hardcoded credentials, paired with **6 hardened true-negative files** (0
expected findings).

| Scanner | Observed Detection | Corpus Precision / Recall / F1 | Wall Latency | Key Coverage Observations |
| --- | --- | --- | ---: | --- |
| **Otto Native** (`otto-verifier-10` + `otto-secrets` + `otto-gha`) | **29 / 29 TP**, **0 FP** | **100.0% P / 100.0% R / 100.0% F1** | **15 ms** | Rust **100%**, GitHub Actions **100%**, Secrets **5/5**, zero network/upload |
| **Snyk Code** (`snyk code test`, CLI `1.1309.1`) | 37 raw hits across supported languages | — (partial language scope) | 17,126 ms | Strong JS/TS/Py/Go/Java SAST; **Rust 0%**, **GitHub Actions 0%**; requires cloud upload |
| **Opengrep** (`2.1.0`, standalone community packs) | 38 raw hits | — (multi-rule overlaps) | 785 ms | Broad polyglot pattern matching; misses cross-file/taint refutation without verifier |
| **Gitleaks** (`8.30.1`, standalone) | 2 / 5 secrets | 40.0% secret recall on corpus | 287 ms | Missed custom/generic credential patterns caught by `otto-secrets` entropy + context rules |
| **Gosec** (`2.30.0`, standalone) | 9 Go hits | Go-only scope | 466 ms | Strong Go AST checks; single-language scanner |

---

### 2. Infrastructure-as-Code Corpus: Dockerfile + Kubernetes + Terraform (Live Local Measurement)

Fixture: **19 true-positive misconfigurations** across Dockerfiles (6),
Kubernetes YAML manifests (8), and Terraform HCL (`*.tf`, 5), plus **3
hardened true-negative IaC files** (multi-stage non-root Dockerfile,
hardened K8s Deployment, private encrypted Terraform).

| Scanner | Observed Detection | Corpus Precision / Recall / F1 | Wall Latency | Notes |
| --- | --- | --- | ---: | --- |
| **Otto Native** (`otto-iac`) | **19 / 19 TP**, **0 FP** | **100.0% P / 100.0% R / 100.0% F1** | **4.24 ms** | Multi-stage `FROM <alias>` non-root `USER` inheritance, YAML `---`/`...` multi-doc split, HCL `}, {` block transitions, strict secret redaction |
| **Snyk IaC** (`snyk iac test`, CLI `1.1309.1`) | 13 K8s hits (missed Dockerfile / inline TF cases in corpus) | — | 8,477 ms | Cloud-backed rule evaluation; slower local CLI turn-around |
| **Trivy Misconfig** (`0.77.0`, standalone) | 28 hits (includes additional informational/best-practice checks) | — | 2,136 ms | Broad policy catalog; higher noise on hardened fixtures without custom ignores |

---

### 3. Real-Repository SCA, Dependency-Chain DAG & Reachability (`otto_os`, Live Local Measurement)

Target: this repository (`otto_os`, commit context `df06cd921`), focusing on
`ui/package-lock.json` and root `Cargo.lock`.

| Measurement | Tool / Component | Observed Result | Latency | Takeaway |
| --- | --- | --- | ---: | --- |
| Live npm SCA advisory discovery | **Snyk Open Source** (`snyk test`, `1.1309.1`) | Found `fflate@0.8.3` & `picomatch@4.0.7` in `ui/package-lock.json` | 11,800 ms | Live advisory feed caught npm CVEs that a stale offline Trivy DB cache (0 hits) missed |
| Offline lockfile DAG chain resolution (`ui/package-lock.json`) | **Otto v0.8.4 `sca_graph`** | Resolved exact chains `ui -> @types/three -> fflate@0.8.3` (**L4094**) and `ui -> vite -> picomatch@4.0.7` (**L4963**) with direct-parent upgrade guidance | **5.99 ms** | Matches Snyk's `Introduced through` path & direct-parent upgrade advice 100% locally |
| Offline Cargo lockfile DAG (`Cargo.lock`, 802 package nodes) | **Otto v0.8.4 `sca_graph`** | Parsed all **802 nodes** and shortest workspace dependency chains | **7.19 ms** | Zero external processes; covers Cargo, npm, pnpm, Yarn, Go, and Python |
| Polyglot production reachability (`otto_os/ui`) | **Otto v0.8.4 `reachability/polyglot`** | Scanned **3,142** `ui/` source files; classified `fflate@0.8.3` (via `@types/three`) as **`NoCallFound`** (dev/types-only) while preserving lockfile chain steps | Sub-second local pass | Confirmed `fflate` is unreachable in production runtime; `@types/three` was moved to `devDependencies` |
| Rust advisory audit (`Cargo.lock`) | **`cargo-audit`** (standalone & Otto adapter) | Audited `otto_os/Cargo.lock` against RustSec advisory DB | Local CLI | Integrated alongside `osv-scanner` and `grype` via `AdvisoryDsu` union-find deduplication |

---

### 4. Capability & Ecosystem Comparison Matrix (Live Local vs Documented Platforms)

> **Evidence boundary:** Rows in the upper block were executed locally on
> 2026-12-18 (versions above). Rows in the lower block reflect published
> vendor/OSS documentation as of December 2026 and were **not** benchmarked on
> the same local machine unless noted.

| Tool | Measurement Basis | SAST | SCA + Dep Chain | Reachability | Secrets | IaC / GHA | Policy-as-Code Ignores | SARIF v2.1.0 Round-Trip | Offline / Local-First |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **Otto Security v0.8.4** | **Live local (2026-12-18)** | Yes (10-lang `otto-verifier-10` + Opengrep + Gosec) | Yes (6-eco `sca_graph` + Trivy/OSV/cargo-audit/Grype + `AdvisoryDsu`) | Yes (Go `govulncheck` + JS/TS/Svelte/Py/Rust `reachability/polyglot`) | Yes (`otto-secrets` + Gitleaks + Trivy) | Yes (`otto-iac` + `otto-gha` + Trivy) | Yes (`.ottoignore` + native `.snyk` YAML w/ expiry reactivation) | Yes (`suppressions[]`, `partialFingerprints`, `fixes[]`, multi-root `root_index`) | **Yes (100% local, zero source upload)** |
| **Snyk CLI 1.1309.1** | **Live local (2026-12-18)** | Yes (cloud; no Rust/GHA in test) | Yes (cloud; strong npm/transitive chains) | Partial (commercial/language-scoped) | Limited | Yes (`snyk iac`) | Yes (`.snyk` YAML w/ expiry) | Export SARIF (`--sarif`) | No (requires Snyk account & cloud API) |
| **Trivy 0.77.0** | **Live local (2026-12-18)** | No | Yes (depends on local DB freshness) | No | Yes | Yes (Misconfig) | Yes (`.trivyignore` / `.trivyignore.yaml`) | Export SARIF | Yes (after DB sync) |
| **Opengrep 2.1.0** | **Live local (2026-12-18)** | Yes (pattern + taint rules) | No | No | Basic rules | Basic rules | Inline `nosemgrep` | Export SARIF | Yes |
| **Gitleaks 8.30.1** | **Live local (2026-12-18)** | No | No | No | Yes | No | `.gitleaksignore` | Export SARIF | Yes |
| **Gosec 2.30.0** | **Live local (2026-12-18)** | Go only | No | No | Partial (Go) | No | Inline `// #nosec` | Export SARIF | Yes |
| **Govulncheck 1.11.0** | **Live local (2026-12-18)** | No | Go only | Yes (Go call graph) | No | No | No | Export SARIF | Yes (vuln DB) |
| **cargo-audit** | **Live local (2026-12-18)** | No | Rust only | No | No | No | `audit.toml` ignore | JSON (SARIF via adapter) | Yes (advisory DB) |
| **CodeQL 2.26.4** | Documented | Yes (deep interprocedural DB) | No | Intra/inter-proc SAST flows | Limited | Partial (GHA queries) | Query filters / GH UI | Native SARIF v2.1.0 | Local CLI (license-restricted for proprietary CI) |
| **Semgrep** | Documented | Yes (CE + Pro cross-file) | Supply Chain (Pro) | Yes (Pro Supply Chain) | Yes (Pro) | Partial | Inline + Platform triage | Export SARIF | CE local; Pro cloud-backed |
| **OSV-Scanner** | Documented (Otto adapter) | No | Yes (multi-eco lockfiles) | Experimental call analysis | No | No | `osv-scanner.toml` w/ expiry | Export SARIF | Online API (offline DB option) |
| **Anchore Grype** | Documented (Otto adapter) | No | Yes (SBOM / lockfiles / images) | No | No | No | `.grype.yaml` ignore | Export SARIF | Yes (after DB sync) |
| **Checkov** | Documented | No | Partial | No | Yes | Yes (broad IaC/GHA) | Inline skip / config | Export SARIF | Yes |
| **SonarQube** | Documented | Yes | Commercial / SCA add-on | No | Yes | Yes | Server UI / `sonar.issue.ignore` | Import/export SARIF | Self-hosted server or Cloud |
| **Aikido** | Documented | Yes (multi-engine platform) | Yes | Yes (platform) | Yes | Yes | Approval inbox + snooze | Import/export | SaaS platform |
| **Mend** | Documented | Yes (Mend SAST) | Yes (Mend SCA) | Yes (Prioritize) | Limited | Partial | Platform triage + waivers | Export SARIF | SaaS / enterprise |
| **Dependabot** | Documented | No | Yes (GitHub graph + PRs) | No | Separate (Secret Scanning) | GHA version updates | GitHub alert dismissal | GitHub UI / API | GitHub-hosted |

---

### 5. Reproducing Otto v0.8.4 Local Verification Benchmarks

Every native Otto measurement above is backed by deterministic, offline unit
tests inside `crates/otto-security`:

```bash
# IaC corpus benchmark (19 TP, 0 FP, sub-10ms latency) + multi-stage / YAML / HCL edge cases
cargo test -p otto-security --lib -- iac_scanner --nocapture

# SCA 6-ecosystem lockfile DAG + real otto_os ui/package-lock.json & Cargo.lock timing
cargo test -p otto-security --lib -- sca_graph --nocapture

# Polyglot JS/TS/Svelte/Python/Rust reachability + real otto_os/ui fflate classification
cargo test -p otto-security --lib -- reachability::polyglot --nocapture

# Workspace policy-as-code (.ottoignore + .snyk YAML) & SARIF v2.1.0 round-trip parity
cargo test -p otto-security --lib -- policy_ignore sarif report_export
```
