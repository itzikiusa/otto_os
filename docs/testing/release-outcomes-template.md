# Release outcomes

Copy this [Z7 record](../reports/2026-12-14-otto-product-and-security-backlog.md#task-z7)
for each release. Before shipping, name an owner for each measure, define the
stall threshold, choose the minimum contributor count and record what size
of change warrants investigation. Populate the table after [delivery](../RELEASE.md)
and equal observation windows for both releases.

| Release evidence | Prior | Candidate |
| --- | --- | --- |
| Published tag and commit | Pending | Pending |
| Signed package and updater manifest digests | Pending | Pending |
| Merge, signing, publication and installed update receipts | Pending | Pending |
| Observation dates and days since delivery | Pending | Pending |
| Opt-in source, eligibility rules and minimum cohort | Pending | Pending |

## Offline comparison

Use [release_outcomes.py](../../scripts/release_outcomes.py) with a local
JSON file containing only opt-in aggregates. It collects no events. Run
from the repository root with Python 3.11 or newer.

```sh
python3 scripts/release_outcomes.py outcomes-aggregate.json \
  --minimum-contributors "${MINIMUM:?Set the agreed minimum cohort first}"
```

This synthetic input demonstrates a comparison with two available metrics.
Store examples separately from actual release records.

```json
{
  "synthetic": true,
  "opt_in_only": true,
  "prior": {
    "version": "0.1.0",
    "observation_days": 14,
    "metrics": {
      "reopened": {"contributors": 20, "eligible": 50, "affected": 5},
      "decision_seconds": {"contributors": 20, "eligible": 40, "median_seconds": 120}
    }
  },
  "candidate": {
    "version": "0.2.0",
    "observation_days": 14,
    "metrics": {
      "reopened": {"contributors": 20, "eligible": 50, "affected": 4},
      "decision_seconds": {"contributors": 20, "eligible": 45, "median_seconds": 115}
    }
  }
}
```

With a minimum of 20 contributors, reopenings fall from 10% to 8% (−2
percentage points). The median decision takes five fewer seconds. Six
measures remain unavailable. A successful command means the comparison was
valid. It makes no release decision.

Use `synthetic: false` only for actual release aggregates. Both windows must
cover the same 1–365 elapsed days. Use increasing stable versions in
`X.Y.Z` form, with one to six digits per part and no leading zeros. The
comparator rejects duplicate and extra keys. Never include identifiers,
individual timestamps, paths, comments, source text or crash dumps.

## Record the results

For a rate, count each eligible unit once, even if it generated several
reports. The percentage is `100 × affected / eligible`. Count the distinct
contributors represented by those units separately. For duration, supply
the median in whole seconds. Keep definitions consistent between releases.

| Metric | Affected units / eligible units | Owner role | Prior | Candidate | Difference |
| --- | --- | --- | --- | --- | --- |
| `reopened` | Decisions reopened / closed decisions | Review experience | — | — | — |
| `lost_context` | Transitions losing context / tracked transitions | Workspace UI | — | — | — |
| `crash` | Sessions with a crash / opted-in sessions | Desktop runtime | — | — | — |
| `stall` | Sessions exceeding the stall threshold / opted-in sessions | Performance | — | — | — |
| `incomplete_review` | Reviews left incomplete / reviews started | Review UI | — | — | — |
| `duplicate_alert` | Subjects with repeated alerts / eligible subjects | Notifications | — | — | — |
| `support` | Installations reporting an issue / opted-in installations | Support | — | — | — |
| `decision_seconds` | Median seconds across resolved decisions | Product experience | — | — | — |

- Counts are whole numbers from 0 to 10¹². Neither contributors nor affected
  units can exceed eligibility. A zero eligible count requires zero contributors
  and a zero affected count or median. Positive eligibility requires contributors.
- Suppress small cells upstream. Omit the metric or use `null`. A missing
  observation, an empty cohort or either side below the agreed minimum
  (at least two) yields only `unavailable`. Keep the corresponding cells blank.
- The tool computes candidate minus prior before rounding to four decimal
  places. Rate changes use percentage points and durations use seconds.
  Lower values are preferable. A flat displayed difference means unchanged
  at that precision. Keep all eight results separate.
- Historical `z7-trend-dry-run/v1` fixtures used ratios and a mean time.
  Keep them outside this comparison. A mean cannot recover a median.

## Follow-up

Record the command, Python version, input and output digests and the comparison
artifact. Link each material change, unavailable measure or invalid observation
to the next backlog revision with a named owner and a due date.

| Measure | Impact or missing evidence | Reproduction and regression test | Owner | Due | Status |
| --- | --- | --- | --- | --- | --- |
| Pending | — | — | — | — | Open |

Local regression evidence can help explain a change. Relevant checks cover
[review decisions](review-decision-lifecycle.md), [session identity](session-identity.md),
[agent recovery](agent-recovery.md), [idle work](idle-work.md) and
[update continuity](local-update-lifecycle.md). Keep those checks separate
from user outcome measurements.
