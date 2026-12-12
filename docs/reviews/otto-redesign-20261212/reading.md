# Conversation reading stability

## P0 · Keep the reader on the same line

| Check | Reproduced | Change and verification |
| --- | --- | --- |
| [x] Delayed content in Threads | In the starting checkout, a 164 px image above the reader shifted the selected answer by 170 px on Chromium. | Preserve the first visible message and its line offset. The mobile test inserts an image above the answer, narrows the pane, opens the keyboard and checks the same answer after each change. |
| [x] Agents chat keyboard | The mounted window shrank when the keyboard opened. On the initial fixture the selected answer moved 322 px on Chromium and 596 px on WebKit. | Freeze the reader's turn window while away from the end. Type in the composer, close the keyboard, visit Settings and return to the same answer. |
| [x] Landscape taps | On both phone engines, blurring the composer moved Jump to latest up by 26 px between press and release. The tap landed on the composer. | Keep focus through the press. Tests tap the button and require a final bottom gap of at most 1 px. |
| [x] Landscape keyboard | On an Android phone in landscape the composer and header took every available pixel, leaving 0 px for the transcript. | Use one composer row in a short landscape viewport, keep model and effort controls and reclaim the secondary header. The test requires at least 44 px of chat and the selected turn in view. |
| [x] Jump to latest | On iPhone the jump button reduced the transcript height from 509 to 465 px on every appearance. On tall tablets the reader could be well away from the live end without a return control. | Float the return button over the transcript at every width and show it whenever follow is released. Test that its appearance preserves the reader height. |
| [x] Rotation and code | A WebKit tablet rotation changed source lines from two display lines to one and displaced the selected line by 762.53 px. The browser clamped the scroll position before delivering its resize notification. | Retain the underlying source line beneath the sticky toolbar. Preserve it through viewport changes, keyboard layout and the first frame of returning to a thread. The fixture uses an 84-line TypeScript fence with Hebrew, Arabic and emoji. |
| [x] Long sessions | A 75,561,900-byte synthetic transcript with 20,241 records showed 27 or 33 of 60 file reads in the latest page. One folded response could leave no way to scroll further back. | Keep a single dense response together, preserve overlap between pages and allow a return to live output. The test reads two older pages, receives an append over the socket and sends to the isolated shell fixture. |

## P1 · Return paths and retained state

- [x] With 165 turns and a 200-row display window, scrolling into older history moved the first visible answer by 0.375 px in a desktop measurement. The test also leaves the module, returns to an older answer outside the live window and jumps to the latest reply.
- [x] A live update, visiting a child and an offscreen update to the parent keep the same parent paragraph. A separate mock PR test maximises the embedded thread, opens another PR, and returns to the original finding.
- [x] Work details in Threads and Agents initially closed after visiting Settings. Retain explicit fold choices with each pane. Remember expanded code blocks across syntax highlighting and remounts, and share the wrap preference with the other readers.
- [x] The runtime view unit test checks an identical session ID in distinct workspace, connection and pane scopes and eviction. The cache retains a row ID and line coordinates without message text or references to detached elements.
- [x] WebKit reported a ResizeObserver loop while paging forward through a large Agents transcript. The browser replaced estimated offscreen row heights during the same frame as the scroll correction. Measure the bounded history window at real heights and keep deferred rendering for the live tail. Two consecutive iPhone replays passed without the warning.

## Verification and limits

| Check | Result |
| --- | --- |
| `reading-position.spec.ts` | 36 passed in one run across iPhone, iPhone SE, iPad, Android phone and Android tablet projects, including portrait and landscape. |
| Desktop reading and regressions | 9 passed in Chromium. Includes all three new scenarios for older pages, child navigation and embedded PRs, plus six checks covering live follow, chat switching, theme, long history and PRs. |
| Phone regressions | 4 passed. Open the large chat, page back, append and send on iPhone and Android. Open a fresh thread on each phone and verify that the first letter survives. |
| Focused Node unit tests | 97 passed across 11 files covering follow mode, paging, viewport fit, ownership, transcript grouping and session retention. |

After fixing the WebKit resize warning, all nine Agents keyboard cases and five desktop and mobile chat regressions passed again without the warning. The large chat's first response was 219,447 bytes. In the last local desktop run the first paint took 271 ms and reopening took 84 ms. Timing depends on the host. The desktop pane was also reviewed in [light](reading-light.png) and [dark](reading-dark.png) themes.

The new Playwright checks compare a chosen line's Y coordinate relative to the conversation viewport, allowing 2 CSS px of rounding. They use disposable fixtures and the repository's isolated test daemon. Runtime updates, child threads and PRs use mock data. The browser projects simulate touch input, viewport rotation and reduced keyboard height. Physical Safari and Android browser chrome, hardware keyboards and the installed macOS webview still need device verification.

Scroll positions and work details last for the lifetime of the cached conversation. The cache is bounded and in memory. An evicted conversation or a restarted app can open at the latest message. If the underlying source line disappears, restoration falls back to its message or the saved scroll offset.
