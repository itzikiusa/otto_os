# A report comparison with known answers

The eight lines in [labels.ts](labels.ts) exercise an ordinary TypeScript
lint regression. They use no application code. The two value-producing
expressions mirror the pattern in [typescript-eslint issue 2128](https://github.com/typescript-eslint/typescript-eslint/issues/2128)
and its [merged fix](https://github.com/typescript-eslint/typescript-eslint/pull/12728).
The input SHA-256 is
`bda24bc7d0c753be9f7bc9af4032a5d70a44bac9d8f2d9a338591cb9480a0294`.

## Reproduce the review

Open this folder as a project. In **Security**, use **Import SARIF** to
load `lint-8.69.0.sarif`. Choose **Compare with SARIF…** and select
`lint-8.75.0.sarif`. Look at **Saved only** and **Matched**. Compare with
the other two files to see how Otto handles different rule names on a
shared line. The files omit repository provenance, so the app correctly
flags the revision as unverified. The [CLI example](../../../docs/testing/compare-review-reports.md)
supplies the content ID of this single input explicitly.

| Location | TS ESLint 8.69 | TS ESLint 8.75 | ESLint 9.39.2 | Biome 2.6.11 | Review |
| --- | --- | --- | --- | --- | --- |
| 2:29 | Yes | — | — | — | False positive. The selected string is the value returned to the caller. |
| 3:30 | Yes | — | — | — | False positive. Replacing the string with a boolean changes the result. |
| 4:19 | Yes | Yes | — | — | Only truthiness matters here. The nonempty string contributes no additional condition. |
| 5:7 | Yes | Yes | Yes | Yes | All four outputs describe the same constant condition. |
| 6:16 | Yes | Yes | Yes | — | The first constant determines the left assignment. |
| 6:47 | Yes | Yes | Yes | — | A second independent assignment on the same physical line. |
| 7:10 | Yes | Yes | — | — | The type-aware rule can use the inferred literal type of the earlier assignment. |
| Total | 7 | 5 | 3 | 1 | Counts apply only to the rules enabled below. |

An em dash means that configuration emitted no diagnostic at this position.
The selected Biome rule checks control conditions. The two ESLint core
rules also cover constant binary expressions. The TypeScript rule has
type information. The differing scopes explain why a shared file can
produce three valid totals. They do not measure vulnerability coverage.

Otto imported six of the seven earlier rows before the regression fix.
It merged the two positions on line 6. The isolated daemon test now verifies
seven and five saved rows respectively, verifies every exported span, marks
only the two older false positives, then dismisses one line 6 occurrence
and checks that four remain open. These are imported diagnostics. Otto did
not independently produce these warnings.

## Collection notes

We collected ESLint messages with TypeScript 5.9.3, ESLint 9.39.2, the
included strict tsconfig, no project config discovery, and the matching
versions of the TypeScript parser and plugin (8.69.0 and 8.75.0).
Only [no-unnecessary-condition](https://typescript-eslint.io/rules/no-unnecessary-condition/)
was enabled at warning level. The ESLint core run used the 8.75.0 parser
with [no-constant-condition](https://eslint.org/docs/latest/rules/no-constant-condition)
and [no-constant-binary-expression](https://eslint.org/docs/latest/rules/no-constant-binary-expression)
at error level. Biome 2.6.11 ran only
[noConstantCondition](https://biomejs.dev/linter/rules/no-constant-condition/).
These are local outputs converted to SARIF 2.1.0. The conversion retains the
tool name, version, rule, level, diagnostic message and line/column range.
Paths are relative and the reports contain no source snippets.
