# Idle work and update delivery

The browser shell keeps the events socket connected while a page is hidden.
Views that only paint data can pause their reads. A job continues in the daemon,
and an approval can still mark a thread as waiting. A view that was due for an
update catches up once on return.

## Which work runs when

| Owner | Behavior | Evidence |
| --- | --- | --- |
| [Shared clock](../../ui/src/lib/stores/now.svelte.ts) | One timer ticks every second in front, every 15 seconds behind another window and stops while hidden. Minute labels subscribe separately. Focus and visibility restore the current time. | `nowClockUnfocused.test.ts`, `relClock.test.ts` |
| [Poll scheduling](../../ui/src/lib/poll.ts) | The default poller disarms its timer on hide and keeps the absolute deadline. A brief hide preserves the remaining delay. A missed tick schedules one read on return with the existing 50–450 ms spread when jitter is enabled. A numeric hidden cadence opts into continued work. | `poll.test.ts` |
| [Event subscriptions](../../ui/src/lib/live.ts) | Matching hidden events mark a paused view due once. Explicit rate limits and numeric hidden cadences keep their existing behavior. Reconnect and lag recovery spread reads and retain the socket safety net. | `live.test.ts` |
| [Machine status](../../ui/src/modules/settings/machineStatus.svelte.ts) and [usage limits](../../ui/src/lib/stores/usageLimits.svelte.ts) | Mounted consumers share a reference-counted poller in each window. Focus may reuse an equivalent in-flight read. An explicit refresh or an update during a read can still queue a follow-up. | `agentsRevisitReads.test.ts`, `desktop-idle-work.spec.ts` |
| [Main events client](../../ui/src/lib/events.svelte.ts) | Keeps presence and event delivery separate from optional refreshes. A hidden reconnect can defer reconciliation until visible. The live transaction and approval handlers continue to receive events. | `runtimeLiveSyncAndScroll.test.ts`, `desktop-idle-work.spec.ts` |
| [Tray](../../ui/src/modules/desktop/TrayPage.svelte) | Its own topic socket and four live queries run while shown. An initially hidden panel stays disconnected. Overlapping window and document show events share pending reads. Hiding closes the socket. The [main shell](../../ui/src/shell/installShell.svelte.ts) owns the dock count and tray status writer. | `trayStatus.test.ts` covers the writer. `desktop-idle-work.spec.ts` simulates the native bridge with a real local socket. The macOS popover still needs a desktop check. |
| Background jobs | [Jenkins queue observers](../../ui/src/modules/ci/jenkins/jenkinsFollowers.ts) keep a five-second hidden cadence. [Parked IDE runs](../../ui/src/modules/ide/store/ideParkedRuns.ts) slow down off-route. [Database keep-alive](../../ui/src/lib/stores/database/connections.svelte.ts) pauses while hidden and limits parallel work. | `ciJenkinsPolling.test.ts` and owner-specific tests |
| Protocol and diagnostic timers | Room media acknowledgments, relay heartbeats and terminal latency probes have different lifetimes. They keep their separate timers. The [startup catalog retry](../../ui/src/lib/stores/auth.svelte.ts) can still issue bounded metadata reads during startup. | Inspect the owning features independently when changing these timers. |

The focus-only `ifIdle` option is for repeated reads of the same snapshot.
Never use it to discard an invalidation after a write. A manual refresh,
changed resource, newer sequence or different account can need another read.

## Reproduce

Use the local Playwright daemon fixture with the matching `otto-fake-codex`
binary beside `ottod`. Its test provider emits a real runtime approval request
without contacting an external provider. The test observes the waiting badge
and the persisted waiting list. It never grants the request.

From `ui/` run

```sh
npm run test:unit -- unit/poll.test.ts unit/live.test.ts unit/nowClockUnfocused.test.ts unit/relClock.test.ts unit/agentsRevisitReads.test.ts unit/runtimeLiveSyncAndScroll.test.ts unit/ciJenkinsPolling.test.ts
OTTO_TASK_THEME=light OTTO_IDLE_EVIDENCE=1 npm run test:e2e -- --project=desktop-browser --workers=1 e2e/desktop-idle-work.spec.ts e2e/desktop-settings-live-logs.spec.ts
OTTO_TASK_THEME=dark OTTO_IDLE_EVIDENCE=1 npm run test:e2e -- --project=desktop-browser --workers=1 e2e/desktop-idle-work.spec.ts
```

The browser test holds the first machine-status response, hides the page for a
full log cadence, receives the approval, sends a burst of focus events, and
checks that the view reads only the missed log suffix. It simulates page
visibility in a single browser tab. Browser throttling, closing a macOS window
and physically sleeping the machine are separate desktop checks.

The second case starts with the tray hidden at 360 × 520, releases two
native show events while the first reads are pending and checks that each
of the four lists is read once. The next open shows a newly pending fixture
approval. The socket must close on each hide. This case simulates the
native events and list responses. The first case checks a real local
runtime approval independently.

## Interpreting idle measurements

For a comparable run use the same browser engine, number of open windows,
polling dataset, power source and build mode. Record the steady interval,
timer callbacks, actual reads, CPU time, interrupt wakeups and package
wakeups separately. Disable Playwright tracing during CPU sampling and
include a blank-page control. Background browser helper processes can be
outside the measured process tree. Fewer timer callbacks alone cannot
establish a battery-life improvement.

For a desktop check, compare the frontmost app, an unfocused window, a
hidden window and a closed main window with the tray present. Confirm that
opening the tray reconciles current approvals, a running task survives and
returning to a view preserves its state. Repeat on battery power before
drawing conclusions about battery cost.
