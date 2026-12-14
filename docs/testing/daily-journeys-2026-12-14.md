# Daily journeys on December 14, 2026

**The failed build shortcut removed three actions and one module switch.**
The other two routes already used one deliberate action per step in 0.7.25.
Neither removed an action. Opening a draft now takes fewer keyboard inputs.
E10's target of removing a redundant action on every journey remains open.
Keeping both the interruption and the return explicit avoids navigating on
someone's behalf. Preparing a draft still requires an explicit choice.

## What the runs measured

| Journey | Start | Required result |
| --- | --- | --- |
| Return | A focused Threads composer with unsent text | Open Home, wait for its heading, go back and recover the same thread and exact text |
| Build | Failed Menu build 5 with a visible failure log | Read the diff for the build's full revision, with its one added line, even though revision 6 is newer |
| Draft | The expanded example in a saved report | Open the IDE composer with the example rule ID and file path prefilled, without sending |

For build 5, the original path opened Git, opened the repository picker,
selected Menu and selected revision 5. Git can initially read the newer
revision. The fixture gives that revision an empty diff and checks the final
request target as well as the rendered line. The current **View change**
opens the diff over the failed build and checks the revision again.
The build identifies what ran. The fixture cannot determine what caused a failure.

An action is a deliberate selection or navigation. Inputs count individual
clicks, Tab presses, activation keys and keyboard chords. The keyboard run
starts from natural focus, walks forward using Tab, uses Enter, and uses the
app's Back shortcut or the history list's Down key where applicable. A
keyboard user might find shorter paths. Repeated selections count repeated
activations of the same named step in one journey. Module switches count
changes of the top-level route, including both legs of a return.

## Results

Each row uses five independent Chromium contexts per version. Times are median
and slowest in milliseconds. Input and action counts read from 0.7.25 to current.

| Journey | Input | Actions | Inputs | Switches | 0.7.25 median / max | Current median / max |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Return | Pointer | 2 → 2 | 2 → 2 | 2 → 2 | 252 / 312 | 171 / 197 |
| Return | Keyboard | 2 → 2 | 18 → 18 | 2 → 2 | 198 / 914 | 164 / 286 |
| Return | Narrow | 2 → 2 | 2 → 2 | 2 → 2 | 182 / 212 | 169 / 376 |
| Build | Pointer | 4 → 1 | 4 → 1 | 1 → 0 | 460 / 691 | 110 / 308 |
| Build | Keyboard | 4 → 1 | 64 → 52 | 1 → 0 | 1042 / 1730 | 671 / 830 |
| Build | Narrow | 4 → 1 | 4 → 1 | 1 → 0 | 499 / 720 | 149 / 187 |
| Draft | Pointer | 1 → 1 | 1 → 1 | 0 → 0 | 232 / 343 | 115 / 172 |
| Draft | Keyboard | 1 → 1 | 48 → 30 | 0 → 0 | 675 / 1703 | 381 / 715 |
| Draft | Narrow | 1 → 1 | 1 → 1 | 0 → 0 | 164 / 295 | 176 / 295 |
| Diff retry | Pointer | 5 → 2 | 5 → 2 | 1 → 0 | 621 / 740 | 182 / 439 |
| Diff retry | Keyboard | 5 → 2 | 70 → 55 | 1 → 0 | 989 / 1562 | 799 / 1538 |
| Diff retry | Narrow | 5 → 2 | 5 → 2 | 1 → 0 | 558 / 595 | 192 / 319 |

All 150 measured runs reached the expected destination. There were zero
wrong final destinations and zero repeated selections. All 30 returns
preserved the exact unsent text. The mock thread may save that text locally.
The only blocked write requests were the legacy Git page's 30 attempts to
fetch on repository entry, one per build or recovery case. The fixture
answered each request locally with HTTP 405. No send or remote write occurred.

In the first candidate the draft took 51 keyboard inputs. The report opened
without a control focused, so Tab first traversed global navigation. The
revised page focuses **Back to IDE** on plain entry only when focus is idle
on the body or app container. It leaves active controls, deep links, hidden
buttons and bookmarked returns alone. No keybinding changed.

The WebKit check on macOS used Option+Tab to include buttons. The reference
passed 12 journeys and six checks that newer controls were absent. The current
build passed 18 journeys. These functional runs are separate from timing.

### Recovery and new choices

Diff retry uses the same failed read on both builds. The fixture returns
HTTP 503 on the first read of the exact revision. The test confirms that
the line is absent, activates **Retry** and verifies the same revision and
line. Both versions needed one additional action.

Only the current version offers **Follow up…** to prepare an unsent handoff
from the saved report and **View change** to recheck the build before reading
the diff. For a failed build read, the test verifies that no diff was requested
until retry. These paths have no equivalent direct control in 0.7.25.

| Current path | Input | Actions | Inputs | Switches | Median / max in ms |
| --- | --- | ---: | ---: | ---: | ---: |
| Build read retry | Pointer | 2 | 2 | 0 | 182 / 267 |
| Build read retry | Keyboard | 2 | 55 | 0 | 663 / 1419 |
| Build read retry | Narrow | 2 | 2 | 0 | 188 / 253 |
| Follow-up draft | Pointer | 1 | 1 | 0 | 139 / 149 |
| Follow-up draft | Keyboard | 1 | 31 | 0 | 269 / 578 |
| Follow-up draft | Narrow | 1 | 1 | 0 | 85 / 122 |

## Keyboard follow-up

The current Jenkins build page adds **View change for build #5** to ⌘K while
that failed build and its action are on screen. The command calls the same
read-only handler. It checks that the controller, job, number and revision
still match before opening the change. No keyboard binding or Tab order changed.

The following comparison uses a later production UI bundle from the same
checkout. Each row comes from five fresh Chromium contexts per input method
at 1440 × 900. The times are median and maximum in milliseconds. The earlier
table remains the historical comparison.

| Current journey | Tab inputs | Palette inputs | Tab actions | Palette actions | Tab ms | Palette ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Return to Threads | 18 | 6 | 2 | 3 | 184 / 268 | 187 / 216 |
| Inspect failed build | 52 | 9 | 1 | 2 | 576 / 981 | 104 / 119 |
| Retry build read | 55 | 12 | 2 | 3 | 714 / 1027 | 152 / 160 |
| Retry diff read | 55 | 12 | 2 | 3 | 650 / 919 | 151 / 160 |

Opening the palette counts as an additional deliberate action. The tests
type `view ch`, check the selected build number, press Enter and verify the
full commit. Both retry cases retain the original target. Leaving CI removes
the build command. No run lost its draft, reached a wrong destination or
attempted a remote write.

The Home path uses ⌘K, `hom`, Enter and ⇧⌘←. It already worked on 0.7.25
with the same six inputs and three actions in five fresh contexts
(211 / 283 ms). It restored the exact unsent text and focused composer
on both versions. This remains an open improvement target. Short queries
are fixture examples. Search ranking depends on the available commands and
history, so the test checks the selected result before activation.

### Saved reports and a shorter Home query

With a saved report open, ⌘K and **Go to findings** moves focus to the
first result's details button. It leaves the current filters, selection
and expanded groups alone. The command disappears when there are no results
or after leaving the report. Starting a draft still requires choosing
**Ask an agent to fix** or **Follow up**.

The following runs used another production bundle, five fresh Chromium
contexts per route and input method, and the same saved example. The
palette query was `findings`. Times are median and maximum milliseconds.

| Journey | Tab inputs | Palette inputs | Tab actions | Palette actions | Tab ms | Palette ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Agent draft | 30 | 16 | 1 | 3 | 461 / 917 | 219 / 404 |
| Follow-up draft | 31 | 17 | 1 | 3 | 305 / 502 | 184 / 402 |

Both paths saved 14 keyboard inputs with two extra actions to open and
choose a palette command. No report or draft was sent. A separate reverse
traversal check found a tradeoff in report entry focus. Shift+Tab followed
by Enter needed 20 inputs on 0.7.25 and 43 before adding the optional
command. The command leaves that traversal order unchanged.

Five additional returns per version used the shorter query `hm`. Both
versions took five inputs and three actions, and all ten returned to the
same focused composer with its draft intact. During a separate WebKit
check, typing into the palette immediately after the Home URL changed
occasionally lost characters. When the new module finished loading,
clearing the old page selection also cleared the caret from the focused
field. The shell now preserves the caret in editable fields. A regression
test holds the Home response until the person has started typing, then
checks insertion in the middle of the text after the page loads. Both
command search and Describe failed on WebKit before the fix and passed
afterward. The test also checks ordinary selection cleanup, page find and
Back and Forward during navigation.

## Additional return journey in Connections

A user can leave an unsent PostgreSQL query open and inspect an unopened
MySQL profile. In 0.7.25, going to Home and back kept the search text but
highlighted the PostgreSQL profile again. All 15 reference runs needed a
second selection of the MySQL row. Build 67 kept the preview in all 15
returns. If the active workbench tab changes while the list is away, that
tab still takes priority. No preview opened a connection or ran a query.
Reopening PostgreSQL showed the original draft in every run.

| Input | Actions | Inputs | 0.7.25 median / max in ms | Build 67 median / max in ms |
| --- | ---: | ---: | ---: | ---: |
| Pointer | 3 → 2 | 3 → 2 | 168 / 199 | 128 / 143 |
| Keyboard | 4 → 3 | 32 → 6 | 286 / 595 | 127 / 134 |
| Narrow keyboard | 4 → 3 | 31 → 6 | 283 / 413 | 120 / 192 |

These are five fresh Chromium runs per row and version with the same
isolated test daemon, simulated database responses and ten profiles.
Timing began with the MySQL row already selected. Pointer used Home and
Back. Keyboard opened ⌘K, typed `hom`, pressed Enter and used ⌘⇧←. The
reference then required clicking the row again or using Tab to reach the
search field and Down twice. The ordinary window was 1400 × 844 and the
narrow interruption used 820 × 644. Both routes kept two module switches.
This supplements the original Threads measurement, which remains unchanged.

### Keyboard return to a scrolled list

In a separate check at 820 × 644, the PostgreSQL session held an unsent
`SELECT 93`. Searching for `staging` and pressing Up selected the last
match, an unopened ClickHouse profile. After Home and ⇧⌘←, both Chromium
and WebKit on build 141 restored the search text and selection but lost
the row from view. The list had tried to restore 95 px of scroll before
the open sessions strip appeared. Only 32 px of scroll was available.

Connections now reuses the loaded strip component on return. A separate
layout trace on build 142 showed the 97 px strip in place when the list
restored its position. Both engines measured 95 px before and after Back.
Search had focus and the selected row was in view. The regression test
checks the restored position before interacting with the list.

The test then opens **Actions → Show details**. Tab cycles through Close,
Pin, Test and Open in both directions. Escape returns focus to Actions.
Reopening the sole existing session recovers the exact draft. From selection
through recovery the test saw no API write, query or request for the previewed
profile. The fixture uses mocked database responses and permits local UI
state updates. The scrolled Back journey and the details dialog keyboard
check passed in both engines once in dark and three times in light on
the diagnostic build. All 30 cases
in the Connections test file passed on build 143. Both focus checks
passed twice per engine on build 144, eight runs with retries disabled.

These functional checks use Playwright to focus specific controls for
activation. They do not measure traversal to those controls, a relaunch,
a user switch, physical keyboard input or screen reader output. In a separate
unscrolled check on build 136, before this fix, clicking Back left keyboard focus on Back in
Chromium. Moving forward to Search took 45 Tab presses at 1400 × 844 and 37
at 820 × 644 after arrow selection. In WebKit Search already had focus
after arrow selection. After pointer selection at 1400 × 844 the first
Tab reached Search in WebKit. Those counts describe the fixture and remain
separate from the keyboard shortcut comparison above.

For the Connections checks from `ui/`, run

```sh
npm run test:e2e -- e2e/desktop-connection-targets.spec.ts \
  --grep 'unopened connection|priority over|connection details keeps Tab|Back restores a scrolled' \
  --project=desktop-browser --project=desktop-webkit
```

## Boundaries

- This compares the production browser bundles. The reference came from tag
  `v0.7.25`, commit `cb9336cd21960723b055eb3d7e1d5422f8b58986`. The
  extracted UI source, public assets, HTML, Vite configuration and lockfile
  matched all 3,067 Git blobs checked. Both runs used the same current test
  daemon and harness. The historical daemon, signed desktop app and native
  webview were outside this comparison.
- Each context uses a disposable workspace. Thread data, repository history,
  build records, project metadata and the previously saved example are local
  fixtures. No real repository or project was created. The test stops at the
  draft. No live scan, provider, ticket, publication or remote access is needed.
- The inputs are pointer at 1440 × 900, keyboard at 1440 × 900 and pointer
  at 820 × 644. The narrow run resizes after the starting page is ready.
  These cases do not measure opening that page in a narrow window.
  Playwright scrolls actions into view. At 820 × 644 the new report
  explanation pushed the draft button below the fold. The reference button
  was visible. The pointer count includes the click and omits manual scrolling.
  After timing, a separate compact layout adjustment moved the noninteractive
  guidance and attribution below a single location. The automated viewport
  checks now require the full draft action to be visible without scrolling
  at both 820 × 644 and 390 × 844. They also scroll to verify the guidance.
  The checks passed in light and dark themes on Chromium and WebKit using
  Vite. The timing table still describes the earlier measured bundle.
- Timing begins after the first screenshot and includes Playwright action
  checks, keyboard traversal and destination assertions. It excludes setup
  and the final screenshot. Runs used one worker, reduced motion, no trace
  and no retries. Machine load varied. Small differences cannot establish
  a performance gain or regression. The fixtures do not model network
  latency, large histories or the time a person spends reading.

### Build identity

Both the tag and the candidate used UI package version `0.7.1-rc.8`
and declared daemon and desktop versions `0.7.25`. The candidate used
the shared checkout at the same Git HEAD plus local edits. The test host
ran macOS 27.2.1 on ARM64 with Node 26.10.0 and Playwright 1.64.1.
Each job started the same frozen daemon in a fresh, separate data directory.
The browser supplied the selected fixture records. The daemon handled the
test workspace and general shell requests.

| Artifact | SHA-256 |
| --- | --- |
| Isolated test daemon | `6bd82182502eaf0cf08b58631f24ae290fcacf30bc56f6c5af5c177ac04ed4fe` |
| Reference index.html | `9a62f741ca3b6eea283fbace745f49ce92898e31b9cc37e417ab961088ec74b2` |
| Candidate index.html | `5fb5ab59e6079fe7ed0da138b9fd6e68339bbeaea927fe1abd6b836a37dc235a` |

## Reproduce

Build the reference UI from an extracted tag and the candidate UI
from the working copy using their respective locked dependencies and
`npm run build`. Use the current test suite to drive both bundles.
From `ui/` serve
one build at a time in a separate terminal with
`npx vite preview --strictPort --host 127.0.0.1 --port 5242 --outDir "$DIST"`,
where `DIST` is the absolute path of that build. Outside CI Playwright
reuses the server. Choose free ports and a fresh output directory.

```sh
export OTTO_E2E_BIN="$PWD/../target/debug/ottod"
export OTTO_E2E_SLOT=42 OTTO_E2E_PORT=7842 OTTO_E2E_PW_PORT=5242
export OTTO_E2E_UI=http://127.0.0.1:5242 OTTO_E2E_PREVIEW=1 OTTO_E2E_SWEEP_ORPHANS=0
export OTTO_JOURNEY_LABEL=base3
out=$(mktemp -d)
npm run test:e2e -- e2e/desktop-daily-journey-evidence.spec.ts \
  --project=desktop-browser --workers=1 --repeat-each=5 --trace=off \
  --grep 'return|build|draft|recovery' --output="$out/results"
node scripts/daily-journey-evidence.mjs "$out/results"
```

For the current build, restart the preview with its directory, set
`OTTO_JOURNEY_LABEL=e10` and omit the grep filter. For a WebKit functional
pass omit the filter on both builds. Use
`--project=desktop-webkit --repeat-each=1` and pass `--repeats 1`
to the summary script. For the compact layout checks, run
`npm run test:e2e -- e2e/desktop-report-entry.spec.ts --project=desktop-browser --project=desktop-webkit`
against the current sources.
The measurement output includes a start and end image and
`measurement.json` for each case. Keep separate directories for each run.


For the keyboard follow-up, set `OTTO_JOURNEY_PALETTE=1` and run the same
daily journey spec in a fresh output directory with no grep filter. Use
`OTTO_JOURNEY_LABEL=base3` for the original Home path and
`OTTO_JOURNEY_LABEL=e10` for the current Home, build, retry and draft paths.
Unset `OTTO_JOURNEY_PALETTE` and run the current UI again with
`--grep '(return|build|retry|recovery|draft|follow) by keyboard'` in a third directory.
Pass all three output directories to `node scripts/daily-journey-evidence.mjs`.
For additional visual checks in a separate run, set `OTTO_JOURNEY_SHOTS=1`
to capture the open palette. Leave this off for timings.
