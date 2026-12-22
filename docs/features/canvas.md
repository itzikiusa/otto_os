# Canvas

> **The Canvas page folded into Design Hall (2026-11).** Every scene is mirrored
> into Design Hall live and opens there as a Whiteboard design: `#/canvas`
> forwards to the Whiteboard studio, `#/canvas/<scene id>` (what a ⌘K hit
> opens) forwards to that board's mirror, and the session Canvas panel's
> **Open in Design Hall** and a story chat's diagram card open the mirror
> directly (`openSceneInHall`). A mirror is read-only until someone presses
> **Edit here**, which takes the board over in the Hall. A board the Hall could
> not copy (too large with its images, or an image is missing) opens in the old
> editor instead (`#/canvas/<scene id>/editor`), under a line that says why, and
> its Hall copy, if one exists, is marked as behind. The old Canvas page
> (`CanvasPage.svelte` and its parts) is unmounted, not deleted; pointing the
> `canvas` loader in `ui/src/shell/pages.svelte.ts` back at it restores it. The
> scene API, the MCP tools and the session Canvas tab below are unchanged. See
> [design-hall.md §4.1](./design-hall.md).

A file-backed visual canvas built into Otto: describe a diagram in plain English
and an **agent draws it for you** by editing a per-scene source file, while the
board re-renders live as the file changes. Each scene is one of three modes —
an **Excalidraw board** (fully editable shapes; the agent writes `canvas.json`),
a **Mermaid diagram** (auto-rendered flowchart / sequence / class / state /
ER; the agent writes `canvas.mermaid`), or a **D2 diagram** (modern declarative
architecture / sequence / SQL-table diagrams, rendered client-side from a
lazy-loaded WASM bundle; the agent writes `canvas.d2`). The conversation with the
agent is the agent's **own live shell**, embedded right in the page (the same
`<Terminal>` the Agents view uses), so refining a diagram is just chatting; you
never have to hand-compute coordinates or learn Mermaid/D2 syntax (though you can
edit any of the three by hand). A scene can also be **referenced from an agent
session** — attached to that session's right-panel **Canvas** tab so the agent
(and you) can see it without leaving the conversation (§7a).

> **Where this lives in the code.** CRUD crate: `crates/otto-canvas/` (`http.rs`,
> `types.rs`, `lib.rs`). Agent-assist: `assist.rs` (+ `assist_ctx.rs` — the host hands over its session manager through `CanvasAssistCtx::sessions`; the claim, turn, live poll and Stop are the shared assist job in `otto-agent-run/src/assist/`).
> Persistence: `crates/otto-state/src/canvas.rs` (`CanvasRepo`), migrations
> `0072_canvas_scenes.sql` / `0074_session_links.sql` / `0075_canvas_scene_meta.sql` /
> `0093_canvas_scene_refs.sql` (session references, §7a). Session-ref routes (need
> `SessionManager`, so they live outside `otto-canvas`): `crates/otto-server/src/canvas_refs.rs`.
> RBAC: `Feature::Canvas` (`crates/otto-core/src/domain.rs`), gated in
> `crates/otto-server/src/policy.rs`. UI: `ui/src/modules/canvas/` (incl. the D2
> board `D2Canvas.svelte` + WASM bridge `d2.ts`) + store
> `ui/src/lib/stores/canvas.svelte.ts`; the session-panel UI is
> `ui/src/modules/panels/CanvasPanel.svelte`. The REST contract is in
> `docs/contracts/api.md` (#102–#108, #145–#147).

---

## 1. Overview

| | |
|---|---|
| **What it is** | A per-scene, file-backed canvas an agent draws on by editing a source file; the board renders that file live. |
| **Three modes** | **Excalidraw** (editable shapes, source = `canvas.json`) · **Mermaid** (auto-rendered diagrams, source = `canvas.mermaid`) · **D2** (modern declarative diagrams, source = `canvas.d2`, rendered client-side). Chosen at creation; no in-place conversion between them. |
| **Diagram types (Mermaid)** | flowchart (`TD`/`LR`), `sequenceDiagram`, `classDiagram` (UML), `erDiagram`, `stateDiagram-v2` — Mermaid's own renderer, fully offline (bundled, lazy-loaded). |
| **Diagram types (D2)** | Architecture/box diagrams, sequence diagrams, and `sql_table` shapes — [`@terrastruct/d2`](https://d2lang.com)'s own compiler+renderer, run **entirely in the browser** via a lazy-loaded WASM bundle (no server round-trip to render). |
| **How you drive it** | The **Assistant** panel — the agent's embedded live shell + a composer. You describe a change; the agent edits the file in place and the board re-renders. |
| **Edit by hand too** | Excalidraw shapes are directly editable; Mermaid and D2 each have a **Code** panel to edit their source — all three autosave to the same file the agent edits. |
| **D2-only extras** | A **Sketch** toggle (hand-drawn render style, persisted on the doc as `sketch`) and **PNG / SVG / copy-source** export buttons in the zoombar (Mermaid has the same three). |
| **Storage** | One row per scene in SQLite (`canvas_scenes.doc_json`); the source file lives under the daemon's data dir (`<data>/canvas/<scene_id>/`). |
| **Scope** | Scenes are created in a workspace; `GET /canvas/scenes` lists **every scene in every workspace you can view** — yours and your teammates' (Canvas is a workspace-independent tool). Optionally linked to a product story, or referenced by an agent session (§7a). |
| **Where it lives** | Design Hall: each scene is mirrored there as a Whiteboard design (`#/canvas` forwards to it; there is no Canvas page in the sidebar). Also any agent session's right-panel **Canvas** tab (as a reference), and the MCP / REST scene tools. RBAC feature key `canvas` (View to read, Edit to mutate / Ask AI). |
| **Daemon** | `ottod` on `127.0.0.1:7700`; routes under `/api/v1`. |

### Where each piece lives

| Concern | Source |
|---|---|
| Scene CRUD router + DTOs | `crates/otto-canvas/src/http.rs`, `types.rs` (`CanvasCtx`, `router`, `CreateSceneReq`, `UpdateSceneReq`, `empty_doc`) |
| Agent-assist (file-backed draw) | `crates/otto-canvas/src/assist.rs` (`assist_scene`, `assist_preview`) |
| One managed agent turn (create/resume) | `crates/otto-agent-run/src/session_turn.rs` (`run_session_turn`; otto-server's `agent_session.rs` wraps it for `ServerCtx`) |
| Persistence + repo | `crates/otto-state/src/canvas.rs` (`CanvasScene`, `CanvasSceneSummary`, `CanvasRepo`) |
| Server wiring (router mount + assist routes) | `crates/otto-server/src/modules.rs` |
| RBAC policy | `crates/otto-server/src/policy.rs` (`/canvas/` + `/workspaces/{ws}/canvas/` ⇒ `Require(Canvas, …)`) |
| Live events | `crates/otto-core/src/event.rs` (`CanvasUpdated`, `CanvasSessionStarted`) |
| UI page + components | `ui/src/modules/canvas/{CanvasPage,SceneList,ExcalidrawCanvas,MermaidCanvas,D2Canvas,ConversationPanel}.svelte` |
| Mermaid render bridge | `ui/src/lib/render/mermaid.ts` (render queue: `lib/render/renderQueue.ts`) · D2 render bridge (WASM): `ui/src/modules/canvas/d2.ts` · Excalidraw element builder: `ui/src/lib/excalidraw/excalidraw-build.ts` · shared SVG export helpers: `ui/src/modules/canvas/export.ts` |
| Session-reference routes + UI | `crates/otto-server/src/canvas_refs.rs` · `ui/src/modules/panels/CanvasPanel.svelte` (§7a) |
| Store + live-event bus | `ui/src/lib/stores/canvas.svelte.ts` · `ui/src/lib/events.svelte.ts` (`canvasDocBus`, `canvasRefsBus`) |
| API client types | `ui/src/modules/canvas/types.ts` (`CanvasScene`, `CanvasDoc`, `CanvasFormat`, `AssistResult`, …) |
| Agent skill | `crates/otto-skills/assets/skills/development/otto-canvas/` |
| API contract | `docs/contracts/api.md` #102–#108, #145–#147 |

> **Note on legacy code.** The earlier *node-graph* editor (`CanvasEditor`,
> `CanvasFlow`, `Toolbar`, `ToolRail`, `PresentMode`, `nodes/*`, …) and its
> store-side undo/redo save path were removed — `CanvasPage` never mounted them.
> What remains from that era is `scene.ts` (`parseScene`, `emptyScene`, used as
> fallbacks by the store) and the rich `Scene` schema in `types.ts`. See
> **Capabilities & limitations** for what this means for "Present mode" and JSON
> export. Keyboard access on the live editors: the diagram surface pans with the
> arrow keys (`panKeys.ts`) and every edit goes through the source pane.

---

## 2. The file-backed model

A scene's persisted `doc_json` is a small, opaque document the server and the UI
share (the Rust side never parses its meaning — see `otto-canvas/src/assist.rs::build_doc`):

```jsonc
{
  "type": "otto-canvas",
  "version": 1,
  "format": "mermaid",          // "mermaid" (default) | "excalidraw" | "d2"
  "source": "flowchart TD\n …", // the Mermaid/D2 text, or the Excalidraw scene JSON
  "sketch": false                // D2 only: hand-drawn render style (§5)
}
```

- **`format`** decides the render path and the on-disk file name:
  - `mermaid` → `canvas.mermaid` (the default; the agent edits *text*, so layout
    is automatic and clean).
  - `excalidraw` → `canvas.json` (a full Excalidraw scene).
  - `d2` → `canvas.d2` (D2 text, compiled and rendered to SVG **in the browser**
    by a lazy-loaded WASM bundle — no server round-trip).
- **`sketch`** (D2 only) toggles the D2 renderer's hand-drawn style; it rides
  along in the same doc and is ignored by the other two formats.
- **`source`** is the literal file content. When an "Ask AI" turn runs, the server
  materializes `source` into `<data_dir>/canvas/<scene_id>/<file>`, lets the agent
  edit that file in its working directory, reads it back, and commits it as the new
  `source`. Because the agent works in the **same per-scene directory across turns**
  (resuming the same session), follow-ups *refine* the existing diagram instead of
  regenerating it.

A brand-new scene starts from a base (`flowchart TD\n` for Mermaid, an empty
`{type:"excalidraw",…,"elements":[]}` for Excalidraw, `direction: right\n` for
D2). If a scene is created via
the raw API with no `doc`, `otto-canvas` stores a minimal legacy scene
(`empty_doc`); the UI always sends a proper file-backed `doc` on create.

---

## 3. Creating & managing scenes

> **§3–§5 describe the retired Canvas page** (`CanvasPage.svelte`, unmounted;
> see the banner at the top). Today a person creates and edits boards in Design
> Hall's **Whiteboard** studio, and opens a scene through its Hall mirror. Agents
> still create and edit scenes through the scene API and MCP tools below.

On the retired page, the left rail (`SceneList.svelte`) lists your
scenes; the right side is the board (or a "Start a new canvas" hero when nothing
is open).

**Create.** The hero and the **New scene** menu both offer all three modes:

- **Excalidraw board** — *"Editable shapes — draw & arrange by hand too."*
- **Mermaid diagram** — *"Auto-rendered flowchart / sequence / class — rich & clean."*
- **D2 diagram** — *"Modern declarative diagrams — architecture, sequence & SQL
  tables."*

Creating posts to `POST /workspaces/{ws}/canvas/scenes` in the **current**
workspace with a blank doc of the chosen format, then opens it. New scenes are
titled "Untitled canvas" until renamed.

**Organize.** The list supports:

- **Search** — filters by title or section.
- **Sections** — a folder path (e.g. `Platform/Staging`) groups scenes into
  collapsible sections (root/ungrouped first, then sections alphabetically). Set
  one via a scene's **folder** action (*Move to section*); an empty value clears it.
- **Rename** — the row's edit action or a **double-click** (prompts for a new title).
- **Delete** — the trash action, with a confirm ("This can't be undone").

Each row shows a relative "updated" time; the list is sorted newest-updated-first.
Section + provider + title edits all go through `PUT /canvas/scenes/{id}`
(partial — only the fields you send change, server-side `COALESCE`).

**Autosave & title.** Manual board edits autosave (debounced; see §5). The scene
title is editable; the store tracks a `saving`/`dirty`/`savedAt` state used by the
header indicator.

---

## 4. Ask AI — the Assistant

Click **Ask AI** to open the **Assistant** panel (`ConversationPanel.svelte`).
It has three parts:

1. **A provider picker** — which agent draws this scene (`claude`, `codex`, …;
   `shell` is excluded because it isn't an agent). The choice persists on the
   scene (`PUT …/{id}` with `provider`), so each scene remembers its drawer.
2. **The agent's live shell** — an embedded `<Terminal>` bound to the scene's
   managed session (`/ws/term/{session_id}`). You watch the agent think and edit
   the file in real time. It appears the moment the first turn starts (the server
   emits `CanvasSessionStarted` at turn start so the panel can attach immediately).
3. **A composer** — type a request and press **Enter** (Shift+Enter for a newline).

### What a turn does (`assist_scene`)

`POST /api/v1/canvas/scenes/{id}/assist` (workspace **Editor**) runs **one** agent
turn:

1. Resolve the scene's current `source` + `format`, and **materialize** it into
   `<data_dir>/canvas/<scene_id>/<canvas.mermaid|canvas.json>`. The directory is
   marked trusted (`otto_sessions::trust::ensure_trusted`) so the PTY doesn't stall
   on a first-run trust prompt.
2. Poll the **file** (every ~900 ms) while the turn runs: each time it changes
   while the agent writes, the server broadcasts `CanvasUpdated`, so the diagram
   visibly *"draws itself"* mid-turn. The poll is part of the shared assist job
   (`otto_agent_run::assist::run_assist_job`): it ends with the turn, on Stop,
   or when the request is dropped.
3. Run the turn via `otto_agent_run::session_turn::run_agent_turn` —
   **resuming** the scene's session (`scene.session_id`) when it exists, so the
   agent keeps the prior diagram and conversation in context. Only the user who
   created that session in this workspace may resume it (403 otherwise). The
   first turn creates the session and stores its id (`CanvasRepo::set_session`).
4. Read the file back and commit it: the **edited file wins**; if the agent printed
   a fenced ```` ```mermaid ````/```` ```json ```` block instead of editing the
   file (or in the offline E2E stub), that block is used as a fallback and written
   back so the next resumed turn sees it; otherwise the prior source is kept
   (`resolve_source`).
5. Persist the new `doc_json` and broadcast a final `CanvasUpdated`. The HTTP
   response is an `AssistResult` so the UI can render immediately even before the
   event arrives. The committed doc starts from the scene's existing doc, so
   extras like D2 `sketch` survive the turn, and the pre-turn doc is recorded in
   the scene's version history first (see **Version history** below).

**Excalidraw boards keep what the agent can't draw.** The agent's simplified
element form only covers rectangles, ellipses, diamonds, id-routed arrows and
text. Before the turn the server splits the board: the agent's file holds only
those (bound labels folded into `label`, arrows reduced to `start`/`end` ids),
while images, freehand strokes, lines, frames, free (unbound) arrows, anything
bound to them, and the top-level `files` (base64 images) / `appState` are set
aside and merged back into whatever the agent writes — both in the live preview
and in the committed scene. The merged scene mixes simplified and full elements;
`ExcalidrawCanvas` builds the former and restores the latter, and re-registers
`files` on load. Large sources aren't inlined into the prompt (the agent reads
the file instead).

### Version history

Every scene keeps its last **30** versions (`canvas_scene_versions`, migration
0152). A version is the document as it was **just before** a change: before each
Ask AI commit and every `canvas_update_scene` MCP write (origin `agent`), before
a restore, and at most once per 10 minutes across manual saves. Identical
consecutive snapshots are skipped. **Restore previous version…**
in the Assistant panel lists them and restores the chosen one
(`POST …/versions/{vid}/restore`); the current doc is snapshotted first, so a
restore is itself undoable.

### Concurrent edits (409)

Every save sends the `updated_at` the editor last saw as `expect_updated_at`
(`PUT /canvas/scenes/{id}`); so does the `canvas_update_scene` MCP tool, with the
stamp it just read. When the scene changed in between (an agent's MCP write,
another tab, device or person) the server answers **409** and writes nothing.
The editor then keeps your unsaved board and shows a banner: **Reload theirs**
drops your draft and loads the stored board; **Keep mine as a copy** first saves
your board as a new scene "<title> (my copy)" and opens it (if that fails, the
banner and your draft stay). An Ask AI turn's own `canvas_updated` pushes make
the editor forget its stamp, so the turn's guard (above) still decides between
your edits and the agent's, and the next save re-stamps.

`AssistResult` = `{ excalidraw?, mermaid?, d2?, format, nodes[], edges[], note }`.
`note` is the agent's one-line description (or an error explanation when nothing
was drawn).

**Storage (migration 0159).** Each version records its `format` and byte `size`
as columns at snapshot time, so opening the history never parses up to 30 stored
documents. An Excalidraw board's pasted images (`files[*].dataURL`, base64) are
moved into a content-addressed `canvas_files` table (one row per sha256) when a
version is taken — 30 versions of a board with one 3 MB screenshot store the
screenshot once, not 30 times. Restore puts the image back inline; pruning past
30 versions or deleting the scene garbage-collects files nothing references.
Saves store the `doc` JSON text exactly as sent (no server-side re-parse into a
tree and re-serialise; bodies over 1 MB are validated on the blocking pool), and
the editor drops a queued autosave whose document a newer one superseded.

**Images out of the live document (migration 0163).** The LIVE scene document
keeps images as `otto-canvas-file:<sha256>` refs too: every write moves inline
`dataURL`s into `canvas_files` (a doc without inline images is only
byte-scanned, never parsed) and records the scene's refs in
`canvas_scene_files`, so garbage collection keeps a file while any scene or
version cites it. Older scenes convert on their next save. The editor opens a
scene with `?files=ref`, fetches each image once from the immutable
`GET /canvas/files/{sha}` (cached by the webview, so a reopened board fetches
nothing), and autosaves refs: a pasted image goes up inline exactly once, then
the editor learns its sha (sha256 of the data-URL text, the same address the
server uses) and every later autosave of a board with a 3 MB screenshot is a few
KB, with no main-thread stringify of the base64. Other readers (export,
duplicate, agents, the side panel) get a self-contained doc with images inline
unless they pass `?files=ref`.

### The prompts (mode hint)

`build_assist_prompt` emits an `OTTO_TASK: canvas_assist` sentinel (which routes
the deterministic E2E stub) and tailors the instructions to the format:

- **Mermaid** — "edit the MERMAID file in place"; pick the best diagram type for
  the request; presentation-grade style (short emoji-prefixed labels, rhombus
  decisions with labelled yes/no edges, `subgraph` lanes, and `classDef` colour
  coding by role). The file must always hold one complete, valid Mermaid diagram.
- **Excalidraw** — "edit `canvas.json`"; write the **complete** diagram each time
  using a **simplified element form** (shapes/arrows/text with no Excalidraw
  internals; arrows reference node ids and are routed by the app). The UI
  (`lib/excalidraw/excalidraw-build.ts`) expands that simplified form into a real Excalidraw scene
  — binding labels and routing arrows — so the agent never hand-computes geometry.
- **D2** — "edit the D2 file `canvas.d2`"; the prompt teaches the key D2 shapes
  (`shape: diamond`/`sql_table`, `style.fill`, `direction`, connections with
  labels) so the agent writes valid D2 without guessing syntax. The file must
  always hold one complete, valid D2 diagram, same "edit in place" contract as
  Mermaid.

The request body also accepts a `mode` hint (`auto` | `sequence` | `flow` | `uml`
| `nodes`); the Mermaid board sends `flow`.

---

## 5. Editing by hand

The agent and the user share **one file** — anything you draw or type is saved
back to the same `source` the agent edits next.

### Excalidraw board (`ExcalidrawCanvas.svelte`)

Excalidraw is React, mounted React-in-Svelte (a host div + `createRoot`). You get
the full Excalidraw editor (its own toolbar, shapes, arrows, text, selection,
its native export menu). Behavior:

- **source → board.** The stored scene is parsed and normalized: the agent's
  *simplified* form is **built** with controlled geometry and centred labels
  (`buildExcalidrawElements`), while a *full* saved scene is rescued (re-routing
  id-only arrows and re-centring any labels that collapsed to the origin) and run
  through Excalidraw's `restoreElements`.
- **board → source.** Any manual edit autosaves the **full** Excalidraw scene back
  to `canvas.json` (debounced ~700 ms) via `PUT /canvas/scenes/{id}`. Saves are
  carefully guarded against a scene switch landing mid-PUT, so an Excalidraw doc is
  never written into a Mermaid scene.
- **Live agent edits** arrive over `canvas_updated` and reload in place.
- Phones, tablets and desktops can edit the board. Phone layout collapses the
  scene list and offers Back without changing editing permissions.

> Excalidraw's hand-drawn fonts are served by Otto itself
> (`EXCALIDRAW_ASSET_PATH = <base>assets/excalidraw/`): the UI build copies them
> from the package into `dist/assets/excalidraw/fonts/` (`vite.config.ts`
> `excalidrawFonts`; Vite dev serves them from `node_modules`) and the daemon
> serves those content-hashed files `immutable`. No CDN, so a board works offline
> and under the desktop CSP (`font-src 'self'`). The 12 MB CJK face (Xiaolai) is
> not bundled: CJK text tries the package's CDN fallback, else the system font.

### Mermaid board (`MermaidCanvas.svelte`)

The Mermaid board renders the `.mermaid` source to SVG with Mermaid's own renderer
and lets you pan/zoom it. You edit it two ways, both writing `canvas.mermaid`:

- **Ask AI** (the Assistant) — described above.
- **Code** — a toggleable side panel with a CodeMirror editor over the raw Mermaid
  source; edits debounce-save (~500 ms) and re-render live.

Controls: **drag** to pan, **scroll** to zoom, a zoom bar with **fit-to-screen**,
**Download SVG**, **Download PNG**, and **Copy source** buttons (`export.ts`,
shared with the D2 board below). If the source is actually Excalidraw JSON (a
mislabelled scene), the board shows a clear "this holds Excalidraw content" message
instead of a raw parse error. A render error keeps the last good SVG on screen and
shows the parser message in a banner.

### D2 board (`D2Canvas.svelte`)

Modeled 1:1 on the Mermaid board (same pan/zoom surface, zoombar, Code pane, live
`canvasDocBus` effect, save-guard against scene switches) — the two real
differences are the renderer and a Sketch toggle:

- **Client-side WASM render.** `d2.ts` dynamically imports `@terrastruct/d2` (a
  ~7.8 MB WASM bundle) on first use and keeps one shared instance after — it's
  never in the main JS chunk, and the daemon never renders a D2 diagram itself.
  `compile()` then `render()` turn the `.d2` source into an SVG string entirely
  in the browser; a compile error surfaces as a friendly inline message (the raw
  error is a JSON array of `{range, errmsg}` — flattened for display) and the
  last good render stays on screen.
- **Sketch toggle.** A pill next to **Code** flips a hand-drawn render style
  (D2's own "sketch" theme). The choice is persisted on the doc (`sketch: true`)
  via the same `PUT /canvas/scenes/{id}` autosave path as source edits, so it
  survives a reload and rides along with Ask-AI edits.
- **Code** — same pattern as Mermaid: a CodeMirror panel over the raw `.d2`
  source; edits debounce-save (~500 ms) and re-render live (dark/light theme
  changes also trigger a re-render, since D2 themes differ by mode).
- **Exports** — the same zoombar as Mermaid: **Download SVG**, **Download PNG**,
  **Copy source**.

---

## 6. Live updates (WebSocket)

These events flow over `WS /ws/events` (defined in `crates/otto-core/src/event.rs`,
dispatched in `ui/src/lib/events.svelte.ts`):

| Event (`type`) | Payload | Effect |
|---|---|---|
| `canvas_updated` | `{ workspace_id, scene_id, doc }` | Emitted **live** per file change while an agent edits, and once more with the committed result. The open editor re-renders the matching scene in place (no refetch) via `canvasDocBus`. |
| `canvas_session_started` | `{ workspace_id, scene_id, session_id }` | Emitted at the **start** of an Ask-AI turn so the Assistant panel attaches the agent's shell immediately (sets the open scene's `session_id`). |
| `canvas_refs_changed` | `{ workspace_id, session_id }` | Emitted when a scene is attached to or detached from an agent session (see §7a). The session's Canvas panel refetches its ref list via `canvasRefsBus`. |

| `design_source_changed` | `{ workspace_id, kind, id }` | Emitted when a person creates, saves, renames or deletes a scene. The Canvas editor page re-reads its scene list and its open board; a board with unsaved strokes keeps them, and its next save shows the conflict choice. A board deleted elsewhere closes with a notice that names it. |

After a lost connection the page re-reads the list and the open board once.
All of them are workspace-scoped (carry `workspace_id`) and reach workspace
members per the standard event scoping. `docs/contracts/ws.md` documents
them all (`event.rs` remains authoritative for the payload shapes).

---

## 7. Discovery-Chat bridge

Canvas is also reachable from a Product story's **Chat** (Discover → Chat, which
absorbed the Discovery Chat): when that agent proposes a `create_canvas` action, applying it creates a scene **linked to
the story** (`story_id`); the card's **Open in Design Hall** opens the scene's
Hall mirror.

There is also a scene-less assist endpoint, `POST /api/v1/canvas/assist/preview`,
used by the empty-canvas hero / Discovery bridge: it requires a `workspace_id` in
the body, runs a **throwaway** agent session (killed immediately after), and
returns a Mermaid `AssistResult` — there's no scene to own a file, so nothing is
persisted. See **[Discovery Chat](./discovery-chat.md)** and
**[Product](./product.md)**.

---

## 7a. Session references

A scene can be **attached to an agent session** so it appears in that
session's right-panel **Canvas** tab (`CanvasPanel.svelte`) — a compact list
with a format chip, an expandable inline SVG preview (Mermaid/D2, rendered
from the live source; Excalidraw rows show a static "board" card instead of
mounting the full editor), "Open in Design Hall" (the scene's mirror), and "Detach". The panel's footer
can attach an existing scene or create a new blank Mermaid one (auto-referenced
+ opened). A session's ⋯ menu also has a **"Canvas…"** item.

The backing table is `canvas_scene_refs` (`scene_id, session_id` — many-to-many;
cascades when either the scene or the session is deleted). Routes live in
`crates/otto-server/src/canvas_refs.rs` (needs `SessionManager` to resolve a
session's workspace, so they're not in `otto-canvas`); see §8 for the endpoints
and §6 for the `canvas_refs_changed` event.

The first-party MCP tool server (`ottod mcp-tools`) exposes two write tools —
`canvas_create_scene` and `canvas_update_scene` — the ONLY mutating tools in an
otherwise read-only surface. Both run as the calling session's owner through
the normal `WorkspaceRole::Editor` gate; `canvas_create_scene` also
best-effort references the new scene to the calling session. See §8.

---

## 8. REST / WS surface

`docs/contracts/api.md` is authoritative; `ui/src/modules/canvas/types.ts` mirrors
the DTOs. Reads require workspace **Viewer**; mutations and Ask-AI require
workspace **Editor**. The `Feature::Canvas` axis is enforced upstream by the
deny-by-default policy middleware (`/canvas/` and `/workspaces/{ws}/canvas/` ⇒
`Require(Canvas, View)` on GET, `Edit` otherwise). Item routes resolve the
workspace from the scene row.

| # | Method & path | Auth | Purpose |
|---|---|---|---|
| 102 | `GET /api/v1/workspaces/{ws}/canvas/scenes` | ws viewer | list a workspace's scenes (summaries) |
| — | `GET /api/v1/canvas/scenes` | Canvas View | list the scenes of **every workspace the caller can view** (what the page uses) |
| 103 | `POST /api/v1/workspaces/{ws}/canvas/scenes` | ws editor | create a scene (`{title, doc?, story_id?, provider?, section?}`) → 201 |
| 104 | `GET /api/v1/canvas/scenes/{id}` | ws viewer | full scene incl. `doc_json`, `session_id`, `provider`, `section` |
| 105 | `PUT /api/v1/canvas/scenes/{id}` | ws editor | partial update (`{title?, doc?, thumbnail?, provider?, section?, story_id?}`; omitted fields unchanged) |
| 106 | `DELETE /api/v1/canvas/scenes/{id}` | ws editor | delete → 204 |
| 106a | `GET /api/v1/canvas/scenes/{id}/versions` | ws viewer | version history, newest first (no documents) |
| 106b | `POST /api/v1/canvas/scenes/{id}/versions/{vid}/restore` | ws editor | restore a version (current doc snapshotted first) → CanvasScene |
| 107 | `POST /api/v1/canvas/scenes/{id}/assist` | ws editor | one file-backed agent turn → `AssistResult`; **commits** the scene + broadcasts `CanvasUpdated` |
| 108 | `POST /api/v1/canvas/assist/preview` | Canvas Edit | scene-less draw (`{prompt, mode?, workspace_id}`); throwaway session → `AssistResult` |
| 145 | `GET /api/v1/sessions/{sid}/canvas-refs` | ws viewer | scenes referenced by this session (§7a) |
| 146 | `POST /api/v1/sessions/{sid}/canvas-refs` | ws editor | reference a scene (`{scene_id}`) → 204; idempotent; 404 if the scene isn't in the session's workspace |
| 147 | `DELETE /api/v1/sessions/{sid}/canvas-refs/{scene_id}` | ws editor | detach a scene → 204 |

Scene create (#103) and update (#105) accept bodies up to 25 MiB — an Excalidraw
board inlines pasted images as base64 in its source, which used to exceed axum's
2 MB default and fail every autosave with 413.

`GET /api/v1/product/stories/{sid}/linked-canvases` is the related Product route
that lists the Canvas scenes linked to a story.

---

## 9. Capabilities & limitations

- **Three modes only**, chosen at creation: Excalidraw (`canvas.json`), Mermaid
  (`canvas.mermaid`), and D2 (`canvas.d2`). There's no in-place conversion between
  them — a Mermaid scene stays Mermaid; create a new scene in the mode you need.
- **Agent-first.** The intended flow is: describe → the agent edits the file → the
  board re-renders. Hand-editing is supported (Excalidraw shapes; the Mermaid/D2
  **Code** panels) but there is no separate native shape palette for Mermaid/D2
  scenes.
- **Mermaid and D2 are fully offline** (`mermaid` and `@terrastruct/d2` are both
  bundled and lazy-loaded, no CDN — D2's ~7.8 MB WASM chunk downloads once on
  first use of a D2 scene, then stays cached for the session). Excalidraw's fonts are
  served locally too (all but the CJK Xiaolai face).
- **No Present mode in the current canvas.** Present mode (PowerPoint-style slide
  stepping) and the top **Toolbar** (Undo/Redo, **Export JSON**, Present) belonged
  to the older node-graph design, which was never wired into the shipping
  file-backed page and has been removed. What ships today: the Mermaid board's
  **Download SVG**, Excalidraw's own native export menu (and its own undo), and
  per-board pan/zoom/fit.
- **Live "draws itself"** preview is a best-effort file poll (~900 ms), not a
  byte-stream — large diagrams update in visible steps.
- **One open scene at a time**; switching scenes remounts the board (keyed by id)
  so each loads its own source. Saves are guarded against scene-switch races.
- **Provider** is per-scene and persisted; only real agents are offered (no
  `shell`). Resume requires a provider that supports `--resume` (claude); other
  providers run fresh each turn.
- **Mobile**: the scene list collapses once a board is open. Excalidraw stays
  editable; Mermaid and D2 expose Code, touch-sized controls and two-finger zoom.
- **Session references (§7a) are workspace-scoped, not cross-workspace.** A
  session can only reference scenes in its OWN workspace — attaching one from
  a different workspace is rejected (404). The Canvas panel's inline preview
  renders Mermaid/D2 only; Excalidraw refs show a static card (no React mount
  in the right panel).

---

## 10. Security & guards

- **RBAC.** Every route is behind `Feature::Canvas` (deny-by-default policy) **and**
  a per-scene workspace-role check (Viewer to read, Editor to mutate / Ask AI).
  Item routes resolve the owning workspace from the scene row, so you can't reach a
  scene in a workspace you lack a role in.
- **Loopback by default.** `ottod` listens on `127.0.0.1`; the source file lives on
  the **daemon host's** disk (`<data_dir>/canvas/<scene_id>/`), not the browser.
- **Agent working directory.** An Ask-AI turn runs the agent in the scene's own
  per-scene directory, which is marked trusted so the PTY doesn't block on a trust
  prompt. The throwaway preview turn runs in the workspace root and its session is
  killed immediately after.
- **No secrets in the doc.** A scene stores only its title, opaque `doc_json`
  source, and metadata; it carries no credentials.
- **Resumed sessions** are the scene's own managed Otto session (`session_id`),
  subject to the same session isolation/RBAC as any agent session.

> Roles and per-session isolation are documented in
> **[Multi-user RBAC](../MULTI-USER-RBAC.md)**.

---

## 11. Troubleshooting

- **The Mermaid/D2 board shows "Diagram error: …".** The `source` isn't valid for
  that format; the banner is the parser's own message (D2's is flattened from a
  JSON `{range, errmsg}` array into one line) and the last good render stays on
  screen. Fix it in the **Code** panel, or ask the agent to correct it.
- **"This canvas holds Excalidraw content."** A scene labelled `mermaid` or `d2`
  actually contains an Excalidraw scene JSON. Create a new **Excalidraw** canvas
  to edit those shapes.
- **A D2 scene's first render is slow, or never appears.** The D2 WASM bundle
  (~7.8 MB) lazy-loads on first use of any D2 scene in the tab; a slow/offline
  network delays that one-time download. It's cached after — subsequent D2 scenes
  in the same tab render immediately.
- **Ask AI replies but nothing is drawn.** The agent produced no parseable
  diagram/file edit; the `note` is shown as a toast ("Nothing to draw"). Try a more
  specific prompt or a mode hint, and watch the embedded shell for what the agent
  did.
- **The Assistant shell stays empty.** The session attaches when the turn starts
  (`canvas_session_started`). If it never appears, the turn likely failed to spawn —
  check the toast, and that the chosen provider is installed.
- **My hand edits "disappeared" after an agent turn.** The committed source is the
  file the agent left; an agent turn that rewrites the whole file replaces hand
  layout. Use the Mermaid **Code** panel / Excalidraw edits *between* turns, and ask
  the agent to "refine" rather than "redraw".
- **The Excalidraw board's fonts look wrong.** Fonts load from
  `/assets/excalidraw/fonts/` on the daemon; a 404 there means the UI was built
  without the `excalidrawFonts` copy step (rebuild the UI). CJK text uses the system
  font unless the CDN fallback is reachable.
- **A scene I created in another workspace isn't in the list.** `GET /canvas/scenes`
  lists *your* scenes across all workspaces; in Design Hall, search the library.

---

## 12. Related docs

- **[Discovery Chat](./discovery-chat.md)** — the Product-page agent that can
  propose a diagram and open it straight in Canvas (`create_canvas` action).
- **[Product](./product.md)** — the product-owner workflow Canvas scenes can link
  into (via `story_id`).
- **[Agent sessions](./agent-sessions.md)** — the managed-session/PTY machinery
  the Assistant's embedded shell reuses.
- **[Usage & cost](./usage-and-cost.md)** — token/cost tracking, including the
  agent turns Ask-AI spends.
- **[Multi-user RBAC](../MULTI-USER-RBAC.md)** — roles and per-session isolation.
- **API contract**: `docs/contracts/api.md` #102–#108.
