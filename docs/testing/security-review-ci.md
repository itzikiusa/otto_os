# Check a saved Otto review backlog in Jenkins

Use `ui/scripts/security-review-status.mjs` when a previous step has already
saved a completed report’s [review-status response](../contracts/api.md)
as JSON. The script reads local files or standard input using Node.js. It
doesn’t contact Otto, run a scanner, fetch code or change review decisions.
It needs no npm packages.

See [saved, incomplete and fresh results](ci-saved-report-status.md) for
eight reproducible examples with JSON and exit codes.

## Offline command contract

One invocation reads one saved aggregate from a file or standard input,
or a directory of existing project aggregates with `--projects`. It needs
neither an open desktop window nor a running daemon. On normal completion
the command writes one JSON object and a newline to standard output,
including for rejected input. Check its [status and exit code](#exit-status)
together. Keep any runner diagnostics on standard error. If the process
is interrupted before it produces a result, record a runner failure.

This command does not produce a new report for a revision. It has no job
ID, queue, progress stream, polling, cancellation or timeout API. Build
and run IDs in a manifest identify earlier work. `incomplete` describes
partial coverage or stale or unfinished input. It cannot tell a caller
whether a job is still active, was canceled or timed out. Starting,
following and canceling a new job on a clean CI runner is unsupported.

## Input

In **IDE → Security**, select a completed report and choose **⋯ → Export
review counts (JSON)**. Save `otto-review-status-<scan-id>.json` as
`reports/current.json`. Use the counts export here. The full JSON report has a
different format.

An automated step can supply the same aggregate from
`GET /api/v1/ide/projects/{id}/security/scans/{scan_id}/review-status`.
The counts cover the whole saved report regardless of active view filters.

```json
{
  "total": 10,
  "open": 4,
  "in_progress": 3,
  "not_relevant": 3,
  "false_positives": 1,
  "truncated": false,
  "skipped_engines": 0,
  "scope_changed": false
}
```

The three review states must add up to `total`. The one false positive in
this example is already included in the three `not_relevant` findings.
Older responses may omit `false_positives`. The output then uses `null`
for that count and for any change involving an unknown count.

Each input must be a single flat JSON object up to 64 KiB. This bounds
memory use if someone accidentally supplies a full report. Counts and limits
must be nonnegative decimal integers no larger than 9,007,199,254,740,991.
The check rejects duplicate or unexpected fields, missing required fields,
fractional or exponential numbers, strings in place of counts and inconsistent
totals. A truncated report, skipped or failed engine, or changed scope makes
the input incomplete even if its open count is zero. A true `scope_changed`
flag means a recorded root left the project or a change in roots filtered
out saved findings. The flag must be boolean when present. Older exports
without this field are accepted and cannot signal a scope change.

## Local use

Run from the repository root using the Node.js version specified in
`ui/package.json`. Omit the input path or pass `-` to use stdin.

```sh
node ui/scripts/security-review-status.mjs reports/current.json
node ui/scripts/security-review-status.mjs --max-open 4 < reports/current.json
```

The first command validates and reports counts without imposing a backlog
limit. The second accepts up to four open findings. Its output is one JSON
object on one line.

```json
{"status":"passed","counts":{"total":10,"open":4,"in_progress":3,"not_relevant":3,"false_positives":1},"checks":[{"rule":"max_open","actual":4,"limit":4,"passed":true}],"delta":null}
```

## Preview a change before adopting it

In **IDE → Security**, expand **Saved views** and choose **Compare CI policies…**.
Enter the reference limits and proposed limits. Leave unused limits blank.
The comparison reads the selected report’s saved counts, including rows hidden
by display filters. It does not read the policy installed on Jenkins.
Choose an earlier report to compare the net change in open counts.
**Export proposed policy** saves only the proposed version and limits to a local
JSON file. No policy or report is changed.

To compare against the policy actually used by a build, run the command against
both local files. Use **--previous** when either policy measures growth.

```sh
node ui/scripts/security-review-status.mjs \
  --policy ci/review-policy.json --compare-policy proposed.json \
  --previous reports/previous.json reports/current.json
```

The active policy determines the top-level status and exit code. The optional
`preview` object describes the proposed v1 policy. Each check reports a rule,
actual count, inclusive limit and pass status. For a single project, `changed`
means the verdict changed. With `--projects`, it counts changed verdicts.
The multi-project comparison includes both sets of checks by project ordinal.
When the input is incomplete or invalid there is no proposed verdict. An
invalid proposed policy fails input validation with exit code 3. In strict
mode the expectation still names the active policy. A preview cannot
publish a policy or change a project's defaults. See the
[policy ownership matrix](report-policy-ownership.md).

Version 1 treats all open work together. A severity exclusion in a personal view
has no effect on CI. A snapshot cannot distinguish an unknown severity, a newly
introduced item or an exception expiring after export. A later export is needed
to reflect expiry. For example, resolving two items and adding two produces zero
net growth. It does not establish that no new work appeared. Verify matching
scope and revisions using the provenance checks below before enforcing limits.

## Roll out a policy

1. Run without a threshold to understand the backlog. Even this mode fails
   on missing, invalid or incomplete input.
2. Choose explicit limits for the team. For example, save the following
   policy as `ci/review-policy.json` to allow four open and three in progress.

```json
{"version":1,"max_open":4,"max_in_progress":3}
```

3. When comparable history is available, add a growth limit. For example,
   this policy also requires the open backlog to stay level or shrink.

```json
{"version":1,"max_open":4,"max_in_progress":3,"max_unreviewed_growth":0}
```

```sh
node ui/scripts/security-review-status.mjs --policy ci/review-policy.json \
  --previous reports/previous.json reports/current.json
```

The [example growth policy](../../examples/security-review/review-policy.json)
sets only `max_unreviewed_growth` to zero. It requires a previous report and
allows an existing backlog to stay level. A replacement of one open item
with a different open item leaves that count unchanged.

Policies require `version` 1 and at least one of the three thresholds. All
configured limits are inclusive and must pass. Use either `--policy` or
`--max-open`. The policy argument requires a file path.

`--previous` returns `delta` as current minus previous for each count.
`max_unreviewed_growth` requires this option and checks only `delta.open`.
For example, four open now and two previously gives a growth of two.
Only compare reports collected with the same project, accessible roots,
scanner settings and review scope. The aggregate lacks these identifiers,
so Jenkins must pair the inputs correctly. A net change can reflect review
decisions or scope changes and cannot establish which findings appeared or
were fixed. A passing policy says nothing about unmeasured coverage.

## Check multiple projects

Put one counts export per project in a dedicated directory. Give each file
a stable project name, such as `alpha.json` or `beta.json`, across builds.
Keep policies and output files outside these directories. Run this command in
the Jenkins stage below to check every project with the same policy.

```sh
node ui/scripts/security-review-status.mjs --projects reports/current \
  --previous reports/previous --policy ci/review-policy.json
```

The CLI reads regular files ending in lowercase `.json` directly inside
each directory. It ignores other extensions and never descends into folders.
An entry ending in `.json` that is a symlink, directory or special file
fails validation. Each directory must contain at least one matching file.
Omit `--previous` if the policy has no growth rule and there is no baseline.
When supplied, the previous directory must contain exactly the same filenames
as the current directory. A positional file or stdin argument conflicts
with `--projects`.

Each project is checked independently. If one backlog grows by two and the
other shrinks by two, a zero-growth policy still fails the first project.
The overall `delta.open` is zero. Both `--max-open` and a policy's
`max_open` limit apply to each project separately.

The result includes `projects` (number of distinct filenames), `counts`
(current totals), `delta` (total change when a baseline is present), and
`failures`. The latter contains only nonpassing results, with the same
details as single-report checks and a one-based `ordinal`. To locate a
failure privately, sort the union of current and previous filenames using
JavaScript's default string order (UTF-16 code units, case-sensitive).
Ordinal 1 is the first name. A missing project identifies which side lacks
the file. Keep the filenames stable if you record the ordinal in Jenkins.

Totals and deltas are `null` if any input is invalid or incomplete. An
unknown false-positive count makes just that field unknown in the affected
total and delta. For directory-level errors such as a missing or empty
directory, the CLI reports only `status`, `source` and `reason`. A missing
file on both sides cannot be detected from these directories alone.

## Jenkins Pipeline

This stage assumes the checkout, policy and both saved aggregates are
already in the agent workspace. On a first build, use the policy without
growth and omit `--previous`. Never substitute an empty report for a
missing baseline.

```groovy
stage('Otto review backlog') {
  steps {
    sh '''
      node ui/scripts/security-review-status.mjs \\
        --policy ci/review-policy.json \\
        --previous reports/previous.json \\
        reports/current.json > review-result.json
    '''
  }
  post {
    always {
      archiveArtifacts artifacts: 'review-result.json', allowEmptyArchive: true
    }
  }
}
```

The shell propagates the exit code, and Jenkins archives the structured
result even on failure. The CLI never prints input paths, raw reports or
parser errors. The result still contains counts, so restrict artifact
access to the intended reviewers.

## Exit status

| Exit | Status | Meaning |
| --- | --- | --- |
| 0 | `reported` | Complete inputs with no configured threshold |
| 0 | `passed` | All configured limits met |
| 1 | `policy_failed` | At least one limit exceeded. Read `checks` for a single input or the affected entries in `failures` for a project set. |
| 2 | `incomplete` | A partial aggregate includes its counts and coverage flags. An expired or unfinished manifest returns `source` and `reason` without counts. |
| 3 | `invalid_input` | Unreadable or inconsistent data, invalid metadata, differing project sets or unsafe totals. Use `source` and `reason` when present. An invalid expectation or unreadable manifest may omit `source`. |
| 3 | `invalid_arguments` or `invalid_policy` | Invalid flags, conflicting options, missing growth baseline option, or an unreadable or invalid policy |

The CLI checks options and policy first. A strict metadata failure can
end the check before it reads any aggregate. For each project, it validates the
current and previous reports in order and skips the comparison on the first
invalid or incomplete input. After directory validation, project mode
continues with other projects and returns the highest exit code across
them. Read individual errors in `failures`. Totals are unavailable if any
project is invalid or incomplete.

## Bind saved counts to the expected build

Use the optional strict mode when a build needs to establish which report it
received. The CI configuration supplies an independent expectation. The
producer supplies a manifest alongside its counts. Store both outside the
counts directory. Protect the provenance of these files in your CI system.
A digest catches accidental replacement. It cannot authenticate a producer
that controls both the report and every input to the check.

```sh
node ui/scripts/security-review-status.mjs --projects reports/current \
  --expect build/expected.json --manifest artifacts/current.json \
  --policy ci/review-policy.json
```

In this example the policy file contains version 1 and a maximum of four
open items. Generate the expectation from the intended job inputs, including
the full resolved revisions, stable project filenames, canonical repository
and root IDs and the digest of the producer configuration. Root order is
irrelevant. Supply the complete set even when a project has zero items.

```json
{
  "version": 1,
  "current": {"build_id":"17","run_id":"run-17"},
  "configuration_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "max_age_seconds": 3600,
  "policy": {"version":1,"max_open":4},
  "projects": [
    {"file":"app.json","repository":"app","roots":["lib","src"],"revision":"revision-17"}
  ]
}
```

The producer records the actual run identity, completion and UTC epoch
milliseconds, and hashes the exact bytes of each count file, including any
final newline. Replace every illustrative ID, timestamp and digest below.
The sample timestamps deliberately expire.

```json
{
  "version": 1,
  "build_id": "17",
  "run_id": "run-17",
  "configuration_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "started_ms": 1700000000000,
  "finished_ms": 1700000005000,
  "complete": true,
  "projects": [
    {"file":"app.json","repository":"app","roots":["src","lib"],"revision":"revision-17",
     "sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}
  ]
}
```

- To compare two builds, add `--previous reports/previous` and
  `--previous-manifest artifacts/previous.json`. Include a `previous`
  build and run ID object next to `current` in the expectation, and a
  `previous_revision` on each expected project. Each manifest describes
  its own actual revision. Both runs must meet the age limit and share
  configuration and scope. Use distinct run IDs. The baseline cannot
  finish after the current run.
- For one project, pass its file instead of `--projects`, or pipe its bytes
  through standard input. Provide exactly one project in each metadata file.
  A named file must have the expected basename. With `--max-open 4` use
  `{"max_open":4}` as the expected policy. For counts alone use `{}`.
- Each metadata document is limited to 4 MiB. Unexpected fields, duplicate
  keys, ambiguous projects, repeated roots within the same repository,
  future times and mismatched artifacts, identities or policy exit 3.
  An unfinished or expired run exits 2. The existing incomplete aggregate
  checks still apply. Missing a project in both directories fails the check
  against the independent project set.
- Exit 0 or 1 adds `provenance` with version 1, mode `saved_counts`, project
  count and the hashed run ID and finish time for each input. Archive the
  trusted expectation, manifests and result together with appropriate access
  controls. The command reads existing results only. Without the new flags
  the original JSON output stays unchanged and cannot establish freshness.

## Rehearse a saved review in isolation

The [acceptance Jenkinsfile](../../dev/jenkins-sandbox/saved-report/Jenkinsfile)
checks one synthetic saved report. It does not run a new job against code.
The fixture supplies both halves of the version 1 example above so a test
does not need an Otto installation. Production must supply trusted expectations
independently of the report. Never generate them from the report under review.

Run the [step harness](../../dev/jenkins-sandbox/saved-report/acceptance.groovy)
from the repo root with compatible Groovy and Java versions and the UI's Node.js
version. It uses temporary directories, runs the Jenkinsfile and actual count
checker, and substitutes local steps for controller functions.

```sh
groovy dev/jenkins-sandbox/saved-report/acceptance.groovy
```

For separate controller acceptance use an approved disposable test controller
and a fresh dedicated agent labelled `otto-saved-report-fixture`. Install a
read-only copy of the checkout there. Set `OTTO_FIXTURE_ROOT` to its absolute
path in the agent environment. Create a Pipeline job with the Jenkinsfile as
its script. Use a clean workspace for each build. No checkout step, credentials
or network access are required on the agent. The first run uses `pass` and
registers the `SAVED_CASE` choices for subsequent builds.

| SAVED_CASE | Expected build | Summary | Check to make |
| --- | --- | --- | --- |
| pass | SUCCESS | passed | CLI exit 0 and the saved report link |
| policy | FAILURE | policy_failed | CLI exit 1 and the saved report link |
| incomplete | FAILURE | incomplete | CLI exit 2 even with zero open items |
| invalid | FAILURE | invalid_input | CLI exit 3 for the wrong revision |
| stale | FAILURE | incomplete | CLI exit 2 for an expired artifact |
| retry | SUCCESS | passed | One transient worker failure then one successful check |
| unavailable | FAILURE | worker_unavailable | Stop after one retry |
| timeout | ABORTED | timed_out | Worker stops the delayed child |
| cancel | ABORTED | cancelled | Abort at the input step and verify the interruption propagates |

The fixture's worker and Pipeline supply `worker_unavailable`, `timed_out`
and `cancelled`. These labels describe the Jenkins rehearsal. The
[saved-count command](#exit-status) has its own fixed set of results.

A comparison never retries a policy verdict, partial report or invalid input.
The worker allows 15 seconds for the checker. The timeout test substitutes a
sleeping child with a 100 ms deadline. The enclosing two-minute Pipeline
timeout also stops a stalled job. Interruptions during the checking stage
use the cancellation summary. If an agent disappears, Jenkins may be unable
to archive anything. Treat missing or mismatched artifacts as a failed check.

After each run compare the build description with `summary.json` and
`result.json` in the build's saved-review directory. The former records the
version, mode, status, CLI exit and report URL. The latter is the unmodified
checker result as JSON, or JSON null if no verdict was obtained. Worker-only
outcomes carry a null CLI exit. The artifact set also contains the expectation,
manifest, policy and a plain `index.html`. Only verified exit 0 and 1 reports
have a link. Its target is the exact project's read-only Markdown report for
the saved scan ID. The placeholder host ends in `.invalid`. The separate
[local browser test](../../ui/e2e/desktop-jenkins-saved-report.spec.ts) resolves
the link against two saved reports on a disposable local Otto daemon. A normal
Otto installation requires the viewer's own access to open the report.

Check that no report text, comments, source snippets or raw child output appear
in the console. Restrict artifacts to reviewers. The job requests up to 12 runs
or 14 days of history and up to 6 builds or 7 days of artifacts. Run the cases
on the disposable controller and inspect actual deletion, interruption and
artifact access there. The local harness verifies configuration and the file
list only. It cannot verify Jenkins plugin behavior, script approval or retention
enforcement.
