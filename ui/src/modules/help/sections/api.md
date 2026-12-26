---
id: api
title: API client
group: Infrastructure
route: api
summary: Build, send and save HTTP, SSE, WebSocket and gRPC requests and broker messages from Otto's daemon, with collections, environments, scripts and automated checks.
---
## What it's for

The API page is a Postman-style workbench inside Otto. You build a request, send it, and read the status, timing, headers and body. You can save requests into collections, keep base URLs and tokens in **environments** as `{{variables}}`, and chain saved requests into **automations** that check each response.

Requests go out from Otto's daemon, not from the web view, so browser CORS rules don't apply. Every URL passes Otto's network guard first: localhost, private networks and cloud metadata addresses are blocked unless a workspace admin allows them.

Everything is scoped to the current workspace: collections, requests, environments, history, automations and the cookie jar.

## Getting started

1. Open **API** in the sidebar (Infrastructure group).
2. A workspace with nothing in it opens on **Create your first request**. Choose one of:
   - **New request** — a blank request tab with the URL field focused.
   - **Import from curl, Postman or OpenAPI…** — see Import below.
   - **Add a repository…** — see API from a repository below.
   - **Send a message to Kafka, SQS, RabbitMQ or ActiveMQ** — see Messages below.
   - **Try an example request** — opens `GET https://httpbin.org/json`.
3. Type a URL, or paste a whole `curl …` command into the URL field (it is imported automatically).
4. Press **Send** or ⌘↵. The response appears in the pane below.
5. Press **Save** (⌘S). A new request asks for a name and where to save it: any collection or folder, **No collection**, or a new collection.
6. To use variables, open the environment button beside the page title → **New environment…**, add `base_url` and friends, then write `{{base_url}}/users` in the URL.

## Everything it can do

**Layout**
- Page header: the environment button beside the title, **New request**, and ⋯ with **Automations**, **Import…**, **Sync with Git…** and **Customize view**, which pins any of them to the toolbar.
- Left pane with three views: **Requests**, **Automations** and **History**. The choice is remembered on this device.
- Main area: request tabs, each with the editor above the response. Environments and an open automation appear as an extra tab.
- Tabs show the method, the name (or `METHOD /path`) and a dot while there are unsaved changes. Double-click a tab to rename the request. Where it is saved, **Save** and its ⋯ sit at the end of the tabs. Open tabs survive an app restart on this device.
- Drag the dividers to resize the sidebar and the editor/response split; double-click a divider to reset it.
- On a phone, the list and the editor are two screens with a back button.
- The same editor also lives in the Side panel's **API** tab (on every page except this one), sharing the same draft as the page.

**Request types**
- **HTTP** — `GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD`, `OPTIONS`. REST and GraphQL.
- **SSE** — keeps the connection open and streams server-sent events.
- **WebSocket** — a two-way connection with a message box. Supports query parameters, headers, auth and a timeout; no body, SSH tunnel, redirects or TLS skipping. It can go through a Kubernetes cluster.
- **gRPC** — unary or server-streaming calls. Upload a `.proto` file, or choose **Load from server** to use server reflection. Pick the method from the list; **Message** holds the JSON request, **Metadata** holds headers and **Settings** says how the call is sent. The button reads **Invoke**.
- **Message** — delivers to a message broker. See Messages below.

**Messages**
- Choose **Message** in the method menu, or **New message** in ⌘K. Pick the broker, a connection and the topic, queue or exchange, then write the body as JSON, text or base64. Save it like any request.
- Kafka uses the clusters of the Message Brokers page and SQS the accounts of the AWS page. RabbitMQ and ActiveMQ connections are added under **Message connections…**, with a **Test** button. ActiveMQ is reached over STOMP (port 61613, with TLS 61614).
- **Copies** sends up to 100, one after the other. `{{$index}}` is the number of the copy.
- The result shows what the broker confirmed for each copy. *Unknown* means the connection broke before the answer: check the consumer before you send again, because Otto never does it for you.
- A production connection asks before every send. Agents can't answer that question.

**Request editor tabs** (HTTP and SSE)
- **Params** and **Headers** — key/value rows with a tick box to skip a row. Headers autocomplete common names and values.
- **Body** — No body, JSON, Text / XML / HTML (with a format picker), Form (URL-encoded), Multipart form (files) and GraphQL (query plus JSON variables, with **Load schema from server**). **Format** pretty-prints JSON, XML and HTML. Content-Type follows the body type unless you typed your own.
- **Auth** — No auth, Bearer token, Basic auth, API key (as a header or a query parameter), Signed token (JWT) and OAuth 2.0. **Signed token (JWT)** signs a new token with your key for every send; choose the algorithm, how long it is valid, more claims, and the header it goes in. OAuth supports the browser flow (authorization code + PKCE), client credentials, username and password, and refresh token. **Get token** fetches the token from the daemon.
- **Scripts** — Postman-style scripts with a `pm` object, in JavaScript, Python, Shell, Go, Java or Rust; choose the language beside each one. **Before sending** can change the request and set variables; **After the response (tests)** can read `pm.response` and declare `pm.test(…)` checks. **Insert example** starts with signing a token. Scripts run for HTTP only.
- **Languages** other than JavaScript run as a program on this computer, for up to 10 seconds, without network or your files, and with their standard library only. Go, Java and Rust are compiled when you save: beside the language stands *Compiling…*, *Ready* or *Doesn't compile*. An error has a button that goes to its line.
- A script you didn't write here is shown once before it runs. Otto remembers your answer for exactly that text. An agent can't answer it.
- **Docs** — Markdown notes with a live preview, saved with the request and exported to OpenAPI and Postman.
- **Settings** — timeout (empty means 60 seconds), follow redirects (up to 10), verify TLS certificates, and **Send through**: directly, an SSH tunnel from your Connections for IP-restricted APIs, or a Kubernetes cluster by port-forward (pick cluster, namespace, target and port; the URL stays as you typed it). The **Allow private addresses** workspace switch lives here too.

**Variables**
- A `{{variable}}` in the URL is green when it has a value and amber when it doesn't. Hover it to see the value and where it comes from.
- When a variable has no value, a line under the URL lets you type one and choose **Set**. It goes into the active environment, or into this session if there is none. A request with an unset variable is sent as typed; a message with one isn't sent.
- ⋯ next to Save → **Variables used** lists all of them (a value, *secret*, *generated* or *not set*), with copy, override and edit for each.
- Built-in generated values: `{{$guid}}` / `{{$randomUUID}}`, `{{$timestamp}}`, `{{$isoTimestamp}}` and `{{$randomInt}}` (0–999).
- **Session variables…** (⋯ menu) are temporary values that override the environment and are cleared when Otto restarts. Scripts set them with `pm.environment.set()`.

**Environments**
- Switch the active one from the environment button beside the title, choose **Look inside** to see its values without leaving the request, or open **Manage environments…** to edit them in the main area.
- A variables table with a **Secret** toggle per row. Secret values move to the macOS Keychain on save and show masked afterwards.
- **Sign-in** is for services behind Cloudflare Access. It is used when you press Send yourself, never by agents or runs. After **Signed out**, sign in and send again.
- **Send requests through** gives an environment a Kubernetes route. Requests without their own choice take it.
- ⋯ on an environment: **Rename…**, **Secure plaintext secrets…** (moves every plaintext credential in the workspace into the Keychain) and **Delete…**.

**Response viewer**
- Status, time and size, plus **Copy** for the body as shown.
- **Body** with one menu for **Pretty**, **Raw**, **Tree**, **Preview** and **Wrap lines**. The magnifier beside it opens the search field. Pretty takes a JSONPath filter such as `$.data[0].id`; Tree has **Find a key or value**, and right-click on a node copies its JSONPath or value. Preview renders HTML in a sandboxed frame and shows images.
- **Headers**, **Cookies** (when the response set any), **Timeline** (request, waiting, redirects, download), **Tests** (passed/failed plus the script console) and **Diff** (against a pinned response or the previous send).
- ⋯ menu: **Pin as baseline**, **Add to Docs as example**, **Download response…** and **Send to an agent…**.
- A failed send explains what happened. A blocked private address offers **Allow private addresses…**; a timeout links to the Settings tab.

**SSE and WebSocket connections**
- Choose **Connect** on the request tab. When a WebSocket shows **Connected**, enter a message and choose **Send message**. SSE receives events only.
- In the WebSocket message box, **Return** sends the text. **⌘Return** or **Ctrl+Return** disconnects and leaves unsent text in the box.
- Switching tabs leaves the stream running. Return to its original tab to see its messages. **Jump to latest** resumes following the log. **Clear** empties that tab's console while keeping the connection open.
- Use **Disconnect** to end the stream, even while it is connecting. To reconnect after **Disconnected** or **Connection error**, check the URL and environment and choose **Connect**. The new stream starts with a fresh console.
- Up to four streams can be connecting or connected at once. Starting a fifth disconnects the oldest. Closing a tab ends its stream. Switching workspaces closes all streams. The console displays the latest 500 messages.

**Request menu (⋯ next to Save)**
- Rename…, Duplicate, Save as a copy…, Move to…, Presets…, Copy as curl, Generate code… (cURL, JavaScript fetch, TypeScript fetch, Python requests, Go net/http), Import from curl…, Variables used, Session variables…, Cookie jar… and Delete request…. A message has **Message connections…** instead of curl, code and the cookie jar.

**Presets**
- A preset is a login, a group of headers or a script saved under a name. Change it once and every request that uses it sends the new version.
- **Save as preset…** and **Use a preset** are in the Auth, Headers and Scripts tabs. A request can use several headers and script presets, in your order, and one login preset. Your own headers replace those of a preset with the same name.
- **Make a copy** makes a preset the request's own, so later changes don't reach it.
- ⋯ → **Presets…** shows all of them and which requests use them. Deleting one that is in use first gives each request its own copy.
- Right-click a collection or folder and choose **Use a preset…** to use one in every request in it. Requests with another login keep it unless you tick to replace it.
- **Needs a key** means that nobody entered its key yet, for example because an agent made the login without knowing its key. Enter it once, in **Presets** or in the Auth tab of a request that uses it.

**Collections**
- Each request takes one line; hover it for the full address. The filter button beside **Find** shows one method, or one broker's messages, only.
- Search requests, create collections and nested folders, and right-click (or ⋯) for **New request here**, **New folder…**, **Export as OpenAPI**, **Rename…** and **Delete…**. Deleting a collection keeps its requests as **Ungrouped**.

**API from a repository**
- **Add a repository…** at the top of the page, or **Import… → Repository**: pick a repository or a folder. Otto reads its code and shows what it found, each route linked to its file and line. **Create collection** saves it with folders, parameters, logins, example bodies, an environment and a full OpenAPI document. If you had no environment chosen, the new one is chosen for you. No request is sent.
- You can close the dialog while it reads. A message says when it is done. **Stop reading** cancels it.
- Reading code is never complete, so Otto says that some routes or details may be missing, how many places need a look and, where it knows, why.
- **Compare with the code** in the collection's menu shows what is checked and what needs a look. **OpenAPI file** views or saves the document.
- **Update from repo** lists what changed before it applies it. Your own edits stay, removed routes are flagged, and no request is deleted.
- **Fill gaps…** asks an agent to look for what Otto could not read. Its proposals are a draft until you accept them.
- **Try…** sends only GET requests to the environment you pick, after asking, and follows no redirect. Production is refused. If Otto can't tell whether it is production, you have to tick that it is not.

**Import and Git sync**
- **Import…** has four tabs: a pasted **curl command**, a **File** (Postman v2.1 collections and environments, OpenAPI 3 / Swagger in JSON or YAML, and HAR recordings), a whole **Postman account** via a Postman API key (optionally remembered in the Keychain), and a **Repository**.
- **Sync with Git…** pulls collection files from a repository connected to the workspace, or commits and pushes every top-level collection as Postman files under `collections/`, optionally to a named branch. Secrets are exported as `***`.

**History**
- Every request you send, newest first, with method, path, host, status and time. Search matches URL, method and status.
- **Agent runs only** shows requests agents sent through Otto's tools.
- Opening an entry loads it into a tab; it is not re-sent.
- ⋯ → **Retention…** keeps only the newest N requests and/or deletes requests older than D days (0 means no limit). ⋯ → **Clear history…** deletes every entry.

**Automations**
- An ordered list of saved requests. Each step can **check** its response (status code, JSON value at a JSONPath, or response time, with equals, does not equal, contains, less than, greater than) and **save** a value from the response into a variable for later steps, like a login token.
- Run options: environment, **Stop at the first failed step**, and **Run once per data row** (a JSON array of objects, each run through every step).
- **Run** saves first, then runs in the daemon. You get a per-step report, **Cancel run** while it runs, and a **Run history** with the request versions each run used.

**Agents**
- Agent sessions get these Otto tools: `otto_api_list`, `otto_api_get_request`, `otto_api_history` and `otto_api_list_presets` (read-only, secrets masked), plus `otto_api_execute`, `otto_api_upsert_request` and `otto_api_run_automation`, which send real requests or save changes. `otto_api_save_preset` and `otto_api_use_preset` make presets and put them on requests, also on a whole collection. An agent needs no key for a login preset: it names an environment variable or leaves the key for you to enter.
- For agents, methods other than GET, HEAD and OPTIONS need explicit confirmation, secrets are resolved on the daemon and scrubbed from results, and JWTs come back as decoded claims.

## Keyboard shortcuts

| Keys | Action |
|---|---|
| ⌘↵ | Send, invoke, connect or disconnect the current request |
| ↵ | Run the current request action when the URL field is focused |
| ⌘S | Save the request (asks for a name and place if it's new) |
| ⌘T | New request tab (replaces the global new-session shortcut on this page) |
| ⌘D | Duplicate the current request (replaces the global split shortcut on this page) |
| ← / → | Move between the sidebar views, editor tabs, response tabs or import tabs while one is focused |
| ← / → or ↑ / ↓ | Resize the focused divider (hold ⇧ for bigger steps) |

⌘K also offers **New API request**, **New message**, **Message connections…**, **Duplicate API request**, **Import into API…**, **Manage API environments** and **Show API history**. See [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts) for the global ones.

## Tips and limits

- **Access:** the page needs the API client feature. Workspace viewers can look around but not send or change anything; sending, saving, importing files, Git sync, environments and automations need editor access. **Allow private addresses** is admin-only and applies to everyone in the workspace.
- **Secrets:** auth tokens and passwords move to the macOS Keychain when you save. They are never shown again or exported. To share one login across requests, save it as a preset; to share one secret, put it in an environment as a secret variable.
- **Secrets are bound to hosts.** Sending a stored secret to a host it hasn't gone to before asks **Send a secret to a new host?** first.
- Localhost and private networks (10.x, 192.168.x…) are blocked by default. An SSH tunnel (**Send through**) sends from the bastion instead, for public APIs that only accept whitelisted IPs. To reach a service inside a cluster, send through Kubernetes: it needs edit access on the Kubernetes page, and changes on a production cluster ask for the target's name.
- Requests time out after 60 seconds unless you set a timeout.
- Response bodies over 256 KB are shown raw; text over 512 KB is truncated (download it from ⋯); bodies over 25 MB aren't loaded at all.
- JavaScript you send from the page runs in a sandboxed worker for up to 5 seconds. They are not a security sandbox; only run scripts you trust.
- Automation datasets are limited to 1 MiB and 1,000 requests per run.
- History keeps response bodies. Set a retention limit if you call APIs that return sensitive data.
- In a request, unset `{{variables}}` are sent literally; a message with one isn't sent. Check for amber in the URL and the line that names the missing one before you send.

## Related

- [Connections](#/walkthroughs/connections)
- [Git](#/walkthroughs/git)
- [Agents](#/walkthroughs/agents)
- [MCP](#/walkthroughs/mcp)
- [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts)
