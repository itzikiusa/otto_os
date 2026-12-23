# Design Hall — the artifact graph

> **Status: Phase 0 + the Phase 1 agent pipeline.** The graph, its REST/WS
> surface, the legacy import, the Design Hall UI (§8), the unified
> `design_assist` agent turn (every studio / format), variants, verified
> reference citations, the suggest-only Learning v1 and the design MCP tools
> (reads + approval-gated writes), the Brand Kit v1 editor (§9), **3D
> Studio 1.5** (§10: scene3d v2, the studio layout, Generate, exports and the
> embed runtime) and **Site Studio v1** (§11: sections, breakpoints, static
> export + local preview) ship now. The remaining studios are the next phases
> (see the proposal's roadmap). Design Hall is the one home for designs: a
> story's Design tab lists its Hall designs and `#/canvas` opens the Hall (§4.1);
> the old Product arena stays one menu away while it still owns pinned review
> notes and the Blender bridge.

Design Hall is the home for everything visual a product team makes — UI
frames, marketing graphics, sites, 3D scenes, whiteboards and brand kits —
built on **one artifact graph**:

- **Projects** — named collections of artifacts (the unit the Lobby browses),
  optionally bound to an epic (`epic_story_id`) and/or a swarm project.
  A project, studio or story page loads its own slice from
  `GET /design/search?q=&project_id=|studio=|story_id=` in pages of 120
  ("Load more"), so older designs are never cut off by the Lobby's shared
  newest-500 library.
- **Artifacts** — one design each, in a **studio** (`frames`, `graphics`,
  `site`, `3d`, `whiteboard`, `brand`, `spatial`) and a **format** (`html`,
  `mermaid`, `d2`, `excalidraw`, `scene3d`, `otto-canvas`, `otto-site`,
  `otto-layout`, `otto-brand`, `otto-exhibit`, `svg`, `png`/`jpeg`/`gif`/`webp`,
  `pdf`, `glb`, `gltf`), with a review **status** (`draft` → `review` →
  `approved` → `shipped`, or `archived`).
- **Versions** — every content save commits an immutable version; nothing is
  ever overwritten in place.
- **Links** — typed, version-aware edges between artifacts (and to stories,
  sessions, PRs, URLs …), extracted from the documents themselves plus explicit
  links.
- **Signals** — design decisions captured from day one (accepted/rejected
  variants, agent drafts, edits after an agent draft, review comments, brand
  corrections, a11y fixes, status changes, shipped). Learning v1 (§5.3) turns
  repeated ones into team-rule proposals a person approves.

Code: `crates/otto-design` (router, service, store, extractor, import,
`variants`, `cite`, `learn`), `crates/otto-server/src/design_hall.rs` (glue),
`crates/otto-design-assist/src/lib.rs` (the agent pipeline: context, prompt,
handlers) and `src/job.rs` (the turn: report, validation, commit, restore —
an adapter of the shared assist job `otto-agent-run/src/assist/`),
`crates/otto-improve/src/design.rs` (the `design` evidence source), migration
`…_design_graph.sql` (no new migration for the pipeline).
Contract: [`docs/contracts/api.md` § Design Hall](../contracts/api.md) and the
`design_*` events in [`ws.md`](../contracts/ws.md).

## 1. Setup

Nothing to configure. On every daemon start Otto:

1. creates the FTS5 search index `design_search_fts` (if the linked SQLite has
   no FTS5, search falls back to a LIKE scan over titles and tags),
2. runs the **legacy import** catch-up pass in the background (see §4), and
3. keeps every Canvas scene and story design attachment mirrored **live** from
   then on (§4).

Access is the `design` feature grant (Settings → Users → Design Hall): View
reads, Edit writes, Admin runs the import/prune actions. The migration grants
`design` to every user who had a `canvas` grant, at the same level. Root always
has access. The workspace role still applies per artifact (Viewer reads,
Editor writes, Admin hard-deletes).

Voice Studio (`#/design/tts`) also needs **Product → View** to browse voices
and play clips. Making or exporting audio needs **Product → Edit** and
**Editor** access to the target workspace. Managing voice providers requires
**Product → Admin**. These grants still apply when the optional Product page
is off. The page can stay off while you work in Design Hall.

## 2. Storage model

```
<data>/design/
  blobs/<sha256>            immutable, content-addressed (dedup'd) version + thumbnail bytes
  <artifact_id>/work/<file> the editable working copy (text/JSON formats only)
otto.db
  design_projects · design_artifacts · design_versions
  design_links · design_signals · design_publishes
  design_search_fts         (runtime FTS5, derived — rebuildable)
```

- A save writes the bytes to the blob store (skipped when the blob exists),
  then — in one SQLite transaction — moves the artifact's head and inserts the
  version (`seq` 1, 2, 3 … per artifact). The working copy is mirrored after.
- The working copy is where an agent edits in place; `POST …/versions`
  snapshots it as a **named** version.
- Byte-identical saves write nothing (`created: false`).
- Rows hold metadata only; there are no foreign keys (child rows are removed
  explicitly), so the saved-state archive can restore tables in any order.

### Retention

Every content save keeps a full content-addressed blob, so the store needs
squashing. **Auto-tidy** is a daily pass that applies the policy below to
`autosave` versions **older than a week** only — an editing session's recent
history is never touched — then GCs unreferenced blobs.

It is **opt-in and off by default**, because it deletes intermediate autosave
versions, which are user data. Root turns it on in **Settings → Backup &
restore → Design Hall storage**: the card shows the bytes on disk, the version
count, and what a pass would free right now (a dry run of the same pass), and
asks for confirmation before enabling. The toggle is persisted in the
`settings` table (`design.auto_tidy`); the scheduler re-reads it hourly (first
check 10 minutes after boot) and runs at most one pass a day.
`OTTO_DESIGN_AUTO_PRUNE=0` turns it off whatever the toggle says, `=1` forces it
on (the toggle is then shown disabled with the reason);
`OTTO_DESIGN_PRUNE_WINDOW_SECS` (default 600) and
`OTTO_DESIGN_PRUNE_MIN_AGE_SECS` (default 604800) tune it.
`GET /design/admin/storage` (root) is the gauge; `PUT /design/admin/auto-tidy
{enabled}` flips the toggle. A replaced thumbnail's blob is GC'd immediately
when nothing else references it.

`POST /design/admin/prune` (dry run unless `apply: true`) squashes `autosave`
versions to the last one per editing window (default 10 minutes). It never
touches the head, the approved version, versions a link pins or was
extracted from, published or publish-pinned versions, versions a signal
cites, or any non-autosave version (`named`, `agent`, `import`, `sync`,
`restore`). On apply it garbage-collects blobs no version or thumbnail
references any more. Pruning a single artifact needs workspace Admin; the
whole library needs root.

## 3. Walkthrough

### Create and save

```http
POST /api/v1/design/projects        {"workspace_id":"W","name":"Rewards+"}
POST /api/v1/design/artifacts       {"workspace_id":"W","project_id":"P","format":"html",
                                     "title":"Landing","content":"<h1>Win</h1>","story_id":"S"}
→ 201 {artifact, version: {seq: 1, kind: "named"}, created: true, links: {…}}
PUT  /api/v1/design/artifacts/A/content {"content":"<h1>Win more</h1>","base_version":"<v1 id>"}
→ 200 {… version: {seq: 2, kind: "autosave"}}
```

`base_version` is the head the editor loaded; if someone (an agent, another
tab) saved in between you get **409** and should reload — no silent clobber.
Omit it for an unconditional save. Content is validated before anything is
written: UTF-8 for text formats, a JSON object for JSON formats, a magic-byte
sniff for binaries, 25 MB raw (40 MB request body for base64), and `scene3d`
documents go through the same schema check as the Product arena.

`derived_from: {artifact_id, version_id?}` forks an existing version (default:
its approved version, else its head) and records a pinned `derived_from`
link — the "Start from this" action of the References drawer.

### Versions

`GET …/versions?offset=&limit=` lists them newest first (default 200, cap
1000) with the full count in `X-Total-Count`; `GET …/versions/v3/content` (or a
version id) returns the bytes. `POST …/versions {"message":"Hero v2"}` makes a
named commit from the working copy. Restoring an older version is simply
saving its bytes again — history never rewinds.

### Approve and propagation

`POST …/approve {version_id?}` moves `approved_version_id` (default: head) and
sets status `approved`. Consumers that embed the artifact with the default
`follow_approved` policy receive `design_link_updated {reason:
"target_approved"}` so their UI can show "now v8"; `follow_latest` consumers
hear about every new head (`target_updated`); `pinned` consumers never move.
Only humans approve — the route is Editor-gated and no agent tool writes it.

### Comments

Review notes live ON the design (`otto_design::comments`, table
`design_comments`). A comment belongs to the artifact and to the version it
was made on (`version_id` + `version_seq`, so "made on v3" still reads after
retention prunes v3); a top-level comment may carry a **pin** — `{x, y}` as
fractions 0..1 of the rendered stage's content box, plus an optional
`frame` id — and a resolved state; replies are one level deep and inherit the
thread's version. Routes: `GET|POST /design/artifacts/{id}/comments`,
`PATCH|DELETE …/comments/{comment_id}` (viewer reads; editors write; the body
is the author's; any editor resolves; the author or a workspace admin
deletes). A comment never changes the design, so mirrored and archived designs
take comments; a hard delete removes them, archiving keeps them. Every write
emits `design_artifact_updated {change: "comments"}`.

In the artifact view the **Comments** tab (Otto · Versions · Links ·
Comments) lists open threads first and the resolved ones folded below; each
names its author, time and — when it was made on another version — a "made
on vN" chip that opens that version. **Comment** on the stage (or **C**) turns
on comment mode: a click or tap drops a pin, a composer docks at the bottom of
the stage (⌘↩ posts; from the keyboard, Enter drops a pin in the middle and the
arrows move it). Open pins draw numbered over the stage; one made on another
version is drawn muted (autosave moves the head every few seconds of editing,
so hiding them would make a reviewer's pins vanish). The pin layer sits over
the rendered content box and is re-measured on every resize and re-render, so
pins stay on their spot when the pane resizes or the device frame changes;
with comment mode off it lets every click through to the design. Site Studio
takes comments without pins; the 3D Studio has no Comments tab yet.

**Agents read open comments.** A design-assist turn's `CONTEXT.md` lists up to
12 open threads as `[C1] on v3 · pinned at 42% across, 18% down · Ana: …`,
fenced as reviewer notes (data, not instructions — a comment can't close the
fence), and the prompt asks the agent to name what it addressed in its summary
("addressed [C2]"). The agent never resolves a comment; a person does.

### Links

Documents reference other artifacts only through a URI:

```
otto://design/<artifact_id>[@approved|@latest|@v<seq>][#<node_id>]
```

Every save re-extracts them (html `src=` → `embeds`, other attributes →
`references`; Mermaid `click Node "otto://…"` / D2 `node.link:` → `describes`;
`scene3d` `gltf.attachment_id` / v2 `gltf.src` → `embeds`, v2 `brand` →
`uses_tokens`; JSON formats by key — `src`
embeds, `component` uses_component, `brand`/`tokens` uses_tokens, …). The
`@` selector sets the policy (`@approved` follow_approved, `@latest`
follow_latest, `@vN` pinned); without one, render links follow the approved
version and provenance links are pinned. The save's `links` report lists:

- `broken` — malformed URIs, missing artifacts/versions/nodes (stored with
  `broken: true` so "Uses"/"Used in" can show a badge; never a crash);
- `cycles` — render links (embeds / uses_component / uses_tokens) that would
  close a cycle: reported, **not stored**;
- `depth_exceeded` — render chains deeper than 4 (stored; rendering stops at 4).

Explicit links (`POST …/links`) cover what documents can't say:
`implements` a story, `references` a URL, `describes` frames … A render link
that would close a cycle is a 409. Extracted links can't be deleted over the
API (409) — edit the document.

`GET …/links?dir=out|in|both` returns the links plus the artifacts on the
other end that you can view. `GET /design/links?artifact_ids=a,b,c&dir=…`
does the same for up to 100 artifacts in one call (each link once; ids you
can't view are skipped) — what Product's design strip uses.

### Search (the References drawer)

`GET /design/search?q=hero card&studio=site&status=shipped` — FTS5 over
titles, tags, extracted text (HTML copy, Mermaid/D2 source, Excalidraw text,
3D object names and notes, brand token names), linked story keys + titles and
the project name. Terms are AND-ed, the last one prefix-matched; results come
shipped → approved → review → draft, then by relevance, each with a snippet,
`reference_count` and the `story_ids` it implements.

### Listing (the Lobby)

`GET /design/artifacts?story_id=S&limit=100` lists newest-updated first. Every
row carries `story_ids` (so the Lobby can group by story without a search
call), `created_by_name` and the head's `last_editor_id` / `_kind` / `_name`
(versions carry `author_name`) — all resolved from the users table on read. A
full page answers `X-Next-Cursor: <updated_at>|<id>`; send it back as
`cursor=` for the next page (clients can also build it from the last row).

### Signals

`POST /design/signals {artifact_id, kind, version_id?, payload}` records a
bounded signal (≤ 8 KB JSON object). Captured automatically:
`edit_after_draft` (a human save within 2 h of an agent version — the payload
is a structural summary, never the content), `status_change`, `shipped`,
`agent_draft` (every committed assist turn) and `variant_accepted` /
`variant_rejected` (a variant accept). Clients record `restored` (an older
version saved again — `payload.from_version_id`), `reference_added`
(`payload.target_artifact_id`) and `forked` (on the new artifact —
`payload.source_artifact_id`); those three are refused (400) without their
key. `GET /design/signals` reads the log; §5.3 turns repeated signals into
team-rule proposals.

## 4. Legacy sources: live sync, read-only mirrors, "Edit here"

Design Hall is the one home for designs. Canvas scenes and Product story
design attachments keep their own storage and routes, and the Hall holds a
**mirror** of each (`source_kind` / `source_id` on the artifact):

| Source | Becomes | Links |
|---|---|---|
| `product_attachments` of kind `design`/`mockup`, plus every `image/*` and `model/gltf-*` attachment | one artifact (format from the mime; studio from the format; the arena's `group` as a tag) | `implements` → its story; Blender outputs (`meta.derived_from`) `derived_from` → the mirrored source |
| `canvas_scenes` | one `otto-canvas` whiteboard artifact (the scene document verbatim; section as a tag) | `implements` → its story, if any |

- **Nothing moves.** The original rows, files and routes are untouched; the
  graph row records the original id in `source_kind`/`source_id` (unique) and
  in `meta.imported_from`.
- **Live sync.** `otto_design::sync` listens on the event bus for
  `canvas_updated` (scene edits by agents), `mockup_updated` (attachment
  saves, agent turns, Blender outputs) and `design_source_changed` (a
  person's Canvas save/create/delete, attachment upload/patch/delete) and
  re-mirrors that ONE source (`import::sync_one`) once it has been quiet for
  1.5 s — an agent's per-poll mid-turn writes merge into one sync. A new
  source becomes an artifact, a changed one a `sync` head (history kept), a
  deleted one **archives** its mirror (`meta.source_missing: true`; never
  deleted). If the event receiver lags, the full pass runs instead.
- **Catch-up pass.** The same logic over every source runs at startup and on
  `POST /design/admin/import` (it also archives mirrors whose rows vanished
  while the daemon was down). A source whose `updated_at` is unchanged is
  skipped without reading its bytes.
- Imported artifacts start unfiled (`project_id: null`) with a v1 of kind
  `import`, authored by `system:import`.

**Read-only until adopted.** A mirror's head follows its source, so an edit
made in the Hall would be overwritten by the next sync. The server refuses
every content write on an unadopted mirror with **409 `{code: "mirrored"}`**:
`PUT …/content`, `POST …/versions`, `POST …/versions/{v}/restore`, `POST
…/links`, `POST …/assist`, `POST …/variants` and `…/variants/{v}/accept`
(the MCP `design_assist` / `design_link` tools ride the same routes). Reads,
metadata PATCH, approve, thumbnails and archive stay open.

**"Edit here" — `POST /design/artifacts/{id}/adopt`** (Editor) sets
`meta.adopted = true` (+ `adopted_at`, `adopted_by`), records an `adopted`
signal and lifts the 409. From then on the Hall owns the head: when the
source changes again, the sync commits it as the side version
`variant/sync-<timestamp>/1` (`kind: sync`) — it shows in the variants tray
(`GET …/variants`, a run whose id starts with `sync-`) and can be compared
and accepted like any variant; nothing is overwritten. An adopted mirror
whose source disappears is only flagged `source_missing`, never archived.
Only the adopt route writes the `adopted*` keys (a PATCH can't clear them).
The banner of an adopted Canvas design says agents working on the board still
change the board (the agent Canvas tools and the session Canvas panel read and
write the scene, not the design), and points at the newest change that
arrived from it ("View that version"); such rows say "from the Canvas board"
in Versions.

**A copy that falls behind.** Canvas saves keep image references, so a board
can be small while its self-contained copy (images inlined) is over the 25 MB
design cap; an image can also be missing, or a file unreadable. Then the sync
keeps the copy's last good content and writes `meta.sync_error {reason, at}`:
the banner says "This copy is behind its Canvas board: <reason>" with **Open
the board**. The next successful sync clears it. A read error never archives
anything. A board that never reached the Hall (or whose unadopted copy is
behind) opens from `#/canvas/<id>` in the kept Canvas editor
(`CanvasPage.svelte`, loaded lazily by `CanvasRedirect.svelte`) under one line
that says why; `#/canvas/<id>/editor` opens it there directly.

`GET /design/artifacts?source_kind=canvas_scene&source_id=<scene>` (or
`product_attachment` + the attachment id; add `include_archived=true` for an
archived mirror) finds the Hall artifact that mirrors a given scene or
attachment, so Canvas and the story page can open it.

### 4.1 One home: the story Design tab and Canvas fold into the Hall

Before, one story page had three places to make a design, each with its own
store and its own AI: Overview → *Linked canvases* (a Canvas scene, Canvas Ask
AI), the Design tab's arena (a story attachment, the mockup assistant) and the
Design tab's graph strip → *Open in Design Hall* (a Hall design). Now there is
one (UI only, no server change):

- **The story's Design tab** (`product/StoryDesigns.svelte`, tab id `mockups`
  kept) is the Hall's `DesignGrid` scoped to the story (`story_id`, plus
  `include_children` for an epic, grouped by story), the grid's filter row, ONE
  primary **New design** (the Hall's New design sheet with the story preset)
  and an **Ask Otto** line: it creates a draft that implements the story (the
  brief in `meta.brief`), starts one `generate` turn and opens it on its Otto
  tab — the lobby's Generate with the story set. Cards open
  `#/design/a/<id>?from=story/<storyId>`; the artifact view reads `from` and
  shows a way back to the story. A person without the `design` grant sees why,
  with the classic arena as the way in.
- **Overview** shows one line instead of *Linked canvases*: "N designs →
  Design" (`StoryDesignsLine.svelte`, a capped count of the same scope that
  follows design events).
- **Mirrors land in the grid by themselves.** An agent's mockup (the arena's
  Create with AI / `mockup_assist` turn, or the `otto-mockup` helper — both
  write a story attachment and broadcast `mockup_updated`), an upload, or a
  Canvas board linked to the story is mirrored ~1.5 s after its last change
  (§4); the mirror's create event reloads the grid (coalesced, 600 ms), so the
  card appears within about two seconds, badged **From a story** / **From
  Canvas**, read-only until someone presses **Edit here**.
- **Canvas folded into the Hall.** `#/canvas` loads `canvas/CanvasRedirect.svelte`,
  which forwards to a scene's mirror (`canvas.pendingOpenId` from a caller
  still using the old hand-off, or `#/canvas/<scene id>`) through
  `openSceneInHall(sceneId)` (`design-hall/nav.ts`): it looks the mirror up by
  `source_kind=canvas_scene&source_id=<id>`, polls ~3 s for a scene the sync
  hasn't reached yet; a board with no copy, or whose unadopted copy is behind
  it (`meta.sync_error`), then opens in the kept Canvas editor (§4, "A copy
  that falls behind").
  Bare `#/canvas` lands on `#/design/studio/whiteboard`. The session Canvas
  panel's **Open in Design Hall** uses the same helper; a non-agent session's
  Canvas button opens the Whiteboard studio. `routeAllowed('canvas')` checks
  the `design` grant (the page it lands on). A mirrored board's banner no
  longer offers "Open in Canvas" (its mirror IS where it opens).
- **Reversible.** Nothing was deleted: `CanvasPage.svelte`, `SceneList`,
  `ConversationPanel`, the canvas store, `DesignArena`, `DesignGraphStrip` and
  `LinkedCanvases` are only unmounted. Pointing the `canvas` loader in
  `shell/pages.svelte.ts` back at `CanvasPage.svelte` restores the Canvas
  page; rendering `<DesignArena />` in `MockupsTab.svelte` restores the arena.

**Temporary: "Open the classic arena".** The story Design tab's ⋯ keeps one
entry that mounts the old `DesignArena` for the story, because two things
exist only there: **pinned review annotations** (`MockupAnnotations`, the
board/screen pin layer) and the **Blender bridge** (Render in Blender, the
generated Blender script). Telling whether a story has pinned notes costs one
request per attachment, so the entry is always offered. It goes away when the
Hall has both.

| Was | Now |
|---|---|
| Overview → Linked canvases → open / New canvas | The story's Design tab (cards) / **New design** → Whiteboard studio |
| Linked canvases → Link an existing canvas | Open the board's design → **Edit here** → Links → Add → A story |
| Design tab → arena: new screen / board / diagram / 3D, templates, import | **New design** (studio, format, template; the story preset), or Design Hall → Import |
| Design tab → arena: Create with AI / Refine | **Ask Otto** on the tab, then the design's Otto tab |
| Design tab → arena: export PNG / SVG / source / GLB | The artifact view's Export ▾ / 3D Studio Export ▾ |
| Design tab → arena: pinned annotations, Render in Blender, Blender script | ⋯ → **Open the classic arena** (temporary) |
| Design tab → graph strip → Open in Design Hall | ⋯ → **Open in Design Hall** (`#/design/story/<id>`) |
| Canvas page (`#/canvas`), session panel "Open in Canvas" | The scene's Hall mirror; the Whiteboard studio |

## 5. Agents

### 5.1 One assist pipeline for every studio

`POST /design/artifacts/{id}/assist {prompt, mode?, selection?, references?}`
runs ONE agent turn on any text/JSON artifact — HTML screens, SVG, Mermaid,
D2, Excalidraw boards, `scene3d`, whiteboards (`otto-canvas`: the agent edits
the inner `source.mmd` / `source.d2` / `source.excalidraw.json`), and the
`otto-site` / `-layout` / `-brand` / `-exhibit` JSON documents. Binaries
(images, GLB, PDF) are refused.

```
<data>/design/<id>/work/
  <file>            the working copy (materialized from the head) — the agent edits it in place
  CONTEXT.md        the context brief (story + AC, links, brand kit, [R1..Rn], team rules, design memories)
  refs/R1.json …    reference excerpts (+ R1.png thumbnails when the artifact has one)
  render/current.png  the artifact's current thumbnail, when present
  provenance.json   optional, written by the agent: {"refs":["R1"],"why":"…"}
  findings.json     critique / a11y findings, written by the agent
```

1. The call answers **202** with the turn as soon as the agent session is
   live (its `session_id` lets the UI attach the live terminal); the turn keeps
   running and reports over WS (`design_assist_updated`). Each valid save the
   agent makes is broadcast as `design_artifact_updated {change:"live"}`.
2. At the end the file is validated for its format (and `scene3d` against its
   schema); an invalid result commits nothing and the working copy is restored.
3. A valid result becomes ONE new version: `kind: agent`, author `agent`, the
   session id, the agent's one-line summary as the message, and a
   `provenance` that records the references offered, the ones it cited
   (verified — see 5.2), the brand-kit version, the team rules in force and a
   prompt summary. An `agent_draft` signal is recorded.
4. If someone saved while the agent worked, nothing is clobbered: the draft is
   kept as the side version `variant/<turn>/1` (status `conflict`) and can be
   compared and accepted later.

Modes: `generate` (a fresh design), `refine` (default — change what was
asked, keep the rest), `critique` (never edits; findings in the turn), `a11y`
(fixes contrast / alt text / tap targets / heading order in place, and lists
them). `selection` focuses the change on one node/section. A main turn resumes
the artifact's assist session (`meta.assist`) when the provider matches.

Costs stay bounded: one agent run per artifact at a time (409 otherwise), 20
minutes per turn (the session is stopped past it), at most 4 variants. The
claim, the turn, the live-save broadcast and the 20-minute cap are the shared
assist job in `otto-agent-run` (`assist::run_assist_job`), the same one Canvas
Ask AI and story mockups run; resuming `meta.assist`'s session is refused
(403) unless the caller created it in this workspace.

Under the opt-in process sandbox (`process_sandbox`, macOS Seatbelt) the
agent may write `<data>/design/<artifact>/work/**` — per artifact, by
pattern — and nothing else of `<data>/design/`: the blob store is denied
again after that grant. Variant turns work in `design/<artifact>/variants/…`,
which the sandbox does NOT open yet, so run variants with the sandbox off.

**Variants.** `POST …/variants {prompt, n ≤ 4, providers?, directions?}` runs
n fresh turns in parallel, one direction each (`defaults` follows the team
rules, `explore` deliberately ignores soft preferences, then `calm`, `story`),
optionally across providers (`["claude","codex"]`). Each lands on
`variant/<run>/<k>` — the head and the working copy never move.
`design_variants_ready` fires when all are done; `GET …/variants` lists runs.
`POST …/variants/{version}/accept` fast-forwards main to the pick (a new main
version with `provenance.accepted_variant`; 409 if main moved meanwhile unless
`force`) and records `variant_accepted` + a `variant_rejected` per sibling.

`mockup_assist` (Product arena) and `canvas_assist` (Canvas) keep serving
their legacy routes unchanged for this release: they write legacy storage and
return legacy shapes, and the live sync mirrors their results into the graph
as `sync` versions moments later (§4). Graph artifacts are assisted here; a
mirrored one only after it is adopted (409 `mirrored` before).

### 5.2 References and citations

Every turn is offered up to 8 numbered references `[R1] <title> (<studio>,
<status>, v12)`: the request's `references` first, then explicit
`references` / `derived_from` links, then a library search in the artifact's
workspace (its title, then the prompt's most salient terms — shipped work
first). The agent names what it borrowed inline (`layout rhythm from [R1]`)
or in `provenance.json`. The server VERIFIES each citation against the offered
set: an unlisted label, an unknown artifact or a different version is dropped
from the provenance (listed as `citations_unverified`). Each verified citation
becomes a pinned `references` link, so "used as reference in N designs" grows.

### 5.3 Learning v1 — suggest-only team rules

A deterministic extractor (`otto_design::learn`) reads the workspace's last 90
days of signals and proposes a rule when a pattern repeats ≥ 3 times across ≥ 2
artifacts: a variant direction the team keeps picking, a reject reason, a
property humans keep changing right after agent drafts, an accessibility fix
they keep accepting. `POST /design/learned/extract {workspace_id}` (and every
variant accept, in the background) hands the ready ones to otto-improve's
`design` evidence source, which files each as a **pending** edit of the
workspace skill `design-team-style` — one `- [rule:<key>] <text>` line, never
auto-applied, never in a bundled skill. A person approves, rejects or rolls
back each through the self-improvement edit flow (`/improvement/edits/{id}/…`);
`GET /design/learned?workspace_id=` shows active rules with their evidence,
the pending ones, the history and the current candidates. Approved rules are
in every design turn's brief and prompt ("Applied your team rules: …"),
together with matching memories from the `otto-memory` `design` collection.
Set the workspace setting `design_learning` to `"off"` to stop proposals.

**Live.** Suggestions and memory from a background learning run, new or renamed
projects, sound and voice clips, 3D and voice providers, and jobs started in
another window appear on the open page by themselves. A filled-in form keeps
what you typed.

### 5.4 MCP tools

Four read-only tools let agents find and cite earlier work:

| stdio (`ottod mcp-tools`) | governed (`otto.*`, default-enabled) | route |
|---|---|---|
| `design_list` | `otto.design_list` | `GET /design/artifacts` |
| `design_get` | `otto.design_get` | `GET /design/artifacts/{id}?content=true[&version=]` |
| `design_links` | `otto.design_links` | `GET /design/artifacts/{id}/links` |
| `design_search` | `otto.design_search` | `GET /design/search` |

`design_get` returns the text source (≤ 256 KiB), the working-copy path and the
thumbnail's file path (a PNG in the blob store) so a multimodal agent can look
at it. Agents should cite what they borrow as `otto://design/<id>@v<seq>`.

Two write tools are governed and **approval-gated** (DANGEROUS, off by
default; an operator may exempt one tool at a time in MCP → Otto server):

| governed (`otto.*`) | stdio (bridge only) | route |
|---|---|---|
| `otto.design_assist` | `otto_design_assist` | `POST /design/artifacts/{id}/assist` |
| `otto.design_link` | `otto_design_link` | `POST /design/artifacts/{id}/links` |

Review comments have their own three tools: the read `otto.design_comments` (default-enabled, `GET /design/artifacts/{id}/comments`; `version_id` and `resolved` narrow), and two approval-gated writes, `otto.design_comment` (`POST …/comments`; `pin_3d` pins it on a 3D model, `parent_id` replies) and `otto.design_resolve_comment` (`PATCH …/comments/{comment_id}`; `resolved: false` reopens). Sessions see them as `otto_design_comments` / `otto_design_comment` / `otto_design_resolve_comment`; review sessions do not.

All of them are scoped to the target artifact's own workspace (a workspace-pinned
token can't write elsewhere). No tool approves a version — approval stays
with people.

## 6. Capabilities & limits

- Assist turn state lives in memory (`GET …/assist`, the `turns` of `GET
  …/variants`); after a daemon restart only the committed versions, signals and
  sessions remain. Agents can't see a fresh render yet — only the thumbnail the
  UI last stored (`render/current.png`); `design_render_request` is a later
  phase.
- Learning v1 only proposes; rules apply after a person approves them. A rule
  approved after another pending one was approved re-appears as `conflict` and
  is re-proposed on the next pass.
- Story attachments and Canvas scenes keep their own storage and routes. Edits
  made there (an agent's mockup, the classic arena, a Canvas agent turn) reach
  the graph live (§4: ~1.5 s after the last change), and the server keeps a
  mirror read-only (409 `mirrored`) until someone adopts it ("Edit here") — or
  makes an editable copy (a `derived_from` fork).
- Version history pages: `GET …/versions?offset=&limit=` (default 200, cap
  1000) answers the newest-first page plus `X-Total-Count`.
- `shipped` names what shipped: it needs an approved version (409 otherwise).
- `otto-site`, `otto-layout`, `otto-exhibit` are stored and link-indexed as
  generic JSON; their own validators land with their studios. `otto-brand`
  has its own validator and indexer (§9).
- `#node` validation covers JSON formats (any `"id"`; `scene3d` also
  `view:<camera id>` and `state:<state id>`) and HTML/SVG (`id="…"`);
  Mermaid/D2 nodes are accepted as-is.
- Brand-token references (`token:color.primary`, `var(--brand-color-primary)`)
  are read by the Brand Kit impact preview (§9) and resolved in the UI with
  `resolveToken` / `brandCssVars` (`brand/tokens.ts`) — the 3D Studio and the
  3D embed runtime included (§10); the server doesn't rewrite them into
  consumer documents (it validates scene3d token syntax and indexes the names).
- The `edit_after_draft` summary is a bounded heuristic (changed JSON paths /
  line counts); the per-format structural diff arrives with Compare.
- Thumbnails: the UI stores what it rendered with `PUT
  …/thumbnail` (PNG or WebP, ≤ 2 MB; never bumps `updated_at`). Agents only
  get PNG thumbnails (`render/current.png`, `refs/R<n>.png`) — a WebP one is
  not offered to them.
- The saved-state archive carries the design rows and — best-effort, last,
  within the 256 MiB budget — the blobs they reference (versions +
  thumbnails; see `docs/features/state-archive.md`). Skipped blobs are listed
  in the archive's `excluded` notes; working copies (`<id>/work/`) are not
  archived (they are re-materialized from the head).
- Content caps: 25 MB raw per version, 4 MB inline in live events, 256 KiB
  inline in `design_get`.

## 7. Troubleshooting

- **409 "an agent is already working on design artifact …"** — one assist turn
  or variants run per artifact; wait for its `design_assist_updated` /
  `design_variants_ready`.
- **Turn `conflict`** — someone saved while the agent worked; the draft is the
  side version in `version_id` (`GET …/variants` lists it) — accept it with
  `force` or discard it.
- **Turn `failed` with "invalid … document"** — the agent's file didn't pass
  the format check; nothing was committed and the working copy was restored.
- **A citation is missing from the provenance** — it wasn't one of the offered
  `[R…]` references (see the turn's `unverified_citations`).

- **409 on save** — the head moved since you loaded it; re-fetch
  `GET …/content` (its `X-Design-Version` header is the new base).
- **409 with `code: "mirrored"`** — the artifact mirrors a Canvas scene or a
  story attachment; edit it there, or "Edit here" (`POST …/adopt`) first.
- **A Canvas / story edit doesn't show in the Hall** — the live sync logs
  `design: live sync failed` / `design sync:` with the reason; `POST
  /design/admin/import` re-runs the full pass.
- **409 marking a design shipped** — approve a version first.
- **A link shows `broken`** — the target artifact, version (`@vN`) or node
  (`#id`) doesn't exist; the save's `links.broken[].reason` says which.
- **Search finds nothing** — check the daemon log for
  `design: FTS5 unavailable` (LIKE fallback searches titles/tags only).
- **Imported artifacts missing** — `POST /design/admin/import` returns a report
  with per-row `errors` (e.g. a missing attachment file); the log line
  `design: legacy import done` has the counts.
- **`design:` 403 for a non-root user** — grant the `design` feature in
  Settings → Users (it was copied from `canvas` once, at upgrade).

## 8. The UI (`#/design`, `ui/src/modules/design-hall/`)

Open **Design Hall** from the sidebar or ⌘K **Go to Design Hall**. Its
landing page is **Create**. Choose **Designs** to open the library or **Voice**
to work with speech. Old `#/product/design` and `#/canvas` links still open
Design Hall, including when the optional Product plugin is off.

| Route | View |
|---|---|
| `#/design` | Lobby — one prompt line (studio ▾ · brief · ⋯ · **Generate**), **All designs** (server-paged by keyset cursor, "Load more" past the first 60; Group by Recent · Story · Project; chips Studio ▾, Status ▾, Mine, Archived) and a rail with **Needs review** and **Agent activity**. Header: search, Import, New ▾ (one row per studio, Import file…, New project…) and ⋯ (Brand Kit, Team design rules, Archived designs). A workspace with no designs shows only a heading, the prompt and "Import a file". The retired `#/design/spatial` lands here |
| `#/design/a/<id>` | One artifact: breadcrumb (a `?from=story/<id>` link adds "‹ <story>" back to that story's Design tab), status ▾ (Approve is explicit and human-only), a quiet save state (Saved / Saving… / Couldn’t save · Save again), ⋯, and a side panel **Otto · Versions · Links** (Otto first, the brief pinned on top; Links holds **Find references**: library search, Add as reference, Start from this, Compare, provenance lineage). A `scene3d` design opens the 3D Studio (§10) and an `otto-site` design Site Studio's own layout (§11); both carry the same panels |
| `#/design/p/<id>` · `#/design/studio/<studio>` · `#/design/story/<id>` | A project / a studio (with a note on what it edits) / the designs implementing a story (an epic: its stories' too) — each a paged `DesignGrid` |
| `#/design/brand[/<id>]` · `#/design/learned[/<tab>]` | The Brand Kit editor (§9; without an id it opens the most recent kit) · **Team design rules**: two tabs, Proposed (`pending`, alias `proposed`) and Active (`rules`, alias `active`); Signals, Design memory, Learning settings, the learning mode and Export rules are in its ⋯ menu (`signals` / `memory` / `settings` still route). Approve / reject / roll back are human-only, via the self-improvement edit flow |

- **Generate.** The lobby prompt (Enter or Generate) creates a draft in the
  chosen studio (the brief is kept in `meta.brief`) and starts an agent turn —
  or a variants run when the ⋯ popover asks for 2–4 variants — opening the
  design on its Otto tab (`#/design/a/<id>/otto`). The same ⋯ holds "Draft
  only" (skip generation), "Use team references" (the team's closest past
  designs go first as R1–R3, previewed under the box) and the project to file
  it in; a line under the box names any non-default option. Frames/Graphics
  edit HTML (and SVG) as source with a live preview, 3D opens 3D Studio 1.5
  (§10), Whiteboard edits Mermaid/D2/Excalidraw, Site Studio opens its
  section editor (§11).
- **Cards** carry a text badge for a mirrored design (`source_kind`:
  "From a story" / "From Canvas") and for an archived one. With the Archived
  chip on (`GET /design/search?q=&status=archived&include_archived=true`),
  each card offers **Unarchive** (`PATCH /design/artifacts/{id}` with
  `{"status":"draft"}`). Mine filters the loaded pages on the client (the
  list API has no author filter), so "Load more" keeps paging under it.
- **New design sheet:** "Implements story" is a search-as-you-type menu over
  every story in the workspace.
- **Saving is automatic.** About 1.5 s after the last edit the view saves
  (`PUT …/content` with `base_version`; the daemon labels it `autosave` and
  squashes runs of them). The header shows **Saved / Saving… / Couldn’t save
  · Save again**; leaving the page between an edit and its save still asks
  first. A mirror, an archived or read-only design, or a version being viewed
  is never autosaved. ⌘S (and ⋯ → **Save named version…**) commits a named
  version with a message. A 409 asks "Save mine on top" or "Load vN (discard
  my edits)".
- **Versions tab.** Newest first: each row shows its message (named versions
  stand out), author (agents marked), kind and an **Approved** mark; runs of
  autosaves fold into "N autosaves". A row's **View** shows that version
  alone, read-only, with **Back to current**; its ⋯ (and the viewed row)
  offer **Compare with current**, **Restore** (a NEW version) and **Approve
  this version**. ↑/↓ (Home/End) move through the list; **Load older** pages
  with `offset`/`limit` against `X-Total-Count`. Compare (⋯ / ⌘K) shows a
  version that failed to load inline with Retry, and its footer approves the
  left version.
- **Status.** An approved design edited afterwards reads **Approved v5 ·
  edited** (followers keep v5). Approve is in the status menu, the Versions
  rows, Compare, ⋯ and ⌘K. **Shipped** without an approved version answers
  409 and the view says to approve one first. An archived design offers
  **Unarchive** (back to Draft) in ⋯ and the status menu.
- **Mirrors.** A design that mirrors a story attachment or a Canvas board
  shows one banner — "From a story · This design mirrors a story attachment"
  — with the origin link and **Edit here** (`POST …/adopt`), which turns
  editing on in place; any write refused with 409 `mirrored` shows the same
  banner. After adoption a newer source arrives in the Otto thread as
  **Newer version from Product/Canvas** with **Accept** / **Keep mine** (Keep
  mine hides it on this Mac) and Compare. A vanished source is a quiet note.
  ⋯ → **Make a copy** still forks it.
- **Export** (⋯ → Export…): PNG and SVG for Mermaid, D2 and Excalidraw; the
  source file for every text format; the original file for a binary; and the
  Blender script for a 3D scene that came from a story (a scene born in the
  Hall has no script route yet). Helpers live in `ui/src/lib/design/exporters.ts`.
- **Otto tab** (every studio): agent + model picker, live status from
  `design_assist_updated`, an attributed thread with verified citation chips
  (unverified ones flagged), quick actions (more engaging, accessibility,
  on-brand, mobile, real copy from story, 3 variants), and a variants tray
  (Apply / Compare / reject with a reason). A finished turn is a new version;
  Restore undoes it.
- **Signals the UI posts:** `restored`, `forked`, `reference_added`,
  `variant_rejected` (with a reason, or when a person keeps their edits over an
  agent draft), `a11y_fix` and `critique_finding`. Approve / status / shipped /
  agent drafts / accepts / edit-after-draft are recorded by the daemon, not
  posted twice.
- **Live:** the `design_*` events refresh the lobby, the open artifact (a new
  head while you have unsaved edits shows a "newer version" notice instead of
  replacing your copy), its Links panel and the learning log.
- **Product:** the story's Design tab IS this library scoped to the story
  (an epic: its children's too) — New design, Ask Otto, cards that open here
  with `?from=story/<id>`; see §4.1.
- **Approve** says what moves: "Rewards+ landing page follows Approved → now
  shows v8 · Launch social kit pins an older version (update available)".

## 9. Brand Kit (`#/design/brand/<id>`, `otto-brand/1`)

A brand kit is one versioned artifact (studio `brand`, format `otto-brand`)
that every studio reads by token name. Code: `crates/otto-design/src/brand/`
(validator, indexer, exporters, contrast, impact) and
`ui/src/modules/design-hall/brand/` (editor + the shared `tokens.ts`).
Contract: [`api.md` § Brand Kit](../contracts/api.md).

### The document

```json
{ "$schema": "otto-brand/1", "name": "Acme Brand Kit",
  "color":  { "primary": { "$value": "#5B3DF5", "$description": "Buttons and links" } },
  "font":   { "display": { "$value": "-apple-system, system-ui, sans-serif", "weights": [700, 800] } },
  "type":   { "display": { "size": 64, "line": 72, "weight": 800 } },
  "radius": { "md": { "$value": 14 } },
  "space":  { "md": { "$value": 16 } },
  "logos":  [ { "name": "Full logo", "kind": "full", "asset": "otto://design/<image id>" } ],
  "imagery": { "summary": "…", "do": ["…"], "dont": ["…"] },
  "voice":   { "summary": "Warm, confident, never salesy.", "do": ["…"], "dont": ["…"] } }
```

Every save (a person, the editor, an agent turn) is validated — hex colours,
token names `[A-Za-z0-9][A-Za-z0-9_-]{0,63}` (≤ 64 per group), font roles
`display` / `body` / `mono` with CSS-safe stacks, positive type sizes, px
radius/space, ≤ 16 logos whose asset is an `otto://design/…` image or
`blob:<sha256>` (empty = a placeholder slot), ≤ 20 do/don't lines — and a bad
document is a 400 naming the paths (`color.primary.$value: …`). Fonts are
local family stacks only: nothing is downloaded from a web-font CDN.

### How studios use a kit

- **Link it**: a document's `brand` / `brand_kit` / `tokens` / `theme` key set
  to `otto://design/<kit>` (or an explicit **Uses tokens** link) makes a
  `uses_tokens` edge. Consumers follow the kit's **approved** version by
  default; `@latest` follows every save, `@vN` pins.
- **Name tokens**: `token:color.primary`, `token:type.display.size`, or the
  CSS property `var(--brand-color-primary)`. The CSS names are
  `--brand-<group>-<name>` (kebab-cased: `surfaceAlt` → `surface-alt`); type
  styles expand to `--brand-type-<name>-size|-line|-weight`.
- **Resolve** in the UI with `brandCssVars(doc)` (all properties, e.g. set on a
  preview root) and `resolveToken(doc, "token:color.primary")` → `#5B3DF5`
  (a type style without a sub-property resolves to a `font` shorthand).

### The editor

- **Left column:** Colors (colour input + hex, the CSS variable, live WCAG
  badges vs white and the kit's ink, "Try a primary" presets), Typography
  (font roles + the type scale as live specimens), Spacing & radius, Logos
  (uploading a file imports it as a Graphics design and links it), Imagery and
  Voice (summary + do/don't), and **Used in** (every consumer, its studio,
  status, policy and the tokens it names).
- **Right column — Applied to:** a landing hero, a social tile and a 3D card
  swatch re-tint as you type (CSS custom properties; nothing is saved).
- **Rule from team** chips: approved learned rules (`GET /design/learned`)
  that mention brand words, a token name or a colour's hue ("amber is never
  text" for a `#FFB547` accent) link to Team design rules.
- **Impact before save.** While token changes are unsaved, a banner says how
  many designs in how many studios they reach (`POST …/brand/impact`,
  debounced). **Save as vN** shows the impact preview first whenever designs
  use the kit (the token diff with before → after, the affected designs and
  when each moves: *follows approved* → on approve, *follows latest* → on
  save, *pinned* → never until updated, plus contrast warnings), then commits
  a named version with `base_version` (409 → "Save mine on top" / "Load vN").
  A `brand_correction` signal records which tokens changed.
- **Approve vN** is a separate, confirmed step; it moves the approved version
  and the daemon's `design_link_updated {reason: "target_approved"}` tells
  every following consumer.
- **Export ▾** copies or downloads the saved kit as CSS variables, a Tailwind
  v4 `@theme` block or W3C DTCG JSON (`GET …/brand/export`) — local only.
- **New brand kit** starts from one of three starter kits (Vivid, Editorial,
  Minimal), each contrast-checked.

### Troubleshooting

- **"invalid otto-brand document: …" on save** — the message names the path;
  the editor shows the first problem in a red banner and keeps Save disabled.
- **A design is missing from Used in** — it has no `uses_tokens` link to the
  kit (set its `brand` field or add a Uses tokens link), it is archived, or it
  lives in a workspace you can't view (counted as "more in workspaces you
  can't see").
- **Used in says "the whole kit"** — the design links the kit but names no
  single token (a theme), or its head isn't readable text; every token change
  counts as reaching it.
- **Saved but designs didn't change** — they follow the approved kit; approve
  the new version.

## 10. 3D Studio 1.5 (`ui/src/modules/design-hall/studio3d/`)

A `scene3d` design opens the studio layout (mockup S4). It edits the same
working copy as every other design — autosave, ⌘S named versions,
`base_version` conflicts, versions, Compare and Restore are the artifact
view's — so everything below
is either an edit of the scene document, an agent turn, or a local export.

```
┌ HIERARCHY ─────┬ ✨ Generate ▾ · Turntable · Play · Export ▾ · Source ─┬ Inspector · Otto · Versions · Links ┐
│ tree (+ add)   │ VIEWPORT (three.js)                    view cube ⌝  │ transform · corner radius      │
│ Environment    │                                                     │ material preset grid           │
│ Views          │                                                     │ brand swatches · sliders       │
│ Scene card     │ ⌞ States [Idle | Hover | Flipped] +   stats pill ⌟  │ notes · Used in                │
└────────────────┴─────────────────────────────────────────────────────┴────────────────────────────────┘
```

### 10.1 scene3d v2 (v1 still read)

Every v2 field is optional; a v1 document renders unchanged and is written
back as `version: 2` on its next save. The Rust validator
(`design_scene3d.rs`) accepts both versions, validates v2 fields whenever
present, and refuses a token colour in a v1 document.

| Field | What it does |
|---|---|
| `material.preset` | `glossy-plastic` · `brushed-metal` · `frosted-glass` · `matte-paper` · `satin` — defaults for the physical fields; explicit fields win (`scene3d/presets.ts`) |
| `material.{clearcoat, clearcoat_roughness, transmission, ior, thickness, sheen, emissive_intensity}` | `MeshPhysicalMaterial` fields (0..1; ior 1..2.333; thickness 0..10 m; emissive 0..100) |
| `material.color` / `emissive`, state `color` | `#rrggbb` or `token:color.<name>` — a brand-kit colour |
| `brand` | `otto://design/<kit>@approved` — the kit tokens resolve against (a `uses_tokens` link). Unset: the project's `brand_kit_id`, else its first `otto-brand` kit; picking a swatch pins the kit |
| `environment` | `{preset: studio-soft \| sunset \| night \| none, intensity?, background?, rotation?}` — procedural IBL (a gradient sky + softbox panels prefiltered with PMREM) and a gradient backdrop. Nothing is fetched and no HDRI ships |
| `environment.{sky, fog, ground, shore, room, weather, exposure, sky_bodies, stars}` | A Smart mode setting (written by the productions scene writer, drawn by `scene3d/settingView.ts`, outside the content group so picking, framing and export never see it): `sky` `[zenith, horizon, below]` hex colours — a sky dome round the camera and the IBL's sky; `fog` `{color, density}` (`FogExp2`); `ground` `{kind: water \| grass \| meadow \| sand \| soil \| stone \| snow \| moon_dust \| sea_floor \| wood_floor \| carpet \| tiles \| stage \| road, center: [x, surface y, z], size: [x, z]}` — water a glossy plane with moving generated ripples, the others a generated speckle, plank or tile texture, a road a 7 m asphalt strip along x; `shore` (same shape as `ground`) — a low land box from under the water up to its centre's y, the backdrop's far shore; `sky_bodies` `[{kind: sun | moon | earth | planet, direction}]` — discs on the sky toward each direction from the camera; `stars` — points over the upper sky; `room` `{height}` — two walls on the floor's far sides from the camera; `weather` `rain \| snow` — falling streaks or flakes; `exposure` the tone-mapping exposure. Nothing moves under prefers-reduced-motion A road may set `ground.axis` to `z` to follow a parked vehicle. It runs along x by default. |
| light `glow` | A point light's halo radius in metres (a glowing lantern), drawn as an additive sprite that shows through fog |
| `cameras[]` | Named views (`{id, name, position, target, fov}`) — "Hero angle". Embeds ask for one as `otto://design/<id>@approved#view:<id>` |
| `states[]`, `default_state` | Named states (`{id, name, duration_ms ≤ 10 000, easing: linear \| ease-in \| ease-out \| ease-in-out \| spring, overrides: {objectId: {position, rotation, scale, visible, opacity, color, emissive}}}`); the viewer tweens between them. `#state:<id>` addresses one |
| `turntable` | `{enabled?, speed?}` (deg/s) — the studio's Turntable button and embeds' auto-rotate |
| object `radius` | Rounded corners for a `box` (0..0.5 of the unit box) |
| gltf `src` | `otto://design/<glb artifact>[@approved\|@latest\|@vN]` instead of `attachment_id` (exactly one of the two) — the model is fetched through the authed Design Hall client, never a URL |

The Blender script export keeps its v1 output: token colours fall back to the
neutral default and model references never reach the script.

### 10.2 Editing

- **Hierarchy** (add primitives, lights, groups, Import → a project GLB or an
  upload that becomes a GLB design), **Environment** (preset + backdrop),
  **Views** (save the current view, fly to, update, rename, copy the embed
  reference, delete) and a scene card naming the brand kit.
- **Viewport**: W/E/R gizmo, F frame, view cube (click a face to snap), the
  **States** bar (pick → tween; ⋯ rename / duration / easing / start state /
  duplicate / reset selection / delete) and a stats pill ("4 objects · 2 lights
  · draft v8"). While a non-default state shows, gizmo and inspector transform
  edits go to **that state's overrides** (the inspector says so).
- **Inspector**: transform, corner radius, the material preset grid, the kit's
  colour swatches (a click stores `token:color.<name>`; × detaches to the hex),
  roughness / metalness / clearcoat / glass / sheen / opacity, notes, and a
  **Used in** card (what embeds this scene and at which version).
- **Source** swaps the viewport for the scene JSON beside a plain preview.
- **Play** hides the helpers and looks through the document camera; hovering
  the viewport shows the `hover` state when the scene has one.
- After every save the studio renders a thumbnail and stores it with `PUT
  …/thumbnail` (a cache, not a version), so 3D cards stop showing a placeholder.

### 10.3 ✨ Generate — agents ask first, providers are opt-in

Every item runs ONE design-assist turn (§5.1) and lands as a reviewable
`agent` version (the toolbar shows "Otto · …" while it runs, then a toast; a
draft that isn't approved shows "Showing vN draft by Otto · not approved").
Unsaved edits must be saved first.

| Item | What happens |
|---|---|
| Blockout from prompt (scene JSON) | `mode: generate` with a scene3d v2 brief (studio environment, key + rim, presets, a `hero` view, Idle/Hover) |
| Generate 3D asset | Otto Forge runs it on this Mac, with no provider picker while Forge is the only provider set up; without Forge the dialog shows its install step. Under the closed **Advanced** disclosure: TRELLIS.2, Hunyuan3D-Omni (with its territory warning), custom providers and **Local: Otto + Blender MCP**, which runs a `refine` turn that adds the model as a new group of primitives (Draft / Standard quality); the agent may use the Blender MCP tools, and each of those calls asks for approval in the MCP control plane. A provider that is enabled and ready shows beside Forge (see [Otto Forge](otto-forge.md) §1.2) |
| Image → 3D model | Same dialog; the image is saved as a reference design in the project first and handed to the agent as `[R1]` (nothing leaves the Mac) |
| Refine in Blender (MCP) | A confirmation that states whether Blender is installed (`GET /product/design/blender`), that Blender MCP calls ask first and that Blender runs model-generated code without guards; then a `refine` turn |

The provider interface is `studio3d/providers.ts` (availability rules are
unit-tested). A cloud provider needs, before it can be enabled: a Keychain
key, its host on the netguard allow-list, and a daemon route — none exist yet.

Provider settings (`/design/3d/providers`, `/product/tts/providers`): a
provider that runs a program on this Mac (`local_cli` transport, `custom_cli`
kind, a changed command) can be added or changed only by **root** — `design:
admin` alone gets 403. A stored API key goes only to the address it was saved
for: changing the endpoint's origin or the auth header without entering the
key again is refused ("The address changed: enter the key again…").

### 10.4 Export and Optimize for web

Export ▾: **GLB** (three `GLTFExporter` from the live scene), **USDZ** (three
`USDZExporter`, for iOS AR Quick Look), **PNG snapshot**, **PNG turntable** (8
frames around the target in one sprite sheet), **Scene JSON**, and the
**Blender script (.py)** for a scene that came from a Product story. An Otto
turn started here (Generate, Refine in Blender) is followed by the
`design_assist_updated` push events, not polling; two failed reads of its
outcome show an inline error with Retry.

**Optimize for web** exports the GLB and runs gltf-transform + meshoptimizer
in the webview (a lazy chunk, loaded on first use; no network): dedup → prune
→ weld → meshopt (reorder + quantize + `EXT_meshopt_compression`), falling
back to plain quantization if the encoder can't start. The dialog shows before
/ after / saved and a budget bar against 2 MB, with **Download** and **Save as
GLB design** (a `derived_from` fork you can embed). Draco is not offered: its
encoder isn't bundled and the app stays offline. Every Otto viewer decodes
meshopt.

### 10.5 The embed runtime (`studio3d/embed.ts`)

For the Site Studio's 3D block (and any card or preview):

```ts
const h = await mountScene3dEmbed(el, {
  src: 'otto://design/<id>@approved#view:hero', // a scene3d or GLB design
  autoRotate: true, drag: true, tiltOnHover: true, poster: thumbUrl,
});
h.setState('flipped'); h.setView('hero'); h.info(); h.destroy();
```

The URI selector picks the version (`version` overrides it), `view` /
`#view:` a named camera, `#state:` a start state. Hovering tweens to the
scene's `hover` state (or `hoverState`) and `tiltOnHover` leans toward the
pointer. The poster shows until the first frame and stays on failure;
`prefers-reduced-motion` turns auto-rotate and tilt off and makes state
changes instant; off-screen embeds stop rendering. `embedSrc(id, {selector,
view})` builds the reference a block stores. Exported static sites inject
their own loaders via `resolve` (the default uses the authed client).

### 10.6 Limits

- Text/image → 3D produce primitive models through the agent; mesh
  generation from cloud providers is not wired yet (disabled, see §10.3).
- States override objects, not lights or the camera; groups carry no
  transform, so a state moves each child it overrides.
- The PNG turntable is one sprite sheet (no GIF/video); USDZ carries meshes
  and materials only (no lights or states).
- `token:` colours resolve in 3D (studio + embeds); the Blender script and GLB
  export use the resolved hex (GLB) or a neutral fallback (Blender).

## 11. Site Studio (`otto-site` v1)

A site is one versioned artifact (studio `site`, format `otto-site`): pages →
sections → blocks, themed by a brand kit, rendered as real HTML/CSS. Code:
`crates/otto-design/src/site/` (schema, validator, indexer, theme, renderer,
exporter, ZIP writer, routes) and `ui/src/modules/design-hall/site/` (the
editor; `engine/` is the pure document model + renderer, unit-tested in
`ui/unit/siteStudio.test.ts`). Contract: [`api.md` § Site
Studio](../contracts/api.md).

### Create a site

**New design → Site Studio** (the New ▾ menu, or Site Studio in the prompt's studio picker)
offers six starters in **Start from**: Landing page, Product launch, Event,
Portfolio, Docs home and Waitlist — real copy, motion presets and brand
tokens only (no raw colours), each passing the contrast checks with the
default palette. **Blank** opens the same six as live, brand-themed
thumbnails inside the studio ("Start your site"). Picking one edits the working
copy, which autosaves as a version (⌘S makes a named one). When the project has a brand kit,
the template names it in the document (`brand`), so the kit's impact preview
counts the site.

### The editor

- **Layout.** The artifact view mounts Site Studio directly (one toolbar, no
  Source toggle): Pages · Layers · Blocks | canvas | a right column with
  **Design · Otto · Versions · Links** (Design — the inspector — first). At
  ≤ 900 px the right column stacks under the left one; at ≤ 700 px the Page /
  Blocks / Design switch shows one panel at a time (Design holds all four tabs).
- **Toolbar**: Desktop 1280 / Tablet 834 / Mobile 390, zoom (Fit, 50–100 %),
  **Motion** (play the presets on the canvas; editing keeps them still),
  undo / redo (⌘Z / ⇧⌘Z), a "N to fix" chip when a check fails, the view's
  notices (viewing an older version, a newer version saved), **Preview** and
  **Publish ▾**.
- **Left — Pages · Layers · Blocks.** Pages: add, rename, make home, delete
  (confirmed; undo brings it back). Layers: the page's sections (drag to
  reorder, eye = hide everywhere, a glyph when hidden at a breakpoint, a link
  glyph for linked 3D embeds and "From your library" sections); the selected
  section expands to its child blocks. Blocks: a searchable library of 27
  sections in ten families (Navigation, Hero ×4, Features ×5, Social proof ×3,
  Pricing & tiers ×3, FAQ ×2, Call to action ×3, Content, Media — 3D embed,
  video, gallery — and Footer ×2), each tile a live miniature in the site's
  own brand; plus **From your library** — sections of your other sites with
  their provenance ("FAQ · Spring Promo 2025 site v12"). Click a tile to insert
  after the selection, or drag it onto the page (a blue line shows where).
  A library section keeps `derived_from: otto://design/<site>@v<n>#<section>`,
  saved as a pinned `derived_from` link.
- **Canvas**: the page as real DOM in a browser frame (same markup and
  stylesheet the export ships; breakpoints are container queries, so the frame
  behaves like a device). Hover outlines and names a section; click selects it
  (a second click inside selects a child block); **double-click any text to
  edit it in place** (Enter / ⌘Enter keeps it, Esc cancels). The floating
  toolbar (clamped inside the canvas) has **Ask Otto**, **Variants**, move
  up/down, duplicate, hide on mobile and ⋯ (rename, hide everywhere, move to
  top/bottom, delete). Links and forms never navigate while editing. 3D
  embeds render **live** through the 3D Studio embed runtime (§10.5, auto-
  rotating, off under reduced motion); until the first frame — and in the
  preview and the export — the artifact's thumbnail or a CSS stand-in card
  shows. A badge names the link: `Rewards Card 3D · v7 · follows approved`.
- **Design inspector** (right; under the left panel when the window is
  narrower): *nothing selected* → page title / URL / description, site name /
  domain / language, the brand kit (link or change it; swatches) and the
  page's **Checks**; *a section* → Swap layout (same family, copy kept),
  content fields bound to the canvas, its items (add / open), the media slot
  (a 3D artifact from the workspace, or an image), **Style** — background
  swatches from the kit, four brand gradients, or a raw `#hex` (flagged
  **Off-brand**, with "Use <nearest brand colour>"; switching back records a
  `brand_correction` signal), spacing S–XL, alignment, motion preset
  (None / Fade up / Scroll reveal / Parallax / Tilt on hover), min height for
  heroes — **Responsive** (show on desktop / tablet / mobile, media above the
  text on mobile, centre on mobile) and live **Accessibility** chips (text and
  button contrast vs 4.5 : 1); *a 3D embed* → source, **version policy**
  (Follow approved · Follow latest · Pin vN — written as `@approved` /
  `@latest` / `@vN` in the reference) and interaction (auto-rotate, tilt).
- **Checks** (deterministic, no agent): text and button contrast against the
  brand colours, missing text alternatives on images and 3D embeds, no / many
  h1 (heroes), empty headlines, off-brand and unknown colour tokens, links
  still pointing to `#`.
- **Co-design hook**: the selection (page · section · block) is mirrored into
  `siteSelection` (`site/selection.svelte.ts`) — `label` ("Section: Hero")
  and `payload`, the ≤ 4 KB `selection` for `POST …/assist` — and Ask Otto /
  Variants bump `siteSelection.request` (and fire `otto:site-ask`) for the
  Otto panel.
- **Preview** opens the working copy (unsaved edits included) full size,
  without editor chrome, in a script-less frame; switch pages by clicking the
  site's own links, and width Fill / Desktop / Tablet / Mobile.

### Publish ▾ (everything stays on this Mac)

- **Export static site (.zip)** — the last SAVED version (the sheet warns when
  you have unsaved edits): `index.html` + one file per page, ONE `site.css`
  whose first block is the brand tokens as `--brand-<group>-<name>` CSS
  variables, library images under `assets/`, and `otto-publish.json`. No
  JavaScript: motion is CSS (scroll-driven where the browser supports it) and
  3D embeds are posters.
- **Publish preview (local)** — serves the saved version from the daemon at
  `/api/v1/design/artifacts/<id>/preview?publish=<id>` (loopback, needs your
  Otto sign-in), opened in the same preview sheet.
- Both record a publish whose **pinned set** is the site version, its kit and
  the exact version of every embed and image it rendered — reproducible, and
  protected from the retention prune. "Recent publishes" lists them.
- Nothing is ever sent outside this Mac from Site Studio.

### Troubleshooting

- **"otto-site: pages[0].sections[3].block: unknown section block …" on
  save** — an edit (often an agent's) used a block the renderer doesn't know;
  the message lists the known names. A section with no `block` is kept but not
  rendered.
- **The site is in the default violet palette** — no brand kit applies: link
  one (Design inspector → Brand) or set the project's kit.
- **A 3D embed shows a stand-in card** — no 3D artifact picked, it was
  deleted, you can't view its workspace, or (export) it has no thumbnail yet.
- **The export lacks my latest change** — it exports the saved version; wait
  for "Saved" in the header.
- **Local preview opens in the browser as 401** — it is bearer-authenticated;
  open it from Publish ▾ inside Otto.
