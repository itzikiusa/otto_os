# Git changes, staging and history

[Light](git-light.png) · [Dark](git-dark.png) · [Agents side panel](git-agents.png) · [Phone](git-phone.png)

## P0 · Protect the correct work

- [x] Reproduced the saved draft surviving Commit and push when History unmounted Changes. The store now retires the exact message as soon as the local commit succeeds. It no longer waits for status, view updates or a successful push. A refused commit keeps the draft across reload. A push failure leaves the new local commit and a blank composer.
- [x] A newer draft wins if the user keeps typing during commit or a second window saves its own text. A browser test overwrites storage while a partial commit is pending and checks the later draft survives. Undo restores the submitted text after the panel closes unless another message or draft is already in progress.
- [x] The file count can update optimistically while Git still has the old index. Commit, Commit only and Draft now wait for the staging request. A held-request test verifies these controls stay disabled until the updated index is ready.
- [x] Leaving out the last virtually included file now results in zero included files without an empty request to the daemon.
- [x] The toolbar and composer previously requested two identical push previews. They share one request per active branch, skip the preview for local-only repositories and resolve the current source and destination before pushing. The regression inspects the new HEAD after a local commit.

## P1 · Show the files first and keep navigation stable

- [x] The file list and selected diff sit above the message. The compact footer stays reachable with a short viewport, wrapped branch names and long errors. Changes and the Git tab on Agents share the composer. The Git toolbar's redundant Commit action moved to **More actions → Open changes**. Diff controls share one row when space allows, with one filename in the diff.
- [x] Removed the draft success toast that covered the commit button. The inline draft attribution announces completion. A test checks the actual pointer target at the button center.
- [x] Fresh dirty checkouts open Changes on phones. Explicitly closing the pane survives returning to History. A delayed older jump cannot override a newer WIP selection, and a consumed search jump cannot replay on remount.
- [x] Reopening search returns to the result selected in a long list. A single **Search by** menu offers Message, Author, Path and Code. New input, scope or field cancels both initial and paged requests. Late pages and failures cannot overwrite a newer search with identical text. Paging counts raw rows even when results overlap.
- [x] The auto-fetch pause indicator disappeared into overflow on iPhone. A compact 44 px button now keeps the paused state and Resume action accessible. Fetch remains in More actions by default.
- [x] Search fits the visual viewport as available height changes. The short-screen regression reaches the last of 80 results at 375 × 370. Shared touch menu items now have a minimum height of 44 px. Desktop overflow, keyboard navigation and the large repository picker still work.
- [x] Switching tabs used to drop every row after the first 500. Keeping the visible range and selected commit preserves deep history under the existing two-repository and 20,000-row limits. Ordinary background snapshots still trim to 500 rows. A refresh with a prepended commit keeps the visible row in place in Chromium.

## P2 · Measurements

- [x] Bulk exclusion and discard checks now use sets. In Node 26.10.0, excluding 5,000 of 10,000 synthetic paths took 215.807 ms median before and 0.363 ms after. Both variants returned the same rows. This measures the array operation alone, one warmup and five samples per variant.
- [x] The synthetic 12,000-commit, 20-lane graph painted in 124 ms from first-page arrival on the desktop Chromium run. The browser reported no long task during that first paint. The first read and a subsequent refresh each requested 200 rows. Scrolling requested another 1,000 rows. Branch movement preserved the loaded tail.

## Verification

| Check | Result |
| --- | --- |
| Git unit files plus composer, graph and store regressions | 370 passed with zero skips |
| Desktop Chromium on the freshly built daemon | 29 passed across commit, Agents panel, graph search, history, performance, toolbar, menus, hunk staging, CRLF and Recovery |
| iPhone WebKit and Android Chromium | 14 passed across auto-fetch, staging, commit and push, narrow RTL layout and search reachability |
| Additional layout and draft checks | 11 passed across iPhone portrait and landscape, iPad portrait, Android and desktop Chromium streaming drafts |
| UI guards and whitespace checks | Passed with the existing baseline. |

All 54 distinct browser cases passed on the December 12 daemon. The 11 desktop commit and hunk cases also passed again after the final toolbar ordering adjustment. The December 8 daemon lacked the newer hunk Recovery behavior. The same discard test passed on the December 12 build. No assertion was relaxed for that failure.

All Git writes were confined to disposable local fixtures. Pushes used local bare repositories, forge and drafting services were stubbed. Browser runs used slot 62 and one worker. Concurrent Vite hot updates interrupted two early runs. A local Vite instance with file watching disabled removed that interference. Physical devices, native macOS packaging, real credentials, external pushes and live agent drafts were outside these checks.
