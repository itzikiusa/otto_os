# API Client — the built-in REST workbench

Otto ships a "Postman"-style HTTP workbench inside the desktop app: organize
**requests** into **collections**, parameterize them with **environment
variables**, fire them off through the daemon, and read a rich **response**
viewer (status, timing, size, headers, body, trace). It also runs **automations**
(saved requests chained with assertions + variable extraction), captures
**history** and a **cookie jar**, and speaks **GraphQL, Server-Sent
Events, WebSocket, and unary/server-streaming gRPC** in addition to plain HTTP.

> This document describes the **in-app REST workbench** — the thing you use to
> call *other people's* APIs. It is **not** the same as the ottod HTTP API (the
> daemon's own control surface that the Otto UI talks to). For that, see
> [`./daemon-http-api.md`](./daemon-http-api.md).

Every outbound request is made **by the daemon**, not the webview, so requests
dodge browser CORS/CSP and get real connect/TLS/TTFB timing. Every outbound URL
is screened by an **SSRF guard** (`otto-netguard`) before a single byte is sent —
this is the hard limit on what the workbench can reach, and it is covered in full
under [Capabilities & limitations](#10-capabilities--limitations) and
[Security](#11-security).

---

## 1. Summary

| | |
|---|---|
| **What it is** | A collaborative REST/GraphQL/gRPC/streaming client embedded in Otto. |
| **Where requests run** | Inside `ottod` (the daemon), via a shared `reqwest` client — *not* the webview. |
| **Persistence** | Workspace-scoped SQLite (collections, requests, environments, history, automations). |
| **Scoping & auth** | App-wide: lists cover every workspace you can reach. Reads need workspace **Viewer**; mutations + execution need **Editor** (a change: Editor in the row's own workspace). |
| **Guarded by default** | SSRF guard blocks loopback, private, link-local (incl. `169.254.169.254`), CGNAT, etc. Two sanctioned ways through: an SSH-tunnelled request (the bastion resolves + dials, so the local check is skipped — except that cloud-metadata literals and names such as `metadata.google.internal` are still refused, before the send and per redirect hop) and the per-workspace **"Private addresses: allowed"** toggle in the request toolbar (admin-only, and a person's credential only — an agent gets 403 turning it on; `settings.api_client.allow_local`) for localhost/private dev servers. With the toggle on, cloud-metadata / link-local addresses (`169.254.0.0/16`, `fe80::/10`, `fd00:ec2::254`, `100.100.100.200`, `192.0.0.192`, in any IPv6-embedded form) and Otto's own daemon port (7700, `$OTTO_PORT`; any hostname on that port, and any non-public address on it) **stay blocked** — at the pre-flight check, at connect time and on every redirect hop, for REST, gRPC, WebSocket and the OAuth token exchange alike. All other daemon egress keeps the full guard. |
| **Secrets** | Keychain-backed: secret auth members + secret environment variables live in the macOS **Keychain**; the DB stores opaque `$secret` markers (lazy-migrated on save, or in one pass via **Secure secrets**). History snapshots redact them to `***`. |

---

## 2. Overview & where it lives

The API client is **app-wide**: it shows your collections, requests,
environments, history and automations from every workspace you can reach
(Viewer to read, Editor to send and change; root reaches all), whichever
workspace is active. Switching the active workspace reloads and resets nothing.

- **Home workspace.** The UI names one workspace in every call: the one active
  when this device first opened the API client (`otto_api_home_v1`; the active
  one again if it is removed). New top-level collections and requests are filed
  there; a request or folder created inside a collection is filed in that
  collection's workspace. The home's `settings.api_client` switches (private
  addresses, history retention, runs kept) are the ones the page shows and
  sends with, and the cookie jar is the home's.
- **Origin.** Every row keeps the workspace it came from (`workspace_id`): an
  older build still shows each workspace its own items, and changing or
  deleting a row needs Editor there. Moving a collection into a folder of
  another workspace moves its subtree with it.
- **Name collisions.** Two rows with the same name from different workspaces
  both stay; the collections tree and the environment picker show the origin
  workspace as a small label next to such names only.
- **One active environment** app-wide: activating one deactivates the rest.
- **Scratch / no workspace open.** The page still works: the home is the
  active workspace, else the first one, else Scratch's path, which the
  daemon serves as your API home (the oldest workspace where you are Editor,
  a removed one included). Nothing is ever filed in Scratch — every user can
  write there. With no workspace at all the daemon answers 409 ("add a
  workspace to use the API client").
- **Removing a workspace loses nothing.** Otto's workspace delete is a
  remove (an archive, restorable from *Removed workspaces…*); no API row is
  deleted or moved. Its collections, requests, environments (with their
  Keychain secrets — the references are per row id), automations, runs and
  history stay listed and usable from every other workspace, and from the
  next one added when it was the last. If it was this device's home, the next
  load adopts the active workspace as home and carries the old home's open
  tabs and folds over. (No code path hard-deletes a workspace row; only that
  would cascade-delete its API rows.)
- **MCP tokens pinned to one workspace.** The pin does not narrow the API
  client. Agents call the same routes under the pinned workspace's path, and
  those routes are app-wide, so a pinned token sees — and, within its own
  read/write scope and the usual approvals, uses — every API item its user
  reaches: `api_list` and `api_history` list all of them, and a request,
  environment or automation named by id or name resolves across them (the
  friendly-reference lookup reads the same app-wide `/overview`). To keep an
  agent away from another workspace's API items, give it a user (or token
  owner) who is not a member there, not a workspace pin.
- **Upgrading.** The first open merges what this device kept per workspace —
  open tabs (`otto_api_tabs_v1:<workspace>`) and folded folders
  (`otto_api_col_collapsed:<workspace>`) — into the home's slots; the old slots
  are left for a rollback.

| Surface | File | What you get |
|---|---|---|
| **Full page** | `ui/src/modules/api/ApiPage.svelte` | Page header with the **environment button** beside the title, **Add a repository…**, **New request** and ⋯ (Automations, Import, Sync with Git, Customize view); a left pane that *lists* (Requests · Automations · History); a main area for request tabs, **Environments** or an **automation** editor. The address and Send button span the editor and response. Otto stacks the two panes when the available space is narrow. |
| **Right-side panel** | `ui/src/modules/api/ApiPanel.svelte` | A compact version: a "Load…" dropdown (saved requests + recent history), the same editor (compact), a foldable environment section, and the response viewer. Reuses the same store, so the page and panel edit the *same* draft. |

An API client with nothing in it (no saved requests, collections, history or
edited tab) opens on a **"Create your first request"** state with *New
request*, *Import from curl, Postman or OpenAPI…*, *Add a repository…*, *Send a
message to Kafka, SQS, RabbitMQ or ActiveMQ* and *Try an example request*.
Paste a URL or curl command and choose **New request** to review the draft.
A multiline curl paste opens the draft directly. Leave the field blank to
start from scratch. None of these actions sends a request.
On a phone the list and the editor are two screens (a back button in the
header returns to the list); **Requests | Automations | History** is the row
under the page's title.

Header:

- **Environment ▾** — beside the title; shows the active environment, with a
  *prod* badge when it is a production one. The menu switches environments,
  **Look inside “X”…** shows its variables and the session overrides without
  leaving the request, **Manage environments…** opens the Environments editor
  in the main area, and **New environment…** creates one. With eight or more
  environments, type to narrow the menu. Management actions remain visible.
- **⋯** — Automations, Import…, Sync with Git… and **Customize view**, which
  pins any of them (and Quick look and Environments) to the toolbar and picks
  the view the page opens on. Pins saved earlier are kept.
- **⋯ → Import…** — one sheet for a pasted `curl` command, a Postman / OpenAPI /
  HAR file, a whole Postman account or a repository.
- **⋯ → Sync with Git…** — the git sync sheet (see [Import / export](#import--export)).
- **New request** (`⌘T` on this page) opens an unsent draft.

Main area (full page):

- **Tabs** — open many drafts at once; `+` (or `⌘T`) opens a new one (an
  untouched blank tab is reused), `×` closes one. Each tab shows the method + a
  label (the saved name, else `METHOD /path`, else `New Request`) and a dot
  while it has unsaved changes. Double-click a tab, or its ⋯ → **Rename…**, to
  rename the request. The Environments editor and an open automation
  appear as an extra tab. Clicking a request tab returns to it. When three
  or more requests are open, choose the count beside **+** to find a tab
  by name, method, host or path.
  **Each tab keeps its own response** (and error, test results and script
  logs): switching tabs shows that tab's last response, a send in one tab never
  cancels another's (Stop cancels only the tab in front), and a response that
  arrives while its tab is in the background is kept. A spinner on the chip
  marks a send in flight. A check or cross shows how the last send
  went. Responses live in memory only (up to 20 idle tabs, least-recently-used
  first out) — they are not persisted with the tabs.
  Open tabs **persist across app restarts**: the full drafts (method, URL,
  headers, query, body, auth, scripts, settings) + the active index are saved
  in the browser's localStorage under the home workspace (`otto_api_tabs_v1:<home>`,
  debounced, flushed on page hide) and restored by `loadAll()` — so reopening
  Otto brings back the calls you had open, not only History. Device-local:
  tabs don't roam to other machines; two windows are last-write-wins.
- **End of the tab strip** — where the open request is saved, **Save** and its
  ⋯ (see [Request actions](#request-actions)).
- **Builder pane** — `RequestBuilder.svelte`.
- **Response pane** — `ResponseViewer.svelte`.

Left pane (a three-way segmented control that never wraps):

- **Requests** — `CollectionsTree.svelte`
- **Automations** — `AutomationsView.svelte` (the list; the editor is
  `AutomationEditor.svelte` in the main area)
- **History** — `HistoryList.svelte`

Environments are edited in `EnvironmentsView.svelte` (main area);
`EnvSelector.svelte` is the compact panel's picker.

Everything is loaded together (collections, requests, environments, history —
from every reachable workspace) plus automations when the page mounts
(`apiClient.loadAll()` + `loadAutomations()`); a workspace switch does not reload. Re-entering the page
within 60 s of a successful load reuses it (no refetch) — your own edits update
the store directly and history arrives live; a failed load always refetches on
Retry. The tree, search, pickers and ⌘K load the scalar `GET …/requests/summaries`
projection (no bodies, scripts or docs; also backs `/overview`); opening a
request fetches its full row with `GET …/requests/{id}` (cached for open tabs;
a restored tab's row is fetched once on load). Only **Sync with Git → Push**
reads every full row.

---

## 3. Collections & requests

Collections are named folders that hold saved requests. They nest arbitrarily
via `parent_id` (a collection inside a collection is shown as a "folder").

### Collections tree (`CollectionsTree.svelte`)

- **Find** matches each word against the method, name, URL and ancestor
  folders. Combine a folder name with a path, then choose a method with the
  filter button beside it (*Filter by method*); while one is chosen the pane
  says "POST only" with the number of matches. Messages have an entry per
  broker (*SQS messages*). Enter opens the first matching request, Down focuses it
  and Escape clears the filters. Searching leaves your folder layout intact.
- **⋯ → New collection…** and **Add a repository…** (beside Find) are available
  to editors. A collection read from a repository has a branch mark, and its row
  is the marked one while its page is open.
- **Row menu** (`⋯` on hover, or right-click) on a collection/folder: **New
  request here** (opens a tab the save sheet files into that folder), **New
  folder…**, **Export as OpenAPI**, for one read from a repository **Compare with
  the code** and **Update from repo…**, **Rename…**, **Delete…** — deleting removes
  descendant folders too; **requests inside become ungrouped, not deleted**
  (confirmed both client-side and server-side). On a request: **Open**,
  **Delete…**.
- **Ungrouped** — requests with no `collection_id` are listed under an "Ungrouped"
  header at the bottom.
- **Request rows** take one line: the method and the name. Hovering shows the
  full address without credentials, query or fragment. Selecting an open request returns to its tab. Otto
  reuses the active tab unless you’re editing it or a request is in flight.
- Collections sort by `position` then name; requests likewise. Folder counts
  include nested requests.

### Saving a request

**Save** (`⌘S`) at the end of the tab strip:

1. A request that is already saved is saved in place (name edits included).
2. A new request opens the **Save request** sheet: a **Name** and **Save to** —
   every collection and folder as a `Parent / Child` path, *No collection*, or
   *New collection…* (created on the spot).
3. **⋯ → Save as a copy…** duplicates the request (stored Keychain credentials
   are not copied) and opens the sheet.
4. Viewers are refused with a "Read-only" toast.

**When the request was saved elsewhere** (another window, an agent, the REST
API) while it is open here:

- A tab without edits takes the new version by itself, also in the background,
  after a reload, and after the connection to Otto was down.
- A tab with edits keeps them and shows *This request was changed elsewhere*
  with **Load newer version** (asks before it discards your edits).
- After a reload, an edited tab never takes a credential (a header, query or auth
  secret) from a version it was not loaded from: the value is blank and the
  notice names it, so you can enter it again.
- **Save** then asks: **Keep my version** replaces the newer one, **Discard my
  edits & load newer** drops yours, **Cancel** changes nothing.
- A rename or move elsewhere raises no question; a save here keeps the new name
  and place.

A tab counts as edited when it differs from the version it was loaded from,
which it remembers across reloads. The daemon enforces the same rule: Save sends
that version (`expected_updated_at`), and a request saved since answers 409 with
nothing written. A caller that sends no version (an agent's
`otto.api_upsert_request`, a script) saves over whatever is stored. A tab stored
by a release that did not remember versions is asked about if it differs from
the saved request.

> **What gets saved:** A saved request persists `name`, `method`, `url`,
> `headers`, `query`, `body_mode`, `body`, `auth`, the **Send through** choice
> (`ssh_connection_id` or `k8s_route`), its `collection_id`/`position`, **and** an `extras`
> object carrying **Scripts, Docs, Settings (timeout/redirects/TLS), GraphQL
> variables and the transport kind** — reloading or loading the request fresh
> from a collection restores all of them, including gRPC `.proto` and selected method. Secret auth members are stored as Keychain `$secret` markers,
> never plaintext (see [§11](#11-security)).

### Import / export

- **Import…** (the page's ⋯) — one sheet with four ways in: a pasted **curl
  command** (opens as a new unsaved tab), a **File** (Editor only), a
  **Postman account** (every collection and environment via the Postman API), or a
  **Repository** (see [API from a repository](#api-from-a-repository)).
  The file picker accepts `.json/.har/.yaml/.yml`. The
  format is auto-detected and becomes a new collection (with nested folders).
  Postman and HAR are parsed client-side; the daemon reads OpenAPI
  (`POST …/import-openapi`), follows shared schemas and parameters (`$ref`),
  converts Swagger 2 and gives bodies an example:
  - **Postman v2.1** (`info` + `item[]`)
  - **OpenAPI 3 / Swagger** (`openapi`/`swagger`), in JSON or YAML
  - **HAR** (`log.entries`)
  Text that is neither JSON nor YAML is refused as "File is not valid JSON or
  YAML"; any other document throws "Unrecognized format".
- **Export as OpenAPI** — in a collection's row menu. Calls
  `GET …/collections/{id}/openapi` and saves the returned OpenAPI 3 JSON as
  `<name>.openapi.json`. A collection read from a repository exports its whole
  stored document, with your edits in it.
- **Sync with Git…** (the page's ⋯, Editor only) — pull/push Postman collection
  files to/from a git repo connected to the workspace. The sheet states which
  repository and branch the commit goes to and that secrets export as `***`:
  - **Pull** imports every recognized collection file (stored under
    `collections/`) via `POST /repos/{id}/api-collections/pull`. A failed pull
    keeps the sheet open with Retry; only a successful pull closes it.
  - **Commit & Push** exports each *root* collection to a
    `<name>.postman_collection.json` file and commits via
    `POST /repos/{id}/api-collections/push` (optional target branch → open a PR
    from the Git tab afterwards).

### API from a repository

Reads the code of a repository and makes one collection with folders,
parameters, logins, example bodies, an environment and a full OpenAPI document.
Start it from **Import… → Repository**, **Collections actions → Add a
repository…** or the empty start page. No request is sent while it is read,
built or updated.

1. **Pick** a repository Otto knows, or a folder on the computer Otto runs on.
   A repository needs access to its workspace and Git; any other folder needs
   the right to run agents. A home folder or a place that keeps secrets is
   refused.
2. **Read.** Otto starts from the repository's own OpenAPI file if there is one,
   and reads routes, bodies, responses and logins from the code. Well-known
   frameworks in Go, Java, Kotlin, JavaScript, TypeScript, Python, C#, PHP, Ruby,
   Rust, C++, Swift, Dart and Zig are read. If a Vault you can read holds
   `<repo>/api-openapi.yaml`, it fills gaps and the review says so. You can close
   the dialog: the reading goes on in the daemon and a toast says when it is
   done. It shows how many of the files are read. **Stop reading** stops it at
   once. A daemon restart forgets a reading. The reading runs in a process of its
   own with limits on time and memory: if a repository makes it crash or hang,
   that reading fails with the reason, and Otto, your sessions and the collection
   you already have are not affected.
3. **Review.** Every route with the file and line it was read from (a click opens
   the IDE there), what came from the spec, the code or the documentation, and
   what **Needs a look**. That includes routes the documentation has and the code
   does not; they are not added to the collection. Reading code is never
   complete: the review and the collection say so, with the number of places that
   need a look, and name what is known to be missing, such as a library that is not
   on this computer. Nothing is saved yet.
4. **Create collection.** Addresses are `{{<repo>_url}}/…` and logins are
   variables of the environment you name or pick. Secret variables are added by
   name only; you type the value in the environment. Example values that look
   like secrets are left out. If saving fails, nothing is left behind. A new
   environment becomes the active one when none was chosen; Otto never switches
   away from one you picked.

The collection shows a branch icon. **Compare with the code** in its row menu
(or `#/api/repo/<collectionId>`) opens its page:

- how many requests are checked against the code, whether the spec is valid and
  its examples fit, and which variables still need a value;
- a switch **Needs a look**, **Changed** and **All**; **OpenAPI file** to view, copy
  or save the document;
- **Update from repo** reads the folder again and lists what would change before
  it does anything. Only generated parts follow the code: what you edited stays,
  a route that left the code is flagged, and no request is ever deleted. Untick a
  line to leave it for next time. All ticked lines are saved together or not at
  all: if somebody saves one of the requests meanwhile, Otto says so and you
  apply again;
- **Fill gaps…** (only when something is unknown) starts one agent session that
  looks for it. Off until you start it. Its proposals are a draft, each checked
  against the types in the code, and stay marked after you accept them. What you
  accept is saved together or not at all;
- **Try…** sends the collection's GET requests to an environment you pick. It
  names the environment and host and asks first. It never leaves that address: a
  redirect is shown (*redirects to login.example.com, not followed*), even when
  the request itself follows redirects. An environment or host that looks like
  production is refused, and so is one that sends through a Kubernetes cluster.
  When neither the name nor the host says it is something else (staging, dev,
  test, local…), Otto says it can't tell whether this is production and needs
  one more tick from you.

---

## 4. The request builder (all fields)

`RequestBuilder.svelte`. Shared by the full page and the compact panel.

On the full page, the method, URL and **Send** span the request and response
panes. The request stays editable while you inspect the last response.
Use **⌘Enter** or **Ctrl+Enter** to send. On a phone, **Response** jumps to
the result and **Edit request** returns to the fields. **Requests** takes
you back to your saved requests.

### Request actions

`RequestActions.svelte`, at the end of the tab strip (in the compact panel, in
the name row):

- **Where it is saved** — `Payments API / Customers`, *Ungrouped*, or *Not
  saved*. The tab itself carries the name and the unsaved dot.
- **Save** (`⌘S`) — see [Saving a request](#saving-a-request).
- **⋯** — Rename…, Duplicate (`⌘D` on this page), Save as a copy…, Move to…,
  Copy as curl, Generate code…, Import from curl…, Variables used, Session
  variables…, Cookie jar…, Delete request….

### Transport kind

A selector chooses the transport: **HTTP · SSE · WebSocket · gRPC · Message**. The tab
strip and URL bar change with it:

| Kind | Method shown | Tabs available | How it runs |
|---|---|---|---|
| **HTTP** | yes | Params, Headers, Body, Auth, Scripts, Docs, Settings | `POST …/execute` |
| **SSE** | yes | (same as HTTP) | Streaming relay over `ws://…/ws/api-client/stream` |
| **WebSocket** | no | Params, Headers, Auth, Settings | Streaming relay (same socket) |
| **gRPC** | no | Message, Metadata, Settings (Send through only) | `POST …/grpc/invoke` |
| **Message** | the broker | Message, Headers / Attributes / Properties, Options (not for Kafka), Docs | `POST …/messages/send`, see [Messages](#messages) |

Tabs show what they hold (`Params 2`, `Body JSON`, `Auth Bearer`) and open
with a one-line explanation of what the tab does. ←/→ move between them.

### URL bar

- **Method** — `GET, POST, PUT, PATCH, DELETE, HEAD, OPTIONS` (HTTP/SSE only).
- **URL** — `{{var}}` tokens are coloured in place: green when the variable has
  a value, amber when it doesn't. Hovering one shows the value and where it
  comes from (*secret* values are never shown). Placeholder hints differ by
  kind (`https://…`, `wss://…`, `https://grpc…:443`).
- **Missing value** — while a `{{variable}}` the request uses (URL, params,
  headers, body, auth) has no value, one line under the URL names it with a
  field and **Set**. The value goes into the active environment, or into this
  session when there is none or you can't edit it. A request with a missing
  variable is sent literally; a message with one isn't sent, and shows the same
  line above its parts.
- **⋯ → Variables used** lists every variable with what it resolves to, in the
  daemon's order: *generated* (built-ins), a session value, the active
  environment's value, *secret* (Keychain, never shown), or *not set*. Each
  opens its own menu: copy the value, set or clear a session override, edit it
  in the environment.
  - **Paste a `curl …` command into the URL field** and it is imported
    automatically (parsed by the daemon). Besides `-X/-H/-d/-u/-G`, the parser
    understands attached forms (`-XPOST`, `-HAccept:…`), `-F`/`--form`
    (→ a multipart body; `name=@file` becomes a file row you re-pick),
    `--json`, `--data-urlencode` (encoded like curl), `-A`/`-e`/`-b name=v`
    (User-Agent/Referer/Cookie), `-I` (HEAD) and `--oauth2-bearer`; flags it
    doesn't model (`--cacert`, `--resolve`, `-c`, …) are skipped with their
    value, so they're never mistaken for the URL.
  - **Enter** in the URL field runs the current request action. **⌘↵** runs
    the same action and **⌘S** saves while focus is
    anywhere on the API page (or nothing is focused) — the right-panel builder
    answers them only while focus is inside the panel, so ⌘S in a note or ⌘↵
    in a dialog elsewhere never saves or sends the API request.
- **Send** (label is `Send` / `Connect`/`Disconnect` / `Invoke` per kind).
- **Stop** cancels the current HTTP or gRPC request in flight. For SSE or
  WebSocket, choose **Disconnect** even if the connection is still opening.

### ⋯ menu tools

- **Import from curl…** — the Import sheet's curl tab; parses via `POST /api-client/import-curl`.
- **Copy as curl** — builds a `curl` string from the current draft (client-side).
- **Generate code…** — a request snippet in **cURL, JavaScript (fetch),
  TypeScript (fetch), Python (requests), or Go (net/http)**; stored secrets
  appear as `***`.
- **Message connections…** — on a message, in place of the curl, code and
  cookie entries (see [Messages](#messages)).
- **Cookie jar…** — this workspace's cookie jar (see [§6](#6-sending--reading-responses)).
- **Session variables…** — session/runtime variables editor (see [§5](#5-environments--variables)).
- The **private addresses** workspace toggle lives in the Settings tab
  (*Workspace* section), and the blocked-address error offers it too.

### Tabs

**Params** — query-param key/value rows. Each row has an **enabled** checkbox,
key, value, and remove. Disabled or empty-key rows are dropped before sending.
In both Params and Headers, type straight into the first blank row.
It stays out of your draft until you type. Removing the last row returns
keyboard focus to the blank name field.

**Headers** — same key/value/enabled grid, with autocompletion: a datalist of
~30 common header names, and value suggestions for known headers
(`Content-Type`, `Accept`, `Accept-Encoding`, `Cache-Control`, `Authorization`,
…).

**Body** — a **Body type** picker (each type explains itself under the picker):

| Body type (stored mode) | Wire format | Notes |
|---|---|---|
| **No body** (`none`) | — | no body |
| **JSON** (`json`) | `application/json` | code editor; **Format JSON** pretty-prints by re-indenting only — numbers and strings stay byte-for-byte (`1.10`, big ids). |
| **Text / XML / HTML** (`raw`) | text | a **Format** picker: **Plain text / JavaScript / HTML / XML** — drives the editor language and the auto Content-Type. |
| **Form (URL-encoded)** (`form`) | `application/x-www-form-urlencoded` | key/value rows encoded as `k=v&…`. |
| **Multipart form (files)** (`multipart`) | `multipart/form-data` | key/value rows; each row can be **Text** or **File**. Files are read to base64 in the browser and reassembled server-side; the daemon sets the boundary. |
| **GraphQL** (`graphql`) | `application/json` | a Query editor + a separate **Variables (JSON)** editor; **Load schema from server** lists types/fields. The query + variables are wrapped into `{ "query", "variables" }` at send time. |

A single-file binary body is not supported (the old disabled *binary* radio
is gone). The Content-Type header is auto-managed: choosing a body type sets
the implied Content-Type, and only overwrites a value you didn't hand-type.

**Auth** — a **Type** picker with a one-line explanation, and a note that
tokens and passwords move to the Keychain on save:

| Type | Fields | Effect on the wire |
|---|---|---|
| **No auth** | — | nothing added |
| **Bearer token** | Token | `Authorization: Bearer <token>` |
| **Basic auth** | Username, Password | `Authorization: Basic base64(user:pass)` |
| **API key** | Key name, Value, **Send as: a header \| a query parameter** | header or query param |
| **Signed token (JWT)** | Algorithm (HS256, HS384, HS512, RS256, ES256), Key, **Key is used as** (text, the base64 text of the key, or bytes decoded from base64; HS only), Subject, Valid for (minutes), More claims (a JSON object; a `{{variable}}` stands for one JSON value, or for text inside quotes), Header, Prefix | The daemon signs a new token for every send: `<Header>: <Prefix> <token>` (`Authorization` and `Bearer` unless you change them; an empty prefix sends the bare token). The key stays in the Keychain, and neither the key nor a token is in history, copied code or exports. |
| **OAuth 2.0** | How to sign in (in the browser / client credentials / username and password / refresh token), Token URL, Client ID/secret, Username/Password, Refresh token, Scope | **Get token** calls `POST …/oauth2/token` server-side; the returned `access_token` is stored on the draft and attached as `Authorization: <token_type> <access_token>`. |

All auth fields accept `{{var}}` substitution. The picker starts with your login
presets (see [Presets](#presets)).
**Authorization Code + PKCE** adds the browser consent flow described below; the three server-side grants remain available.

**Scripts** *(HTTP only)* — two editors, each with its own language
(JavaScript, Python, Shell, Go, Java or Rust):

- **Pre-request Script** — runs before sending; can mutate the request
  (`pm.request.method/url/body`, `pm.request.headers.add/upsert/remove/get`) and
  set variables (`pm.environment.set(...)`, `pm.variables`, `pm.globals`).
- **Post-response Script (Tests)** — runs after; reads `pm.response`
  (`.code`, `.status`, `.responseTime`, `.headers`, `.text()`, `.json()`),
  declares tests with `pm.test('name', () => pm.expect(...).toBe(...))`, and can
  set variables for chaining. Supported matchers: `toBe`, `toEqual`/`eql`,
  `toContain`, `toBeTruthy`, `toBeFalsy`, `above`, `below`.

Both have `pm.jwt.sign(claims, key, {algorithm, expiresInMinutes, keyEncoding})`
and `pm.crypto.hmacSha256(text, key, 'hex' | 'base64')`; they return a string at
once. **Insert example** starts with *Sign a token before sending*. A key that is
in the Keychain can't be read by a script: use the login type **Signed token
(JWT)** for it.

#### Languages

JavaScript runs in the app, as described above. Every other language runs as a
program on this computer, with the tool installed here:

| Language | How it reaches Otto | One call |
|---|---|---|
| Python | `from otto import pm` | `pm.request.headers.upsert("X-Id", "42")` |
| Shell (bash, or zsh with a `#!` line) | functions | `pm_header_set X-Id 42` |
| Go | `import "otto/pm"`, a `main` function | `pm.Request.Headers.Upsert("X-Id", "42")` |
| Java | class `Pm`, a class with `main` | `Pm.request.headers.upsert("X-Id", "42");` |
| Rust | `mod pm;`, a `main` function | `pm::request::headers::upsert("X-Id", "42");` |

- **Insert example** has the same five examples in every language. What a script
  prints goes to the log under **Tests**.
- A script has its standard library only; nothing is downloaded. It has no network
  and can't read your files, runs for up to 10 seconds, and ends with the send.
- **Not installed** beside a language means that its tool is missing. The line below
  the picker says what to install. Otto never takes another version silently.
- **Go, Java and Rust are compiled** when you save, and otherwise with the first
  send. Beside the language stands *Compiling…*, *Ready* or *Doesn't compile*.
  Saving always works; a send stops with the error. A send that comes while a script
  compiles waits for it. The programs are kept for the next time and count under
  **Settings → Storage → Caches**; a new version of the tool compiles them again.
- An error names the line of your own script; **Line 3** goes there.
- A **shell** script fails when its last command fails, as everywhere. Start it with
  `set -e` to stop at the first command that does. `pm_var_get`, `pm_header_get` and
  `pm_response_json` return 1 when there is nothing. The tools are those in `/usr/bin`
  and `/bin`.
- Python, Go, Java and Rust scripts can't start other programs. macOS has no rule that
  hides the command lines of your running programs from a script.
- **Which tool.** One you added in the IDE under **SDKs, toolchains & debuggers**, else
  the one your terminal finds, else one the IDE installed. At least Python 3.8, Go 1.21,
  Java 11 (a JDK) or Rust 1.65; Rust also needs Apple's command line tools.
- **The question before a new script.** A script you didn't write here (from an
  import, a repository, an agent or somebody else) is shown once before it runs.
  Otto remembers your answer for exactly that text. An automation that runs alone
  stops with that reason instead, and an agent can't answer it.
- Who may run them: people who may open a session in the workspace.
- A preset keeps its language. **Make a copy** joins two scripts only when both are
  JavaScript; empty the request's own script first otherwise.
- Git sync keeps the language. Postman runs only JavaScript, so in its place there
  is a note, and Otto says after the push which scripts that concerns.

### Presets

A **preset** is a login, a group of headers or a script saved under a name. Many
requests use the same one; change it once and all of them send the new version.

- **Save as preset…** is beside a filled-in login (Auth), your headers (Headers)
  and each script (Scripts). The request uses the preset from then on; save the
  request to keep that. The Content-Type of the body stays with the request.
- **Use a preset** adds one to another request. A request has one login preset,
  and any number of headers and script presets in the order you put them.
- **Order.** Headers presets come first, in their order, then the request's own
  headers; a later header with the same name (upper or lower case) replaces the
  earlier one. Script presets run first, each on its own, then the request's own
  script. Before sending, one that fails stops the send and is named. A login
  preset replaces the request's own login.
- **Edit** changes it for every request that uses it; the dialog lists them.
  **Make a copy** makes it the request's own: it sends the same, and later
  changes don't reach it.
- **⋯ → Presets…** lists all of them with who uses them, to edit, rename or
  delete. Deleting one that is in use names the requests and first gives each its
  own copy.
- **On a collection.** ⋯ of a collection or folder → **Use a preset…** puts one on
  every request in it, folders included, and says which requests were left as they
  were and why. A request that has another login keeps it unless you tick to
  replace it.
- **Needs a key.** An agent can make a login preset without knowing its key. Enter
  the key once, in **Presets** or where a request uses it. Until then the send
  stops with one sentence. *Agent* beside a name says that an agent made or last changed it.
- **Hosts.** The secret of a login preset goes only to hosts a person let it go to;
  a new one asks first.
- **Gone.** If a preset a request uses no longer exists, the send stops and says
  so. It is never sent without the login.
- The same presets count in every way of sending: Send, automations, agents,
  SSE and WebSocket (headers and login), gRPC and messages (headers only), copied
  code. An export has the headers and scripts written into the request, and the
  login as its type without the secret.

> **Interactive runs execute JavaScript in a dedicated client-side Worker**;
> **automation runs execute them in the daemon** (a `boa`-based engine exposing
> the same `pm` API). Interactive scripts have a 5-second elapsed deadline;
> Cancel, closing their tab, workspace changes and replacement sends terminate
> their Worker. Each script admits at most 8 MiB of input/result data and retains
> at most 1,000 log/test entries with 256 KiB of text. These are conservative
> data budgets, not an absolute JavaScript heap limit. Oversized scripted input
> is rejected before posting; unscripted requests retain their existing limits.
> The `pm` API is preserved; DOM/window globals are unavailable in Workers, and
> so are the network APIs (`fetch`, `XMLHttpRequest`, `WebSocket`,
> `EventSource`, `importScripts`, nested Workers, `navigator.sendBeacon`): a
> script calling one gets an error — requests are sent by the API client, which
> applies the private-address guard. Daemon-side scripts run in a separate
> child process with time, CPU and memory limits; if that runner is missing the
> script is refused, never run inside the daemon.
> **Daemon-side scripts never see secret values.** A Keychain-backed environment
> variable reads as its own `{{NAME}}` placeholder (saved-request execute, and
> every automation run — yours too); the daemon substitutes it when it builds
> the request, after checking the host it goes to. A script that only passes the
> placeholder through (`'Bearer ' + pm.environment.get('TOKEN')`) works as
> before. A script that *computes* with a secret — HMAC signing, base64 of
> `user:secret` — would send a wrong value, so it fails with *the pre-request
> script computes with secret 'NAME'…*: put `{{NAME}}` in the request itself
> (the interactive runner never had secret values either — they are never
> resolved in the app). To sign requests with a key in a script, keep that key
> in a plain (not Keychain-backed) environment variable.
> Failed/canceled scripts do not publish partial variables, and a failed
> pre-request script does not send HTTP. Neither runtime is a security sandbox.
> Scripts
> **persist with the saved request** (in `extras.scripts`, with `pre_lang` / `post_lang` for
> other languages than JavaScript) and round-trip to Postman `prerequest`/`test`
> events on git sync.

**Docs** — free-form **Markdown** notes for the request, with a rendered
preview. Saved with the request (`extras.docs_md`) and exported as the OpenAPI
operation `description` / Postman request description.

**Settings** — per-request execution options:

- **Request timeout** (ms; blank = daemon default **60 s**).
- **Automatically follow redirects** (default on).
- **Verify TLS certificate** (default on; turning it off accepts self-signed /
  invalid certs for that request). Saved with the request
  (`extras.settings`) and honoured by automation runs.
- **Send through → SSH tunnel** (HTTP and SSE) — pick one of the workspace's `ssh`-kind
  connections to route the request through a **SOCKS5-over-SSH** proxy, so it
  egresses from the bastion's IP. Use this for upstreams that **IP-whitelist**
  callers. The picker lists your SSH connections (add bastions in the
  **Connections** section); auth reuses the system `ssh` client (ssh-agent /
  `~/.ssh/config` / the connection's identity file). The bastion tunnel is
  opened on first use and cached/reused (idle-evicted after 10 min). If the
  tunnel can't be used, the send **fails** (*Couldn't route through the SSH
  tunnel …*) — it never falls back to going out directly. Unlike the
  other Settings, this choice **is persisted on the saved request**. The SSRF
  guard still applies — the target is a public, IP-restricted host, not a
  private one only reachable through the bastion.
- **Send through → Kubernetes** (HTTP, GraphQL, SSE, WebSocket, gRPC) — see
  [Through a Kubernetes cluster](#through-a-kubernetes-cluster).

#### Through a Kubernetes cluster

**Send through → Kubernetes: port-forward** sends the request into a cluster from
the **Kubernetes** page, without exposing the service. Pick the cluster, the
namespace, the target (a service, pod, deployment or stateful set) and the port
from live, searchable lists. A URL such as
`http://orders.shop.svc.cluster.local:8080` fills in the namespace, service and
port. Until all four are chosen the page says how the request goes instead.

- **The URL stays what you typed.** Its host is still the Host header and the
  name the TLS certificate is checked for; only the connection goes to the
  forwarded port. So an ingress controller works as a target too: keep the
  public URL and forward to the controller's service.
- **A default per environment** — Environments → *Send requests through*. One
  collection then works on staging and on another cluster by switching the
  environment. The request's own choice wins, and *Directly from this Mac*
  overrides the environment for one request.
- **Access** is the Kubernetes page's: Edit access to Kubernetes, the cluster's
  policy and its namespace limits. Every send writes an audit line. This also
  holds on clusters without a policy, so somebody who may only view Kubernetes
  can't send through one.
- **Production clusters** ask you to type the target's name before a request that
  may change something: any method but GET, HEAD and OPTIONS (so also a GraphQL
  POST), a WebSocket and a gRPC call. An automation can't confirm this, so such a
  step fails and says so.
- **Redirects** to another scheme, host or port are not followed: they would leave
  the cluster.
- The forward is shared by all requests to the same target, closes after 10 idle
  minutes and opens again when its pod is replaced.
- History shows *through staging · service/orders:8080 in shop*, and OpenAPI and
  Postman exports carry the same note. A copied cURL command or generated code
  can't carry the route; the page says so.

### Messages

A message is a request that goes to a broker: **Kafka**, **SQS**, **RabbitMQ** or
**ActiveMQ** (Classic and Artemis). Start one from the method menu → **Message**,
the empty start page, or ⌘K **New message**. It is saved in a collection and has
tabs, variables, history, versions, drafts, search, duplicate and export like any
request. An OpenAPI export leaves messages out; the Postman export
keeps them. Reading messages is not part of it; use the Message Brokers and AWS
pages for that.

**Where it goes.** The request bar holds the broker, the connection and the
destination. Kafka topics and SQS queues come from live lists. RabbitMQ and
ActiveMQ give no list over the protocols used here: type the name, or pick one
that a saved message on that connection already uses.

| Broker | Destination | What it has of its own |
|---|---|---|
| Kafka | topic | key, partition (empty: from the key), headers |
| SQS | queue URL, region under **Options** | group and deduplication ID (FIFO), delay up to 900 s, attributes as String, Number or Binary |
| RabbitMQ | exchange and routing key, or an empty exchange and a queue | persistent, **Must reach a queue** (mandatory), content type, expiry, priority, message and correlation ID, reply to, type |
| ActiveMQ | queue or topic | TextMessage or BytesMessage, persistent, priority 0–9, time to live, correlation ID, reply to, JMS type |

The body is JSON, text or base64 (sent as bytes; not for SQS). **Copies** sends
1 to 100, one after the other; `{{$index}}` is the number of the copy, from 1. A
message with a variable that has no value isn't sent.

**Connections.** ⌘K **Message connections…**, or the connection button. Kafka
uses the clusters of **Message Brokers** and SQS the accounts of **AWS**; they are
listed there and edited on their own pages. RabbitMQ and ActiveMQ connections are
kept here, as many as you like: name, environment, hosts (tried in order), port,
virtual host, user, password, TLS with a CA and a client certificate, and the way
to the broker (directly, an SSH tunnel, or a Kubernetes port-forward). ActiveMQ is
reached over **STOMP** (61613, with TLS 61614), so that port must be on. The
password and the client key go to the Keychain; changing the address asks for the
password again. **Test** connects and signs in, and sends nothing. A saved-state
archive carries these connections without their secrets, so a restored one asks for
its password.

**What comes back.** One line per copy with what the broker confirmed: partition
and offset (Kafka), message ID (SQS), publisher confirm (RabbitMQ) or receipt
(ActiveMQ), and the time.

- *Returned*: RabbitMQ has no queue for it. That is an error, not a success.
- *Refused*: the broker said no, with its reason.
- *Unknown*: the connection broke, or no clear answer came, after the message was
  handed over. Otto never sends it again by itself; look at the consumer before
  you do. For Kafka the client library's own resending is off too, unlike a
  produce on the Message Brokers page, and the answer has 30 seconds.
- *Not sent*: nothing left this Mac.

Sending stops at the first copy that isn't confirmed.

**Before it leaves.** A production connection, and a read-only Kafka cluster, ask
before every send and name the connection, the destination and the count. A
Keychain variable going to a connection that no saved message uses yet asks too.
The access rules of Message Brokers and AWS apply. In an automation a message is a
step like a request; a run that would deliver to production asks once, before the
first step.

### gRPC panel

For gRPC, choose **Upload .proto…** (parsed via `…/grpc/describe`) or
**Load from server** (server reflection via `…/grpc/reflect`, no file
needed). Pick a method from the grouped dropdown. The **Message** tab holds the
JSON request, **Metadata** holds headers. **Invoke** calls `…/grpc/invoke`.

---

### Browser OAuth and saved gRPC

Choose **Authorization Code + PKCE (browser)** under Authorization, enter the authorization URL, token URL and client ID, and register the displayed callback with the provider. **Get token** saves the request, opens the system browser, exchanges the returned code using S256 PKCE, and stores access/refresh tokens in Keychain. The callback runs on the daemon host; the browser must reach that host's loopback address. Flows expire after ten minutes and each state can be used once. Public provider URLs require HTTPS; loopback development endpoints may use HTTP when local access is enabled. Changing request authorization while the browser is open rejects completion rather than replacing newer credentials. A pending flow is not resumed after quitting the application or daemon.

Saved gRPC requests retain `.proto` text and the selected method in `extras.grpc`. Reload and Invoke use those fields. **Re-read .proto** rebuilds the method chooser when needed. Saved extras are limited to 256 KiB. Clearing scripts/settings/docs saves an explicit `{v:1}` so old extras are removed.

## 5. Environments & variables

`EnvironmentsView.svelte` (main area; `EnvSelector.svelte` in the compact
panel). Environments are named bags of string key/value variables, listed from
every reachable workspace. Exactly one can be **active** at a time, app-wide.

- **Find an environment** by its name or a variable name in the environment
  editor. Search excludes values. Press Enter to inspect the first match.
  Opening an environment for editing leaves your active environment in place.
- **Switch** — the **Environment ▾** menu beside the page title or **Make
  active** in the editor (`POST …/environments/{id}/activate`).
- **New environment** / **⋯ → Rename…, Delete…** — Editor only, and a
  person's credential only: an environment's variables decide where its bound
  secrets may go, so an agent session's token gets 403 on create / edit /
  delete (it may still switch the active one). Delete says how many Keychain
  secrets go with it.
- **Variables table** — Name · Value · Secret, one row per variable; typing
  into the trailing blank row adds another. **Save changes** is enabled once
  something changed; switching environments with unsaved edits asks first.
- **Secret** (lock toggle) — the value moves to the Keychain on save and renders
  masked afterwards; making a stored secret plain asks first (the stored value
  is deleted unless retyped).
- **Send requests through** — a Kubernetes route every request of the environment
  takes unless it has its own (see
  [Through a Kubernetes cluster](#through-a-kubernetes-cluster)).
- **Sign-in** — for services behind Cloudflare Access: the session of one of your
  [sign-ins](./sign-ins.md) goes with a request you send yourself, to the
  sign-in's own host only. Agents, automation runs, streams and requests through
  SSH or a cluster never get it. Shown when the environment sends directly.
- **⋯ → Secure plaintext secrets…** — the one-pass Keychain sweep (see
  [§11](#11-security)), with a confirmation that says what moves.

### Substitution (`{{var}}`)

`{{name}}` placeholders are resolved **on the daemon at send time** in the URL,
query values, header values, body, and auth fields. Resolution order:

1. **Dynamic built-ins** (always win): `{{$guid}}`/`{{$randomUUID}}`,
   `{{$timestamp}}` (unix seconds), `{{$isoTimestamp}}`, `{{$randomInt}}`
   (0–999).
2. **Runtime/session variables** (the "Vars" panel; also written by scripts and
   automation extractions) — sent as `vars` overrides and layered **on top of**
   the environment.
3. **Active (or explicitly selected) environment** variables.
4. Unknown placeholders are **left intact** (e.g. `{{missing}}` stays literally).

Runtime variables are an in-memory map in the UI store; scripts read/write
them via `pm.*`, and automation **extracts** write into the run's chained map.

---

## 6. Sending & reading responses

`ResponseViewer.svelte`. On **Send**, the draft is POSTed to `…/execute`; the
daemon substitutes variables, applies auth, sends via the shared `reqwest`
client, records a history entry, and returns the response.

### Response header

- **Status** — toned by class (2xx success / 3xx info / 4xx warning / 5xx
  danger) with the status text; the tooltip names the class in words.
- **Time** and **size** (`142 ms, 180 B`). The **Content-Type** is the last line
  of the body's view menu.
- **Copy** — the body as shown (pretty, raw or filtered).
- **⋯** — **Pin as baseline** (compare later responses in the Diff tab), **Add
  to Docs as example** (appends the status and body to the
  request's Docs; kept once the request is saved), **Download response…** (the
  original bytes when available, with a suggested name from `Content-Disposition`
  or `response.<ext>`), **Send to an agent…** (the context-packet dialog).
  On macOS, use the [Save sheet](./multi-window.md#saving-an-export) to
  choose the destination for a response or an OpenAPI collection export.
- **Before the first send** the pane says how to send (`⌘↵`) and what you'll see.
- **When a send fails** the pane shows the failure in place of the old
  response: what happened, the daemon's message, and a next step — a blocked
  private address offers *Allow private addresses…* (workspace admin, with a
  confirmation), a timeout links to the Settings tab.

### Body tab

- **Pretty ▾** — one menu for **Pretty · Raw · Tree · Preview** and **Wrap
  lines**. JSON is pretty-printed (memoized,
  size-gated: bodies over **256 KB** are shown raw to avoid blocking the UI)
  by re-indenting the text, so numbers read exactly as sent
  (`12345678901234567890`, `1.10`); Tree and a JSONPath result parse it, so
  there an integer beyond 2⁵³ is rounded.
  **Tree** is a collapsible JSON tree (first two levels open) with **Find a
  key or value** — matches are highlighted and their parents opened;
  right-click a node to copy its JSONPath or value. **Preview** renders HTML in
  a sandboxed frame (no scripts) and shows images.
- **Encoding** — a `gzip`, `br` or `deflate` response is decompressed (the
  request offers them in `Accept-Encoding` unless you set that header), and
  text is decoded in the `charset` its `Content-Type` names (ISO-8859-1,
  Shift_JIS…), else as UTF-8.
- **Search** — the magnifier beside the view menu opens the search field;
  Escape closes and clears it. In Pretty view, a `$.a.b[0].c`-style filter narrows the
  view (debounced).
- **Truncation** — text display is capped at **512 KB**; a notice says "Showing
  the first 512 KB… Download the response from ⋯ to get all of it."
- **Too large** — bodies over **25 MB** are not inlined at all; a panel explains
  this (re-run against a smaller payload to inspect inline).
- **Binary** — a body that isn't text (a PDF, zip, protobuf, an
  octet-stream of non-text bytes — judged by its content type and, for
  non-text types, by how much of it decodes to garbage) or an image too large
  to preview shows a *Binary response* notice with its type and size and a
  **Download** button, instead of a screen of mojibake.

### Other tabs

- **Headers** — full response header table (with a count on the tab).
- **Cookies** — present when the response set cookies: name, value and
  attributes parsed from `Set-Cookie`. An open **Cookie jar…** dialog follows
  the jar: it reads it again after a send or a clear, from any window.
- **Timeline** — per-phase steps: Request → Sent → Waiting (TTFB, incl. connect +
  TLS) → Redirected (if any) → Downloaded → Completed, each with timings.
- **Tests** — for HTTP requests. When a post-response script ran: per-test *Passed* /
  *Failed* with a `passed/total` count, plus a **Console** of `console.*` +
  `[pre]`/`[test]` logs.
- **Diff** — this response against the pinned one, or against the previous
  send. Nothing to compare yet: the tab offers to pin this response.

### Streaming (SSE / WebSocket)

Choose **Connect** in an SSE or WebSocket tab. Switching request tabs leaves
the stream running. Return to that tab to read its own console. SSE shows named
events. WebSocket labels messages **Sent** or **Received**. Once connected, use
**Message to send** and **Send message**. Scroll up to pause automatic scrolling
and choose **Jump to latest** to resume it. **Clear** empties this tab's log
without disconnecting.

To reconnect, choose **Disconnect** if the stream is still active. After
**Disconnected** or **Connection error**, check the URL and environment, then
choose **Connect**. A new connection starts a fresh console. Closing a tab ends
its stream. Switching workspaces closes all streams. Up to four request tabs
can be connecting or connected at once. Opening a fifth stream disconnects
the oldest and leaves an explanation in its log.

The daemon bridges to the
upstream over `ws://…/ws/api-client/stream` (so secrets stay server-side and CORS
is bypassed).

The relay requires workspace Editor and API Client Edit access. SSE shares HTTP query, environment/runtime variable, Keychain auth, body, timeout, redirect, TLS and SSH preparation. Governed SSH profiles require shell authorization. WebSocket supports GET, query, headers, auth and connection timeout; it rejects request bodies, SSH and disabling TLS verification. It does not follow redirects. Scripts are HTTP-only and the builder displays this limit for streaming requests.

The store keeps at most 1000 messages / 4 MiB of text; each displayed message is capped at 64 KiB and the console renders the last 500. A counter reports discarded messages. The daemon caps SSE buffered events and WebSocket frames/messages at 1 MiB. Switching workspace disconnects and clears the old stream. HTTP downloads stop reading after the 25 MiB inline cap; `size_bytes` is a lower bound when `too_large` is true.

---

## 7. History

`HistoryList.svelte`. Every executed HTTP request (success *or* failure) is
recorded per-workspace.

- Search by method, URL or status. The result filter narrows loaded rows to
  **Failed** (no response or status 400 and above) or **2xx success**.
  Combine either with **Agent runs only**. Enter opens the first result
  without sending. Escape resets the filters. Collections and History keep
  their own filters in memory when you switch views.
- Rows show the method and path, then the host, a status chip (*No response*
  for network failures) and a relative time (absolute time in the tooltip);
  the list is virtualized.
- **Click a row** to open its request snapshot in a tab — it is not re-sent
  (`loadHistoryIntoDraft`). The snapshot captures method/url/headers/query/
  body_mode/body/auth as executed. The response pane shows the **stored
  response** (status, headers, body, timing) under a *From history · <time> ·
  Send to run it again* banner — history keeps the first 64 KB of a body, and
  the banner says so when it was cut. The stored request snapshot is capped the
  same way (64 KB of `body`, `request_truncated: true`), and multipart file
  parts keep only their filename and size, not the file bytes.
- **⋯ → Retention…** opens a sheet (keep the newest N / delete after D days; 0 =
  no limit — the default; Otto never deletes history until you pick a limit);
  the current policy appears at the bottom of History. The trim runs in the background
  at most every 30 s per workspace, so it never slows a Send. **⋯ → Clear
  history…** empties the workspace's history (`DELETE …/history`, Editor).
- Until the first load answers the list says *Loading history…*; a failed load
  with nothing on screen shows the error inline with **Retry** (a failed
  refresh over existing rows is a toast and keeps the rows).
- History is bounded server-side: default **100**, max **500** entries returned.
- **Storage gauge.** `GET …/storage` reports how much history and automation
  run reports hold (rows and stored bytes, cached 60 s, or 10 s after a send
  is recorded); the list's status line shows the history size and follows new
  rows about 11 s after a burst of sends while History is on screen. Past 5,000 requests, 50 MB, or 200 runs of one
  automation — with no limit set for that part — an inline notice offers
  **Keep 1,000 / Keep 5,000 / Keep 30 days / Custom…** (Editors; dismissible
  per workspace). Retention is still opt-in: a preset is applied only after a
  confirmation that says what is deleted and that it applies to everyone in
  the workspace. It writes the same settings as the Retention sheet
  (`history_max_rows` / `history_max_days`, and `automation_runs_keep` = 200
  when no run limit is set) and `POST …/storage/prune` applies it at once
  rather than on the next Send or run. The Retention sheet also sets the runs
  kept per automation and shows the current sizes.
- Saved requests, collections, environments and automations changed anywhere
  (another window, an agent's `otto.api_upsert_request`) push an
  `api_client_changed` WebSocket event. The loaded workspace patches the one
  request (`GET …/requests/{id}`) or reloads that list, coalesced over 300 ms;
  another workspace's 60 s reuse window is expired instead. After the event
  connection was down, all four lists and the open history are read again.
- Agent executions carry `request.source = {kind:"agent", session_id}` and show an
  *Agent* chip. Use the **Agent runs only** filter to show only those rows.
- New rows refresh live through the workspace-scoped `api_history_appended`
  WebSocket event — including each automation-run step — no page reload is
  needed.
- The history API also accepts `q`, `status`, `request_id`, and
  `source=agent|human` filters, and a single row can be fetched by id.

The compact panel also surfaces the last 15 history entries in its "Load…"
dropdown.

---

## 8. Automations

`AutomationsView.svelte`. An automation is an **ordered list of steps**; each step
runs one **saved request** and can assert on its response and extract values into
variables for later steps (request chaining).

### Authoring

- The left pane lists automations (with step counts) and **New automation**;
  selecting one opens `AutomationEditor.svelte` in the main area as a working
  copy (edits aren't live until **Save**; the title shows *edited*). **⋯ →
  Rename… / Delete…** — Editor only.
- **Add step** — appends a step bound to a saved request (you must have at least
  one saved request), pre-filled with the check *Status code is less than 400*.
  Reorder with ↑/↓; remove with the trash icon.
- **Check that** (assertions) — each is `kind` + `op` + `value` (+ a `path` for
  `json_path`), shown in words:
  - **kind**: *Status code* (`status`), *JSON value at* (`json_path`),
    *Response header* (`header`, `path` = the header name, case-insensitive),
    *Response body text* (`body_text`), *Response time (ms)* (`duration_ms`)
  - **op**: *equals*, *does not equal*, *contains*, *is less than*, *is greater
    than*, *is at most*, *is at least*, *exists*, *does not exist*, *matches
    regex* (`eq`, `ne`, `contains`, `lt`, `gt`, `lte`, `gte`, `exists`,
    `not_exists`, `matches` — the regex is capped at 1000 characters)
  - A **missing** target (absent JSON field or header, no response) fails
    every op except *does not exist* — `ne` on a missing field no longer
    passes silently.
  - With **no checks**, the step passes on any successful (2xx) response.
- **Save for later steps** (extracts) — *Take `$.path` as `{{name}}`*: pull a
  value from the response body (or `header:Name`, or `status`) into a `{{var}}`
  available to subsequent steps. A value that isn't there **fails the step**
  with a report line (*Save {{token}} from $.data.token: not found*).
  (Incomplete rows — missing path or name — are dropped on save.)
- After **Run**, the page scrolls to the report; a *Last run passed / failed ·
  n/m* chip next to Run jumps back to it.

### Running

**Run** (saves first if dirty) starts `POST …/automations/{id}/runs`, then follows the saved report: each completed step pushes an `api_run_progress` WebSocket event and the view fetches just the new steps (`?after=N`) — at most one fetch per 250 ms however fast the steps come, a final event that lands while a fetch is in flight is kept (not lost), and a finished run skips the wait; a 2 s poll is only the fallback. Each step is stored as its own row (migration 0166), so a 1000-step run writes each result once instead of re-saving the whole report after every step. The daemon:

- Seeds variables from the explicitly selected environment (or the active environment at start).
- Pins the saved request definitions and runs steps in order through the shared HTTP send path. **Stop at the first failed step** is optional; otherwise all steps run. Errors are retained in the report.
- Refuses to send a step whose URL, enabled query/headers, body or auth still
  contains a `{{var}}` nothing defines — the step fails with *Not sent: no
  value for {{token}}* instead of sending the literal placeholder.
- Evaluates assertions against status / duration / headers / the body, then
  applies extractions into the chained map for later steps.
- Returns a report: an overall pass/fail banner (`passed = every step ok`),
  plus per-step status, duration, error, and per-assertion `✓/✕`. Each line
  carries the actual value (*Status code is less than 400: got 500*, *$.data.id
  equals 7: field missing*).

Extracted variables are local to the run; saved environment values are not modified.

> Automations replay the request's **stored** fields — including its persisted
> **Scripts** (pre/post run server-side; `pm.test` results appear alongside the
> step's assertions and affect its pass/fail), **Settings** and **GraphQL
> variables**. Runs accept an explicit environment id or use the active environment at start. Messages run as steps too: the status is 200 when every copy was confirmed, else 502, and checks read the result as JSON (`$.confirmed`, `$.deliveries[0].offset`). SSE, WebSocket and gRPC are not runnable in automations.

Use **Run once per data row (advanced)** to provide an array of objects. Each row overlays the selected environment independently; extracted variables chain only within that row. Dataset values stay in memory. Runs accept at most 1 MiB of dataset JSON and 1000 total step executions.

**Run history** lists the latest 50 reports as summaries (status, step count) with **Load older runs** pagination; selecting one loads the full report with request versions at start, row indices, status, assertions and errors. Each completed step also gets a correlated request-history row. Completed results are saved before the next request starts. **Cancel run** stops waiting on the active request and skips remaining work; a request already sent may have reached its server. After daemon restart unfinished runs become `interrupted`, retain completed steps, and are never automatically replayed. Cancellation and restarting are separate actions.

The list follows runs started anywhere (another window, an agent, a workflow), including their step counts, at most about once a second; pages loaded with **Load older runs** stay. An automation saved elsewhere replaces the open one when it has no edits here; with edits, yours stay and a notice offers the saved version.

Run reports are kept indefinitely by default. A workspace can opt in to
retention with `settings.api_client.automation_runs_keep` (keep the newest N
finished runs per automation, pruned when a run ends; a running run is never
pruned).

---

## 9. API / contract reference

Authoritative contract: `docs/contracts/api.md` (the "API client (Postman)"
section). All workspace-scoped routes are under
`/api/v1/workspaces/{wid}/api-client/…`. **Reads require workspace Viewer;
mutations and execution require Editor.** Cross-workspace IDs 404
(`ensure_in_workspace`).

| Method & path | Role | Request → Response |
|---|---|---|
| `GET /collections` | Viewer | → `Collection[]` |
| `POST /collections` | Editor | `UpsertApiCollectionReq` → `Collection` |
| `PATCH /collections/{id}` | Editor | `UpsertApiCollectionReq` → `Collection` |
| `DELETE /collections/{id}` | Editor | → 204 (orphans its requests) |
| `GET /collections/{id}/openapi` | Viewer | → OpenAPI 3 JSON |
| `POST /import-openapi` | Editor | `{text}` → a draft collection; saves nothing |
| `GET·POST /repo/jobs`, `GET·DELETE /repo/jobs/{id}` | Viewer / Editor to start | readings of repositories (your own) |
| `POST /repo/jobs/{id}/apply` | Editor, person only | makes or updates the collection |
| `GET /repo/collections`, `GET /collections/{id}/repo` | Viewer | → `RepoLink[]`, `RepoCollection` |
| `POST·DELETE /collections/{id}/repo/gaps`, `POST …/gaps/accept` | Editor, person only | the “Fill gaps” agent and its draft |
| `GET·POST /collections/{id}/repo/try` | Editor (send: person only) | the plan, then GET requests only |
| `GET /overview` (`?q&collection_id&kind=all\|requests\|environments\|automations`) | Viewer | → `ApiOverview {collections, requests, environments, automations}`; request metadata and masked environment variables only |
| `GET /requests` (`?collection_id`) | Viewer | → `Request[]` |
| `GET /requests/summaries` (`?collection_id`) | Viewer | → `ApiOverviewRequest[]` — id, name, method, url, collection, auth type, SSH flag, agent stamp, updated_at; no body/headers/scripts/docs |
| `POST /requests` | Editor | `UpsertApiRequestReq` → `Request` |
| `GET /requests/{id}` (`?shape=agent`) | Viewer | → `Request`; agent shape redacts auth and sensitive header/query values and caps the body at 64 KiB |
| `PATCH /requests/{id}` | Editor | `UpsertApiRequestReq` → `Request` |
| `DELETE /requests/{id}` | Editor | → 204 |
| `GET /environments` | Viewer | → `Environment[]` |
| `POST /environments` | Editor, person only | `UpsertApiEnvironmentReq` → `Environment` |
| `PATCH /environments/{id}` | Editor, person only | `UpsertApiEnvironmentReq` → `Environment` |
| `DELETE /environments/{id}` | Editor, person only | → 204 |
| `POST /environments/{id}/activate` | Editor | → `Environment` (sets active) |
| `GET /history` (`?limit&q&status&request_id&source=agent\|human`) | Viewer | → filtered `ApiHistoryEntry[]` |
| `GET /history/{id}` | Viewer | → `ApiHistoryEntry` |
| `DELETE /history` | Editor | → 204 |
| `GET /storage` | Viewer | → `ApiClientStorage {history_rows, history_bytes, run_rows, step_rows, run_bytes, max_runs_per_automation}` (cached 60 s, 10 s after a history write) |
| `POST /storage/prune` | Editor | → `ApiClientStorage`; applies the configured (opt-in) retention now |
| `POST /execute` | Editor | `ExecuteApiReq` → `ApiResponse` |
| `POST /requests/{id}/execute` | Editor | `{environment_id?, vars?, timeout_ms?, confirm?, confirm_new_host?, shape?, decode_jwt?}` → `{history_id, request_id, name, response, resolved, jwt_claims?, warnings, script_tests}`; nested `{{` vars → 400, unsafe method/new host without its confirm flag → 409, send failure → 502 |
| `GET·POST /message-connections`, `PATCH·DELETE /message-connections/{id}`, `POST …/{id}/duplicate`, `POST …/test` | Viewer / Editor, person only to change | the brokers messages go to |
| `GET /message-destinations/{kind}/{id}` | Viewer | → topics or queues, where the broker lists them |
| `POST /messages/send` | Editor | `SendMessageReq` → `SendMessageResp`; production without `confirm` → 409, no connection → 502 |
| `POST /grpc/describe` | Editor | `{proto}` → service/method descriptors |
| `POST /grpc/invoke` | Editor | `{url, proto, method, body, headers}` → `ApiResponse` |
| `POST /grpc/reflect` | Editor | `{url, headers}` → service listing |
| `POST /oauth2/token` | Editor | `OAuth2TokenReq` → token JSON |
| `GET /cookies` | Viewer | → cookie jar |
| `DELETE /cookies` | Editor | → 204 (clears jar) |
| `GET /automations` | Viewer | → `Automation[]` |
| `POST /automations` | Editor | `UpsertApiAutomationReq` → `Automation` |
| `PATCH /automations/{id}` | Editor | `UpsertApiAutomationReq` → `Automation` |
| `DELETE /automations/{id}` | Editor | → 204 |
| `POST /automations/{id}/run` | Editor | Options → synchronous `ApiRunResult` (also durable) |
| `POST /automations/{id}/runs` | Editor | Options → `ApiAutomationRun` immediately |
| `GET /automation-runs` / `GET /automation-runs/{id}` | Editor | Saved report list / detail |
| `POST /automation-runs/{id}/cancel` | Editor | Cancel current execution |
| `POST /oauth2/authorize` / `GET /oauth2/flows/{id}` | Editor | Start browser flow / poll status |
| `POST /api-client/import-curl` *(not workspace-scoped)* | member | `{curl}` → `ParsedCurl` |
| `GET /ws/api-client/stream?workspace_id=…` *(root WS; token only via `Sec-WebSocket-Protocol: otto-bearer, <token>`, `?token=` → 401)* | Editor + API Edit | SSE/WebSocket relay |

### Persisted shapes (the server-side source of truth)

(Open tabs additionally persist **device-locally** — full drafts + active index
in localStorage under `otto_api_tabs_v1:<workspace>` — so the builder state
survives reloads without any of it entering these server shapes.)

```
ApiRequest      { id, workspace_id, collection_id?, name, method, url,
                  headers[], query[], body_mode, body, auth, ssh_connection_id?, k8s_route?,
                  position, created_at, updated_at }
UpsertApiRequestReq { collection_id?, name, method, url, headers, query,
                  body_mode, body, auth, ssh_connection_id?, k8s_route? }  // ← exactly these are saved
ApiEnvironment  { id, workspace_id, name, variables{key:value}, k8s_route?, is_active, created_at }
ApiHistoryEntry { id, workspace_id, method, url, status?, duration_ms?,
                  request(snapshot), response(snapshot), executed_at }
ApiResponse     { status, status_text, headers[], body, body_base64,
                  truncated, too_large, duration_ms, size_bytes, content_type, trace[] }
```

`body_mode` persists as one of `none | json | raw | form | graphql`
(form-data/multipart and the raw sub-types are encoded into `body`/headers).
**Scripts, Docs, GraphQL variables, Settings and the transport kind persist in
`ApiRequest.extras`** (a versioned extension object; `NULL` = never set), including gRPC `.proto` and selected method in `extras.grpc`.

---

## 10. Capabilities & limitations

### You CAN

- Send **HTTP** requests (any of GET/POST/PUT/PATCH/DELETE/HEAD/OPTIONS) to public
  hosts, with query params, headers, and JSON / raw (Text/JS/JSON/HTML/XML) /
  `x-www-form-urlencoded` / `multipart/form-data` bodies.
- **Upload files** in `multipart/form-data` (read to base64 in the browser,
  reassembled by the daemon with a guessed MIME type).
- Use **auth helpers**: Bearer, Basic, API-key (header or query), and OAuth2
  (client-credentials / password / refresh-token grants) with a server-side
  **Get token**.
- Run **GraphQL** (query + JSON variables) and **introspect** a schema.
- Open **Server-Sent Events** and **WebSocket** streams (bridged through the
  daemon), including sending WS messages live.
- Call **gRPC** **unary** and **server-streaming** methods, from an uploaded
  `.proto` or via **server reflection**.
- Deliver **messages** to Kafka, SQS, RabbitMQ and ActiveMQ and see what the broker
  confirmed (see [Messages](#messages)).
- Organize requests into nested **collections/folders**; **import** Postman v2.1 /
  OpenAPI 3 / HAR; read an **API from a repository** and keep it up to date;
  **export** a collection to OpenAPI; **sync** collections
  with git as Postman files.
- Parameterize with **environments** + `{{var}}` + dynamic `{{$guid}}` etc.;
  set **session/runtime variables** by hand or from scripts.
- Run **pre-request / post-response scripts** (Postman-ish `pm` API; JavaScript,
  Python, Shell, Go, Java, Rust) for
  request mutation, variable chaining, and tests/assertions.
- Chain saved requests into **automations** with assertions + JSONPath extraction.
- Read responses with pretty/raw view, JSONPath filtering, image preview, header
  table, a timing **trace**, and **save to disk**; review **history** and the
  per-workspace **cookie jar**; **copy as curl** or generate code in 5 languages.
- Configure **per-request timeout**, redirect-following, and TLS verification.

### You CANNOT

- **Reach internal/loopback/private hosts.** The SSRF guard blocks the request
  *before* connecting (see [§11](#11-security)). `http://localhost`, `127.0.0.1`,
  `10.x/172.16–31/192.168.x` (RFC1918), `169.254.169.254` and all link-local,
  `100.64.0.0/10` (CGNAT), `0.0.0.0`/`::`, multicast/broadcast, IPv6 ULA
  (`fc00::/7`) and `::1`, IPv4-mapped forms (`::ffff:127.0.0.1`) — **all
  rejected**, including DNS names that resolve to them and any redirect that
  bounces toward them — by default. A workspace admin can turn on **Allow
  private addresses** (request **Settings**, or the button on a blocked
  response) for local development servers; see the toggle notes under [History responsiveness and replay](#history-responsiveness-and-replay).
- **Use non-fetchable schemes.** Only `http(s)` / `ws(s)` / `grpc(s)` are
  allowed; `file:`, `data:`, etc. are rejected.
- **Send a `binary` (single-file) body** — there is no binary body mode (use
  **Multipart** with one **File** row).
- **Read messages from a broker**, or list RabbitMQ and ActiveMQ queues.
- **Call client-streaming or bidirectional gRPC** — only unary and
  server-streaming are supported.
- **Treat scripts as a sandbox** — interactive runs execute in a dedicated
  Worker (no network APIs), daemon-side runs in a resource-limited child
  process running the `boa` engine; neither is a security boundary.
- **Inspect bodies over 25 MB inline** (not loaded) or see more than the first
  512 KB of text without **⋯ → Download response…**; JSON pretty-print is
  skipped above 256 KB.
- **See more than the last 500 streamed messages** (older ones are dropped from
  the console).
- **Read a stored secret back over REST** — Keychain-backed auth members and
  secret environment values are write-only; reads return `$secret` markers or
  key names (see [§11](#11-security)).
- Requests **time out at 60 s** by default (override per request in Settings;
  `0` means the default). The timeout covers connect → last body byte for a
  normal send; for an **SSE** stream it bounds only the wait for the response
  head, so a stream stays open as long as you keep it. A timeout error names
  the limit that applied ("timed out after 5s").
- **gRPC** calls are bounded at 60 s; a server stream is cut at 60 s, 1000
  messages or 5 MB and returns what arrived, marked truncated.
- Repeated header rows (two `Accept`s) are all sent, in order.

---

## 11. Security

### SSRF guard (`otto-netguard`)

Because the daemon makes outbound requests **on the user's behalf**, every
user-supplied URL is screened by `otto-netguard` (`crates/otto-netguard/src/lib.rs`,
"audit S1") before any connection — on the HTTP execute path, the SSE/WebSocket
relay, the gRPC invoke/reflect paths, and the OAuth2 token fetch.

How it works (`check_url`):

1. Parse the URL; reject any scheme other than `http(s)/ws(s)/grpc(s)` and any
   URL without a host.
2. If the host is an IP literal, classify it directly; otherwise **resolve DNS**
   and classify **every** resolved address.
3. **Reject** if any address is loopback, RFC1918 private, link-local (incl. the
   `169.254.169.254` cloud-metadata endpoint and `fe80::/10`), CGNAT
   (`100.64.0.0/10`), unspecified (`0.0.0.0`/`::`), multicast/broadcast,
   documentation range, IPv6 ULA (`fc00::/7`), or IPv4-mapped forms of any of
   these (`::ffff:127.0.0.1`).
4. **Redirects** are capped at **10 hops** and **each hop's host is re-validated**
   with the same rules and **fails closed** (a redirect it can't validate isn't
   followed) — so an upstream `30x` can't bounce the fetch into the private
   network.

The same classifier is shared (one definition) with the Message-Brokers metrics /
schema-registry fetches, so the rules can't drift.

### Where the daemon listens

ottod binds **loopback only** (`127.0.0.1:7700`) by default. The API client is a
UI on top of it. (Note the irony made useful: the workbench's own SSRF guard means
you can't point the workbench at the daemon — or any other localhost service.)

### Secrets storage

The API client uses the macOS **Keychain** (via `otto-keychain`), like the rest
of Otto. Secret auth members — bearer tokens, basic-auth passwords, API-key
values, OAuth client secrets / refresh tokens / passwords / access tokens, the
key of a signed token — are
moved to the Keychain on save (`otto.api.request.<id>`, one blob per request;
`otto.api.saved.<id>` for a login preset, with the hosts a person let it go to) and the DB row keeps only a `{"$secret": …}` marker. Environment variables
marked **secret** (lock toggle) live in `otto.api.env.<id>`; the row's
`variables` never holds their values and GET never returns them. Markers
resolve **in-memory at execute time only** — exports (git sync, OpenAPI,
curl/code snippets) always see markers or `***`. **History snapshots redact
secret members to `***`.** Pre-existing plaintext rows migrate lazily on their
next save, or all at once via the **Secure secrets** action
(`POST …/secure-all`), which also auto-marks secret-shaped environment variable
names (token/secret/password/api-key/…). The **cookie jar is per-workspace**
(in-memory per daemon run) — cookies captured in one workspace are never
replayed for another. Response **bodies** in history may still contain
sensitive data your endpoints returned; clear history when appropriate.

- **Agent response scrubbing.** The saved-request agent route replaces every
  resolved secret found in the response body, headers, URL, or trace with `***`,
  always masks `Set-Cookie`, and returns only secret names in
  `resolved.secrets_used`. JWTs are exposed as selected decoded claims, never as
  token strings.
- **Secret host binding everywhere an agent can aim.** A stored secret (a
  `$secret` auth marker or a Keychain environment variable) only travels to the
  host it's bound to — on ad-hoc execute, streams, gRPC invoke / reflect and
  the OAuth token fetch (caller-built URLs), and also on **saved-request execute** (after `vars`
  overrides and the pre-request script) and every step of an **automation run
  an agent started**. The binding is resolved with the environment's own
  variables, so overriding `{{base_url}}` can't drag it along. A `$secret`
  marker is bound to the url **recorded in its Keychain entry**: set when a
  person sends (or saves) the request, kept when an agent edits the request's
  url, so an agent moving a credentialed request to another host can't move the
  credential with it. A secret an agent typed into its own new request is bound
  to that request's url (whoever supplies a secret decides where it goes). A secret saved before bindings were recorded is bound to
  its request's current url — unless an agent last wrote that request — and
  gets the url recorded on the first person's send. A person can confirm a new
  host (which rebinds the secret there); an agent never can (the step / call
  fails with `needs_confirm=new_host`, naming the target and the bound host).
  A `{{base_url}}` binding follows the selected environment for a person. Each
  person's send also records the host it reached next to the binding; once a
  binding has a recorded host, an **agent's** send (a session, workflow or
  automation) may take the secret only to a recorded host, or to the bound
  url's host when the url names it outright — selecting another environment no
  longer carries it there. A binding with no recorded host yet (saved before
  this release) keeps following the selected environment for agents too, until
  a person's next send records one.
- **A Keychain variable inside a login follows the variable's own rule too.** With
  `{{API_TOKEN}}` as the token of a request, the value goes only to hosts of
  requests a person saved, wherever the request itself was saved to. Another host
  asks a person once per login, or every time while an agent was the last to
  change the request; an agent is refused.
- **A login preset has a list of hosts**, not one: many requests use it. A new
  login preset has none. The first send to a host asks the person, and their yes
  adds it; an agent, a workflow or an automation can only use hosts already on the
  list. An agent may rename a login preset or give it a new key, but not change
  its other settings while it keeps a key it can't read.
- **Redirects never carry a credential to another host.** A request with an
  API-key header, or one using a Keychain environment variable (which may sit
  in any header, in the body or in the login), stops at a redirect to a different host (an
  `http`→`https` upgrade on the same host is still followed): the 3xx comes back
  as the response, and the Trace says *redirect to another host (…) not
  followed because this request carries credentials*. `Authorization` and
  cookies are already dropped on such hops.
- **Agent ad-hoc responses are scrubbed.** When an agent credential calls
  `POST …/execute`, the returned response is secret-scrubbed like history and
  carries no raw bytes (no inline base64, no `body_id` download).
- **OAuth token fetch** never follows redirects (a 307/308 would resend the
  client secret elsewhere), is bounded at 30 s, and honours the workspace's
  *allow private addresses* opt-in (a local Keycloak works once allowed).
- **Postman environments** imported from a file or the account sync keep
  `secret`-typed and credential-named variables (token/secret/password/api-key/…)
  in the Keychain — never as plain variables in the state DB.
- **Agent-authored new-host rule.** A request stamped as agent-authored cannot be
  sent to a host that has not appeared in a human-authored saved request or run
  until `confirm_new_host:true` is supplied. This is an agent-side speed bump;
  outward MCP execution is approval-gated unless the token carries an explicit
  write grant (`mcp_trust_token_write_grant`, default on).

### Roles

All workspace-scoped routes enforce workspace role: **Viewer** for reads,
**Editor** for any mutation *and for execution* (executing/streaming/invoking
counts as Editor). The Viewer/Editor split matches the contract; see
[`./daemon-http-api.md`](./daemon-http-api.md) and the RBAC docs.

---

## 12. Agents (MCP tools)

Otto exposes the saved-request workflow to its own sessions as nine inward tools,
with matching `otto.api_*` tools on the governed outward MCP server:

| Inward tool | Purpose |
|---|---|
| `otto_api_list` | Discover collections, saved requests, environments, and automations; metadata and environment values are masked. |
| `otto_api_get_request` | Read one saved request in the 64 KiB agent shape with auth and sensitive fields masked. |
| `otto_api_history` | Filter past runs (summary rows from `/history/summaries`: method, url, status, duration, source — no bodies), or fetch one whole entry with its response by history id. |
| `otto_api_execute` | Execute one saved request; unsafe methods and new hosts use explicit confirm flags. |
| `otto_api_upsert_request` | Create or update a saved request (approval-gated; refuses to move a request that carries stored credentials to another host). |
| `otto_api_run_automation` | Run a saved automation and return its step report. |
| `otto_api_list_presets` | The presets with their kind and how many requests use them; one of them whole, without its key. |
| `otto_api_save_preset` | Make a preset, or change one: what is left out keeps its value (approval-gated). |
| `otto_api_use_preset` | Put a preset on requests, or on a whole collection with its folders; says which requests were skipped and why (approval-gated). |

For example, *“call the login request against staging and show me the token
expiry”* becomes `otto_api_list {q:"login"}`, followed by `otto_api_execute`
against staging with `confirm:true` for a POST. The response exposes the expiry
as `jwt_claims.…exp_iso`, never the token. Each call appears in the session's
Activity trail; the durable History row gets an `agent` chip, participates in
the **Agent runs** filter, and arrives live through `api_history_appended`.

**Presets without handwork.** *“All requests in Orders need our internal token in
`x-internal-token`”* becomes `otto_api_save_preset` with a **Signed token (JWT)**
login and `otto_api_use_preset {preset, collection_id:"Orders"}`. The agent needs
no key: it names an environment variable (`{{JWT_KEY}}`, also one kept in the
Keychain) or leaves the key empty, and the preset then says **Needs a key** until
a person enters it. A key an agent does pass goes to the Keychain and is shown as
`•••` in the approval, the audit log and the activity list. `presets` on
`otto_api_upsert_request` sets the presets of one request. Deleting a preset stays
with the person.

Execution is saved-requests-only: agents cannot provide an ad-hoc URL, and
override values containing `{{` are rejected. Secrets resolve server-side and
are scrubbed from every result, with names only in `resolved.secrets_used`.
Confirm flags are agent-side speed bumps; `api_execute`,
`api_upsert_request`, `api_run_automation`, `api_save_preset` and
`api_use_preset` are DANGEROUS and human-approval-gated on both surfaces — the
in-session tools (`otto_api_execute`, `otto_api_upsert_request`, …) go
through the same governed invoke as the outward `otto.api_*` tools. Because a session still holds the owner's API token, the
daemon applies these protections even when the route is called with raw curl.

When an agent saves a request, it is stamped `extras.agent = {session_id, at}`.
The stamp follows the CREDENTIAL, not only the `X-Otto-Session` header: a raw
`PATCH` with a session's own API token (or an MCP token) counts as that agent,
and its save never moves where the request's stored secret may go. On `PATCH /requests/{id}`, omitted/null `auth`
keeps the stored auth row and Keychain blob, and omitted `extras` keeps the
stored extension data; an agent update therefore does not erase secrets or
scripts it did not intend to change.

---

## 13. Troubleshooting

| Symptom | Likely cause / fix |
|---|---|
| `blocked address … (SSRF guard)` / *blocked by the private-address guard* | The URL (or a DNS result, or a redirect target) is an internal/loopback/private/link-local/CGNAT address. Blocked by default; a workspace admin can use **Allow private addresses…** for local development servers. A redirect toward one comes back unfollowed with a Trace note. A message saying *always blocked* is a cloud-metadata address or Otto's own daemon port: allowing private addresses does not lift it. |
| *DNS lookup failed* / *connection refused* / *TLS certificate problem: …* | Send failures name their cause from the underlying error: the name didn't resolve, nothing listens on that host and port, or the server's certificate was rejected (with the reason — unknown authority, expired, wrong host name). |
| *this cluster login may not port-forward in …* | The kubeconfig's user lacks `create` on `pods/portforward` in that namespace. Ask for it, or pick a namespace where you have it. |
| *no ready pod behind service …* / *nothing listens on port …* | The target has no running pod, or the port is wrong or the app is still starting. Pick another port under **Send through**, or look at the pods on the Kubernetes page. |
| *needs_confirm=k8s_prod* in an automation or a script | The step would change something on a production cluster. Only a person can confirm that, from the API page. |
| *the broker closed the connection at sign-in* (ActiveMQ) | The port is not the STOMP one, or it expects TLS. Use the STOMP connector's port (61613, with TLS 61614), not 61616. |
| *It isn't known whether the message arrived* | The connection broke after the message was handed over. Check the consumer or the queue before sending again. |
| *needs_confirm=production* or a 403 for an agent's message | Only a person can confirm a message to production, from the API page. |
| `needs_confirm=new_host` naming *its bound host* | A stored secret would go to a host other than the one it is bound to (an agent may have edited the request's url). Send it yourself and confirm, or put the url back. |
| *the pre-request script computes with secret '…'* | Daemon-side scripts see `{{NAME}}` placeholders, not secret values; put `{{NAME}}` in the request itself. To sign a token with a stored key, use the login type **Signed token (JWT)**. |
| *The preset “…” needs a key* | Its login was made without the key. Enter it in **Auth** or in **⋯ → Presets…**; an agent can't do that for you. |
| `blocked url scheme: …` / `url has no host` | Only `http(s)/ws(s)/grpc(s)` with a host are allowed. No `file:`/`data:`. |
| `request timed out after 60s` | Default timeout. Raise it in **Settings → Request timeout** (ms). |
| TLS / certificate errors | Turn off **Settings → Verify TLS certificate** for that request to accept self-signed/invalid certs. gRPC has no such toggle; it trusts the macOS trust store (an internal / corporate CA you installed) plus the bundled Mozilla roots, like REST. |
| "Read-only" toast on Save/edit | You have **Viewer** access to this workspace; you need **Editor** to save, mutate, or execute. |
| Save asks *Changed elsewhere* | Another window, an agent or a script saved this request after your tab loaded it. Keep your version, load theirs, or cancel and compare first (open the request in another window). |
| Nothing loads / empty lists | No workspace is selected — the API client is workspace-scoped. |
| My Scripts / Docs / Settings vanished after loading a saved request | They persist now (in `extras`) — requests saved before this feature landed have none stored; re-save the request once to attach them. |
| Auth field shows "•••••• stored in Keychain" | The value was migrated to the macOS Keychain; it is used at execute time. Type into the field to replace it. |
| Saved request lost its body type as form-data | form-data/multipart and raw sub-types are encoded into `body`/headers; the stored `body_mode` is `none/json/raw/form/graphql` only. |
| `client-streaming gRPC methods are not supported` | Only unary and server-streaming gRPC are implemented. |
| OAuth2 "Get token" fails | Check the **Token URL** and grant; for browser authorization register the displayed loopback callback, then use Authorization Code + PKCE. Expired, declined, or changed-request flows must be restarted. |
| Streamed log seems to drop messages | The console caps at the **last 500** messages. |
| Big response shows a "too large"/"truncated" banner | >25 MB isn't inlined; text >512 KB is truncated for display — use **Save** for the full body. |
| Import says "Unrecognized format" | Only Postman v2.1 and HAR (JSON) and OpenAPI 3/Swagger (JSON or YAML) are recognized. |

---

## 14. Related docs

- [`./daemon-http-api.md`](./daemon-http-api.md) — the **ottod HTTP API** (the
  daemon's own control surface the Otto UI talks to). Distinct from this in-app
  REST workbench.
- [`./workflows.md`](./workflows.md) — the Workflows feature (a different
  automation surface from the API client's request-chaining automations).
- `docs/contracts/api.md` — **authoritative** REST/WS contract (see the "API
  client (Postman)" section). The TypeScript types in
  `ui/src/lib/api/types.ts` mirror it.
- `docs/MULTI-USER-RBAC.md` — workspace roles (Viewer/Editor/Admin) that gate
  this feature.

### Source map

| Area | File(s) |
|---|---|
| UI page / panel | `ui/src/modules/api/ApiPage.svelte`, `ApiPanel.svelte` |
| Editor / response / left pane | `ApiTabBar.svelte` (+ `RequestActions.svelte`), `EnvironmentButton.svelte`, `RequestBuilder.svelte` (+ `MissingVariable.svelte`), `ResponseViewer.svelte` (+ `ResponseBodyTools.svelte`, `JsonTree.svelte`), `CollectionsTree.svelte`, `HistoryList.svelte`, `AutomationsView.svelte` |
| Main-area editors / sheets | `EnvironmentsView.svelte`, `AutomationEditor.svelte`, `SaveRequestDialog.svelte`, `ImportDialog.svelte`, `GitSyncDialog.svelte`, `RetentionDialog.svelte` (compact panel: `EnvSelector.svelte`) |
| Plain-language helpers | `ui/src/lib/api/apiVars.ts` (variable resolution, method/status tones), `ui/src/lib/api/jsonTree.ts` |
| UI store / scripts / import / codegen | `ui/src/lib/stores/apiClient.svelte.ts` (façade over `ui/src/lib/stores/apiClient/{model,revisions,tabs.svelte,drafts.svelte,saves,execute.svelte,curl,cookies.svelte,collectionsSync,automations.svelte}.ts`), `apiStream.svelte.ts`, `ui/src/lib/api/scripts.ts`, `importers.ts`, `codegen.ts` |
| Backend (REST handlers) | `crates/otto-server/src/routes/api_client.rs` (+ `api_client/*`: handler groups and `ctx.rs`, the `ApiClientCtx` impl for the server), `grpc.rs`, `api_stream.rs`, `api_automation_runs.rs`, `api_oauth.rs` |
| API from a repository | `crates/otto-apirepo` (jobs, review, update, gaps, trying), `crates/otto-apispec` (the reader), `ui/src/modules/api/repo/` |
| REST execute engine | `crates/otto-apiclient/src/engine/` — environment + Keychain resolution (`env.rs`), secret ↔ host binding (`binding.rs`), cookie jars and clients (`client.rs`), SSH/SOCKS tunnels (`tunnel.rs`), send (`send.rs`, `auth.rs`, `multipart.rs`), history + retention (`history.rs`), ad-hoc and saved execute (`execute.rs`), automation steps (`steps.rs`); everything it needs from the daemon goes through the `ApiClientCtx` trait (`mod.rs`) |
| Request / environment secrets | `crates/otto-apiclient/src/secrets.rs` (Keychain blobs, `$secret` markers, scrubbing) |
| Scripts in other languages | `crates/otto-apiclient/src/script_run/` — run and limits (`process.rs`), what a script asks of Otto (`pm.rs`, libraries in `lib/`), layout and errors per language (`langs.rs`), tools (`tools.rs`, found by `crates/otto-ide/src/script_tools.rs`), compiled programs in `<data>/api-client-scripts` (`cache.rs`), approval (`rights.rs`, table `api_script_approvals`), routes (`http.rs`); the sandbox is `SandboxPolicy::for_script` in `otto-sandbox` |
| Engines (gRPC, automation scripts) | `crates/otto-apiclient/src/grpc.rs` (tonic/protox/prost-reflect), `crates/otto-apiclient/src/scripts.rs` (boa_engine `pm` runtime) — `routes/grpc.rs` is the thin auth wrapper |
| SSRF guard | `crates/otto-netguard/src/lib.rs` |
| Domain / contract DTOs | `crates/otto-core/src/domain.rs`, `crates/otto-core/src/api.rs`, `docs/contracts/api.md` |


### History responsiveness and replay

The sidebar and compact panel load metadata from `GET /workspaces/{wid}/api-client/history/summaries`. They fetch the retained full `ApiHistoryEntry` only when you select an execution. Loading a historical request shows progress and leaves the draft intact if the request fails, you switch tabs/workspaces, or you edit before it finishes. Loading history does not send the request automatically.

Direct sends and history append events share a150ms refresh window, one active summary request, and at most one pending follow-up per workspace. New append IDs missing from an in-flight snapshot trigger the follow-up; duplicate events already represented by that snapshot do not. Full history and MCP response contracts remain available for existing integrations.

Migration0132 adds compact metadata and performs one cold pass over existing request JSON. Invalid legacy JSON does not abort migration; original request and response bytes are preserved. SQLite triggers maintain metadata for regular writes and older archive imports. Listing summaries neither loads response bodies nor repeatedly extracts metadata from large retained request bodies.

The private-address toggle controls outbound requests from this API client. It is useful for local development servers and private-network APIs; it does not start or stop Otto’s local daemon, and it never opens cloud-metadata addresses or the daemon’s own port (7700). Private addresses remain blocked by default, and changing this workspace policy requires an admin.
