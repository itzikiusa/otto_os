# Thread Flow acceptance checks

The target is at least 9.5 out of 10 for each aspect of the interface, experience and behavior. Test those dimensions separately. A fast run with unsupported claims fails the review.

Use the [12 layout studies](thread-flow-factory.html) to compare approaches. Then run the [performance example](../features/thread-flows.md#example-performance-run) in Threads. Overview is the live home. Graph, History, Report and Chat hold the details. Save HTML freezes one point in time.

## How to read the table

Check the visible state, perform the interaction, then verify the result independently. Each row requires all three checks. A failed or untested check stays open. Automated checks establish behavior on the specified cases. Only observations of people working on representative projects can establish an experience rating. Keep the individual ratings and the lowest score in each dimension. Do not round a failed aspect into a passing average.

| # | Aspect | Visible state | Interaction | Required outcome | Evidence |
|---|---|---|---|---|---|
| 01 | Start a flow | Preset and shortcut appear together | Type /perf in a new thread, clear it and pick again | Only a launch starts a run, the shortcut is stripped from its prompt | F U |
| 02 | Performance example | Six agents, five passes, 100 candidates and 10× are visible | Apply the example, then change just the pass count | The launch uses the override without rewriting the saved preset | D U |
| 03 | Model choice | Roles identify inherited and explicit picks | Save a preset and change its concurrency | Extra planner models and explicit effort survive dispatch | F U E |
| 04 | Invalid settings | The error stays beside Launch | Collapse the options and reopen the preset, keeping the request | An unsupported catalog pick returns 400 and creates zero runs | D |
| 05 | Worker capacity | The preview separates parallel agents from writers | Raise the worktree count without changing a model | Disjoint writers respect both the linked thread and worktree limits | D F E |
| 06 | Discovery depth | The preview shows the number of scan turns | Choose five passes and inspect the resulting evidence | Thirty scanner turns deliver 100 distinct candidates through planning and summary in the scripted test | D E |
| 07 | Concurrent work | The live count shows two or six busy slots | Run the same six jobs under both limits | The measured peak matches each limit and both runs cover the same six perspectives | D |
| 08 | Heavy commands | Shared waits appear separately from active work | Inspect a waiting worker while others continue | An occupied daemon slot permits six independent writers, and heavy.sh commands avoid a second lock | F E |
| 09 | Independent verification | Verification progress appears as checks settle | Inspect results before slower jobs finish | Isolated verifier batches use separate checkouts and persist their results independently | F E |
| 10 | Running overview | Current stage, work, checks and candidates have separate counters | Open the active root and locate a worker without expanding chat | The workspace updates through events with no extra snapshot reads for the tested sequence | F U |
| 11 | Stable positions | A worker keeps its row when an earlier worker finishes | Read the fourth row during a burst of 100 updates and a replacement | The fourth row keeps its vertical position within half a CSS pixel | F |
| 12 | Inspect a worker | Details show the assignment and current activity | Expand a turn, let it finish and open its task | The expanded row remains in place until closed and selects the correct task | F |
| 13 | Work queue | Completed work and upcoming tasks are distinct | Open a queued item directly from Overview | The selected graph node and description match the queued task | F |
| 14 | Stage graph | Each stage has a name, state and place in the sequence | Expand a stage and close it again | The selected stage exposes its own details and toggles its expanded state | F |
| 15 | Shared checks | Six branches connect to the selected shared check | Follow a branch and then View check | The matching check opens in view for the selected task, based on explicit task IDs | F |
| 16 | Task search | The results show the connected files and checks | Follow a shared check to a peer, then find a different file | The task and evidence change together when the filter excludes the old selection | F |
| 17 | Worker timeline | Elapsed time, active worker time and overlap are distinct | Filter shared waits and expand the affected turn | Touching spans count once, gaps use the daemon clock and the 78-second wait remains separate | F U |
| 18 | AI decisions | An in-progress AI question appears under Decisions | Watch a clarification resolve without a personal alert | Concurrent copies share one conductor and later steps receive its answer | F E |
| 19 | Human decisions | Only a blocking question asks for attention | Answer a clarification and return to the running job | Malformed replies receive one repair attempt and unresolved choices escalate individually | F E |
| 20 | Redirect | The latest guidance is available in the run and report | Add guidance to an active run while preserving its original goal | The server saves the author, rejects read-only and agent credentials and refuses a finished run | D E A |
| 21 | Pause and rethink | Resume is visible after the run pauses | Request a different approach, resume and inspect the revision | One replacement plan is recorded before work continues and the original request is retained | D E |
| 22 | Duplicate evidence | Candidates and verification checks have separate totals | Review six identical claims and inspect the shortfall | One distinct candidate remains, with 99 still missing against a target of 100 | D E |
| 23 | Independent review | Verdicts distinguish supported, unverified and refuted claims | Hold the second reviewer back, then inspect the first 12 verdicts | The other 12 stay pending. Review can reject all 100 scripted claims and checks supported claims again after integration | F E |
| 24 | Evidence search | Examples include a file, line, claim and reviewer note | Find a claim by file and line, then by review text | Each search returns the matching finding out of 100 without changing the evidence | F |
| 25 | Measured performance | The report compares the measured ratio to the goal | Compare 14× in isolation with 8× integrated against a 10× target | The latest integrated result wins, including when a model claims a larger improvement | F R |
| 26 | Remaining work | The report distinguishes confirmations and verified fixes | Read a run with 100 candidates, 32 confirmed and one fix verified | The report and HTML show 68 more confirmations needed and 31 confirmed findings without a verified fix | F |
| 27 | Checklist triage | Stuck checks, evidence and task groups stay identifiable | Filter 64 checks and open a recorded failure | Live updates preserve group state and a failed check stays visible until a decision | F U |
| 28 | History and chat | History and Chat are reachable without covering the overview | Inspect a worker, copy a structured reply and return via Overview | Focus returns to the selected view and the composer targets the chosen session | F S |
| 29 | Long runs | The workspace initially mounts no worker conversations | Inspect one conversation in a 60-worker history | Conversations mount on demand and the test can still interact with the page | F S |
| 30 | Recovery | Reloading the workspace shows the saved preset and current run | Reconnect a watched session and inspect the latest state | Events racing a fetch are replayed and stale events cannot reopen answered questions | F U |
| 31 | Small screens | Active work, controls and the composer fit the phone | Launch, open the monitor and return with the keyboard area reduced | No horizontal page overflow in the phone flows, including the failed state | M F |
| 32 | Layout direction | Graph and evidence labels fit dark, light and right-to-left layouts | Follow a branch and open the report in each layout | The run workspace width stays within one CSS pixel of its container at four tested sizes | F |
| 33 | Offline report | The export shows a summary, linked checks and evidence | Save HTML, open it offline, filter unresolved checks and follow a task link | No script tags or network requests, sample markup remains literal and excluded logs stay out | F |
| 34 | Handoff controls | A pull request preview lists the proposed scope | Inspect changes across repositories without publishing | A conflicting user edit blocks the test request and a failed second repository preserves the first result | F |

## Evidence key

- **D** uses [the isolated daemon and browser](../../ui/e2e/desktop-thread-factory.spec.ts). The provider processes return controlled replies. The scheduler, progress events, Git workspaces and browser are real. The timing case records job boundaries in `parallel.json` if `OTTO_E2E_SHOTS` is set.
- **F** uses [desktop interaction tests](../../ui/e2e/desktop-thread-flows.spec.ts). These include real preset persistence, scripted live events, offline export and simulated pull request responses. Desktop widths are 1440 and 1280 pixels. The narrow fixtures use 820 pixels with right-to-left text direction and 390 pixels in dark mode.
- **S** checks [history and worker conversations](../../ui/e2e/desktop-thread-flow-story.spec.ts). **M** covers [touch layouts and keyboard space](../../ui/e2e/threads-flows-mobile.spec.ts). Mobile projects emulate phone browsers.
- **U** covers [event ordering, configuration and projections](../../ui/unit/thread-flows.test.ts).
- **E** uses [engine tests](../../crates/otto-flows/src/engine/tests/factory.rs) with scripted model responses, temporary repositories, held locks and assertions on stored state. The 100-item test exercises scale and deliberately refutes every claim.
- **R** checks [record and replay](../../crates/otto-flows/src/engine/tests/record.rs). A fabricated model speedup cannot override an integrated measurement.
- **A** exercises [HTTP permissions and events](../../crates/otto-server/tests/ws_events.rs) for the steering endpoint.

## Reproduce

Use an isolated test daemon built from this checkout. Build both the daemon and the test provider binaries, then run the focused checks. The Playwright harness creates and onboards its own temporary data directory. Set the shot path to a fresh folder.

```sh
cargo build --locked -p ottod -p otto-agent-protocol --bins
cargo test --locked -p otto-flows --lib
cargo test --locked -p otto-server --test it ws_events::
export OTTO_E2E_BIN="$PWD/target/debug/ottod"
export OTTO_E2E_REQUIRE_FAKES=1 OTTO_E2E_SWEEP_ORPHANS=0
export OTTO_E2E_SHOTS="$(mktemp -d)"
export OTTO_MOBILE_SHOTS="$OTTO_E2E_SHOTS/mobile"
cd ui
npm run check
node --test unit/thread-flows.test.ts
npx playwright test e2e/desktop-thread-factory.spec.ts e2e/desktop-thread-flows.spec.ts \
  e2e/desktop-thread-flow-story.spec.ts e2e/threads-flows-mobile.spec.ts \
  --project=desktop-browser --project=iphone-portrait --project=iphone-landscape \
  --project=iphone-se --project=android-phone --workers=3
```

## Field comparison

Use the same clean starting revision, requested models, effort, machine, source scope and workload for both approaches. Collect elapsed time to the first confirmed finding and to completion, reviewer verdicts, duplicate rate, waits by cause, time spent answering, unintended interruptions, rework and parity results. Report independent reviewers separately from independent models. A second turn with the same model provides another assessment but may share the same blind spots.

Count only distinct, supported claims with source evidence toward a findings goal. Recheck the integrated work. Never count a planned check as a finding. Compare speed only after the recorded cases match, using the same input and measurements under comparable load. Keep missed and unmeasured goals visible. A scheduler microbenchmark cannot predict a production provider's throughput.
