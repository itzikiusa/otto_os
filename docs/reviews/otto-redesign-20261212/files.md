# Files and the right panel · December 12

## P0 · Open the right file and keep the draft

- [x] Both the shell and Threads handled a file click. One panel could cover the reader until dismissed. Threads now claims the request before the shell opens. Elsewhere, the Files panel consumes the link once, even when it loads later. Opening the other panel explicitly replaces the current one.
- [x] Structured threads could use the wrong project. Tabs now belong to a daemon, workspace and thread. A link to a thread outside the most recent list also loads its exact record. Switching contexts cancels stale path lookups.
- [x] A generated file could stay marked missing after creation. Clicks retry cached misses. The terminal also recognizes file references before resolution completes. An older read cannot replace a newer file or folder. A canonical path such as `/private/tmp` returned for `/tmp` no longer leaves an endless loader.
- [x] A terminal mounting during a layout change could steal focus from the reader or Notes. An open document survives rotation. Closing the inspector returns to the draft. The file menu targets the message composer when inserting a reference, including when an agent is asking a question.
- [x] Two more focus failures surfaced in keyboard checks. A second deferred focus restore moved the cursor away from the composer after inserting a file. Closing a modal after resizing could also lose the navigator button that opened it. The drawer and modal now restore focus once, and a navigation item can be located again after the layout rebuilds.
- [x] Changing panels could lose a pending review note. Changes keeps its selection and unsaved note while Files is open. A repository change during a discard confirmation cancels the original action.

## P1 · Stable controls and reading

- [x] The shell and Threads use one scrollable tab strip with keyboard controls. Each panel keeps a single width across tools. Initial widths are 440 px for the shell and 520 px for Threads, subject to available space. Threads uses a sheet when the conversation would have less than 600 px. Background job counts no longer insert rows above an open reader.
- [x] A direct link opens its file without mounting the project tree. Browse files loads a shared, virtualized hierarchy with arrows, filtering, breadcrumbs, path entry and a folder picker. On compact screens the tree has the full reader height, with a return action for the open document. New thread setup uses a picker on the connected machine.
- [x] Markdown and HTML have preview and source controls. HTML is sandboxed with scripting disabled. Code remains left to right, supports line and column links and uses project language services for in-project navigation. Wrap lines shares the existing Git preference. Returning to an open tab restores the source or preview scroll offset without caching file contents.
- [x] Loading the full reader with the tree cost 15.2 KB compressed. Loading the reader on demand reduced the measured Files bundle to 12.6 KB against a 14.4 KB limit. The shell panel measured 13.2 KB against 14.2 KB.

## Evidence

[Desktop light](files-light.png) · [Compact right-to-left dark](files-rtl-dark.png) · [iPhone SE source](files-source.png) · [Keyboard controls](../../features/threads.md#thread)

The screenshots use a synthetic thread with a generated HTML report and an unsent emoji draft. The saved shell Files preference starts open. The report must appear on the first action, show the expected heading with scripts disabled, and leave only one panel. The keyboard case opens a nested Markdown file and returns to the original link. The source test scrolls 2,200 px, opens and closes another document and checks the original position.

- 128 focused unit tests passed in 18 files, covering request routing, file scope, path matching, tabs, previews, focus, resize, wrap, tree navigation and side panes.
- 33 desktop Chromium cases passed across `desktop-threads-files`, `desktop-threads-path-links`, `desktop-threads-review-notes`, `desktop-terminal-links`, `desktop-terminal-path-links`, `desktop-modal-focus-resize`, selected `desktop-ux-r4-shell` cases and all six `desktop-rpanel-tabs` cases. The older panel spec targeted a removed icon rail. Its replacement checks the visible toggle, tab picker, session context, width after reload, folder navigation and recovery, narrow API editor and pop-out window. Keyboard checks include cancelling the new thread folder picker, selecting a folder with arrow keys and inserting a file into a mixed Hebrew and emoji draft.
- All nine touch projects in `threads-files-mobile` passed. WebKit covered the iPhone SE, iPhone and iPad. Chromium covered Pixel 7 and Galaxy Tab S4. The phone and tablet checks ran in portrait and landscape, with portrait only for the SE. They open the report from a Hebrew draft, switch to left-to-right code, check control placement, browse a folder and return to the draft.
- Runs used Playwright from `ui/`, isolated slot 70, one worker, fake providers, temporary workspaces and a blocked external proxy. No live messages, real project edits, external API submissions or installed app restarts were involved.

The combined run passed 42 cases in 1.2 minutes. After expanding the sample HTML report, the 14 applicable cases passed again. Reproduce the combined run from `ui/` with the test daemon and fake providers built. These ports must be free.

```sh
export OTTO_E2E_SLOT=70 OTTO_E2E_PORT=17870 OTTO_E2E_PW_PORT=15170
export OTTO_E2E_BIN="$PWD/../target/debug/ottod" OTTO_E2E_REQUIRE_FAKES=1 OTTO_E2E_SWEEP_ORPHANS=0
export HTTP_PROXY=http://127.0.0.1:9 HTTPS_PROXY=http://127.0.0.1:9 ALL_PROXY=http://127.0.0.1:9 NO_PROXY=localhost,127.0.0.1,::1
./node_modules/.bin/playwright test --workers=1 --reporter=list --project=desktop-browser \
  --project=iphone-portrait --project=iphone-se --project=iphone-landscape \
  --project=ipad-portrait --project=ipad-landscape --project=android-phone --project=android-phone-landscape \
  --project=android-tablet-portrait --project=android-tablet-landscape \
  e2e/desktop-rpanel-tabs.spec.ts e2e/desktop-modal-focus-resize.spec.ts \
  e2e/desktop-threads-files.spec.ts e2e/threads-files-mobile.spec.ts e2e/desktop-threads-path-links.spec.ts \
  e2e/desktop-threads-review-notes.spec.ts e2e/desktop-terminal-path-links.spec.ts \
  e2e/desktop-terminal-links.spec.ts e2e/desktop-ux-r4-shell.spec.ts \
  --grep 'desktop-rpanel-tabs|desktop-modal-focus-resize|desktop-threads-|desktop-terminal-path-links|Files recovers|panel notes retain|API request draft|tap a generated|external explicit|latest explicit|share terminal|readable file stays|unquoted Application Support|relative terminal reference|Codex cyan|Claude bold cursor'
```

## Limits

The fixtures cover browser behavior. Physical phones, native PDF rendering, a live language server and a remote host still need direct validation. Reading offsets last for the lifetime of an open tab. Prior workspace-wide file lists remain in their old storage key and are not automatically assigned to a new machine or thread.
