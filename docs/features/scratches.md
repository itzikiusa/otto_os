# Scratches

Scratch files for side scripts, queries, snippets and notes — the "prepare a
script, tidy it, send it somewhere" loop without a separate editor. Scratches
are a **project in the IDE**: one real folder per user, the **same in every
workspace**, opened in the normal IDE with the tree, editor, language servers,
run configurations, Local History, search and the agent dock.

- Where: IDE → project switcher → **Scratches**, the **default project**: first
  in the projects list, it can't be renamed or deleted, and the IDE opens it
  when there is no other project (no workspace folder, or the open project was
  deleted). ⌘K: **New scratch file…** from anywhere. `#/workbench` (the old
  Scratches page) opens the IDE on the Scratches project. IDE Settings ›
  Appearance › **Show projects as tabs** puts every project in the IDE header
  as a tab, Scratches first (see [IDE](./ide.md) § 1b).
- Folder: `~/Otto/Scratches/<user id>` (`$OTTO_SCRATCHES_HOME` moves the
  parent). It is an ordinary folder, so Finder, a terminal or another editor
  work on it too.
- RBAC: rides the **Agents** feature, like the IDE. The folder is **per user**:
  the IDE opens a non-root user's own folder and refuses anyone else's, even
  inside a workspace whose root contains it.
- Code: UI `ui/src/modules/ide/shell/ideScratches.svelte.ts` (switcher entry,
  new scratch), file tools `ui/src/modules/ide/filetools/` (format,
  Send to…), preview: the IDE's (`docs/features/ide.md` §12), routes `crates/otto-server/src/routes/scratches.rs` over
  `crates/otto-ide/src/scratches.rs` (folder, export, path rules), archive
  reader `crates/otto-state/src/workbench.rs` (migration
  `0219_workbench_docs_exported.sql`).

## Walkthrough

1. **New scratch file** (⌘K, the tree's **+**, or the empty Scratches tree)
   asks for a name; its extension picks the language (`.sql`, `.json`, `.md`,
   `.py`, `.mmd`, `.d2`, `.http`, …). The file is created at the top of the
   folder and opens. Folders, renames, moves and deletes are the IDE tree's.
2. **Type.** The IDE saves as usual; every save and delete lands in **Local
   History** (tree toolbar clock, or the editor's Local History action), where
   any version can be diffed and restored.
3. **Format** (⌘⌥L, *Reformat code*): JSON, YAML, Markdown, JS/TS/CSS/HTML
   through the IDE's formatters; **SQL** (`sql-formatter`, `:name` / `{name}` /
   `{{name}}` placeholders survive) and **XML / SVG** (built-in pretty-printer)
   are formatted in the app.
4. **Preview.** The IDE's **Editor | Editor and preview | Preview** control
   (end of the tab strip) covers Markdown, HTML, SVG, images, JSON, Mermaid
   (`.mmd`), D2 (`.d2`, Canvas' renderer) and CSV/TSV/JSONL — see the IDE
   guide, §12.
5. **Send to…** (share icon in the editor bar, any file):
   - **Database: Run on…** picks the connection (the selected one, the only
     one, or a choice), opens the DB Explorer with the script in a new query
     tab and the **Run on…** sheet, which fills its own placeholders. Nothing
     runs until you start it there.
   - **API client: new request.** Text starting with `curl` goes through the
     curl importer; anything else becomes an unsaved POST draft with the
     content as the body.
   - **Terminal / agent session.** Pick a live session and confirm. Control
     characters are removed first, and the confirm says how many. An agent or
     shell session gets a bracketed paste with no Enter. A connection session
     (SSH, a database client, a pod shell) takes a single line only; a
     multi-line file is refused there and **Copy** is offered instead.
   - **Vault: save as note.** Choose the vault and path (default
     `scratches/<name>.md`). Overwriting an existing note asks first.

## Review mockups on another computer

Choose **IDE → Scratches → Mockups** or press ⌘K and select **Preview
mockups in Scratches**. An existing HTML or ZIP scratch also has a
**Preview** button in the tree. Opening a ZIP from the tree starts its
preview. A ZIP restored in an editor tab has a page picker and **Full preview**.

1. **Save one file.** Choose a self-contained HTML page, one ZIP, several
   pages with their assets, or **Folder…**. Check the proposed name and
   choose **Save and preview**. One page stays HTML. A folder or multiple
   files become a single ZIP under `Mockups/`. A supplied ZIP stays intact.
   Otto appends ` (2)`, ` (3)` and so on when a name is taken.
2. **Start from the host.** From a Threads file tab or a local IDE project's
   file menu, choose **Save mockup to Scratches**. For a site with relative
   links, select its design folder and choose **Save folder as a mockup
   ZIP…**. The folder action copies supported web files from disk. Choose
   a folder containing only the design you intend to review. The original
   stays in place.
3. **Explore.** The preview starts at the shallowest index page when there
   is one. Follow links or open **Browse pages and files**. **Pages** lists
   the designs. **Files** lets you enter folders, inspect text and images,
   or search across the archive. Press Enter in the search field to open
   the first match, or use ↓ and ↑ to choose a result before pressing Enter.
   For example, `pages/checkout.html` can load
   `../styles/shop.css` and link to `receipt.html#total`. Nothing is extracted.
   Switch between **Source** and **Preview**. **Full view** hides the IDE
   and review controls. Press Escape or use **Exit full view** to return.
4. **Return elsewhere.** Use **Copy page link**. On narrow screens it is
   in **More actions**. Open it in a browser signed in to the same Otto
   account on the same host. When remote access is already configured,
   Otto can use that address. A localhost link works only on the host.
   The link contains the scratch path, page and anchor. It grants no
   access. An unsaved editor buffer must be saved before another device
   can see it.
5. **Give feedback.** Open **Comments** and write a page note or use
   **Pin on page**, pick a spot and choose **Add comment**. Click a
   comment's location to revisit it. **All pages** gathers notes across
   the ZIP. Resolve or reopen them, or use **Copy all open comments** to
   bring the feedback to a thread. Other open views refresh automatically.
   Pins use text context and relative coordinates, so their position can
   vary with screen size. Notes belong to the signed-in owner and exact
   file and entry paths. Renaming a file changes its review address.
   **Download original** retrieves the file without adding notes to it.

## From the Workbench

Scratch files used to be DB docs on a separate Workbench page. The first time
you open Scratches (or an agent uses a `workbench_*` tool), Otto copies your
docs from **every workspace** into the folder, once:

- a doc's folder becomes sub-folders; its name gets an extension from its
  language (an *Auto-detect* doc is sniffed: SQL, JSON, HTML/XML/SVG, shell,
  Markdown, else `.txt`); a name that already has an extension keeps it;
- an image doc becomes its picture file;
- a name that is taken (including a case-only clash such as `Report` /
  `report`) gets ` (2)`, ` (3)`… — nothing is overwritten;
- docs in the Workbench trash are not copied.

Each copied doc remembers its new path (`workbench_docs.exported_path`), so the
copy never repeats — a copy you delete stays deleted. The Workbench tables,
including every doc's revision history, stay in the database as an archive;
the revisions are not replayed into Local History.

## API

REST: `GET /api/v1/scratches` (`root` + files), `GET /api/v1/scratches/file?path=`,
`PUT /api/v1/scratches/file`. See [api.md → Scratches](../contracts/api.md).
The IDE itself uses the `/ide/*` routes like any project.
The [mockup routes](../contracts/api.md) under `/api/v1/scratches/mockups`
list, import, copy and preview files and manage their comments.

MCP (agents), all on the session owner's folder:

- `workbench_list` (`query` filters paths) and `workbench_get` (`path`) are read-only.
- `workbench_write` (`path`, `content`, optional `language` for the extension)
  creates or replaces a file; the old and new content land in Local History.

## Capabilities & limits

- The `/scratches` file API reads and writes UTF-8 text up to 5 MB per file and
  lists up to 2,000 files; the IDE has its own limits.
- Mockups allow 32 MiB per ZIP, 64 MiB unpacked, 1,000 entries, 5 MiB per
  UTF-8 HTML page and 12 MiB per asset. Each review supports 500 comments
  of up to 4,000 characters each. Hidden and unsupported files are omitted
  from browsing. Paths outside the archive and links to other files on
  the host are refused.
- Previews work best with static pages, local styles, images and fonts.
  Scripts start off. For a trusted page, choose **Scripts off** or
  **More actions → Enable scripts…** and confirm. Consent applies to that
  page. The isolated frame blocks remote resources and API requests.
  Apps requiring a server or a module loader need a self-contained export.
- Markdown images that pointed at Workbench assets (`asset:<id>`) don't render
  any more; the assets stay in the archive.
- Files are personal: there is no sharing between users. A workspace rooted
  above `~/Otto/Scratches` (e.g. your home folder) can browse into the folder
  through that workspace's own project, like any file under it.

## Troubleshooting

- **Missing styles or links.** Save the parent folder or a ZIP with the
  original directory structure. Check file names and capitalization in
  **Files**. A standalone HTML scratch cannot read neighboring scratches.
- **Another computer cannot see the mockup.** Open the same Otto host and
  account, then find it in **Scratches → Mockups**. A separate installation
  on another computer has its own Scratches folder.

- **"Couldn't open Scratches".** The daemon could not create or read
  `~/Otto/Scratches/<user id>` (permissions, a full disk) — the toast says why.
- **A doc from the Workbench is missing.** Trashed docs are not copied; restore
  it with an older Otto build, then open Scratches again and it is copied.
