# IDE Security review

Open **IDE → Security** in a named project. Select a saved report and use
**Review gaps** to see where the report lacks sufficient evidence. Select
**Filters → Reachability → Cross-repository trace** to see imported paths
through more than one project folder.

## Screens

The browser fixture supplies 170 synthetic findings in six temporary folders.
The IDE opens real fixture files. The scan response is mocked.

| Findings | Evidence |
| --- | --- |
| [Desktop light](security-list-1280.png) | [Trace light](reachability-light.png) |
| [Desktop dark](security-list-dark.png) | [Trace dark](reachability-dark.png) |
| [Tablet width](security-list-768.png) | [Phone width](security-list-390.png) |

## How to verify the result

Use the workspace prerequisites and isolated browser test setup in AGENTS.md.

```sh
cargo test -p otto-security
cd ui
node --test unit/ideSecurityUi.test.ts
npx playwright test e2e/desktop-ide-security-ux.spec.ts --project=desktop-browser --project=desktop-webkit --workers=1
```

| Scenario | Expected result |
| --- | --- |
| Missing, incomplete or ambiguous evidence | Keep priority and list the gap. Never infer a negative result from an interrupted scan. |
| Same advisory across modules, versions and repositories | Only an exact eligible occurrence can receive a build-specific priority reduction. |
| Positive and negative evidence for the same build | A call wins regardless of record order. Reprocessing a previously reduced row restores its original priority when a call is reported. |
| Two repositories have identical filenames | Follow the supplied location in the intended folder. After import, reordering folders preserves links. A removed target has no link. |
| Partial trace | Label the incomplete path and omit it from exported SARIF code flows. |
| Different fixes in a group | Show the number of fixes and keep differing guidance beside each location. |
| Several failures from one scanner | Show every failure and keep the findings usable. |
| A saved report fails to load | Clear stale findings and offer Retry. |
| Long paths and RTL | Keep filters, custom scope and expanded results inside their containers at 320, 390 and 768 CSS pixels. |

## Limits of the evidence

A report can describe a path through an HTTP client, database helper or logger.
Otto can display those steps, including explicitly mapped folders in SARIF.
Its native source analysis still runs separately per repository. Neither the
UI tests nor a successful round trip through SQLite prove that an analyzer can
discover the path. A synthetic drawing example produced a direct match but
missed the same operation through a helper, even in the same file.

The Go priority adjustment uses symbol evidence from one build. Java and Rust
findings without comparable evidence stay unassessed. Deployment settings,
dynamic dispatch and a different build can change the result.

## Product comparisons

These references informed the review criteria. A comparison of accuracy,
coverage or speed requires the same labeled inputs and configurations for
each product. No head-to-head product benchmark was run.

- [Snyk](https://docs.snyk.io/manage-risk/prioritize-issues-for-fixing/reachability-analysis) describes how the absence of a known path can change as analysis improves. Otto keeps these findings reviewable.
- [Mend](https://docs.mend.io/platform/latest/view-your-sca-reachability-results) separates reachability status from the trace a reviewer can inspect. Otto keeps the reported locations with each occurrence.
- [Aikido](https://help.aikido.dev/getting-started/reachability-analysis/introduction-to-reachability-analysis) describes distinct dependency, function and deployment contexts. Otto distinguishes installed dependencies from reported calls. Deployment context still needs review.
- [Semgrep](https://semgrep.dev/products/product-updates/in-app-code-snippets-are-now-supported-for-cross-file-dataflow-traces/) documents cross-file trace inspection. Otto links to the files identified by the report.
