# Threads · council and multi-agent flows

## Running ten workers

**Compare models** in the new-thread composer starts a read-only council.
Pick a second model or choose **Repeat last** until there are ten workers.
The strip keeps every answer reachable, including on touch. Phones show
one seat at a time. Larger screens can show up to four panes. The optional comparison is another turn in a separate
thread after the workers settle.

For a flow using a plan or scan with **Multiple planners**, launch options
let you request ten **Planners** and set **Parallel agents** to ten. Each
existing assignment is preserved. New workers repeat the configured planner.
The flow schedules a separate synthesis after the replies are saved.

| Limit | Effect |
| --- | --- |
| Linked threads | Settings → Threads defaults to 20 open peers. The first council seat is the root, so ten seats require nine peer slots. The optional judge takes one more. A flow has its own root, so ten linked planners need ten peer slots. |
| Worker concurrency | The flow scheduler also respects the parallel agent setting. A total token cap permits one unsettled turn. Git writes and isolated scans respect the worktree limit. Shared writes outside Git run serially. |
| Nesting | These workers are peers. Provider-specific nested agent limits and the separate 1–4 targets of Ask a child stay unchanged. |
| Resource availability | The existing flow watchdog and heavy build queue still apply. Critical memory pressure rejects a new council. If another action fills a group during launch, Otto reports the conflict. |

## Findings and fixes

- [x] Council creation incorrectly inherited the four-pane display limit. The daemon, API types, mock runtime, help and selector now allow ten.
- [x] Council creation skipped the configured linked limit. Concurrent opens could also race for the last slot, and reopening a closed worker bypassed admission. A conditional SQLite write now claims each linked slot at creation or reopening.
- [x] Selecting a council dropped the provider login. Each seat carries its own opaque account ID through normal spawn validation and restart. The judge inherits the first seat's account when using that same provider.
- [x] A failed linked worker launch retried as a standalone worker regardless of the reason. That fallback is now limited to a closed or missing root.
- [x] The flow editor offered a multi-model switch on stages that ignore it, omitted the number of planners and hid the concurrency control on read-only flows. The controls now reflect supported stages and limits.
- [x] Readiness for review, requests for changes and requests for input counted as active tasks. The monitor separates working agents, build lock waits, input waits and synthesis. The task board explains caps from tokens and worktrees.
- [x] Concatenating long plans before clipping dropped workers 8–10 from a ten-worker synthesis. The 24 kB budget now reserves space for each planner, redistributes unused room and labels clipped excerpts.
- [x] The strip subscribed to unrelated conversation projections on every update. It now reads only the visible panes and their council members.
- [x] A council launch read derived state after the new-thread view unmounted. The launch now captures the selected seats and draft, and late completion leaves replacement drafts intact.
- [x] Two clients could both launch judges against the same council. Concurrent requests from separate seats now share one admission lock. One succeeds and the other receives a conflict.
- [x] A slow first planner held a slot after another planner finished. Remaining jobs start when any slot opens. Synthesis receives the replies in assigned order. The root thread explains which cap delayed work.
- [x] Seat one repeated approval cards from other seats and opened up to nine extra transcripts. In a comparison grid the switcher identifies waiting peers and each pane handles its own prompts. Ordinary child prompts still reach the parent.
- [x] Identical workers looked alike and reordered after each reply. The sidebar shows stable seat numbers. The strip distinguishes stopped workers and completed turns whose loaded conversation contains no answer.
- [x] Starting a comparison on a phone mounted four stacked conversations. A phone now shows just the focused worker, including landscape. The larger layout survives rotation.
- [x] Narrow screens cut both access and model labels. With the keyboard open, the 320 px iPhone SE typing area shrank to 18 px and the model picker disappeared. The input now has 282 px and the picker a 44 px touch target.
- [x] A 430 px phone placed Queue's right edge at 433.7 px and Steer at 437.5 px when a context meter appeared. Narrow layouts keep the delivery words and drop the redundant icons. The context ring returns after sending. Stop, Queue, Steer and the model picker retain at least 44 px in both dimensions.
- [x] Selecting an effort mutated an unbound Svelte prop. The model control now updates the thread's own stored draft. The repeated browser checks showed no ownership warnings.

## Evidence

Before the changes the ten-seat runtime fixture failed with the four-seat
limit and a request over the configured cap succeeded. Six focused UI tests
failed. A long-report test failed because planner 7 (zero-based) disappeared
from the comparison.

- [x] The Rust integration fixture starts ten separate disposable fake Gemini ACP processes. It holds all ten at approval requests, refuses an early comparison, accepts eight, declines one and interrupts one. After runtime shutdown and recovery against the same test database, all ten synthetic login IDs remain distinct and the only new process is the judge.
- [x] The flow engine tests use a mock executor and disposable SQLite state. A barrier measured ten in flight and five batches of two under a linked cap of two. Separate cases cancel with work deferred and resume after one of ten agents fails. The latter recorded twelve attempts in all, including exactly one retry and one synthesis.
- [x] Seven targeted flow tests passed. The combined runtime and queue filters passed 84 library and 46 integration tests. An intermediate async adapter triggered Rust lifetime errors. After removing it, Clippy passed for all targets in `otto-flows` with warnings denied.
- [x] The shared Rust run also passed every capacity and council regression, including the ten-process barrier. That run stopped with one separate `otto-usage` integration failure on immediate visibility after insertion. The main checklist tracks its resolution.
- [x] 141 focused UI unit tests passed. The UI style guards and both TypeScript checks for unit and browser tests passed.
- [x] Desktop Chromium passed all 19 flows and council cases. The mock launch reached worker ten by keyboard. The isolated daemon ran ten separate fake ACP processes waiting at once before the browser gave eight approvals, one denial and an interruption.
- [x] The two portrait phone profiles passed 18 flows and council cases. All seven additional touch profiles reached worker ten, including portrait and landscape iPad and Android tablet, both phone landscape profiles and iPhone SE. The SE and iPad landscape cases used RTL.
- [x] Across five phone profiles, 15 checks covered keyboard delivery, model and effort selection and ten-worker navigation. Eight additional checks covered conversation height, scroll anchoring and the Full access warning.

Desktop launch fixtures originally lost their pane selection when an older delayed save ran during reload. The fixture now seeds the layout only on the intended load. A separate iPhone run caught a Vite hot update remounting the page mid-test. The complete rerun passed without that interruption.

### Captures

[Ten pending approvals, light](scale-pending-light.png) · [Eight replies, a denial and a stop, dark](scale-compared-dark.png) · [Worker ten on an RTL phone](scale-phone-rtl.png) · [Keyboard actions on a narrow phone](scale-keyboard.png)

### Reproduction

Run these focused selections from the checkout. The browser commands use the isolated Playwright harness with a free slot, the local daemon and fake agent binaries. Use the two desktop specs with `desktop-threads-council` in their names and `desktop-thread-flows`. The touch specs are `threads-council-mobile`, `threads-council-flow-mobile`, `threads-flows-mobile`, `threads-reading-mobile`, `threads-phone-layout`, `threads-stage-mobile` and `threads-effort-mobile`.

```sh
cargo test -j 2 -p otto-agent-protocol --test it -- council_ concurrent_peers_cannot_both_take_the_last_linked_slot
cargo test -j 2 -p otto-flows --lib -- engine::tests::capacity answering_wakes boot_recovery_pauses transient_failures_retry
cargo clippy -p otto-flows --all-targets -- -D warnings
cd ui
npm run test:unit -- --test-concurrency=1 unit/threadsCouncil.test.ts unit/threadsPaneStrip.test.ts unit/flowProgress.test.ts unit/thread-flows.test.ts unit/flowStory.test.ts unit/i3ThreadsAgentsTermGit.test.ts unit/runtimeDraftPersistence.test.ts unit/threadsChildren.test.ts unit/threadsInbox.test.ts
OTTO_E2E_SLOT=36 OTTO_E2E_PORT=7835 OTTO_E2E_PW_PORT=5209 OTTO_E2E_SWEEP_ORPHANS=0 OTTO_E2E_REQUIRE_FAKES=1 npx playwright test --workers=1 --project=desktop-browser e2e/desktop-threads-council*.spec.ts e2e/desktop-thread-flows.spec.ts
```

Browser tests used Chromium for desktop and Android and WebKit for iPhone and iPad. The local daemon snapshot predates the final scheduler refinement. The Rust tests exercise that refinement directly.

The runtime and browser fixtures do not contact paid providers or verify
real account credentials. The approval barrier demonstrates local process
concurrency. It cannot guarantee service-side quotas, subscription limits
or performance on other machines. Touch tests run in emulated browsers.
