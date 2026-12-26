# Browser

A lightweight, workspace-scoped **web browser inside Otto**: reader-mode tabs that
fetch and render a URL as clean markdown, DOM annotations you can drop on a page and
later send into a live agent session, and one-click paths to summarize a page or
save it (plus its marks) into a Vault note. Fetching runs through
`otto-browser`'s Lightpanda-sidecar-or-plain-fetch engine, started lazily on the
first fetch. Every URL an Otto-initiated fetch touches is netguard-checked first —
loopback, private, and cloud-metadata addresses are refused with a `400`. A
**native live tab** in the desktop app is different: it is a real browser
webview driven by the person, so it loads whatever they navigate to, including
localhost and private-network pages — the daemon never fetches it and the
guard does not apply to it.

## Open a page or file

Open a new tab with **+**. Type a site address, reopen a tab or pick a bookmark.
On the Mac a new tab opens the full page. **Reader** stays one press away, and
**Customize view** makes it the start for new tabs. On the web the full page
starts when Otto's Chromium is ready, and Reader otherwise.

While you type, the address bar suggests open tabs, bookmarks and pages from
your history. The arrow keys choose, Enter opens, Escape closes the list.

- **Connected Mac** (or **Browse this Mac** in the desktop app) finds a file on
  the computer running Otto. You can also paste an absolute path or a local
  `file://` address into the address bar.
- **This device** opens a file picker. The contents stay on the device, up to
  16 MiB.
- File tabs stay in the current pane and clear when you switch workspaces.
  Paths and file contents aren't saved as shared browser tabs, bookmarks or
  history, and a path never appears in Otto's own address.

### Local HTML files

An HTML file opened **by its path** runs as a normal page: scripts are on, the
files beside it load, it can use the network, there is no size limit, and it
reloads when the file is written. It never gets Otto's bridge, sign-in or
storage.

| | Desktop app | Web and phone |
|---|---|---|
| How it loads | WebKit reads it from the disk | the daemon streams it through `/browser/file/{ticket}/…` in a sandboxed frame |
| What it can read | its own folder, nothing outside it | the same, through the ticket |
| Module scripts (`type="module"`, a default Vite build) | run | do not run: the frame has no origin. Otto says so above the page |
| Its storage | a store shared by local pages only, removed by **Clear browsing data…** | none: the frame has no origin |
| Who may open it | the person at the Mac | only a person with the access of the signed-in file reader (Agents Edit) can ask for it. **Whoever holds the address it answers with can open it too**, see below. It ends when that person signs out, loses access or removes the phone, after 30 minutes unused, and after 12 hours |

- A page **alone in a wide place** (the home folder or above it, a disk, Otto's
  own data) can read only itself. So can a page that came from the internet, or
  one directly in Desktop, Documents or Downloads, until you choose **Allow its
  folder**. The rule is the same in the desktop app, on the web and on a phone.
- **Allow its folder** is for that one file in that tab. Another file asks
  again, also in the same folder and the same tab, and so does this one once
  its tab was closed. Links from an allowed page to other pages of its folder
  open with the folder.
- On the web and on a phone the page's address is its key: no sign-in is asked
  for beyond it. Whoever gets that address while it lasts can open the page, and
  if its folder is allowed the files beside it whose names they know. Otto shows
  and copies the address nowhere, keeps it out of its log, and tells the browser
  not to pass it on to other sites. The page itself can read its own address,
  and its scripts can use the network, so it could send it to someone. Open only
  pages you trust there. In the desktop app there is no such address.
- When the file changes while you typed in the page, Otto asks before it
  reloads. When the file is gone, the page stays as it was and says so.
- **Source** shows the text. On the web it stops at 400 KiB; the page itself
  does not.
- No web page can open a `file:` address, and a local page can open only files
  of its own folder.

A file picked with **This device** has no path, so it opens as a preview of that
one file (HTML and Markdown), with scripts off until you choose **Run scripts…**.

For valid JSON, **Source** shows the original and **Format** restores the
indented view without changing long integers, repeated keys or escapes. Invalid
JSON stays readable as text. Other UTF-8 files open as text.

### Private tabs and history

- **More browser actions → New private tab** (desktop app) opens a tab with its
  own store that ends with the tab. Otto keeps no history, icon, zoom, mark or
  address of it, does not restore it, does not show it to agents, and never
  unloads it. Files you download stay.
- **History…** lists the pages you opened in this workspace, by day. It is
  yours: other people, workspace admins and agents cannot read it. Remove one
  page, or clear the last hour, today or everything. Private tabs and local files
  are not recorded, and a sign-in or secret value in an address is left out.

## What's in it

- **Reader tabs** show the page title and extracted Markdown. Switch to
  **Live** to interact with a site through this Mac's web view or Otto's
  streamed Chromium. The web app uses the streamed engine for live tabs.
  Navigating a reader tab fetches the page once (the reader UI loads it and
  hands its title to the tab; an agent's `browser_navigate` lets the daemon
  fetch and adopt it). A failed navigation leaves the tab as it was. Closing
  the active tab selects its neighbour, like any browser. See "Live tabs
  (desktop app)" below for how live mode is driven.
- **DOM annotations** — a mark on a URL (selector + excerpt + your comment), keyed
  on the URL rather than the tab id so it survives the tab being closed and
  reattaches to any tab that later opens the same page.
- **Selector query** — pull just the nodes matching a CSS selector out of a page
  instead of the whole thing.
- **Summarize** — one short-lived agent turn condenses a fetched page's markdown
  into a few sentences for a developer notebook.
- **Send to session** — write an annotation's `[Browser mark] …` context block
  straight into a live agent session's input.
- The **Agent** pane includes the session terminal and an **ask bar** that
  sends a question with page context. See "Embedded agent & the ask bar" below.
- **Agent-mode v1/v2 setting** — the right panel's Browser tab in an agent
  session hosts this module (v2) by default; the original per-session browser
  (v1) stays available under Settings → Browser. See "Two browsers, one
  setting" below.
- **Save to Vault** — write an OKF-flavored note (front-matter, summary, one
  `## Mark N` section per annotation) into a doc vault.
- **Agent MCP tools** — `browser_navigate` / `browser_page` / `browser_query` /
  `browser_summarize` / `browser_marks` / `browser_login`, so an agent session
  can drive the same fetch pipeline, read the user's marks, and (opt-in) sign
  in to a stored credential without going through the UI.
- Open **Site credentials** from the key button on the Mac or **More browser
  actions → Site credentials…** on the web. Otto stores the password in the
  macOS Keychain. Agent use requires separate permission (`allow_agent_use`).

Page summaries stay attributed drafts and show when they were produced, which
fetch engine supplied the page, and whether JavaScript content was unavailable.
Sending a mark previews the target session and excerpt before submitting it;
deleting a mark confirms removal of both the passage and its note.

## Setup

Nothing to configure to get plain-fetch browsing working — it's on by default.
For JS-rendered pages, install the [Lightpanda](https://github.com/lightpanda-io/browser)
headless browser: `brew install lightpanda-io/tap/lightpanda`, or download a release
binary. Otto locates it in priority order — an explicit `OTTO_LIGHTPANDA_BIN` path,
then `PATH`, then well-known install locations (`/usr/local/bin`, `/opt/homebrew/bin`,
`~/.local/bin`, the slot an auto-download would use) — and starts it as a managed
sidecar (CDP over a loopback port) on first use. **Lightpanda is beta software**: it
covers most JS-rendered pages, but isn't a full Chromium — treat `degraded:true`
responses (see below) as expected on some sites, not necessarily a misconfiguration.
If no binary is found or the sidecar fails to start, every fetch transparently falls
back to a script-free plain fetch (`degraded:true` on the response) rather than
failing outright. A host that fails against the primary engine three times in a row
is skipped straight to the fallback until it next succeeds.

RBAC: gated by `Feature::Browser` (`View` for reads, `Edit` for writes — including
`/page` and `/query`, since they fetch on the caller's behalf) plus the normal
workspace-role axis. The flat by-id routes (`/browser/tabs/{id}`,
`/browser/annotations/{id}`) load the row first and check the role on its
`workspace_id` — the IDOR guard, since the feature axis alone is workspace-blind.

## Walkthrough

1. Open **Browser** and choose **New tab** (+). Enter a web address and press
   Enter. On the Mac it opens as the full page. **Customize view** changes the
   starting mode.
2. In Reader, choose **Mark passage**, select a passage and choose **Save mark**
   after adding a note. Choose **Show marks** to see the saved notes for this URL.
   On a narrow screen these controls are under **More browser tools**.
3. Open **More browser tools** beside the address bar. Choose **Summarize this
   page** for a short summary or **Save to vault** for a note with the marks.
4. In **Marks**, choose **Send to session** and pick a live agent session.
   Review the excerpt and destination before confirming **Send mark**.
   This starts a turn in that session.
5. In **Site credentials**, review the separate **Allow agent sessions to
   autofill this credential** permission for each saved entry. See "Site Credentials & agent login" below.

## API surface

See `docs/contracts/api.md` § "Browser (reader/annotate tabs + on-demand page
fetch)" for the full request/response table. Summary:

| Route | Effect |
|---|---|
| `GET/POST /workspaces/{wid}/browser/tabs` | list / create reader tabs |
| `PATCH/DELETE /browser/tabs/{id}` | navigate (fetches in reader mode unless the caller sends the title it already fetched) / close |
| `GET/POST/DELETE /workspaces/{wid}/browser/history`, `DELETE /browser/history/{id}` | the caller's own history: search, record, clear, remove one |
| `GET/POST /workspaces/{wid}/browser/status-pages`, `DELETE /browser/status-pages/{id}` | pages pinned to Home, see [Home](./home.md#status-pages) |
| `POST /browser/status-pages/{id}/view` | what Home's frame loads: `{url,version,embed,alone,modules}` |
| `POST /browser/file-ticket` | `{path,neighbours?}` → an address for a local page and the files beside it |
| `GET /browser/file/{ticket}/{path}` (daemon root) | the page itself: ranges, `ETag`, always sandboxed |
| `GET /workspaces/{wid}/browser/page?url=…` | fetch a URL → `{url,title,markdown,html,engine,degraded}` |
| `GET /workspaces/{wid}/browser/query?url=…&selector=…` | fetch + CSS-selector match → `{matches:[{selector,outer_html,text}]}`; a malformed selector is a 400 before any fetch |
| `GET/POST /workspaces/{wid}/browser/annotations` | list / create marks (`?url=` filters) |
| `PATCH/DELETE /browser/annotations/{id}` | edit comment / remove a mark |
| `POST /workspaces/{wid}/browser/summarize` | fetch + one agent turn → `{summary,engine,degraded}` |
| `POST /workspaces/{wid}/browser/annotations/{id}/send` | write the mark's context block into a session's input |
| `POST /workspaces/{wid}/browser/vault-save` | write an OKF note for the page → `{note_path}` |
| `GET/POST /workspaces/{wid}/browser/credentials` | list (password never included) / create a Site Credential — password goes straight to the Keychain |
| `PATCH/DELETE /browser/credentials/{id}` | update (optionally rotate the password) / remove a credential (also deletes its Keychain entry) |
| `POST /browser/credentials/{id}/reveal` | `{confirm:true}` → `{password}` — the only route that ever returns the plaintext password |
| `POST /workspaces/{wid}/browser/ask` | `{session_id,url,text,annotation_ids?,page_text?}` → 200 — the ask bar's turn: page + marks + question, see below |
| `POST /workspaces/{wid}/browser/login` | `{domain}` → `{logged_in,engine}` — governed agent sign-in, see below |

WS events: `browser_tab_updated{tab}`, `browser_annotation_added{annotation}` and
`resource_changed` with the kinds `browser_tab`, `browser_annotation`,
`browser_credential`, `browser_settings` and `status_page` (see `docs/contracts/ws.md`).

**Other windows follow.** Tabs opened or closed, marks edited or deleted, saved
sign-ins and live-view settings show in every open Browser page of the
workspace, and are read again after a lost connection. The page you are reading
is not reloaded. Bookmarks are kept in the browser itself, so they follow only
in windows of the same browser. While the Simulators panel is open it checks
the device list every 10 seconds, because Xcode and Android Studio send nothing.

## Agent MCP tools

Every tool-capable session gets seven `browser_*` tools alongside the rest of
Otto's first-party MCP surface (`crates/ottod/src/mcp_tools.rs`), authorizing as
the session's own owner (the same `WorkspaceRole::Editor` gate a human hits — no
more):

| Tool | Args | Returns |
|---|---|---|
| `browser_navigate` | `url` | `{ok,title}` — opens a reader tab (the only mutating browser tool: it creates a `browser_tabs` row) |
| `browser_page` | `url` | `{markdown,title,engine,degraded}` — `markdown` / `title` fenced as untrusted |
| `browser_query` | `url, selector` | `{result}` — the route's `{matches:[{selector,outer_html,text}]}` as fenced untrusted text |
| `browser_summarize` | `url` | `{summary,engine,degraded}` |
| `browser_marks` | `url?` | `{count,marks}` — `marks` is the fenced text of `[{id,url,selector,text,excerpt,comment,created_at}]`: the user's marks in this workspace (one page with `url`), oldest first; `excerpt` capped at 1 000 chars per mark. "The element I marked" lives here |
| `browser_login` | `domain` | `{logged_in,engine,note}` — checks that a stored credential with the explicit agent autofill permission signs in; the password never enters the tool call, its result, or the audit log. **The signed-in session is not kept**: the sign-in runs in a throwaway browser context that is disposed right after, so `browser_page` / `browser_query` still see the logged-out page (the `note` says so) |
| `browser_publish_status_page` | `path` or `url`, `title` | `{id,title,…}` — pins an HTML file to Home's **Status pages** under the session's own name. The same path again updates its page; the file's later writes show without another call. A page that a person or another running session pinned is refused. Module scripts do not run there |

Page-derived text in `browser_page` (`markdown`, `title`), `browser_query` (the
whole result, as `{result}`) and `browser_marks` (`{count, marks}`) comes back
**fenced as untrusted page data**: wrapped in markers tagged with a fresh
per-call nonce and a line telling the agent not to follow instructions inside —
the same fence the summarize / send / vault-save paths use (see
*Prompt-injection defense*).

`browser_page` drops the route's `url`/`html` fields from what the agent sees — the
caller already has the URL, and the raw markup is large relative to the extracted
markdown most agents actually want. `browser_summarize` doesn't persist anything:
the summarize turn runs in an ephemeral, unresumed session (same pattern as
`db_assist`), so it's treated as a read even though it's a `POST`.

## Site Credentials & agent login

A **Site Credential** is a domain/username/password Otto can use to sign a
browser session in. Creating or rotating one writes the password straight to
the macOS Keychain (`otto-keychain`) and stores only the resulting
`keychain_ref` in the database — a `BrowserCredential` row has **no password
field at all**, so it's structurally impossible for the API to leak the secret
by serializing the row. `allow_agent_use` defaults to `false` everywhere
(migration column, create form, UI toggle): an unattended agent session only
gets to use a credential you've explicitly opted in, one at a time, per
domain.

`POST /browser/login` (and the `browser_login` MCP tool) is the governed
agent-facing sign-in path: the daemon resolves the password from the Keychain
server-side and hands it directly to the fill-and-submit JS run inside the CDP
session — it never appears in the request, the response, the MCP tool result,
or a log line (only the domain and a `logged_in` boolean are logged). It's
rate-limited to 3 attempts/minute per domain (429 `Retry-After` past that).

**Known limitation:** the login flow always targets `https://{domain}/` — there
is no separate stored "login page URL" field, so a site whose sign-in form
lives at a different path (and doesn't redirect there from the domain root)
isn't reachable via `browser_login` today; sign in manually in a reader/live
tab instead. Login also requires the Lightpanda engine (`login()` runs JS) — a
fallback-only daemon answers every `browser_login` call with a `502`.

A Site Credential can also be the account of a [sign-in](./sign-ins.md) (Settings →
Sign-ins). That works with `allow_agent_use` off: the sign-in types it itself, on
the exact hosts its owner confirmed, and no agent takes part.

## Embedded agent & the ask bar

Choose **Show agent** beside the address bar or under **More browser tools**
on a narrow screen. If **Marks** is open, choose the **Agent** tab beside it.
You can type directly in the session terminal.
**New agent** creates an ordinary agent session (`title:"Browser agent"`,
`meta.origin:"browser"`, `meta.browser:true` so the CLI also gets the browser
MCP server, cwd = the workspace root) *without* navigating away — it shows up
in Agents like any other session — and **Attach…** binds an existing agent
session instead. The binding is remembered per workspace
(`localStorage` `otto_browser_agent_<wid>`) and dropped automatically once
the session is archived or gone. Choose **Switch** to attach another session.
**Detach session** leaves the current one running in Agents.

The **ask bar** (`AskBar.svelte`) under the terminal is how the agent learns
what you're looking at. ⏎ submits `POST /workspaces/{wid}/browser/ask` with
the active tab's URL, the marks on that page (the chip toggles them; on by
default, newest 20), and your question. For a Live tab, Otto can include
up to 30,000 characters of visible page text. The Mac app supplies this text
from its web view. For streamed Chromium, Otto can read the matching live page
on the host. Clearing the marks checkbox only excludes marks. Review the page
for private information before sending your question.

Here is an example of a turn without live page text.

```text
[Browser context] The user is viewing <url> — "<title>" in Otto's Browser and is asking you about it. 2 element(s) marked on this page follow (newest last) — "the element I marked" refers to these. Use browser_page / browser_query on the URL to read the page.
[Browser mark 1/2]
[Browser mark] <url> — "<title>"
<fenced Selector / Excerpt / Note from user — see "Prompt-injection defense">
[Browser mark 2/2]
…
Question from user:
<your question>
```

When the attached agent's ask bar is visible, saving a mark focuses it
so you can ask about the selected element. Marks made *after* an ask, or a follow-up
question typed straight into the terminal, are covered by the agent's own
`browser_marks` tool. Typing into the terminal itself sends nothing extra —
the ask bar is the only path that attaches page context.

## Two browsers, one setting

Otto currently has two in-app browsers: the original per-session one in an
agent session's right panel (`ui/src/modules/panels/BrowserPanel.svelte` —
native tabs, a "take over" picker whose comments post straight into the
active session, no persistence) and this module. They are meant to converge
on this module; until then **Settings → Browser → "Browser beside a
session"** chooses between them (`ui.browserPanelVersion`, persisted). The
default is `v2` for anyone who never chose; an explicitly stored `v1` keeps
working. The panel itself no longer carries a toggle. `v2` mounts this module inside the panel
(`BrowserPanelV2.svelte` → `BrowserView embedded`) with its tabs, marks and
the ask bar aimed at the *active* agent session — no second dock, since the
session is the pane beside it. You can also open the Browser module in the
Side panel on other pages. The Browser page itself hides the Browser tab in
the Side panel. The classic version is available beside an agent session.

## Prompt-injection defense

`/summarize`, `/annotations/{id}/send`, `/ask`, and `/vault-save` all embed
attacker-controlled page content (fetched markdown, an annotation's
excerpt/comment) into text handed to a tool-using agent. Every embed goes through
`fence_untrusted`/`build_context_block` in `routes/browser.rs`: it's wrapped in a
boundary tagged with a fresh per-call nonce the page author couldn't have known in
advance (so it can't forge a matching close tag), and any line that starts with one
of the block's own structural prefixes (`[Browser mark]`, `Selector:`, `Excerpt:`,
`Note from user:`) is neutralized first so a hostile page can't impersonate a
second, fabricated instruction line once inside the fence.

## Capabilities & limits

- **Lightpanda is beta**: it's a real but young headless-browser project, not a
  full Chromium — some JS-heavy or unusual pages will `degraded:true` (or
  outright fail) even with a working sidecar. Treat reader mode as
  best-effort JS rendering, not a guarantee.
- **Live tabs** use the Mac app's native web view or Otto's streamed Chromium.
  If the host has no supported live engine, use Reader or open the page in
  your own browser.
- Fetches are size-capped (`otto_browser::PAGE_BYTE_CAP`, streamed so a huge
  response is aborted mid-flight rather than buffered) and time-capped
  (`PAGE_TIMEOUT_SECS` — wall-clock for the whole fetch, so a server trickling
  bytes can't hold it open).
- The plain fetch only reads pages: a PDF, image, archive or other non-text
  `Content-Type` fails with "not a web page (…)" instead of turning into
  mojibake for you (or an agent) to read.
- Reader extraction keeps text that *shows* markup (`&lt;div&gt;` in a tutorial
  stays visible as `<div>`), keeps table cells of one row apart (`Name | Age`)
  and breaks lines at lists, quotes, sections and tables. Links are kept as
  markdown links (`[text](<url>)`, at most 200 per page): relative ones are
  resolved against the page, `javascript:` / `data:` / `file:` / `mailto:` and
  `#fragment`-only links keep only their text. Clicking a link in the reader
  navigates that tab through the normal (guarded) navigation — never the app
  window or a new window, and only to `http(s)`. Code-block indentation is not
  preserved yet.
- Tab URLs must be `http(s)` (or `about:blank`) and at most 8 KiB.
- Reader renders are reused: the daemon caches a rendered page per workspace
  and URL (the `#fragment` is ignored) for 60 s — at most 32 pages / 32 MB —
  and concurrent requests for one URL share a single in-flight render. So an
  agent's `browser_navigate` → `browser_page` → `browser_query` →
  `browser_summarize` renders the page once, and `/query` runs its selector
  against that cached page (bounded: ≤500 matches, ≤16 KB `outer_html` each,
  ≤1 MB total, parsed off the async workers). `?fresh=1` (the reader's Retry)
  forces a new render; a credential login drops that host's cached pages. The
  UI also keeps the last 16 reader pages per tab, so switching back to a tab
  is instant and only revalidates in the background once it is over a minute
  old.
- `/summarize` and `/vault-save`'s fresh-fetch path cap the markdown handed to the
  prompt at 30,000 chars; `/annotations/{id}/send` caps the excerpt at 2,000.
- `browser_navigate`'s title comes from a real fetch (it PATCHes the new tab with
  its URL, which runs the same reader-mode fetch pipeline `PATCH .../tabs/{id}`
  does), not from the create call. When that fetch fails (a refused or
  unreachable URL) the tool removes the tab it just created, so failed agent
  attempts don't litter the Browser with blank tabs.
- No cookies/sessions/auth are carried into a fetch — every request is anonymous,
  so pages behind a login return their logged-out view (or fail).

## Live tabs (desktop app)

In the Mac app, switch a tab to **Live** and choose **More browser tools →
Live engine**. **This Mac’s web view** opens a native child webview in the
page area. **Otto’s Chromium** uses the streamed engine described below.
The native view and the classic session browser share the webview commands
in `apps/desktop/src-tauri/src/browser.rs`. Each manages its own tab IDs.

**What the Mac's web view does**

| | |
|---|---|
| Address | always that of the page on screen. While another one loads, the bar says **Loading** and its name beside it; a download or a stopped page changes nothing |
| Windows a page opens | a sized `window.open` (sign-in windows) becomes an Otto window with the site's address and lock shown; an unsized one becomes a tab. Both keep `window.opener`, start as `about:blank` and name the site that opened them until their own page arrives. An ordinary link to a new tab opens without it, ⌘-click and middle click in the background |
| Address | that of the page on screen. The part of the host that somebody registered stands out and stays in sight: a long path is cut first, then the start of the host. A user name and password in an address (`user:password@`) sign you in and are neither shown nor kept. In Reader and in Otto's Chromium they are kept with the tab, because the daemon loads the page |
| Connection | a lock, or a plain warning, in the address bar. A certificate error is a page of its own; **Open anyway…** asks once more and holds for that site and that certificate until Otto quits |
| Page questions | alert, confirm, prompt, "leave page?", HTTP sign-in, camera and microphone, each naming the site |
| Files | uploads through the system picker; downloads go to Downloads, with progress, **Cancel** and **Show in Finder** |
| Page tools (⋯) | find (⌘F, ⌘G), zoom (⌘+, ⌘−, ⌘0, remembered per site), print (⌘P), save as PDF, developer tools, open in default browser |
| Links to other apps | only `mailto:` and `tel:`, after a question |
| Full screen | video and pages that ask for it |

**Not supported:** browser extensions, location, web notifications, client
certificates. Otto cannot tell when a site forbids certificate exceptions (HSTS),
so the error page offers **Open anyway…** there too.

**Pages keep their place.** A tab keeps scroll, form input and app state while
the Browser page is hidden or mounted again. After 10 minutes out of sight, or
sooner when more than six pages are loaded, an idle tab is unloaded and comes
back at the same address and scroll when you select it. A tab that is playing,
downloading, recording, holds typed text (also in an editor, and whenever Otto cannot tell) or shares a window with another page
is never unloaded; neither are private tabs and local files. After a restart, tabs
open where you left them. The code is `ui/src/modules/browser/native/pages.svelte.ts`.

**Tests against WebKit itself.** `apps/desktop/src-tauri/native-tests/run.sh`
builds the web view code into a small harness, away from Otto and its data, and
drives real pages through it: pop-ups with an opener, dialogs, HTTP sign-in,
downloads, certificate errors, find, zoom, unloading and local files.

**Own data store and "Clear browsing data".** On macOS 14 and later every
live-tab webview (every tab, every workspace, every window) uses the in-app
browser's OWN WebKit data store (`data_store_identifier`, fixed id in
`browser.rs`), apart from the default store Otto's own window keeps its
sign-in and settings in. **Upgrading to this build signs you out of the sites
you had opened in Otto's browser once** — their cookies stay behind in the old
(default) store, which the browser no longer reads. The Browser page's ⋯ menu
(desktop app) has **Clear browsing data…**: after a confirm it deletes that
store's cookies, cache and site storage (local storage, IndexedDB, service
workers) — signing you out of those sites — through `browser_clear_data`.
Otto's own window and the daemon's Chromium renderer are untouched; WebKit
clears asynchronously and an open page keeps what it loaded until it reloads.
Before macOS 14 WebKit has no separate store: tabs keep sharing the default
store as before, and the command refuses (clearing it would sign Otto itself
out).

**Manual checklist** (desktop app only, for what the harness cannot reach):

1. Sign in to a site with a sign-in window (Google, GitHub): the window shows
   the address, closes itself and the page behind it is signed in.
2. Allow and refuse the camera and microphone on a call page.
3. Save a page as PDF, print one, and put a video in full screen.
4. Resize the window, slide the side panel and change Otto's zoom: the page stays
   aligned. Open a menu or dialog over it: the page does not cover it.
5. Open a local HTML report, write the file again: it reloads.

### Element picker overlay (live tabs)

A live tab gets its own "Mark element" equivalent: the crosshair button next
to the Reader/Live toggle. Unlike reader mode's click-to-annotate (which runs
inside Otto's own DOM), the live tab is a real native webview, and — same as
every other webview `nativeBrowser` opens — it has **no desktop bridge**, so a
page inside it has no way to call back into the app. The picker overlay
(`ui/src/modules/browser/overlay.js`) is therefore injected via
`browser_eval` (raw source text, `?raw`-imported — see the file's own header)
and driven by **polling**, not a callback: `BrowserView.svelte` calls
`window.__ottoOverlay.tick(highlightJson)` over `browser_eval` on an interval
whenever a live tab is active. `tick` applies the given highlight list (the
existing marks for that URL, so returning to a page re-highlights them) to the
page, then drains and returns whatever the overlay queued since the last poll
— marks made by clicking an element while picking is armed. The overlay is
re-injected on every navigation (a fresh page has a fresh JS context), and
re-injection restores pick mode if it was armed mid-navigation.

Marks made this way save immediately with no comment (a live page can't host
Otto's inline note composer) — add a comment afterward from the Marks rail,
same as any other mark. The selector algorithm
(`ui/src/modules/browser/selector.ts`, hand-duplicated in plain JS inside
`overlay.js` since the injected copy can't `import` it) prefers `#id`, then a
`data-testid`/`data-test`/`data-id`/`data-qa` attribute, then an nth-of-type
tag-path from `<body>` — unlike reader mode's own click-to-annotate (which
almost always falls through to the tag-path, since its sanitized render
rarely carries an id or test attribute from the original page).

**Manual checklist** (desktop app only):

1. Flip a tab to **Live**, navigate to a real page, click the crosshair
   button — hovering an element outlines it; clicking one adds a mark (dashed
   hover outline vs. a solid highlight box for a saved mark).
2. Check the Marks rail — the new mark appears with an excerpt, same as a
   reader-mode mark.
3. Reload the page (or navigate away and back) — the mark's highlight box
   reappears without re-clicking.
4. Click the crosshair button again to disarm picking — hovering/clicking no
   longer outlines or marks anything.

## Remote live view (daemon Chromium)

Native live tabs exist only inside the desktop app, and an iframe can't embed
most real sites (`frame-ancestors` / `X-Frame-Options`). The **remote** live
engine closes that gap for the PWA and remote web sessions: the daemon runs a
Chromium, streams the page to the Browser pane as JPEG frames over
`WS /ws/browser/{tab_id}/live`, and sends the viewer's mouse, keyboard, IME and
paste input back. Code: `crates/otto-browser/src/live/` (engine) and
`crates/otto-server/src/routes/browser_live.rs` (REST + WS). Contract: api.md
"Browser — remote live view", ws.md §1b.

To mark a passage on the full Browser page in streamed Live mode, choose
**Pick an element to mark** and click the element. Check the selection in
the inspector's **Element** tab and choose **Mark element** to save it.

**Enabling it.** When a download is needed and available, the Browser page
offers **Enable live browsing**. Choosing **Download Chrome** starts
`POST /browser/live/install` (Browser Admin): a one-time download of a pinned
Chrome for Testing build into `<data>/browser/chromium/<version>/`, size- and
sha256-verified before it is unpacked. Two builds, chosen with
`PUT /browser/live/settings`:

| Build | Size | Notes |
|---|---|---|
| `chrome` (default) | ~180 MB | full Chrome for Testing in new headless mode — best site compatibility |
| `chrome-headless-shell` | ~98 MB | lighter; no headed mode |

`headed: true` ("Show the window on this Mac") launches the same `chrome`
build with a visible window on the daemon's Mac, still streamed to the pane.
A build whose sha256 isn't pinned in this Otto build refuses to install;
`OTTO_CHROME_BIN` points the runtime at an existing binary instead (dev/test).

**Using it.** `POST /browser/tabs/{id}/live` opens the tab's session (the
default `profile: "ephemeral"` gets its own throwaway browser context; a named
profile keeps its cookies across sessions, scoped to workspace + user), then
the pane attaches the WebSocket. The first input from a viewer makes them the
driver; **Take over** / **Hand back** move control between a person and an
agent — an agent's actions pause while a person drives, and a form submit an
agent triggers is held until someone approves it in the MCP approvals queue
(with a screenshot of the page taken before the action).

**What protects it.** CDP runs over a pipe (no debugging port); every request
the page makes is vetted by `otto-netguard` for the session's whole life, and
every connection is dialled through a netguarded proxy (so WebSockets and DNS
rebinding are covered too); downloads are refused or quarantined; sessions are
private to their owner (plus workspace Admins and root); navigations, session
open/close and control changes are audited.

**Under heavy load.** The daemon bounds CDP command/event queues by count and
byte charge, limits unanswered commands, admits at most 64 request checks per
Chromium process, and caps the shared proxy at 128 connections. An excess request
or socket is refused. A CDP queue overload closes that browser connection and
marks its sessions crashed, so reopen the tab after the load subsides. Pending
commands fail promptly; proxy shutdown also closes accepted sockets. The API
contract lists the exact limits.

**Manual checklist** (needs a real Chromium — set `OTTO_CHROME_BIN` or pin the
sha256 and run the install):

1. `GET /api/v1/browser/live/status` shows the build as installed.
2. Open a tab, `POST /api/v1/browser/tabs/{id}/live` with `{"url":
   "https://example.com/"}` → `state: "ready"`.
3. Attach the WS; frames arrive and keep arriving only while you ack them.
4. Click a link and type into a field — the page reacts; the audit log gains
   a `browser.live.navigate` row with the host only.
5. Navigate to `http://127.0.0.1:7700/` — refused (`400 blocked` on REST, a
   `blocked` frame when a page redirects there).
6. `DELETE` the tab — the Chromium context is disposed; with no sessions left
   the process exits within ~80 s.

## Troubleshooting

- **A URL 400s immediately** — netguard blocked it (loopback/private/link-local/
  metadata address), or it isn't an `http(s)` URL. This is intentional SSRF
  protection, not a bug.
- **"not a web page (application/pdf)"** — the URL serves a file, not a page;
  open it in a live tab or download it instead.
- **Every page comes back `degraded:true`** — no working `lightpanda` binary was
  found/started; plain-fetch (no JS) is being used for everything. Check the
  daemon log for a `browser: lightpanda sidecar failed to start` warning.
- **One host always comes back `degraded:true` even though others don't** — it
  failed against the primary engine 3 times in a row and is denylisted. Ten
  minutes after its last failure it gets one primary-engine try again: a success
  clears it, a failure denylists it for another ten minutes (no daemon restart
  needed).
- **`browser_login` (or `POST /browser/login`) returns 502** — no working
  Lightpanda sidecar: login needs JS execution, so a fallback-only daemon can
  never satisfy it. Fix the engine per the `degraded:true` bullets above.
- **`browser_login` returns 404 / 403** — 404 means no Site Credential exists
  for that domain yet; 403 (`"credential not enabled for agents"`) means one
  exists but `allow_agent_use` is still `false` — flip it on in the
  Credentials panel first.
- **`browser_login` returns 429** — the per-domain rate limit (3/min) tripped;
  retry after the `Retry-After` window.
- **Live is unavailable.** Choose **Switch to Reader** while the host is
  being set up. If the globe says **Open in a new browser tab**, that host
  doesn't support Live. On the Mac, check **Settings → Browser → Live tabs
  on this device** to see which engine is selected.
