# Saved, incomplete and fresh review results in CI

A Jenkins build can hold three kinds of review-status JSON that look alike at
first glance. This page shows one example of each, reproduced offline with the
synthetic fixtures of the [saved-report rehearsal](security-review-ci.md#rehearse-a-saved-review-in-isolation).

- **A saved artifact.** Counts or results that an earlier step or build
  already wrote. Reading or rechecking them again does not make them new.
- **Cancelled or incomplete input.** A partial aggregate, an unfinished
  producer run or an interrupted build. None of these is a verdict on the
  backlog.
- **A genuinely fresh run.** A strict check that ties the counts to the
  expected build and run, a complete manifest and a finish time within the
  age limit.

[`security-review-status.mjs`](security-review-ci.md) never runs a scanner
or starts a review. "Fresh" below always means a saved producer run that the
strict check has bound to this build. It never means the check created new
findings.

## Set up the fixtures

Run from the repository root using the Node.js version specified in
`ui/package.json`. The commands below write only into a new temporary
directory. The [fixture worker](../../dev/jenkins-sandbox/saved-report/job.mjs)
generates one synthetic project called `sample`, a policy of
`{"version":1,"max_open":1}`, an expectation with `max_age_seconds` 3600
and a matching producer manifest. It contacts no Otto daemon and fetches
nothing. The report link uses a placeholder host ending in `.invalid`.

```sh
node --version
tmp=$(mktemp -d)
job="$PWD/dev/jenkins-sandbox/saved-report/job.mjs"
check="$PWD/ui/scripts/security-review-status.mjs"
```

```text
v26.13.0
```

The steps below share these shell variables. Run them in order in the same
shell.

## A genuinely fresh run

The `pass` case writes a manifest that finished just now, then runs the
checker in strict mode with `--expect`, `--manifest` and `--policy`.

```sh
(cd "$tmp" && node "$job" prepare 101 pass && node "$job" check 101 pass 1); echo "exit $?"
cat "$tmp/saved-review-101/result.json" "$tmp/saved-review-101/summary.json"
```

```text
exit 0
{"status":"passed","counts":{"total":1,"open":1,"in_progress":0,"not_relevant":0,"false_positives":0},"checks":[{"rule":"max_open","actual":1,"limit":1,"passed":true}],"delta":null,"provenance":{"version":1,"mode":"saved_counts","projects":1,"current":{"run_sha256":"63f0032a37ef89b07760522cf1c0ae42f1609690beeb8acec303d652b4d056d6","finished_ms":1797276155924}}}
{"version":1,"mode":"saved_counts","status":"passed","exit":0,"report":"https://otto.example.invalid/api/v1/ide/projects/sample/security/scans/saved-101/report?format=markdown"}
```

The first JSON line is `result.json`, the unmodified checker output. The
second is `summary.json`. Only this case has all four signs of a fresh run:

- Exit 0 (or 1 for a policy failure) and `status` `passed` (or
  `policy_failed`).
- A `provenance` object with `mode` `saved_counts`. The checker adds it
  only after the build ID, run ID, configuration digest, project scope,
  revision and count-file digest match the expectation.
- `provenance.current.finished_ms` within `max_age_seconds` of the check.
  The value changes on every run. The one above is from the run that produced
  this page.
- `summary.json` has a non-null `report` link to the exact saved scan.

## A saved artifact

### The same strict inputs, checked again

```sh
d="$tmp/saved-review-101"
node "$check" --expect "$d/expected.json" --manifest "$d/manifest.json" \
  --policy "$d/policy.json" "$d/aggregate.json"; echo "exit $?"
```

```text
{"status":"passed","counts":{"total":1,"open":1,"in_progress":0,"not_relevant":0,"false_positives":0},"checks":[{"rule":"max_open","actual":1,"limit":1,"passed":true}],"delta":null,"provenance":{"version":1,"mode":"saved_counts","projects":1,"current":{"run_sha256":"63f0032a37ef89b07760522cf1c0ae42f1609690beeb8acec303d652b4d056d6","finished_ms":1797276155924}}}
exit 0
```

The second check passes with the same `run_sha256` and `finished_ms` as
the first. Strict mode confirms that the saved run is the expected one and is
still young enough. It cannot tell that the same run was already checked.
Compare `run_sha256` with the value recorded by the previous build. The
hash is the SHA-256 of the run ID, so a CI job holding the trusted expectation
can compute it.

```sh
printf %s saved-101 | shasum -a 256
```

```text
63f0032a37ef89b07760522cf1c0ae42f1609690beeb8acec303d652b4d056d6  -
```

A matching value identifies the same saved run, not a new one. When you
compare two builds with `--previous`, the checker requires distinct run IDs
and rejects a reused run with exit 3 and `reason` `reused_run`.

### Counts without provenance

Without `--expect` and `--manifest` the same saved counts still pass.

```sh
node "$check" --policy "$d/policy.json" "$d/aggregate.json"; echo "exit $?"
```

```text
{"status":"passed","counts":{"total":1,"open":1,"in_progress":0,"not_relevant":0,"false_positives":0},"checks":[{"rule":"max_open","actual":1,"limit":1,"passed":true}],"delta":null}
exit 0
```

There is no `provenance` object. The result says the counts are valid and
meet the policy. It says nothing about which build produced them or when.
Treat a result without `provenance` as a saved artifact.

### Archived status files

```sh
(cd "$tmp" && node "$job" verify 101 pass 0); echo "exit $?"
```

```text
exit 0
```

`verify` recomputes the receipt over the archived `result.json`,
`index.html`, `summary.json` and the three inputs. Exit 0 means the
files belong together and were not mixed with another build. It does not run
the checker again and does not repeat the age check. A `summary.json`
opened later from Jenkins artifacts is a record of that build, not a current
verdict.

### A saved run past its age limit

The `stale` case writes a complete manifest that finished two hours ago.

```sh
(cd "$tmp" && node "$job" prepare 102 stale && node "$job" check 102 stale 1); echo "exit $?"
cat "$tmp/saved-review-102/result.json" "$tmp/saved-review-102/summary.json"
```

```text
exit 2
{"status":"incomplete","source":"current","reason":"expired_run"}
{"version":1,"mode":"saved_counts","status":"incomplete","exit":2,"report":null}
```

The counts and digests are valid, but the run is older than
`max_age_seconds`. The checker returns `incomplete` with `reason`
`expired_run` and exit 2, without counts. There is no report link. The same
happens when a saved artifact from an earlier build is replayed after the
limit.

## Cancelled or incomplete input

### A partial aggregate

The `incomplete` case saves counts with `truncated` set to `true`.

```sh
(cd "$tmp" && node "$job" prepare 103 incomplete && node "$job" check 103 incomplete 1); echo "exit $?"
cat "$tmp/saved-review-103/result.json" "$tmp/saved-review-103/summary.json"
```

```text
exit 2
{"status":"incomplete","source":"current","counts":{"total":0,"open":0,"in_progress":0,"not_relevant":0,"false_positives":0},"truncated":true,"skipped_engines":0}
{"version":1,"mode":"saved_counts","status":"incomplete","exit":2,"report":null}
```

Exit 2 even though `open` is zero. A partial aggregate includes its counts
and coverage flags but no `provenance` and no report link. A skipped engine
or a `scope_changed` flag gives the same status.

### An unfinished producer run

A producer that stops early records `complete` as `false`. This copy of
the fresh fixture's manifest changes only that field.

```sh
sed 's/"complete":true/"complete":false/' "$d/manifest.json" > "$tmp/unfinished.json"
node "$check" --expect "$d/expected.json" --manifest "$tmp/unfinished.json" \
  --policy "$d/policy.json" "$d/aggregate.json"; echo "exit $?"
```

```text
{"status":"incomplete","source":"current","reason":"unfinished_run"}
exit 2
```

The checker stops at the manifest and reports `unfinished_run` without
reading the counts. It cannot tell whether the producer is still running,
was cancelled or timed out.

### A cancelled build

The checker has no cancellation. The rehearsal Pipeline records an
interrupted build by calling the worker's `cancel` command.

```sh
(cd "$tmp" && node "$job" prepare 104 cancel && node "$job" cancel 104 cancel); echo "exit $?"
cat "$tmp/saved-review-104/result.json" "$tmp/saved-review-104/summary.json"
```

```text
exit 5
null
{"version":1,"mode":"saved_counts","status":"cancelled","exit":null,"report":null}
```

The worker exits 5. `result.json` is JSON `null` because no checker
verdict exists. `summary.json` has `status` `cancelled` and a null
`exit` and `report`. `cancelled`, `timed_out` and
`worker_unavailable` are rehearsal labels. They never appear in checker
output.

## Exercise job controls offline

The [control fixture](../../dev/jenkins-sandbox/saved-report/control-fixture.mjs)
simulates jobs in memory. Its [Node tests](../../dev/jenkins-sandbox/saved-report/control-fixture.test.mjs)
launch a fresh child process for each case. Run just these tests from the
repository root. They need no setup from the examples above.

```sh
node --test dev/jenkins-sandbox/saved-report/control-fixture.test.mjs
```

The child reads one JSON command per line on stdin and returns one JSON
line marked `"fixture":true` on stdout. Use the `id` returned by `start`
for subsequent commands in that same child.

| Action | Synthetic input | Expected response |
| --- | --- | --- |
| `start` | `{"action":"start","revision":"revision-a","projects":["alpha","beta"],"scenario":"delayed"}` | A new ID, `queued`, zero completed projects and a null result |
| `status` | `{"action":"status","id":"<id>"}` | Current state and completed project count. A job moves through `running` to `finished` or `partial` unless stopped. |
| `cancel` | `{"action":"cancel","id":"<id>"}` | A queued or running job becomes `cancelled` with a null result. |
| `timeout` | `{"action":"timeout","id":"<id>"}` | A queued or running job becomes `timed_out` with a null result. This command simulates a timeout immediately. |

Use separate jobs for cancellation and timeout. Terminal states stay fixed
when another control arrives. The default `complete` and slower `delayed`
scenarios finish with a synthetic result containing the job ID, revision
and project names. The `partial` scenario returns the same shape with a
`partial` status. Unknown IDs and invalid starts return an error and write
one diagnostic to stderr. The tests close stdin and wait for the child's
`close` event before checking the entire diagnostic stream.

Closing the input discards the jobs. This rehearsal runs no scan or build,
contacts no service and creates no saved report, provenance or CI verdict.

## Tell them apart

| Case | Exit | `status` | `provenance` | `report` in summary |
| --- | --- | --- | --- | --- |
| Fresh strict run | 0 | `passed` | Present, `finished_ms` within the limit | Link |
| Same saved run checked again | 0 | `passed` | Present, `run_sha256` already seen | Not produced |
| Counts without metadata | 0 | `passed` | Absent | Not produced |
| Expired saved run | 2 | `incomplete`, `reason` `expired_run` | Absent | `null` |
| Partial aggregate | 2 | `incomplete` with `truncated`, `skipped_engines` or `scope_changed` | Absent | `null` |
| Unfinished producer run | 2 | `incomplete`, `reason` `unfinished_run` | Absent | Not produced |
| Cancelled rehearsal build | 5 (worker) | `cancelled` in `summary.json` only, `result.json` is `null` | Absent | `null` |

Only the first row is new evidence for this build. Record `run_sha256` and
`finished_ms` from each strict result to detect the second row in a later
build. No other row is fresh evidence for this build.

## Clean up

```sh
rm -rf "$tmp"
```

## Limits

- These examples use the rehearsal's synthetic fixtures. In production the
  expectation must come from trusted CI inputs, never from the report or
  manifest under review. See [binding saved counts](security-review-ci.md#bind-saved-counts-to-the-expected-build).
- A digest catches accidental replacement. It cannot authenticate a producer
  that controls the counts, the manifest and the expectation.
- The fresh and stale cases depend on the clock. Rerunning gives a different
  `finished_ms`. A fresh fixture becomes `expired_run` after one hour.
- Exit codes 0 to 3 come from the checker. Worker exits 4 to 6 and 75 belong
  to the rehearsal. See [exit status](security-review-ci.md#exit-status).
