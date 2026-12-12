# Getting every Otto page to 9.5

12 December 2026 · [71 walkthrough scores and open checks](scorecard.md) · [Earlier release checklist](../otto-redesign-20261212/checklist.md) · [IDE light](ide-stretched-light.png) · [IDE dark](ide-stretched-dark.png)

The initial review measures Otto 0.7.17 at fb6d83dea. Its six scores average **4.5 out of 10** across 71 recorded paths, including 35 Settings destinations. Only 28 paths reached their intended outcome. Another 26 covered part of a task and 17 stopped at setup or an unavailable service. A blocked path measures how clearly Otto helps someone recover. The full feature remains ungraded. Each path has equal weight, so this number describes the sample. Settings accounts for about half of it.

## What counts as 9.5

Grade the weakest supported screen and state in each dimension. Averages only describe the starting point. The first review uses whole-number judgments. For follow-up reviews use five checks per dimension, each worth two points. Subtract 0.5 for each independent minor defect, one for a repeatable detour and two for a broken check, down to zero per check. Record each deduction against a frame, step and build. Do not award a passing score to an incomplete journey. Any open issue that loses work, misstates status, targets the wrong object or prevents a primary task blocks acceptance.

| Dimension | Five checks to repeat on every page |
| --- | --- |
| Design | Clear hierarchy, readable density, legible focus and selection, distinct states in both themes, no hidden or competing primary actions |
| Experience | First click works, position is stable, Back reverses the last step, drafts survive, retry preserves context |
| Ease of use | Destination is clear, labels predict outcomes, one obvious next step, setup explains prerequisites, errors say what to do |
| Functionality | Correct target, action occurs once, data stays current, reopening restores state, failure never reports success |
| Responsive layout | Small phone, landscape with keyboard, tablet split view, desktop with multiple panes, large type and RTL |
| Consistency | Shared toolbar, stable edge control, predictable menus, matching keyboard and touch outcomes, page-specific file destination |
| Performance gate | Measure cold and repeat open, input to paint, worst scroll reversal, incremental network work and memory after ten returns |
| Accessibility gate | Keyboard-only task, VoiceOver names and order, visible focus after closing, reduced motion and contrast, usable touch targets |

Proposed acceptance targets include a 100 ms p95 for local feedback, a 250 ms p95 for cached views on the reference Mac, no opposite-direction movement while reading and at most 4 px of anchor drift as history loads. Track missed frames alongside elapsed time. Record hardware, refresh rate, dataset and sample count. A fast median cannot close a reported hitch.

## P0 · Trust, context and loss of work

- [x] Reproduce the missing slash in Agents with terminal colour changes. Test a split inside the name, a wrapped path, punctuation, spaces, reflow and an actual click. Keep the clicked file in its owner.
- [x] Open the report from Threads. Change to Source, scroll 2,200 px, type a draft, close and reopen by button and shortcut. Keep the file, selection and draft. Offer the workspace tools separately. Remove duplicate inline close controls and keep the switch at the outside edge.
- [x] Drag IDE Agent beyond 560 px, shrink and expand the window, use arrow keys and reset. Open local files from structured and terminal conversations at a line and column. Dismiss a sheet after success, keep inline chat and reject late navigation from a previous thread.
- [x] Fix queued follow and resize races in structured and terminal transcripts. Check the trajectory, including the first upward movement and the frame that prepends history. Earlier measurements included a 78 px reversal and a 24 px prepend jump.
- [x] Keep visible approvals free of spurious activity badges. Expose folder context, retain the approval action at phone widths, and align suspended and waiting states with the inbox.
- [x] Keep the displayed Usage period legible on a failed request. Keep Git changes readable in short landscape layouts. Prevent the workflow goal form from crashing.
- [ ] Replay sustained output, large images, trackpad inertia, keyboard dismissal and a network reconnect on physical devices. A synthetic high-frequency WebKit run sometimes moved too far in the intended direction. Confirm the cause separately from the fixed reversals.
- [ ] Track Usage read latency under contention. The first local run saw a 44.8 ms best read across five rows against a 40 ms limit. Three isolated reruns passed with the original limit.
- [ ] Reconcile account readings after a fresh observation, older response, restart, provider switch and quota reset. Compare the UI to authorized provider traces. Check cost scope and timestamps at every step.
- [ ] Exercise each installed ACP provider through initial dispatch, effort selection, steering, queue fallback, wait, cancellation and reconnection. Check child completion against actual running jobs. Verify Slack bot grants and personal confirmation separately, with a test workspace and no production messages.
- [ ] Verify remote Otto with a second Mac, TLS sign-in, account separation, disconnect and return. Test SSH file paths against the remote filesystem without interpreting them as local paths.

- [x] Restore the production startup budget with the pinned Node version. Defer desktop recovery controls until the daemon is offline. Test simulated supervisor errors and announce the correct endpoint when a browser loses contact.
- [x] Update the pinned diagram sanitizer to 3.5.1 after two dependency alerts. Recheck Mermaid previews, streaming diagrams and D2 notes.

## P1 · Remove recurring friction

- [x] Preserve healthy CI/CD connections and open builds during partial errors. Remove the duplicate phone approval action. Replace misleading counts after failed reads in access groups, MCP and agent channels. Explain desktop-only Updates in a browser.
- [x] Apply Commented only to both PR panes, count S3 data rows correctly, keep the chosen Learning type after save, clear outdated room validation and offer a route out of a failed goal archive.
- [ ] Run all partial and blocked journeys with their prerequisites. For each item in the scorecard repeat setup, use, reversal, retry and return. Check slow providers separately from outright failures.
- [ ] Keep the Git Pull requests label readable and reduce toolbar crowding. Distinguish similar connection names. Compare one, two and many open connections with long names.
- [x] Preserve keyboard focus if someone moves to the IDE divider before the composer mounts. Reopen the panel, focus the divider in the first frame and reset its width with Enter.
- [x] Resolve a second resize bug in Widen mode. A 994 px thread panel reported 520 px to the divider. Keyboard resizing now starts at 994 px, changes by 10 px and preserves the result through Widen and Restore.
- [ ] Check every resizing boundary with mouse, touch, keyboard, RTL and zoom. Preserve useful editor space and restore preferred widths after a narrow layout. Include multiple simultaneous panels and a maximized view.
- [ ] Review all dropdowns with enough entries to overflow. Verify top and bottom choices, keyboard focus and outside dismissal above browser bars and the software keyboard. Check every visible action for occlusion, clipped labels and overlap.
- [ ] Measure the ten layouts with the same theme, task and data. Keep meaningfully different arrangements for triage, focused reading and editing. Merge near duplicates only after comparing task time and wrong clicks.

## P2 · Repeatable acceptance

- [ ] Cover 320, 375 and 390 px phones, both tablet orientations and split view, 1280 and 1920 px desktops, 200% text, both writing directions, both themes, reduced motion and the installed macOS webview. Include offline, empty, permission denied, long content and slow responses.
- [ ] Record a second pass for every destination with a fresh profile and a returning profile. Have someone unfamiliar with the page attempt the task without hints. Save each failure with its recording and a regression that fails on the old behavior.
- [ ] Publish a new score only with completed checks, performance measurements and accessibility evidence. Reopen the affected page whenever a shared component changes.

## Estimate

Allow 2–4 engineering days for the remaining P0 device and integration work once test accounts and hardware are available, 5–10 days for P1 and 3–5 days for the repeat review. These are planning ranges for one pass. The final score depends on the results and any defects found. The 0.7.18 patch covers the checked items. The open list remains the acceptance plan.
