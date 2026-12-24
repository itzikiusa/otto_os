# Otto Vault — the docs home (file-backed markdown vaults, OKF)

The **Vault** is Otto's documentation home: point it at a folder of markdown
files on disk — including a **live Obsidian vault** — and Otto gives you an
Obsidian-parity knowledge base (file tree, editor ⇄ reading view, wikilinks,
backlinks, tags, one find field for titles and text, a scalable graph view) plus
things Obsidian doesn't have: a deterministic **OKF (Open Knowledge Format)**
validator, per-directory index generation, and **full MCP access** so every
agent session can read *and write* the same docs.

**Files are the source of truth.** The daemon keeps only a derived, rebuildable
SQLite index (notes, wikilinks/markdown links, tags, aliases, FTS5). There are
**no embeddings, no vector stores, and no remote backends anywhere** — Vault v3
deleted all of that (the v2 "Repo Brain": embedders, HNSW/Qdrant ANN, the
SurrealDB graph mirror, tree-sitter code intel, spawn-time brain injection).
"Smart indexing" now means agents writing linked, validated OKF docs that FTS
and the link graph make findable — durable, diffable, greppable.

This document is the end-user and operator reference for Vault v3. The API
contract is `docs/contracts/api.md` → *Vault v3 — the docs home*.

---

## 1. Summary

| You want to… | The Vault gives you |
|---|---|
| Keep docs as plain files | A **vault = a registered local directory** of `.md` files; Otto never owns them |
| Use an existing Obsidian vault | Register its folder — wikilinks, tags, aliases, embeds all parse natively |
| Browse & edit | Virtualized file tree, CodeMirror editor with `[[` / `#` completion, autosave, reading view |
| Navigate knowledge | Backlinks with context snippets at the end of each note, its outline and links in the margin, properties, one find field (⌘O) |
| Find things | FTS5 search with `tag:` / `path:` / `type:` operators; vault notes also appear in **global ⌘F** |
| See the shape of it | A Canvas2D graph view with a Web-Worker Barnes-Hut layout, built for 100k notes / millions of edges |
| Standardize docs | **OKF v0.1/v0.2**: deterministic validator (E1–E3 / W1–W6), reserved `index.md`/`log.md`, concept templates, index generation |
| Let agents use it | `otto_vault_*` MCP session tools (read + Editor-gated Markdown and guarded text-artifact writes) and outward `otto.vault_*` control-plane tools |
| Verify generated docs | Optional 1–4 independent reviewers, each with its own provider/model/method/focus, iterating visibly with the final author (default 3 rounds) |
| Stay safe | Deletion is a move to `<vault>/.trash/`; rename rewrites links across the vault; writes are optimistic-concurrency checked |

---

## 2. Overview & where it lives

| Layer | Path | Responsibility |
|---|---|---|
| Engine crate | `crates/otto-vault/` | Scan/parse/resolve/index, note CRUD, rename-with-link-rewrite, search, switcher, graph payloads, OKF validator |
| · parsing | `crates/otto-vault/src/parse.rs` | Frontmatter (YAML), wikilinks/md links/embeds, tags, headings, aliases — code fences excluded |
| · resolution | `crates/otto-vault/src/resolve.rs` | Obsidian shortest-path link resolution |
| · scanning | `crates/otto-vault/src/scan.rs`, `engine.rs` | Incremental (size+mtime) walk; freshness kicks |
| · OKF | `crates/otto-vault/src/okf.rs` | E1–E3 / W1–W5 conformance + `index.md` generation |
| · HTTP | `crates/otto-vault/src/http.rs` | The `/workspaces/{ws}/vault/*` router |
| Persistence | `crates/otto-state/migrations/0105_vault_docs.sql` | `vaults`, `vault_notes`, `vault_links`, `vault_tags`, `vault_files` (+ the runtime full-text index `vault_fts2` / `vault_fts2_docs`, see §4.4); the same migration **dropped** the v2 vector/backends/code tables |
| · full-text index | `crates/otto-vault/src/search_index.rs` | Contentless FTS5 index, query-time snippets, background backfill/rebuild, merge pass |
| · attachments | `crates/otto-vault/src/attachments.rs` | Paste/drop saves: folder + link-style conventions, safe unique names, content sniffing |
| MCP (session) | `crates/ottod/src/mcp_tools.rs` | `otto_vault_list/dir/read/search/backlinks/tags/graph/okf_validate` + `write/write_file/rename/delete`; reviewer sessions receive the read-only subset |
| MCP (outward) | `crates/otto-mcp/src/outward/` | `otto.vault_*` — reads default-enabled, writes approval-gated |
| Global search | `crates/otto-server/src/routes/search.rs` | ⌘F fans out to `vault_fts` (`kind: "vault_note"`) |
| UI | `ui/src/modules/vault/` | `VaultPage` + `FileTree`, `NoteView` (markdown via `lib/render/markdown.ts`), `RightPanel`, `SearchPanel`, `TagsPanel`, `Switcher`, `NewNoteDialog`, `GraphView` + `graph.worker.ts`, store `vault.svelte.ts` |
| Contracts (authoritative) | `docs/contracts/api.md` → *Vault v3 — the docs home* | The REST surface; DTOs mirrored in `ui/src/lib/api/types.ts` |
| Bundled skills | `okf-authoring`, `vault-repo-docs`, `vault-{docs,api,data,runtime,evidence}-review` | Complete author/reviewer packages with focused references, scripts, examples, and evals |

In the app, the Vault is the **Vault** item in the left nav (globe icon); the
route is `#/vault`. Vaults are a **global library** (like connections): every
workspace sees every vault — the `{ws}` in the routes is auth context only.
RBAC rides the existing **Product** feature class (reads = View, writes =
Edit — including View-gated read-shaped POSTs for `search` and
`okf/validate`).

### The derived index, in one screen

Per note the index stores: `path`, `title` (frontmatter or filename stem),
`okf_type`, `description`, the full `frontmatter_json` (unknown keys preserved),
`tags_json` (frontmatter list *or* scalar + inline `#tags`, nested `#a/b`
supported), `aliases`, `headings_json` (outline + `#anchor` targets),
`word_count`, `size`, `mtime_ns`, and a content `hash` (sha256 — change
detection + optimistic concurrency). Links are rows of
`(src_path, raw_target, dst_path, kind: wiki|md|embed, anchor, alias)` —
`dst_path NULL` means **unresolved** (legal; rendered dashed). Non-markdown
files (images, PDFs…) are indexed as attachments in `vault_files` and served
via the traversal-guarded `GET …/asset?path=` route. Any of it can be rebuilt
from disk by a rescan.

**Link resolution** follows Obsidian's shortest-path rules: exact relative path
→ vault-root-relative → **unique** basename match anywhere in the vault
(case-insensitive, `.md` optional); OKF's `/`-bundle-absolute links and
`%20`-encoded markdown links also resolve. An **ambiguous basename stays
unresolved** — surfaced in the unresolved count, never silently picked.

---

## 3. Setup — add a vault

No external setup, accounts, or dependencies. From the Vault page:

1. **Add a vault** (the empty-state button, or the vault switcher menu →
   *Add vault…*). Give it a **name** and either:
   - a **folder path** — registers an *existing* directory. Point it at a real
     Obsidian vault (`~/Documents/Obsidian/MyVault`); the scanner skips
     `.obsidian/`, `.git/`, `.trash/`, hidden files and `node_modules`, so
     Obsidian and Otto coexist on the same files; or
   - **leave the folder blank** — Otto creates `~/.otto/vault/<slug(name)>`.
2. Tick **OKF vault** (default on) to enable Open Knowledge Format validation,
   templates, and the OKF panel. It's a per-vault flag you can toggle later.
3. Registration kicks a **full scan**; the header shows "Indexing vault…" while
   `scan_state = scanning`.

You can register **multiple vaults** — all of them visible from every
workspace (global library; a root path can be registered only once). The
header button switches between them (the last selection is remembered
globally). **Unregister
vault (keeps files)** removes only the registration + index — files on disk are
never touched. **Rescan** (toolbar / context menu) forces a full incremental
pass.

### Freshness model

- **Note and artifact writes are eagerly indexed**. Rename/delete/restore
  rescan after the filesystem mutation; a failed post-mutation scan is retried
  in the background. Folder listings read physical directories, including empty
  ones, so a newly created folder is visible immediately.
- **Reads self-heal**: `GET /status` and every read (search, backlinks, graph,
  dir, note — including the MCP tools) kick a **background incremental scan**
  when the index is **>30 s stale**, or **>10 minutes** with a healthy filesystem
  watcher. External changes trigger debounced scans; changes observed during a
  scan request another pass rather than being dropped.
- The UI polls `/status` every 5 s while the page is visible; a content-generation
  token refreshes clean open notes, tree, tags, search and graph even if counts
  are unchanged. Dirty drafts show a conflict instead of being replaced; **edits made
  externally (e.g. in Obsidian) appear within one poll cycle.** An open file
  that is not a note (D2, JSON, CSV, text) follows the disk the same way,
  behind what is shown and at the same scroll position. An HTML page or a PDF
  would lose your place in it, so it stays as it is and a line above it says
  "This file changed." with **Reload**. Concurrent scan
  kicks coalesce; a scan diffs `(size, mtime)` and re-parses only changes, then
  re-resolves links touching the changed paths.

---

## 4. Walkthrough — the UI

The page header holds the vault's name (click it to switch vaults), the page's
three views — **Notes**, **Graph** and **Docs agent** — one **find field** and
**+ Note**. Daily note, Edit history, Trash and restore, Rebuild search index
and OKF status are under **⋯**; *Customize view* pins Daily note and Note
details to the header. Below it: the list pane (**Files** / **Tags**, plus
**Search** while results are kept as a list) and the open note. The list pane
is drag-resizable and persisted. On a phone the list is the page; an open note
takes the whole screen and Back returns to the list.

**The note as a page.** In Read, a note is one column of text:

- The note's **title** always shows once at the top. When the text's first heading
  says the same, that heading is the title; otherwise (Otto's own template starts
  with *Overview*) the title is drawn above the text and its first heading is a
  section like the others.
- Under the title, one dim **facts line**: the kind, tags (click = tag search),
  the note's `status` and `owner`/`owners`/`team` when it names them, the declared
  verification, *Updated*, and *N sections missing*. The kind and the missing
  count open the full card (§4.2a). It stays on one line: in a narrow pane tags
  leave it first, then the date, the verification, the missing count and the
  owner. They are all in the full card. A phone gives it two lines: the kind and
  the tags, then the rest. A plain note has no card, so its line
  wraps instead.
- At the end, **Linked from N notes**: who links here, each with the sentence
  that does. The notes this one links to as well come first, then the rest by path.
  Three to start with, **Show N more**, and a filter.
- In the margin, **On this page** (the outline, the heading you are at marked),
  **Links to** and **Refine with Otto**. It hides when the pane is narrow.
- The last line has the note's path, reading time, words and *Create story*.
  In Edit and Split it is a slim line under the editor.

**Note details** (⌥⌘B, or the note's ⋯) holds everything in full (§4.3). It is
closed until you open it, and then stays as you left it.

The center pane is **tabbed**: every opened note/file is a tab (⌘-click or
middle-click a tree row — or its context menu → "Open in new tab" — to open
WITHOUT replacing the current tab; × or middle-click a tab closes it). Tabs,
the active tab, and the center mode (note / file / graph / docs-agents) are
**persisted per vault** — switching to another module and back, or fully
restarting the app, restores exactly the view you left, including a
docs-agents run you were watching. When any docs-agent run is active, the
header shows a pulsing **"N agent runs active"** chip regardless of the
current view — click it to jump to the runs. If the run you have open is deleted in
another window, it closes with a short notice and the form is back.

### 4.1 File explorer

A **virtualized, lazily-loaded tree** (directory levels fetch on expand — big
vaults stay cheap).
Empty folders appear too, including externally created folders and folders
whose last note was removed. They remain available after a rescan or restart.
Row click opens a note; context menu:

- **New note here / New folder here** (folders only)
- **Rename** (inline) and **Move to…** (path prompt) — both are the same
  server-side rename: the file/folder is moved on disk, then **every
  referencing wikilink and markdown link across the vault is rewritten on
  disk** (aliases and `#anchors` preserved, link style preserved); a toast
  reports "N links updated". Rename refuses to overwrite an existing target;
  case-only renames use a two-step move (APFS is case-insensitive); after a
  rename the whole vault re-resolves, so a basename that just became ambiguous
  surfaces as unresolved rather than silently re-pointing. A rename never
  fails halfway: every index read happens before the move, and once the move
  succeeds a source whose links couldn't be rewritten is skipped (left
  untouched), listed in `links_failed`, and named in a warning toast — the
  index is always refreshed to the new path. The rename runs in its own task
  that holds the vault's write lock, so a request that goes away mid-rename (a
  closed window, an MCP call past the bridge's 20 s budget) still finishes
  every link rewrite and the rescan.
- **Delete (→ .trash)** — a **soft delete**: the note moves to
  `<vault>/.trash/…` inside the vault. Nothing is ever destroyed.

You can also **drag a file onto a folder** to move it (same link-rewriting
rename). Attachments appear in the tree; reserved OKF files (`index.md`,
`log.md`) are styled dimmer. **⌘N** (or the + toolbar button) opens the
new-note dialog — in an OKF vault it offers a **concept template** picker
(Service / Reference / Decision / Runbook / Playbook / Metric / Dataset) that
pre-fills `type/title/description/tags/status/generated/sources` frontmatter (draft, unverified) plus
`# Overview`; record evidence in `sources`.

### 4.2 Editor ⇄ reading view

The row above the note holds Back / Forward, the open tabs, the save state,
**Read / Edit / Split** (**⌘E** switches Read and Edit) and the note's **⋯**; the
chosen mode is remembered per vault.

**Editing** is CodeMirror (markdown), with:

- **Autosave** — 800 ms debounce after you stop typing, plus **⌘S** to save
  now. Saves send the note's last-known content hash (`if_hash`).
- **Conflict banner** — if the file changed on disk meanwhile (Obsidian, an
  agent, another session), the write returns **409** and a banner offers
  **Reload disk version** / **Overwrite**. It never auto-retries.
- **`[[` wikilink completion** — live, server-side fuzzy over titles,
  **aliases**, and paths (the same endpoint as the find field). Picking an
  alias inserts `[[File|alias]]`.
- **`#` tag completion** from the vault's existing tags (with counts).

- **Paste or drop a file** (a screenshot, an image, a PDF…) into the editor —
  desktop app or phone browser. Otto saves it as a **new** file in the vault's
  attachment folder and inserts the embed at the cursor. The folder and link
  style follow the vault: an Obsidian vault's `.obsidian/app.json`
  (`attachmentFolderPath`: root, beside the note, a subfolder beside the note,
  or a fixed folder; `useMarkdownLinks`), else `attachments/` with
  `![[attachments/…]]`. A clipboard image is named `Pasted image
  <yyyyMMddHHmmss>.png`; an existing file is never overwritten (`name 1.png`
  instead). Images are recognised by their bytes, not the extension; PDFs and
  a short list of plain types (txt, csv, json, yaml, log, zip, audio/video,
  docx/xlsx/pptx) are accepted; anything else (HTML, SVG, scripts) is refused
  with a message. The cap is **20 MB**, checked before upload. A failed save
  stays above the editor with **Retry** (same bytes) and Dismiss; if you
  switched notes before it finished, the link is not inserted elsewhere — a
  toast names the saved file and its embed.

**Reading view** renders GFM through an **allowlist sanitizer** (no scripts,
iframes, or event handlers survive), with the Obsidian constructs below. A note
over **64 KB** is parsed and highlighted in a module worker
(`noteRender.worker.ts`; only the sanitize pass, which needs `DOMParser`, runs on
the main thread): the pane shows the note's plain text at once and swaps in the
rendered view when it lands, and the result joins the same 8-entry render cache.

- **Wikilinks** in all forms: `[[note]]`, `[[note|alias]]`,
  `[[note#heading]]` (opens and scrolls to the heading), `[[#heading]]`
  (same-note anchor), and `#^block` block anchors (parsed and resolved to the
  note). Unresolved links render dashed at reduced opacity — **click one to
  create that note**.
- **Embeds** — `![[note]]` renders the target inline in a bordered card
  (depth 1, cycle-guarded — an embed never re-embeds); `![[image.png]]` and
  `![](image.png)` render the attachment via an authenticated blob URL.
- **Markdown links** — `[text](other-note.md)` (OKF's link form) resolves like
  a wikilink, `%20` decoded; external URLs open in a new tab.
- **Callouts** — `> [!note]`-style blockquotes get a styled card (warning /
  caution / danger / bug variants get their own colors).
- **`%%comments%%`** — hidden in reading view (single- and multi-line, outside
  code fences), kept verbatim in the raw file.
- **Tags** — inline `#tag` renders as a chip; clicking it runs a `tag:` search.
- **Frontmatter** is stripped from the body (the Properties panel shows it);
  code blocks are syntax-highlighted.
- **Diagrams** — ` ```mermaid ` and ` ```d2 ` fences render as live diagrams
  (lazy-loaded, same engines as the Canvas). A **bare fence whose first line
  is a mermaid grammar keyword** (`flowchart LR`, `sequenceDiagram`, …) also
  renders — agents often omit the language tag. Parse errors keep the source
  visible with the error message above it.

### 4.2a Structured view for typed notes

A note whose frontmatter `type` is a recognised OKF concept — **Service**,
**API Endpoint**, **Runbook**, **Repository**, **Decision**, **Metric**,
**Data Asset** (incl. Database Table / Collection / Redis Key) or **Flow** —
has a full card above the unchanged
markdown body. It is closed until you click the kind or the missing count in the
facts line, which opens it for that note (`ui/src/modules/vault/StructuredNote.svelte`, model in
`structuredNote.ts`). Plain notes, reserved files (`index.md`, `log.md`) and
the editor are untouched. The panel holds:

- **Metadata header** — the type, `status`, `owner`/`owners`/`team`,
  the declared verification, *Updated*, `resource` (an API endpoint's `METHOD /path` is shown as the operation) and
  tag chips (click = tag search).
- **Key-field cards** — endpoints, environments, dependencies, data stores,
  SLOs, errors / options / safe actions / dimensions (by kind). Each card reads
  the frontmatter key first (`endpoints`, `environments`, `depends_on`,
  `databases`, …) and otherwise the bullets / first table column of the
  matching body section. An item that is a resolved wikilink navigates.
- **Expected sections** — the kind's required content from the
  `okf-authoring` concept patterns, with the missing ones flagged.
- **Links to / Linked from** — outgoing links and backlinks as chips, each
  with a hover (and keyboard-focus) preview of the target's title, type and
  description or first lines. Inline wikilinks in the reading view (typed
  or plain notes) show the same preview.
- **Live context** — the note's entity hints matched against the rest of
  Otto through the modules' existing read APIs: K8s Monitor workloads on
  monitored clusters (ready pods, memory, rps/error rate; links to the
  workload and the cluster's Monitor tab), registered repos (branch,
  ahead/behind, changed files, open PRs; links to the repo and its PRs), DB
  connections and DB dashboards, and API-client collections. Hints come from
  `service`/`workload`/`k8s: {cluster, namespace, workload}`, `repository` /
  a path `resource`, `connections`/`databases`, `api_collection`,
  `dashboards`, plus a Service/Repository note's own title and file name.
  Names match after normalisation (`Orders-API` ≡ `orders_api`); hints under
  three characters never match. Sources the user can't access are simply
  absent; other failures show inline with Retry. Reads are cached per key
  (repo directory / monitor overview / connections 60 s, a repo's `git
  status` 15 s, the whole panel's result 15 s), so flipping between notes or
  an Edit → Read re-mount renders with no requests. The panel loads only once
  it is scrolled (near) into view, superseded loads are aborted, and the
  open-PR count — a forge call — is opt-in (**Count open PRs** on the repo
  card, cached 120 s).

**Show / Hide structured panels** in the note's ⋯ keeps the card open or closed for
every note (a per-device preference). With the card closed, Live context still
shows what it matched, without its header, and nothing when nothing matches.

### 4.2b Non-markdown file viewers

Clicking a non-`.md` file in the tree opens it in a matching viewer (same
tabs / persistence as notes):

- **OpenAPI / Swagger** (`.json`/`.yaml`/`.yml` with an `openapi`/`swagger` +
  `paths` root) — a structured spec view: info header, servers, operations
  grouped by tag with method chips, parameters table, request-body schema
  tree ($ref-resolved, cycle-guarded), examples, and responses. A **Source**
  toggle shows the raw file.
- **JSON** — pretty-printed + syntax-highlighted.
- **CSV / TSV** — rendered as a table (quote-aware, first 5000 rows).
- **Images** (`png/jpg/gif/webp/svg/…`) and **PDF** — displayed inline via an
  authenticated blob URL.
- **Everything else** — syntax-highlighted code (language from the
  extension), capped at 10k lines / 2 MB with a truncation notice.

### 4.3 Note details — backlinks, outgoing, outline, properties

- **Backlinks** ("linked mentions") — every note linking *to* this one, each
  with a **context snippet**; click to jump. The count also shows in the
  note's ⋯.
- **Outgoing links** — this note's links (embeds marked `⧉`, unresolved
  flagged).
- **Outline** — the heading tree; click to scroll the reading view.
- **Properties** — the frontmatter as a key/value table (OKF fields —
  `type`, `title`, `description`, `resource`, `tags`, `timestamp` — are
  highlighted in OKF vaults; unparseable YAML shows a warning). Use **Edit properties** to change common fields with a source preview. Unknown
  YAML fields, comments and the Markdown body are preserved; malformed
  frontmatter must first be repaired in the source editor.
- **OKF card** (OKF vaults) — see §4.6.

### 4.4 Search & tags

The find field (§4.5), and the **Search** list it can be kept as (**⌘⇧F**, a tag,
or *Search in folder*), run FTS5 (`bm25`-ranked) over titles + bodies
with **highlighted snippets**. Operators compose inside the query:

```
deploy tag:runbook          # full-text AND tag filter
path:services/ kafka        # restrict to a subtree
type:Decision retention     # OKF type filter
```

Filters run inside the SQL query, before the result limit: `foo tag:x` finds
every tagged match (also nested `x/…` tags), however low it ranks overall, and a
search never reads the whole notes or tags table.

**The index stores no copy of your notes.** The full-text index (`vault_fts2`,
in Otto's state database next to the other vault tables) is a *contentless*
FTS5 table: tokens and per-note token counts only. Snippets are computed when
you search, from the note files of the page of results being returned, with
FTS5's own snippet function — so they read exactly as before. The previous
layout (`vault_fts`) stored every note body a second time (~78 MB at 10k
notes).

**Rebuilding.** The index is derived, so it is never migrated in place. On the
first start after this upgrade the old table is dropped and the index is
rebuilt from the notes in the background — 100 notes per transaction, yielding
between batches, logged with counts, and resumable (a restart continues with
the notes still missing). Search keeps answering meanwhile from the indexed
part, and says so: the header shows **Search index N%**, the Search pane says
"Results may be incomplete" with the counts, the API marks the answer
(`with_index` / the `x-otto-search-index` header) and `GET …/status` carries
`search_index`. When it completes, a toast confirms it and an open search
re-runs. **⋯ → Rebuild search index** does the same on demand (notes are not
touched). After a large backfill a bounded FTS5 merge pass compacts the index.
Freed pages go to the state database's free list; Otto's hourly incremental
vacuum returns them to disk (the vault code never VACUUMs the shared database).
A rollback to an older build is safe: it recreates its own table and
re-indexes every note.

**Tags** mode lists every tag with its count (frontmatter + inline, nested
`a/b` tags included); clicking a tag jumps to a `tag:` search. Notes **>4 MiB**
are indexed by filename and exact hash, without parsing body metadata or outgoing
links. Incoming path links still resolve; body search, tags and aliases resume
when the file returns below the limit.

Vault notes are also **first-class results in the global ⌘F search**
(`kind: "vault_note"`), routed back to `#/vault` with the right vault + note
selected.

### 4.5 Find a note or search text (⌘O)

The header's **Find a note or search text** field, **⌘O** or **⌘P** opens one
dialog for both. Titles come first: server-side fuzzy matching over **title,
aliases, and path** (subsequence scoring), so a 100k-note vault never ships its
full note list to the client. Alias hits display as `alias → real title`.
Below them, **In the text** lists the notes whose text matches, with the
matching words; opening one goes to the match. The filter chips add the search
operators, and a query with an operator searches the text only.

**Enter** opens and **⌘Enter** opens in a new tab. **Shift+Enter** creates a note
by that name, and so does Enter when neither titles nor text match. **Keep as
a list** moves the results into the list pane's Search view. Recent searches are
offered while the field is empty. Reserved OKF files are excluded from the
title results.

### 4.6 The OKF card — Open Knowledge Format

OKF v0.2 (with v0.1 compatibility) is the vault's documentation standard: markdown + YAML frontmatter
concepts, `index.md`/`log.md` reserved files, markdown links between concepts.
For OKF vaults the **OKF** section of Note details (also under the page's ⋯)
exposes:

- **Validate** — the deterministic conformance checker ("never eyeball
  conformance"). Findings are clickable (opens the offending note):

  | Rule | Severity | Meaning |
  |---|---|---|
  | E1 | error | missing or unparseable frontmatter |
  | E2 | error | missing/empty `type` |
  | E3 | error | reserved-file structure (only the bundle-root `index.md` may carry frontmatter, and only `okf_version`; `log.md` never) |
  | W1 | warning | missing `title` or `description` |
  | W2 | warning | broken internal link |
  | W3 | warning | no `generated.at` or legacy `timestamp` |
  | W4 | warning | directory without an `index.md` |
  | W5 | warning | `log.md` `##` headings not ISO `YYYY-MM-DD` |

  Warnings never fail a bundle — permissive consumption is intentional, and a
  malformed note is indexed with a parse-error flag rather than aborting a scan.
- **Generate indexes** — regenerates per-directory `index.md` files from the
  notes' frontmatter descriptions (root index preserves its existing `okf_version`; new indexes use `0.2`).
  Replacements retain the previous content in revision history and use atomic
  writes. If a file changes after generation reads it, that replacement returns
  a conflict instead of overwriting the newer edit. Earlier files in a multi-file
  generation may already have been saved; each has its own recovery revision.

`index.md`/`log.md` are flagged `reserved` everywhere: excluded from the
switcher and (by default) the graph, never validated as concepts, searchable
but marked. The OKF `type` drives the `type:` search operator and graph
grouping. Complete bundled skill packages make agents fluent:
**`okf-authoring`** covers produce/maintain/consume and deterministic quality
gates; **`vault-repo-docs`** covers source inventory, coverage, deep API/data/
runtime documentation, and source verification; five `vault-*-review` methods
independently check the generated bundle (§6b).

### 4.7 Graph view

The header's **Graph** view shows a **Canvas2D graph of the
whole vault** — engineered so scale is a rendering problem, not a feature
limit (design budget: **100k nodes / 1–2M edges on an M-series laptop**):

- **Refetch only on shape changes** — the view refetches when the vault's
  `graph_generation` moves (a note added/removed, or links/titles/tags/types
  changed), not on every body-only autosave. The daemon caches built payloads
  per vault for one graph generation, and the right panel's local graph walks
  only the open note's neighbourhood over the indexed link table.
- **Wire format** — one compact JSON payload of parallel arrays
  (`paths/titles/groups/flags` + a flat `[src,dst,…]` edge index list); ~1M
  edges is 8–14 MB of local JSON, no per-object overhead.
- **Layout** — a Web Worker (`graph.worker.ts`) runs Barnes-Hut quadtree
  repulsion + springs + gravity over `Float32Array`s, posting positions back as
  transferable, double-buffered buffers; above 30k nodes it seeds positions by
  group cluster so layout converges in bounded time. **Stop/Resume layout** is
  a button; dragging pins a node (double-click unpins; double-click the
  background re-fits).
- **Rendering honesty** — every edge exists and is reachable, but past a
  ~150k-segment per-frame draw budget the renderer **deterministically samples
  edges and fades them**; zooming in restores full detail through viewport
  culling. Labels are budgeted to the top-degree nodes in view and fade in with
  zoom (the *Text fade* slider). Node size scales with degree. This is the same
  trade Obsidian makes, at a much higher ceiling — full simultaneous rendering
  of 2M edges is beyond any tool.
- **Filters** — a title filter (dims non-matches, client-side) and server-side
  toggles: **Tags** (tag nodes), **Orphans**, **Unresolved** (ghost nodes),
  **Reserved files**; **Group by** folder or OKF `type` colors clusters with a
  stable palette.
- **Forces / Display** — Obsidian-parity sliders: center / repel / link force /
  link distance (live-tuned in the worker), node size / link width / text fade
  (render-only).
- **Full-graph edge budget** — `mode=full` enforces a server-side,
  degree-prioritized edge budget (default 2M, `?edge_budget=` override); the
  status strip shows a **truncated** chip when it was hit. The SQL reads are
  async; the O(N+E) assembly (node table, ghost/tag nodes, BFS, degree sort)
  runs on the blocking pool (`spawn_blocking`), so building a 10k-note graph
  never stalls a daemon worker thread.
- **Local graph** — the server does BFS neighborhoods (`mode=local`, `path=`,
  `depth ≤ 3`) so the common case never ships the whole graph; the GraphView
  component supports a local mode with a depth slider, and local is the
  **default mode of the `otto_vault_graph` MCP tool**. The Vault page exposes **Graph scope** to switch between the whole vault
  and the current note's local neighborhood; its depth slider controls hops.

Clicking a (non-ghost, non-tag) node opens the note.

---

### 4.8 Recovering deleted files and reviewing edits

**⋯ → Trash and restore** opens the trash browser, including
files deleted by earlier Otto versions. Each entry shows its path and deletion
time. Restore to its original path or enter a new destination; an existing file
is never overwritten. Folder restores preserve the folder contents. Legacy
trash names may include old collision suffixes; edit the destination if needed.

**Edit history** opens recoverable before/after versions of guarded editor and
agent writes. A note also has **Note edit history**, and a docs run's written
notes have **Review edits**, filtered to that path and the run's start time.
These are timestamp/path filters, not claims of exclusive attribution when
several writers edited the same file concurrently. Pick a revision to compare
changes and restore its before or after content. Every restore checks the
current hash and creates another revision; it never removes later history.
Use **Load older edits** to browse beyond the newest 200 records.
The trash and the edit history follow the vault while they are open: a delete, a
restore or an edit made anywhere appears within a few seconds, and the filter, the
chosen revision and a typed restore path stay as they are. When the file of the open
revision changes after you opened it, a line says so and a restore is refused until
you press **Use the current version**, so newer text is never replaced unseen.

Snapshots live in the vault's hidden `.otto-history/` directory and survive
restarts and unregister/re-register. Records marked **write not confirmed**
retain snapshots after an interrupted write but do not claim the edit completed.
History begins with this feature and captures guarded writes/link rewrites;
direct filesystem changes from other editors are detected for freshness but
are not versioned. No history is silently pruned.

Editor autosaves of one note within **5 minutes** share one revision: its
*before* stays the content at the start of the burst and its *after* moves to
the latest save, so a long editing session costs one revision per 5 minutes
instead of one per typing pause. Agent writes, restores and link rewrites always
get their own revision. Revision bodies are stored once by content hash under
`.otto-history/.blobs/` (a revision's *before* is a hard link to the previous
revision's *after*), and older history from before this layout still opens.

Failed or conflicting saves retain the current note and tab. Closing a dirty
last tab or switching vaults first saves successfully. Draft recovery is saved
per vault/path in local browser storage, and edits typed during a slow save are
included before navigation completes. If disk changes while a draft is dirty,
the conflict banner preserves the draft until Reload or Overwrite is chosen.

## 5. API surface

Authoritative contract: `docs/contracts/api.md` → **Vault v3 — the docs home**
(DTOs mirrored in `ui/src/lib/api/types.ts`). The shape in brief — all under
`/api/v1/workspaces/{ws}/vault/…`, reads `ws viewer`, writes `ws editor`:

| Area | Routes |
|---|---|
| Vaults | `GET/POST /vault/vaults`, `PATCH/DELETE /vault/vaults/{id}`, `POST …/rescan`, `GET …/status` |
| Files | `GET …/dir?path=`, `GET/PUT/DELETE …/note`, `POST …/rename` (→ `{links_updated, links_failed}`), `POST …/folder`, `GET …/asset?path=` |
| Knowledge | `GET …/backlinks?path=`, `POST …/search`, `GET …/switcher?q=`, `GET …/tags`, `GET …/graph?mode=full\|local&…` |
| OKF | `POST …/okf/validate`, `POST …/okf/indexes` |

Notable semantics (see the contract for the full notes): `PUT …/note` takes
`if_hash` for optimistic concurrency (`""` = must-not-exist; mismatch → 409)
and auto-creates parent folders; `DELETE …/note` moves to `.trash/`;
`DELETE /vault/vaults/{id}` unregisters **only** (files untouched); every file
op canonicalizes paths and rejects traversal/symlink escapes.

There are **no vault WebSocket events** — the UI stays fresh via the 5 s
status poll + scan-completion refreshes.

## 6. MCP surface — agents read & write the docs home

**Session tools** (the first-party `otto` server injected into agent sessions
via `.mcp.json` / codex `--config`; calls run **as the session owner**, so
workspace RBAC applies — an agent can only do what its owner could):

| Tool | Kind | Maps to |
|---|---|---|
| `otto_vault_list` | read | list vaults (+counts, scan state) |
| `otto_vault_dir` | read | one level of the tree (dirs / notes / attachments) |
| `otto_vault_read` | read | note raw + meta + outgoing (+backlinks inline) |
| `otto_vault_search` | read | FTS search (`tag:`/`path:`/`type:` operators) |
| `otto_vault_backlinks` | read | linked mentions with snippets |
| `otto_vault_tags` | read | tag counts |
| `otto_vault_graph` | read | graph payload (**local** neighborhood by default; `mode=full` opt-in) |
| `otto_vault_okf_validate` | read | the deterministic OKF report |
| `otto_vault_write` | **write** | create/update a note (Editor-gated; parent folders auto-created; `if_hash` honored) |
| `otto_vault_rename` | **write** | move + rewrite links across the vault |
| `otto_vault_delete` | **write** | soft delete → `.trash/` |

These three writers (plus the two canvas tools) are the only mutating tools in
an otherwise read-only session-MCP surface. Every read runs the >5 s staleness
check first, so agents always see fresh indexes.

**Outward tools** (`otto.vault_*` on the outward MCP server, for external MCP
clients): the eight reads are in the **default-enabled** set once the server is
on; `otto.vault_write` / `otto.vault_rename` / `otto.vault_delete` are
classified **DANGEROUS** — off by default and approval-gated by the control
plane like every other write. `workspace_id` is **optional** on every vault
tool (vaults are global): an omitted value resolves to the token's workspace
pin when one is set, else the caller's first accessible workspace
(`fill_vault_workspace` in `mcp_outward.rs`, applied before the scope check so
a pin is never bypassed). See
[`./mcp-control-plane.md`](./mcp-control-plane.md).

## 6b. Docs agents — write, review, revise

Two authoring surfaces live directly in the vault, reusing managed agent
sessions, the shared provider registry, Otto MCP tools, and inline terminals:

- **Docs agent (create)** — the header's **Docs agent** view (or a folder context menu →
  **Docs agent here**). Configure 1–4 writers (provider + optional model), a
  summarizer, an optional review roster, and the request. Prepared prompts
  cover repo deep-dive, flow catalog, API+OpenAPI, datastores, messaging, and
  incremental updates. With one writer, it writes finals directly; with
  several, writers draft independently and the summarizer becomes the final
  author. Finished runs link every written note.
- **Refine with Otto (edit)** — in the note's margin and its ⋯; starts one resumable
  session per note. Each turn applies the instruction with optimistic
  `if_hash`; the view reloads after success unless local edits are unsaved.

### Optional reviewer loop

**Review outcomes** is off by default, so existing runs are unchanged. Enable
it to configure 1–4 reviewers. Each row has:

- provider and optional model;
- method: **Generic — complete bundle** (`vault-docs-review`), **API contracts
  and flows**, **Datastores and impact**, **Runtime, workers and messaging**, or
  **Evidence and coverage**;
- optional free-text **Focus**, layered on the method's mandatory checklist.

The first row uses the current default provider and the generic method.
**Maximum review iterations** defaults to 3 and accepts 1–10. Reviewers inspect
the final bundle independently and in parallel. If all return a valid clean
verdict in the same round, the run stops early. Otherwise the same final-author
session repairs the findings, refreshes coverage/indexes, validates, and the
next round reviews the revision. Reaching the cap preserves the latest docs and
finishes `done_with_findings`; it does not pretend the remaining findings were
resolved.

The run panel is the audit ledger visible to the caller: round N of the cap,
each reviewer's provider/model/method/focus/status, live terminal, findings and
source/bundle evidence, then the final-author revision status/session and
changed paths. `reviewing` and `revising` count as active states for the topbar
chip and 1.5 s polling. A run started, retried, resolved or deleted in another
window or over MCP shows at once (`resource_changed`, kind `vault_docs_run`).
`done` means review was skipped or all reviewers were
clean; `done_with_findings` means the cap was exhausted.

A malformed/missing reviewer result or failed revision remains visible as an
`error` in that slot and pauses the same run. **Retry reviewer** / **Retry
revision** replaces only the active slot (up to five user retries), preserving
completed peers, findings, and docs. **Cancel** remains available and
terminates active embedded sessions. After a daemon restart, active
author/review/revision states become `interrupted`; completed history remains
readable, and writer drafts stay in `_drafts/docs-run-<id8>/` (the run's error
names the folder). **Resume** re-runs only the writers that had not finished,
then the summarizer and review; **Keep drafts** leaves them, **Discard** moves
them to the vault's `.trash/` after a confirmation. Nothing is moved by the
restart itself.

Reviewer sessions are enforced read-only, not merely instructed to be: their
MCP catalog and dispatcher omit/deny Vault write, text-file write, rename, and
delete. Only the final author modifies the bundle during iterations.

### What a full scan must prove

Prepared repo templates stage `vault-repo-docs` and require deterministic
accounting before prose:

1. Run the package's `inventory_repo.py` against the real repository and store
   its JSON as `manifest.json`.
2. Create `coverage.md`; reconcile every discovered candidate exactly once as
   `documented`, `irrelevant`, `generated`, or `uncertain`, with `file:line`
   evidence, destination link, and a concrete reason. Candidates discovered
   manually are added to both manifest and ledger. A zero-candidate result for
   a non-empty source tree requires manual inspection.
3. Treat inventory matches as leads, then trace registration, contracts,
   implementations, migrations/queries, and tests. A summary mention is not
   coverage.
4. Run OKF validation and `audit_repo_bundle.py`, fix its findings, and perform
   a second source pass. Any remaining `uncertain` row means the scan is
   explicitly partial.

The API gate requires every operation's auth, parameters, real request body +
example, success response body + example, material error bodies, validation,
side effects, flow link, and source citation. `api-openapi.yaml` must contain
matching operations and concrete schemas/examples — no empty stubs.

The data gate requires every touched table/collection/key pattern's purpose
and grain, known fields/types, real read and write paths, query/access patterns,
indexes/TTL, transaction/consistency behavior, joins, field-level impact paths,
examples/diagrams where useful, and citations. Unknowns are labeled, never
guessed. Runtime coverage also inventories messages, workers, reconciliation,
startup/shutdown, retries, idempotency, and external side effects.

### Skills and guarded artifacts

`okf-authoring`, `vault-repo-docs`, and the five reviewer methods are complete
packages: concise `SKILL.md` entrypoints plus focused references, deterministic
scripts, realistic examples, and eval fixtures. Every provider receives the
whole package per run. Claude uses the native `.claude/skills/<name>/` view;
other providers receive the provider-neutral `skills/<name>/` path and file
manifest. The prompt falls back to inline `SKILL.md` only for an individual
package that could not be staged. The skill viewer exposes the package file
list and can open its resources.

Markdown continues through guarded `otto_vault_write`. OpenAPI and other UTF-8
documentation artifacts use `otto_vault_write_file` / `PUT
…/vault/vaults/{id}/file` with `{path,content,if_hash?}`. It accepts only
`.yaml`, `.yml`, `.json`, `.d2`, `.mmd`, `.txt`, and `.csv`, up to 4 MiB, and
returns `{path,size,hash}`. It uses the same traversal, hidden-segment,
symlink-escape, optimistic-concurrency, parent-creation, and rescan boundary as
note writes. Markdown and binary content are rejected on this endpoint.

Routes: `POST …/vault/vaults/{id}/docs-agents/run`, `GET
/vault/docs-agents/runs/{run_id}`, per-writer/summarizer/reviewer/revision retry
routes, `POST /vault/docs-agents/runs/{run_id}/cancel`, `POST
…/docs-agents/refine`, and `GET …/docs-agents/refine-session?path=`. Exact
request/response shapes and route paths are in `docs/contracts/api.md`.

Code map: `crates/otto-server/src/vault_docs_agent.rs` (routes, run registry,
persistence, recovery) with its phases in `vault_docs_agent/` — `run.rs`
(orchestration), `authors.rs` (writer/summarizer turns), `review_loop.rs`,
`retry.rs` (retry endpoints), `refine.rs` and `prompts.rs`. The writer fan-out,
the summarizer and every per-slot retry run on the shared runner
`otto_agent_run::fanout` (`run_slots`, `summarize_with_retries`, `attempts`
over the run's `RetryQueue`): a retry re-runs only that slot, a failed writer
keeps listening for a retry while a peer is still moving, and a failed
summarizer keeps the drafts in place.

## 7. The memories layer (what remains of v1/v2)

The **workspace memory store** (`otto-memory`: `memories` / `memory_links`,
lifecycle + governance, Product story ingest, `otto_search_memory`) is a
separate feature that **stays** — but it is now **keyword-only** (FTS5 → LIKE
fallback). `MemoryQuery.mode` still accepts `hybrid` / `semantic` as tolerated
aliases, and **all modes execute the keyword path** — no embeddings are
computed anywhere. Memories have **no Vault UI anymore** (the vault page is
docs-only); the Product page and MCP/API are the memory consumers. The optional
`OTTO_MEMORY_VAULT_DIR` markdown mirror and the `OTTO_MEMORY_REMOTE_URL`
keyword-proxy remain. Contract: `docs/contracts/api.md` → *Memory layer*.

With the Markdown mirror enabled, a failed export is reported explicitly even
when the database save succeeded. Repair the destination and retry the same
save: it reuses the existing memory and publishes the missing note. An existing
mirror file is preserved because it may contain external edits. Export uses
atomic publication; private memories are not exported.

---

### 7a. Reviewing remembered material (Settings ▸ Workspace context)

**Review remembered material…** (next to *Workspace memory*) opens
`modules/settings/memoryReview/`, a dialog over the existing routes only
(`GET /memories`, `POST /memory/search`, `POST /memories`, `PATCH /memories/{id}`,
`POST /memory/{id}/state`, `/forget`, `/forget/undo`):

| Kind | Readable by | Where |
|---|---|---|
| Personal preference | only you (an administrator can manage it) | workspace memory, `visibility: private` |
| Workspace decision | everyone in the workspace | workspace memory, shared |
| Project convention | everyone in the workspace | workspace memory, shared |
| Persona note | the personal agent's owner | Personal Agents ▸ Memory — not stored here |
| Vault content | anyone who can open the vault folder | Vault notes (files) — not stored here |

- **Suggest a memory** is a draft: kind, text, why it matters and where it came
  from, with a preview of the exact scope ("this workspace only") and readers.
  **Reject** sends nothing; **Approve and remember** sends one `POST /memories`
  (`scope: workspace`, the kind's visibility, `source_ref` = the source).
  Server-side suggestions (`state: suggested`, e.g. from an AGENTS.md import)
  are approved with `state: accepted` or rejected with a forget (undoable).
- **Remembered** shows each memory's readers, provenance (op, source), where it
  was applied (`access_count`, `last_accessed_at`), conflict resolution
  (`superseded_by`, `contradicted` / `stale`), expiry (read-only) and references
  with no link or ref as *unavailable*. **Correct** patches the title/text;
  **Forget…** soft-deletes after an inline confirm, with **Undo**; the source
  documents are never touched, and the next search no longer returns it.
- Limits: expiry can't be set (`MemoryPatch` has no `expires_at`); "applied"
  is a count, not a per-session list; persona notes and Vault files are edited
  where they live.

## 8. Capabilities & limitations

**Capabilities**

- Multiple vaults, global across workspaces; a vault is any local folder of markdown —
  a live Obsidian vault works unmodified, and stays portable (nothing Otto adds
  to your files except edits you ask for).
- Derived-only index: everything in SQLite is rebuildable from disk; `.trash/`
  soft deletes; rename rewrites links vault-wide on disk.
- Obsidian-parity reading/editing: wikilinks (all forms), embeds, callouts,
  `%%comments%%`, tags, aliases, unresolved-link create, per-vault edit/read
  mode, autosave with conflict detection.
- FTS5 search with operators; server-side fuzzy switcher; scalable graph.
- OKF: deterministic validation, index generation, templates, reserved files,
  `type`-driven grouping/filtering; agent skills for authoring + repo docs.
- Auditable full scans: saved candidate manifest + coverage ledger, deep
  API/OpenAPI and datastore gates, deterministic bundle audit, and second
  source-verification pass.
- Optional iterative review: 1–4 separately configured reviewers, visible
  findings/revisions, early clean stop, and a user-selected 1–10 round cap
  (default 3).
- Full MCP read/write access with RBAC + approval gates.

**Limitations / honest caveats**

- **Filesystem watcher (FSEvents).** Once a vault is read, an FSEvents watcher
  watches its folder. Touched paths are debounced (300 ms) and checked against
  their indexed size/mtime; only a real external change (edit, new/removed
  note, a folder moved in or out) kicks the incremental scan, so Otto's own
  saves and hidden folders (`.otto-history`, `.trash`, `.git`) cost nothing.
  While the watcher is healthy the full-walk safety net runs every 10 minutes
  instead of every 30 s; if FSEvents errors or overflows, the 30 s freshness
  model (§3) returns. The page's 5 s status poll reuses its link/tag/attachment
  counts until the index changes.
- **Notes >4 MiB** are indexed by filename/hash only — no body parsing, tags, aliases, outgoing links or full-text body search.
- **Ambiguous basenames stay unresolved** by design (never silently picked);
  fix by qualifying the link path.
- **Reserved files** (`index.md`/`log.md`) are excluded from the switcher and
  (by default) the graph; searchable but flagged.
- **Graph LOD**: past the draw budget, edges are sampled/faded until you zoom
  in; `mode=full` may report `truncated` when the server edge budget is hit.
- The graph opens in full mode; **Graph scope → Around current note** exposes
  local neighborhoods and the depth control, with the selection remembered.
- **No semantic search** — that's the point. Recall = FTS + links + tags +
  types. (The memory layer likewise accepts but coerces `semantic`/`hybrid`.)
- Structured Properties edits cover title, type, description, resource, tags,
  aliases, timestamp, status and stale_after; nested provenance and other fields remain editable in source mode.

**Non-goals** (deliberate — plugin territory, not core parity): canvas boards
(Otto has its own [Canvas](./canvas.md) module), daily notes, sync/publish,
PDF annotation, community plugins.

## 9. Security & permissions

- **RBAC** — the `/workspaces/{ws}/vault/*` prefix rides the **Product**
  feature class: reads need View, mutations Editor; the read-shaped POSTs
  (`search`, `okf/validate`) are explicitly View-gated.
- **Path safety** — every file op canonicalizes and guards: no `..`, no
  absolute paths, no hidden/`.trash/` segments, symlink escapes rejected;
  writes are restricted to the vault root. Attachments are served through the
  same guard.
- **Never destructive** — delete = `.trash/` move; unregister touches no files;
  rename refuses to overwrite an existing target.
- **Sanitized rendering** — reading-view HTML passes an allowlist sanitizer
  (`ui/src/lib/sanitize.ts`): no `script`/`style`/`iframe`/`on*` handlers /
  `javascript:` URLs, so a hostile note can't script the app.
- **MCP writes are governed** — session tools act as the session owner
  (Editor gate applies); outward write tools are off by default and
  approval-gated. Vault docs reviewer sessions are a stricter read-only class:
  their catalog and dispatcher deny write/write-file/rename/delete even when
  the owning user is an Editor.
- **Local-first** — files and the index never leave the machine; no API keys,
  no network calls, nothing to configure.

## 10. Troubleshooting

| Symptom | Likely cause / fix |
|---|---|
| Header shows **"index error"** / routes return 409 with a scan message | The vault root disappeared (unmounted disk, moved folder) — `scan_state = error:<msg>`. Restore the folder or unregister the vault (files elsewhere are untouched). |
| **409 on save** / a yellow banner appears | The note changed on disk while you edited (Obsidian, an agent, another session). The conflict banner offers **Reload disk version** or **Overwrite** — nothing auto-retries. |
| Edits made in Obsidian don't show immediately | No fs watcher — they appear within one 5 s status-poll cycle while the page is open (or at the next read). Hit **Rescan** to force it. |
| A link renders dashed (unresolved) after a rename | The rename made that basename ambiguous (two files now share it) — vault-wide re-resolve surfaces this instead of guessing. Qualify the link with its path. |
| Clicking an unresolved link asks to create a note | That's the feature — Obsidian-style click-to-create for ghost links. |
| **D2 diagram fails with a script policy error** | The desktop policy in `apps/desktop/src-tauri/desktop.json` allows WebAssembly compilation and keeps JavaScript evaluation restricted. Check that the installed UI and its bundled D2 worker come from the same build. Include the failing diagram and the worker error when reporting a problem. |
| A diagram shows "Diagram error: Parse error …" with the source | The agent wrote invalid mermaid (unquoted special chars in labels is the usual cause). The source stays visible by design; the prepared-prompt templates instruct agents to verify fences before finishing. |
| Search pane says "Results may be incomplete" / header shows **Search index N%** | The full-text index is rebuilding (first start after an upgrade, or ⋯ → Rebuild search index). Search answers from the part indexed so far; it re-runs when the rebuild completes. Daemon log lines start `vault search index:` with counts. |
| "Couldn't attach …" above the editor | The save failed (shown with the reason) — **Retry** re-sends the same bytes. Over 20 MB, an image name with non-image bytes, or an unsupported type (HTML, SVG, scripts…) is refused with a message and no Retry. |
| Big note isn't found by body search | Notes >4 MiB skip body parsing. Search by filename; body tags, aliases and outgoing links resume after shrinking the file. |
| `index.md` missing from switcher/graph | Reserved OKF files are excluded by default; the graph has a **Reserved files** toggle. |
| Graph shows a **truncated** chip | The full-mode server edge budget (default 2M, degree-prioritized) was hit; use the filters/local mode or raise `?edge_budget=`. |
| Writes fail with 403 | Vault mutations need workspace **Editor** (Product:Edit); reads only View. |
| A docs run is `reviewing` / `revising` longer than expected | Open the current round and its inline terminal. These are active states and continue polling. Use the slot's targeted retry only when it is pending/running/error; five user retries exhaust that slot and end the run `error`. |
| Reviewer or revision shows **error** | Missing/malformed reviewer JSON or a failed agent turn is never treated as clean. The run is paused with completed peers/findings/docs preserved. Retry that reviewer/revision, or Cancel; do not start over unless you want a new run. |
| Run finishes **done_with_findings** | The configured iteration cap was reached with unresolved findings. The latest revisions are preserved; inspect the last round, raise/focus reviewers in a new run, or address the listed required fixes. |
| Run becomes **interrupted** after restarting Otto | Active writer/summarizer/reviewer/revision sessions cannot survive daemon restart. Their durable run history remains, active nested slots are marked interrupted, and orphaned writer drafts are moved to `.trash/`. Start a new run from that result. |
| Full scan claims completion but `coverage.md` has `uncertain` rows or the bundle audit fails | It is partial by contract. Re-run source inspection, reconcile every manifest candidate, fix API/data/runtime depth findings, and only then refresh the scan marker. |
| `api-openapi.yaml` cannot be written | Use `otto_vault_write_file` (not Markdown `otto_vault_write`). The file must be UTF-8, an allowed text extension, ≤4 MiB, and use the current `if_hash` when replacing it. Reviewer sessions intentionally do not have this tool. |
| Guarded text-artifact write returns 409 | The `if_hash` is stale (or `""` was used but the file already exists). Re-read the asset and retry deliberately; concurrent writes are serialized so exactly one matching update wins. |
| OKF errors on `index.md`/`log.md` frontmatter | E3: only the bundle-root `index.md` may carry frontmatter, and only `okf_version`; `log.md` never has frontmatter. |

## 11. Related docs

- `docs/contracts/api.md` — **Vault v3 — the docs home** (authoritative REST
  surface) and **Memory layer** (the keyword memory store that remains).
- [`./mcp-control-plane.md`](./mcp-control-plane.md) — how the `otto_vault_*` /
  `otto.vault_*` tools are surfaced and governed.
- [`./product.md`](./product.md) — Product's story→memory ingest (the memory
  layer, not the docs vault).
- [`./canvas.md`](./canvas.md) — Otto's canvas module (why canvas boards are a
  vault non-goal).
- Bundled skills: `okf-authoring` (write/validate OKF in the vault),
  `vault-repo-docs` (document a repo as an OKF bundle).

### Indexing responsiveness and large notes

Saving an existing note updates its own metadata, tags, outgoing links, search entry and directory/switcher label before success is returned. Atomic source writes, hash conflicts and recoverable before/after versions still apply. Adding/removing paths reconciles incoming and unresolved links, including ambiguous basenames; titles and YAML aliases remain search/switcher metadata rather than new link-target names.

External edits are picked up by the vault's FSEvents watcher (debounced, signature-checked; the 30 s freshness walk is the fallback when no watcher is running). A scan publishes changed notes in batches of up to 200 per transaction, so a cold index of a 10k-note vault commits ~50 times rather than 10k. Unchanged scans retain lookup caches; incomplete directory reads never authorize pruning unseen files. File-tree refreshes fetch visible branches, and collapsed branches refresh when reopened.

Notes larger than 4 MiB keep their original bytes and exact streamed hash but skip content parsing/indexing. The Properties panel explains this limitation; the note remains findable by filename and can still be a path-link target. Body tags, aliases, headings and outgoing links are unavailable until the file is small enough to index. Explicit raw-note reads remain complete. Preparation runs outside async workers with two active jobs and bounded admission; a busy response asks the caller to retry rather than queueing unlimited body copies.


## OKF 0.2 provenance and freshness

Otto follows the [current upstream specification](https://github.com/GoogleCloudPlatform/open-knowledge-format/blob/main/SPEC.md), retrieved on 2026-09-20. The older `knowledge-catalog/okf` location is superseded. Existing v0.1 bundles remain readable; regeneration of indexes preserves the bundle's declared version.

For OKF notes, the right panel displays sources, recorded generation and verification events, lifecycle status and an explicit stale deadline. Verification may be a single mapping or a list. The UI calls these **declared** reviews: a `human:` value in an editable Markdown file is not authenticated human approval. It also marks content changed since the latest recorded verification. Missing optional metadata does not reject a note.

`generated.at` is preferred for the last content change; legacy `timestamp` is used when `generated` is absent. `stale_after` is an absolute instant, evaluated inclusively with a visible refresh every 30 seconds. This expresses the author's freshness policy; a recent Vault scan only proves the index was refreshed, not that the documented facts are still true. Malformed optional families produce W6 warnings rather than conformance errors.

Use source records for durable evidence and keep verification separate from generation. Prioritize source links, review dates, deprecation and stale deadlines for important API/data/runtime documentation before adding more generated prose. `Attested Computation` is accepted as a concept type, but Otto does not execute an executor/attester referenced by a note or claim that its result is attested. That requires a separate governed execution and receipt-verification workflow.

The Properties editor can change `status` and `stale_after`; nested source/generation/verification fields remain editable in Markdown source and are preserved by ordinary property edits. No automatic migration rewrites an existing bundle. Source records are displayed as evidence text; they do not yet add frontmatter-only graph edges.
