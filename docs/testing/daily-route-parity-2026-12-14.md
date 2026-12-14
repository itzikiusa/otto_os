# Returning to daily work

The [production preview pair](daily-journeys-2026-12-14.md#build-identity) was used
to compare v0.7.25 with the 14 December candidate. The reference and
candidate asset inventories and the isolated daemon digest were checked
again. Both browser bundles used the same test daemon. This comparison
covers browser navigation and saved UI state. It does not establish
historical daemon or signed desktop parity.

## Results

The five routes below passed on both builds in Chromium and WebKit,
in light and dark, for 40 comparisons with retries disabled.
The reference and candidate completed the same sequence in each case.
Each route opens Home via the sidebar before using the indicated Back action.

| Initial action | Return action | Required result |
| --- | --- | --- |
| Open a local file in the IDE | ⌘⇧← | The same file tab and exact file content are active |
| Type a draft, click a second thread using a different agent, type a second draft | ⌘⇧←, then click the first thread | Each composer has its own unsent text and the fixture received zero prompts |
| Open PR 51, use Enter on Files and check the first file | Go back button | The same PR, failed check action and viewed file remain selected |
| Open a fixture table, choose Select Rows and edit the query | ⌘⇧← | The edited text survives, with one query in total |
| Open a saved example report | Go back button | The same report row returns without starting any work |

The reviewed screens show the same destinations and controls needed for
these tasks. The candidate changes the layout of branch actions in Git
and shows saved views, the kind of evidence available, a plain
language next step and review actions on a saved report. A report without
a trace still describes that limitation. PR headers can become compact
after scrolling on either build. The test waits for the check result
before capturing the header. The fixture dates, workspace names and data
folder suffixes are generated independently.

An additional 12 Chromium checks per build covered project switching,
an unsaved file confirmation, tree expansion on return, draft separation,
agent chat selection, keyboard navigation, PR history and viewed state,
database scroll retention, delayed edit metadata, a single table read
and a simulated read-only refusal. The two IDE tests that initially failed
on both builds assumed fresh roots were already expanded. They now
explicitly press the right arrow on the first visit. Neither the return
nor the reload step reopens the tree on behalf of the user.

## Repeat the checks

Use the [two isolated previews](daily-journeys-2026-12-14.md#reproduce).
Run from `ui/` with the current harness, keeping a separate output
directory for each build. Set `OTTO_JOURNEY_LABEL` to `base3` for the
reference and `e10` for the candidate. Run one preview at a time.

```sh
out=$(mktemp -d)
npx playwright test e2e/desktop-daily-route-parity.spec.ts \
  --project=desktop-browser --project=desktop-webkit \
  --workers=1 --retries=0 --trace=off --output="$out/routes"
```

The route suite writes `selected.png` before leaving the module and
`returned.png` after the assertions. For a paired color comparison set
the Playwright project's `use.colorScheme` to `light` or `dark` for each
run. Use the same color scheme on both builds. The fixtures use temporary
folders and mock records. They do not need an agent, database server,
forge, real report or external account. The permission check covers a
mocked database refusal. It does not certify every role or backend
enforcement path.
