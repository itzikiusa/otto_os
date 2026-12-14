# Comparing two saved SARIF reports

The offline script reads two SARIF 2.1.0 JSON files. It never opens the
referenced files, fetches external resources or runs a review tool.

Each side of the JSON result counts the source of the repository and
revision separately under `provenance.repository` and `provenance.revision`.
For each field, the counts of `reported` (in the file), `supplied` (filled
from the command line) and `missing` add up to the number of runs. A
matching command-line value leaves a reported field classified as reported.
These counts describe the documents. They do not verify a working tree or
include repository addresses or commit identifiers.

Saved Otto exports can carry `properties.ottoReportedSource` on a run.
Otto compares the recorded digests to the other file locally in the browser
worker or Node. An address with embedded user information is omitted. A
known revision can still rule out a comparison. The same repository name
spelled two different ways can also stop a comparison. Check both original
reports in that case. Old exports and runs with conflicting source metadata
stay unverified. Importing another revision keeps both history entries.

## Try the paired lint reports

Both saved TypeScript lint reports cover the same `labels.ts` fixture.
They omit repository provenance. The explicit revision below is the supplied
SHA-256 content ID for that single file. Run from the Otto repository root.

```sh
rev=bda24bc7d0c753be9f7bc9af4032a5d70a44bac9d8f2d9a338591cb9480a0294
node ui/scripts/compare-review-reports.mjs \
  examples/security-review/lint/lint-8.69.0.sarif \
  examples/security-review/lint/lint-8.75.0.sarif \
  --left-repo lint-fixture --left-revision "$rev" \
  --right-repo lint-fixture --right-revision "$rev" --details
```

| Measure | Result |
| --- | ---: |
| Earlier export, 8.69.0 | 7 occurrences |
| Later export, 8.75.0 | 5 occurrences |
| Precise common references | 5 |
| Left only | 2 |
| Right only | 0 |
| Ambiguous lines | 0 |
| Priority, suppression or multiplicity differences | 0 |

The earlier export alone includes lines 2 and 3. Both exports include
two distinct positions on line 6, columns 16 and 47. Collapsing results
by line would lose one of those matches. The exports cannot tell us
why two entries differ or whether either tool was correct.

## Other reports

```sh
node ui/scripts/compare-review-reports.mjs before.sarif after.sarif
cd ui && npm run test:unit -- unit/compareReviewReports.test.ts
```

Every run must identify the same repository and full revision. The script
uses `versionControlProvenance[0].repositoryUri` and `revisionId`.
Supply missing fields with the corresponding side's options shown above.
Repository strings must match exactly. Revisions are 40 or 64 hexadecimal
digits and compare case-insensitively. Multiple provenance records per run,
conflicting values or inconsistent `mappedTo.uri` roots stop the comparison.
Supplied values are assertions about saved files. Verify them independently.

The browser and command use the same saved-report comparison. The browser
can explicitly opt into an unverified comparison when identity fields are
absent. These results always carry `status: incomplete` and
`reason: missing_provenance`. Each side counts affected runs in
`unverifiedRuns`. The command always requires provenance. Both entry points
reject conflicting metadata, malformed revisions and different root mappings.

The command emits one JSON document. The default contains counts and
coverage. With `--details`, it adds relative file and rule references,
positions, occurrence counts and normalized priority and suppression labels.
It leaves out report messages, snippets, URLs, justifications, tool properties
and input filenames. Treat the remaining identifiers as project data.

| Exit | Status | Meaning |
| --- | --- | --- |
| 0 | `ok` | All supported entries were placed. Differences are allowed. |
| 1 | `incomplete` | A run reported failure or a partial export, omitted its results, or supplied unsupported roots or unplaceable entries. Counts cover only the comparable subset. |
| 2 | `invalid` | Input, arguments, provenance or revision checks failed. |

## Review notes in Otto

The browser lets a reviewer attach evidence to a one-sided reference.
An unexplained row, a draft, a possible reason alone and a hypothesis marked
as unknown all count as unresolved. Occurrences grouped under a reference
share one explanation. The comparison never infers a miss from an unmatched row.

The local version 1 notes file uses two SHA-256 digests in a fixed order,
saved report first and selected file second. Both cover the original bytes.
Each entry identifies its side, position in the sorted list and the complete
display reference. Import validates all entries before replacing any notes.
Otto recomputes the unresolved count and status from the entries. Protect
notes like the original project data. The digests prevent accidental mix-ups
but cannot authenticate the reviewer. Notes cannot establish a second
independent decision for the scorecard.

## Reading the comparison

- Each side counts input results, excluded kinds, eligible occurrences
  and distinct references. Repeated references carry a multiplicity.
  The `commonOccurrences`, `ambiguousOccurrences` and `onlyOccurrences`
  totals partition that side's eligible occurrences.
- A precise match requires the same reporting tool, rule ID, primary-root
  relative file, positive start line and column, column units and matching
  range end. A missing end line defaults to the start line. Versions of the
  same tool may differ. For an Otto re-export, `properties.ottoSource.name`
  identifies the original tool. Native Otto rows use `properties.engine`.
- The script removes precise pairs first. Remaining rows on the same file
  and line on both sides form an ambiguous group. Missing columns never
  establish a precise match. Entries left on just one side count as
  `leftOnly` or `rightOnly` distinct references.
- Ambiguous groups list differences in reporting tools (`producer`),
  rule identifiers (`rule`), absent columns (`missing_column`) or range
  and coordinate differences (`location`). These describe the group as
  a whole. The script does not pair unmatched rows by their order.
- Priority differences compare sets of result levels, falling back to
  driver rule defaults and then `unspecified`. Suppression differences
  compare recorded statuses, including `none` for an empty list.
  Multiplicity differences count precise pairs with different row counts.
- Unqualified relative paths and undeclared `ROOT_0` refer to the primary
  root. Other base IDs and explicitly remapped roots are excluded and
  counted. An ordinal alone cannot identify the same secondary repository
  across exports. Paths are decoded segment by segment. Absolute paths,
  URLs, traversal and unsupported characters are excluded.
- Each eligible result needs a supported rule ID and one physical location
  with a relative URI and start line. Index-only artifacts, external result
  sets and multiple locations are outside the supported subset. The script
  excludes `pass`, `notApplicable`, `informational` and absent baseline rows.

The script holds both reports in memory. Matching provenance does not verify
the files included, configuration, enabled rules, filters, export truncation
or review completeness. A difference is evidence about the two documents
only. It cannot establish a false positive, a missed issue or a resolution.

## Measure agreement on a reviewed sample

A pair of exports shows which records differ. A separate register records what
people decided about each unique case. Use the saved lint example to exercise
the second step without an external service.

```sh
node ui/scripts/review-scorecard.mjs examples/security-review/lint/review-register.json
cd ui && node --test unit/reviewScorecard.test.ts
```

The example returns exit 2 on purpose. Five positions appear in both reports
and two only in the older report. The fixture notes supply a single opinion
on each position. Seven cases still require independent review. The CLI
therefore leaves precision and recall unavailable. The unit test reconciles
the position lists with the original SARIF files.

### Register fields

- Use one version 1 register for one paired scope. Record the category
  (`lint` or `saved_review`), sampling method (`sample` or `reference`) and a
  `samplingNote` explaining what was selected and excluded.
- Each side names its report, producer, version, configuration, repository,
  revision, scope, policy and completion. A mismatch of repository, revision,
  scope or policy prevents scoring. Both sides must be complete. Have the
  reviewer verify that the reports are genuinely independent. The program
  validates the supplied provenance fields and cannot certify their origin.
- Assign a stable ID to every unique case and review it once. Record language,
  family and membership on each side. An observation present on only one
  side needs an explanation and cause evidence. Valid reasons include
  `scope`, `version`, `policy`, `suppression`, `grouping`, `import_loss`,
  `evidence` and `disagreement`. Use `unknown` for a hypothesis. An unknown
  cause leaves the comparison incomplete.
- Record each reviewer and evidence reference separately. Keep the first two
  decisions intact. A disagreement requires a third reviewer in `resolution`.
  An unresolved disagreement counts as undecided. The register remains
  private. The CLI prints aggregate metrics and the supplied category,
  language and family labels. Keep those labels free of private identifiers.

### Interpretation

Precision is confirmed divided by confirmed plus incorrect. Incorrect share
uses the same denominator. Accepted risk, duplicates, irrelevant observations
and undecided cases remain separate. Unresolved share is undecided divided
by all observations for the side. Counts are per case and per language and
family. Fractions include counts and a 95% Wilson interval. The intervals
describe binomial sampling uncertainty. They cannot correct selection bias,
related cases or incorrect labels. A zero denominator yields a null value.

Recall requires a complete independent reference set. For that case alone
supply `sampling: "reference"`, `independent: true` and a `referenceSet` ID.
Include known positives that neither side reported. Each side's recall is
its confirmed cases divided by all confirmed reference cases in that group.
Unresolved labels withhold recall for that group. Ordinary report samples
cannot establish recall. Do not infer a product ranking from these fixtures.

Exit 0 means the register has decisions and supported explanations. Exit 2
means review remains incomplete. Exit 3 indicates invalid or incompatible
inputs. A reviewed sample can still have zero eligible cases.

### Evidence, repeat alerts and review cost

Use optional measurements only when there is a record of the observation.
Each report can have a `metrics` object. Each case can have an
`observations` object with a `left` or `right` entry for a side that
reported that case. A synthetic case entry might contain the following.

```json
{
  "observations": {
    "left": { "source": "review-12", "evidenceComplete": true, "repeated": false, "decisionMs": 43000 },
    "right": { "source": "review-13", "evidenceComplete": false }
  }
}
```

Define the required evidence and the previous comparable run in the
sampling note. Reviewers mark `evidenceComplete` after checking that
evidence and `repeated` after comparing the same unresolved event with
the earlier run. Omit a field if its assessment is missing. For each
language, family and side, the denominator counts only cases with that
assessment. Compare it with `reported` to see gaps. A false value is
a measured negative. Missing values do not affect the fraction.

Use `decisionMs` for elapsed review time through a resolved decision.
The scorecard gives count, total and arithmetic mean for measured cases.
For whole runs, `metrics` accepts `runtimeMs` (wall time), `cpuMs`
(aggregate CPU time), `peakBytes` (peak resident memory) and
`modelCalls`. Supply nonnegative integers and a private `source`
reference in each measurement object. Run totals stay separate from
per-case measurements. Unknown run values are null. A measured zero,
including zero model calls, stays zero. The output omits source references.

## Measure missing review coverage

From the repository root, give the coverage command one or more saved
registers using the scorecard schema above.

```sh
node ui/scripts/review-coverage.mjs examples/security-review/lint/review-register.json
```

The example produces seven unique lint observations and 80 empty cells.
The cells cover two collections (project samples and independent references),
five ecosystems (Go, Java, Angular, Svelte and Rust), single and multiple
repository projects and four code origins. The output includes counts of
each decision, unresolved cases and disagreements. Use the actual technology
name in each case's `language` field. Additional names get separate rows.

For each case provide `project` (`single` or `multiple`) and `origin`
(`production`, `test`, `generated` or `historical`). The optional `labels`
array can contain `direct`, `transitive`, `alternate_version` and
`deep_conditional`. These are supplied labels. Evidence flags can overlap.
Each flag counts at most once per case.

Set the register's `split` to `development` or `held_out` and record
`incidentFamily` per case. Keep both repositories and incident families
disjoint between splits. Repeated copies across registers count once by
repository, revision, family and stable case ID. Reuse the same identifier
across copies. A repeated ID within one register, overlapping partitions or
contradictory copies invalidate the run. Missing details stay unspecified.
Exit 2 signals gaps, exit 3 invalid input and exit 0 a populated matrix.
A populated matrix alone cannot establish accuracy or adequate sample size.

### Reproduce a review sample

```sh
node ui/scripts/review-coverage.mjs --sample example-seed 2 examples/security-review/lint/review-register.json
node ui/scripts/review-coverage.mjs --key example-seed 2 examples/security-review/lint/review-register.json
```

Freeze the input versions, seed and sample size before the review. Sampling
selects up to the requested number from each collection, ecosystem, family,
project type, origin and split combination. It uses a stable ordering derived
from the seed and case identity. The result is stratified, so a pooled rate
can give rare groups too much weight.

The coordinator retains the private `--key` output and provides each reviewer
a fresh `--sample` packet with the corresponding evidence stripped of product
names where possible. No messages are sent. Compare the sample IDs and check
each assignment against the key before recording the reviewers' decisions
and evidence in the original register. Keep both original decisions when
a third reviewer resolves a disagreement. Reviewer identity and independence
must be verified separately.

### Compare a frozen reporting fixture with a candidate

Store each snapshot as a JSON array of reviewed registers. Use separate
repositories and incident families for development and held-out cases.
For each case set a stable ID, an owner who will investigate a regression,
and an `additionReason` describing why it joined the fixture. Keep the
accepted snapshot read-only in version control. Both inputs must already
have the same review decisions for existing cases.

```sh
node ui/scripts/review-regression.mjs baseline.json candidate.json
```

The command prints a digest of the frozen labels for each snapshot and
counts by split, language, family and sampling method. Membership, evidence
and repeat assessments are compared for each case, so losing one case and
adding another still fails even if totals match. Each side has its own
confirmed and incorrect counts. Changing a producer or its configuration
requires a new baseline. A new build version can keep the same baseline.
Removing a recorded decision time fails the comparison. Changes to elapsed
time and resource values do not affect it. Private reasons, owners, IDs and
reviewer notes stay local.
Run the scorecard separately for accuracy estimates.

| Exit | Meaning |
| --- | --- |
| 0 | All reviewed cases and compared fields match |
| 1 | Cases disappeared or frozen labels or reported fields changed |
| 2 | Only additions were found. Review them before updating the baseline |
| 3 | Invalid input, including duplicates, incomplete decisions or overlapping splits |

The unit cases in `ui/unit/reviewCoverage.test.ts` exercise intentionally
broken saved exports. They provide no evidence of product detection quality.

### Compare repeat alerts on the same reviewed cases

Use `review-pairs.mjs` to check a single question about saved reports. Among
previously reviewed, unchanged occurrences reported by both products, which
side repeated the alert less often? This subset cannot establish a product
ranking, overall accuracy, or missed issues. Keep the unmatched cases in the
separate scorecard.

Before collecting observations, save the proposed analysis in a plan file.
This example uses illustrative values. Choose the minimum useful difference,
acceptable uncertainty and sample size for the team's review workload before
seeing any results. Keep the original plan and output when planning a rerun.

```json
{
  "version": 1,
  "claim": "repeat-alerts-example",
  "owner": "review-team",
  "registeredAt": "2026-12-14T10:00:00Z",
  "language": "Example",
  "family": "formatting",
  "left": "Product A",
  "right": "Product B",
  "population": {
    "repository": "example-project",
    "revision": "0123456789abcdef0123456789abcdef01234567",
    "roots": "project-root",
    "scope": "whole-project",
    "policy": "review-v1",
    "reviewWindow": "week-51"
  },
  "minimumPairs": 100,
  "minimumChange": 0.05,
  "maxIntervalWidth": 0.2
}
```

```sh
shasum -a 256 plan.json
node ui/scripts/review-pairs.mjs plan.json
node ui/scripts/review-pairs.mjs plan.json reviewed.json
node ui/scripts/review-pairs.mjs plan.json reviewed.json left.sarif right.sarif
```

The first invocation without a register records the missing pair. For a
comparison, supply a single scorecard register with `category` set to
`saved_review`, `split` set to `held_out` and `planHash` set to the SHA-256 of
the exact plan bytes. Verify original, independent production of the two
exports before setting `originalExports` and `independentExports` to true.
Record each export's `sha256`, UTC `capturedAt`, `ruleSnapshot`, `roots` and
`reviewWindow` on its side alongside the usual provenance. Use the same
canonical text for all six population fields in the plan and both exports.
The comparison withholds results if those fields were never registered or if
both products switched to the same unplanned revision. Record UTC timestamps
to the second or millisecond. Retain originals privately.

Supplying both original paths in left-to-right order checks their bytes
against the recorded SHA-256 values as a stream. A changed, empty or swapped
export withholds the comparison. An unreadable file or a single path gives
exit 3. A matched pair records `exportIntegrity` as `bytes_matched`.
Without paths, scored pairs carry `declared_only`. Filenames in the
register are never opened. Matching bytes alone cannot establish the
producer or the accuracy of a review.

The command checks
the plan hash and recorded declarations. Independent
verification of their origin, the registered date and the sample design
requires the original records.

Each case in this slice needs a separate `incidentFamily` and a measured
`repeated` flag and `decisionMs` on both sides. Only adjudicated cases qualify.
The report includes each repeat share and its denominator, mean and total
review times and the signed difference in repeat shares. To retrieve an
example locally, match the SHA-256 of the UTF-8 bytes of
`JSON.stringify([registerHash, caseId])` to an entry in `examples`.

For pairs that disagree, the command calculates the 95% Wilson interval for
the proportion where only the right side repeated an alert. A directional
result requires this interval to exclude 0.5, its full width to stay within
the planned limit, and the observed absolute change across **all pairs** to
meet the planned minimum. The interval describes direction among discordant
pairs. It does not bound the size of the overall change. Correlated cases and
selective sampling can invalidate a comparison even when the checks pass.

| Exit | JSON result | Interpretation |
| ---: | --- | --- |
| 0 | `fewer_left_repeats` | The left side repeated less often on the registered slice. |
| 1 | `more_left_repeats` | The left side repeated more often. Keep the failed result for review. |
| 2 | `inconclusive` or `unsupported` | The measured difference is uncertain or evidence is insufficient. |
| 3 | `invalid` | Check the plan, report identities, labels and measurements. |
