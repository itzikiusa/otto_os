# IDE

A full multi-language development environment inside Otto (`#/ide`) uniting
**Local** and **Remote SSH** workspaces, OS/architecture-aware **SDK &
Toolchain installation**, per-project **Environments & Run Configurations**,
inline **Gutter Run/Debug**, a full **Debug Adapter Protocol (DAP) debugger**,
**LSP intelligence**, a side-by-side **AI Coding Agent dock (`⇧⌘L`; `⌘L` adds
the selection) & Inline Edit (`⌘I`)**, **Share with Friends** live collaborative editing, and
zero-rebuild **runtime IDE plugins**.

- Route: `#/ide`. The project switcher always lists **Scratches** first — the
  user's own scratch folder, the same in every workspace ([Scratches](./scratches.md));
  `#/workbench` opens it. Sidebar entry **IDE**
  (Build group). ⌘K: "Go to IDE", "Toggle IDE AI Agent", "IDE: Inline Edit with Agent".
- RBAC:
  - Protected workspace `/api/v1/ide/*` routes require **Agents: Edit** (`Require(Agents, Edit)`),
    and are additionally guarded by `is_host_files_route` so an agent-session
    token cannot escape its Seatbelt sandbox through the daemon's IDE filesystem,
    runner, debugger, or history routes.
  - Toolchain installation and local SDK mutations (`/ide/toolchains/install`,
    `/ide/toolchains/local`) and mutating plugin routes (`/ide/plugins*`) require
    **Settings: Admin**, carry `RouteClass::Admin` (human credentials only), and
    enforce root authority (`GET /ide/toolchains/jobs/{job_id}` requires
    **Agents: Edit** + root).
  - Shell environment routes (`/ide/shell-env*`) carry `RouteClass::Secret` and
    require human credentials + root authority; project environment routes
    (`GET/PUT /ide/environments`) and minting a collab share room
    (`POST /ide/collab/rooms`) carry `RouteClass::Secret` (human credentials only);
    and subprocess-spawning workspace mutations (`python-venv`, `deps/action`,
    `POST /ide/runs`, `POST /ide/debug/sessions`, `POST /ide/notebooks/{execute,input,interrupt,restart,shutdown}`) carry `RouteClass::Admin`
    (human credentials only; local execution/restart also requires root authority).
  - Public guest routes (`/api/v1/ide/collab/guest/*`) sit outside the bearer
    chokepoint and authenticate each request with the room's capability share
    token (`viewer` vs `editor`).
- Write safety (what the daemon writes for you, unsandboxed):
  - **Roots.** A non-root caller's IDE root, extra root or project folder is
    never `/`, `$HOME`, a folder that contains a protected dir (`~/Library`,
    `~/.ssh`, Otto's data dir) or a hidden tool home (`~/.codex`, …) — the
    vault's `subtree_root_denial` rule. A workspace rooted at such a folder
    does not authorize anything under it for non-root users, and a non-root
    user cannot create a workspace there or move one there
    (`POST`/`PATCH /workspaces` → `403`). Root is unaffected.
  - **Control paths.** For a non-root caller every local write — save, create,
    mkdir, rename (source and destination), duplicate, delete, `/ide/replace`,
    Local History restore — refuses, on the resolved path (symlinks followed,
    case-insensitive): anything inside a git dir (`.git/**`, or a folder that
    is a git dir by shape: `HEAD` + `objects/` + `refs/`), `.gitattributes`,
    `.gitmodules`, and the project agent config otto-sandbox write-denies for
    read-only sessions (`.claude/settings*.json`, `.claude/hooks/**`,
    `.mcp.json`, `CLAUDE.md`, `AGENTS.md`, `GEMINI.md`, `.codex/**`,
    `.gemini/**`, `.agents/**`, …). Otto's own fetch/status and the owner's
    next commit or agent session would run them. **Root** may write all of
    them from its own session: editing `.gitattributes` or `CLAUDE.md` is
    normal work.
  - **Collab guests** always write with non-root rules, even in a root host's
    room, and are additionally refused instruction files (`CLAUDE.local.md`,
    …), `.envrc`, `.vscode/launch.json`/`tasks.json`, `.husky/**`, Maven/Gradle
    wrappers, `.venv/bin/*` and `node_modules/.bin/*` — checked on the resolved
    path (local) or the remote real path (SSH). A guest can never restart the
    host's debug session ("only the host can restart"); a room acts with its
    host's CURRENT account (a disabled host's rooms close).
  - **SSH saves** resolve the real remote parent (`cd -P … && pwd -P`) and
    refuse a parent outside the real root or a final component that is a
    symlink; for a non-root caller the real path is also checked against the
    control paths above (save and every mutate path). A host that can't run
    the probe (SFTP-only account, no `sh`, exec refused) gets `502` "could not
    verify the real path … nothing was written" — never an unverified write.
    The read-only remote SDK allowlist is a path-prefix match.
  - **Formatters.** Format-on-save resolves the nearest Prettier config from
    the file up to the project root itself. A declarative config
    (`.prettierrc` JSON/YAML, `.prettierrc.json|yaml|yml|json5|toml`, a
    `package.json` `"prettier"` object) without `plugins` or a shared-config
    string is passed explicitly (`--config <file>`) for every caller; no
    config → Prettier defaults (`--no-config`, `.editorconfig` still applies).
    A config that runs code (`prettier.config.*`, `.prettierrc.{js,cjs,mjs,ts}`,
    `plugins`, a shared-config package) is not run: the buffer is left
    untouched and the formatter reads "Formatting skipped: this project's
    Prettier config runs code. Allow it in the project's environment settings
    (OTTO_IDE_TRUST_FORMATTER_CONFIG=1)". Root opts a project in with that
    variable in its project environment (non-root callers never). Ruff,
    black, rustfmt, gofmt, shfmt, buf and biome read data-only configs and
    are unchanged. On SSH targets root keeps Prettier's own discovery (it
    runs on the remote host). Pyright only executes a venv interpreter
    (`pyvenv.cfg` present) that resolves under a known interpreter home
    (system, Xcode/CLT, python.org, Homebrew, pyenv/uv/mise/asdf/rye/conda,
    Otto toolchains).
  - **Language servers that run project code.** `zls` (runs `build.zig`),
    `kotlin-lsp` / `kotlin-language-server` (import the Gradle / Maven build), the
    standalone `vue-language-server` (loads the plugins the project's
    `tsconfig.json` names) and the .NET servers `csharp-ls` / `fsautocomplete`
    (load the MSBuild project, whose design-time build runs its targets) and
    ESLint (runs the project's `eslint.config.js`) start only for a project you
    trust. When one is refused, a one-line notice
    above the editor says so with **Trust project…** (it confirms what may
    run, on this Mac or the SSH host, then starts the server); the status
    strip's "<server> needs trust" item does the same. **Edit run
    configurations…** → **Project environment** → *Trust this project* turns
    it off again. (For scripts: the switch is the non-secret
    `OTTO_IDE_TRUST_PROJECT_EXECUTION=1`; the per-language
    `OTTO_IDE_TRUST_ZIG_BUILD`, `OTTO_IDE_TRUST_KOTLIN_LSP`,
    `OTTO_IDE_TRUST_VUE_LSP` and `OTTO_IDE_TRUST_DOTNET_LSP` set to `1` still
    work as ordinary variables.)
    Local and SSH targets are gated alike. The opt-in is read from the opened
    root or a module inside it, never from a parent folder, and a module
    entry (`module_sdks`) does not copy it to a child checkout. Until then
    `/ws/lsp` answers `403` (`zig_lsp_requires_trust`,
    `kotlin_lsp_requires_trust`, `vue_lsp_requires_trust`,
    `dotnet_lsp_requires_trust`). Trusting a local project needs the
    root account; an agent session's credential can't.
  - **Network bridge host mappings** bind `127.0.0.1:<from_port>` without
    authentication, like `kubectl port-forward`: any local process (including
    a sandboxed agent session with loopback access) can reach the mapped
    cluster/SSH service while the bridge is up. The SOCKS path is
    token-authenticated; prefer it for production targets.
- Code:
  - Engine & routers: `crates/otto-ide/` (`target.rs`, `target/fs_ops.rs`,
    `toolchains_catalog.rs`, `toolchains.rs`, `environments.rs`,
    `environments/runner.rs`, `notebooks.rs`, `http/notebooks.rs`, `gutter.rs`, `dap/`, `lsp_service.rs`,
    `lsp_host/`, `collab.rs`, `plugins.rs`, `http.rs`).
  - Host wiring & `/ws/lsp` bridge: `crates/otto-server/src/lsp/mod.rs`,
    `crates/otto-server/src/modules/ctx_impls.rs`, `crates/otto-server/src/policy.rs`.
  - UI: `ui/src/modules/ide/` (`IdePage.svelte`, `IdeAgentPanel.svelte`,
    `IdeInlinePromptBar.svelte`, `store/ideAgentController.svelte.ts`,
    `store/ideDiffApplier.ts`, `store/ideBufferPerf.ts`),
    `ui/src/lib/components/CodeEditor.svelte`,
    `ui/src/lib/components/cm-ide-extensions.ts`,
    `ui/src/lib/components/cm-ide-git-and-agent.ts`,
    `ui/src/lib/api/types/ide.ts`, `ui/src/lib/api/types/ide-intelligence.ts`.

## Walkthrough

### 1. Local & Remote SSH targets

Every IDE subsystem operates over a unified `IdeTargetSpec`:

- **Local target (`kind: "local"`, plus IntelliJ-style multi-folder projects):**
  Reads and writes inside the selected workspace or folder root **plus any
  user-attached project folders** (`POST / DELETE /ide/projects/folders`,
  persisted in `additional_roots` and rendered alongside the top-level primary
  project folder node in `IdeProjectTree`), plus read-only inspection of
  external SDK and dependency sources (`$GOROOT/src`, `$GOMODCACHE`,
  `node_modules`, JDK `src.zip` / `jar:file://!...` / `javap`, Rust `rustup`
  stdlib & Cargo registry, Python stdlib & `.venv`), while rejecting path
  traversal (`..`), Otto's own data directory, `~/.ssh`, and credential/key
  files for non-root callers.
- **Remote SSH target (`kind: "ssh"`, `connection_id`):** Reuses saved SSH
  connections from **Connections** (`ConnectionKind::Ssh`, verified through
  workspace/global RBAC plus `discover` and `shell` resource access and SSH
  option-injection checks). File tree browsing, reads, atomic writes,
  project-wide search & replace, gutter runs, DAP debugging, and `/ws/lsp`
  all run transparently over SSH (`otto_ssh` SFTP + POSIX-escaped `ssh -T`
  remote commands).

### 1b. Projects: opening, switching, and what is kept per project

- **Opening.** The switcher in the header (or ⌘K **IDE: Switch project…**) lists
  Scratches, multi-repo projects, and folders: your registered workspaces plus
  every folder you opened with **Open local folder…** or a `#/ide?root=` link
  (Threads → **Open in IDE** opens the project and nothing else). Each opened local
  folder or SSH target is recorded in a bounded recent list (`otto.ide.recentTargets`,
  20 entries, ids and paths only — an SSH target is reopened through its saved
  connection, never a stored secret). ⌘K also has one **IDE: Open project <name>**
  row per project you can reopen (named, folder, recent, SSH).
- **New project…** Browse to a local folder or enter its path and click **Scan**.
  Check **Use this folder** to select it directly, even if it is empty or has no
  Git or language files. To group several folders, select subfolders from the
  list. Filtering includes all pages. If scanning fails, check **All folders**
  to list directories directly, including hidden ones. This skips detection
  in the picker only. **Create project** opens the named project, where the IDE
  reads the project files to identify its language and enables **Security**.
  While more folders load, the first results are already selectable. Bulk
  selection waits for the complete list. Retry a failed attachment without
  reselecting folders. Creating a new local project is independent of the
  current SSH connection.
- **Check a project's languages.** Open IDE Settings → Project → **Modules**.
  Visible local roots show all recognized ecosystems, including mixed projects.
  A plain folder remains usable without a manifest. Choose **Refresh languages**
  after an external manifest edit. To see recognized immediate child modules
  such as a Java service inside a Go workspace, choose **Check submodules** on
  that root. These checks leave the SDK selection and attached folders alone.
  A module check reads the selected directory and up to 1 MiB of package
  metadata. SSH and older daemons rely on the available file listing, so their
  badges may be incomplete for very large folders or package-only frameworks.
- **Project tabs.** IDE Settings › Appearance › **Show projects as tabs** (off by
  default; on for anyone who had the old Project | Scratches tabs) puts one tab
  per project in the header row: **Scratches** first (no delete or rename), then
  the named projects in the switcher's order. A click switches; right-click
  gives the project's menu; the strip scrolls and keeps the active tab in view.
  The trailing ▾ opens the switcher for workspaces, folders, search and **New
  project…**, and names a plain folder or SSH target while one is open (those
  are not tabs). Stacked layouts (phones) keep the dropdown.
- **Opening one repo opens that repo.** A repo that is a member of a multi-repo
  project stays a single folder when opened on its own; the project's other folders
  come only when you open the project itself (its primary root, or by name).
- **Names.** Two folders with the same name read `api — team-a` / `api — team-b`
  (the shortest distinguishing parent) in the switcher, the header and the tree.
  The window title names the project: `<project> — IDE — Otto`.
- **Switching.** With unsaved edits the switch asks first (**Discard & switch**);
  the switcher closes before it asks. Paths are compared in one spelling
  (`/private/var` ≡ `/var`).
- **Recovering an editor draft.** When Otto has a local draft and the file has
  changed, **Compare** shows the draft beside the current file. You can leave
  the comparison and reopen it later. **Restore draft** loads your edits into
  the editor. If Auto-save is on, Otto asks before restoring because the draft
  will be written to disk. **Discard draft** asks before removing the recovered
  copy. If the file cannot be read, use **Retry** after the connection returns.
  Recovery uses limited storage on this device. Large files and sensitive paths
  may have no recovery copy, and signing out clears stored drafts.
- **See where the changes are.** A closed folder with changes says so on its own
  row, right after its name: the one changed file's path (`api/handler.go`), or
  how many there are (`4 changed`). A closed project folder shows this in place
  of its dimmed path, which moves to the tooltip. Only the deepest closed folder
  carries the mark. Once a file has a row of its own, the row shows the change
  and nothing above repeats it. A deleted file has no row, so the nearest open
  folder names it.
  - **Go there.** Click the mark. The tree opens down to every changed file below
    that folder and the first one opens at its first changed line, also in a
    project folder you never opened. A deleted file shows its diff. With more
    than 50 files the searchable list opens instead.
  - **The whole project.** The line above the tree gives the total (`3 changed in
    2 repositories`); click it to go to the first change, then to the next.
    Otto checks closed project folders in the background, two at a time and the
    ones on screen first. Until all are checked the line reads `so far` and
    counts what is left. Folders that could not be read are listed as
    `not checked`, with **Check again**.
  - **Next change** and **Previous change** (⌘K) step through the changed places
    of the open file, then go on to the next changed file. They have no keys.
  - **The list.** Press Shift+F10 on the folder and choose **Show changed
    files…**. Search by path, including an earlier name if Git supplied it. Open
    a file in the editor or choose **Show in Git** for a deletion.
  - **Limits.** A folder of repositories is looked into one level deep, up to 60
    folders. Git's untracked list can be cut short (`5+ changed`). Closed
    repositories beyond the 32 Otto watches refresh every few minutes. Remote SSH
    projects refresh when you return to the window, after a save and every
    minute. The marks follow Settings › Appearance › **Show Git status badges in
    Project tree**.
- **Preview Go Mod Tidy and check module checksums.** Right-click the local `go.mod` in the project tree
  and choose **Preview Go Mod Tidy…**. Go reads the saved files and may
  download dependencies. The preview shows proposed changes without editing
  the module files. It requires a Go version that supports `go mod tidy -diff`.
  In a terminal, that command returns a nonzero exit status when changes are
  needed. Otto displays the diff as a successful preview. To apply tidy, save
  your edits, open `go.mod` and choose **Dependency Analyzer → Go Mod Tidy**.
  This can download dependencies, add or remove requirements in `go.mod`,
  and create or update `go.sum`. A module with no external dependencies can
  legitimately have no checksum file. See the [Go modules reference](https://go.dev/ref/mod#go-mod-tidy).
- **What follows you back, per project:** open tabs, the active tab and split,
  breakpoints, the selected run target (`otto.ide.launchTarget:<target>`), the
  tree's expanded folders, the agent thread, the terminal's selected shell, and
  which agent proposals were already applied. Kept for the 12 most recent projects
  (`otto.ide.projectMemory`); the agent draft and applied-proposal Undo stay in
  memory only, and a draft never carries into another project.
- **Terminal.** The IDE never starts a shell on its own: **New terminal** (or
  **Open in terminal**) starts one in the project showing. IDE shells
  (`meta.ide_terminal`) stay out of Agents (its list, badge, counts, ⌘K)
  unless you right-click the tab and turn on **Show in Agents**
  (`meta.show_in_agents`, saved on the session).
- **Runs and debug on a switch.** A run you leave keeps running and is *parked*
  with its project (sessionStorage, so a reload keeps it). Coming back re-attaches
  the Run panel — output, status and Stop. If it ends while you are elsewhere, one
  toast names the project with **Show** to switch back. A live debug session is
  stopped when you leave its project.
- **A missing folder or unreachable host.** The tree says what is wrong (the full
  path, wrapped) with next steps: **Choose another folder…**, **Remove from
  recents** (when listed there), and **Retry** only for an SSH host.
- **Ignored files.** Git-ignored files and folders (`*.iml`, `out/`…) show dimmed,
  with "ignored by .gitignore" in the tooltip and for screen readers; dotfiles too
  when tree ⋯ → **Show dotfiles** is on. The daemon asks git once per listed folder
  (`git check-ignore --stdin -z`), so nested `.gitignore`s, `!` negations,
  `.git/info/exclude` and the global excludes file all apply and tracked files are
  never dimmed. Local projects only (each attached root is its own repo); an SSH
  tree is not dimmed, and a folder outside a repo shows nothing.
- **File nesting.** Like IntelliJ, a companion file folds under its file in the
  same folder: `go.sum` under `go.mod` (`go.work.sum` under `go.work`), lockfiles
  under `package.json` / `Cargo.toml` / `pyproject.toml` / `Gemfile` /
  `composer.json`, `tsconfig.*.json` under `tsconfig.json`, `X.js` / `X.js.map` /
  `X.d.ts` under `X.ts`, and `.env.*` under `.env`. The chevron (or ← / →) folds
  them; the row opens the file. The filter still finds a nested file, and opening
  one (or the tree following the open tab) unfolds its parent. Turn it off in IDE
  Settings → Appearance → **Nest related files**.

### 2. Multi-cursor editor, prefix/suffix & JetBrains/Standard keymaps

`CodeEditor.svelte` lazy-loads `cm-ide-extensions.ts` when IDE features are
active:

- **Multi-cursor:** `Option + Click` adds/removes cursors; `Option + Drag`
  draws rectangular column selections; `⌥⇧I` splits a multi-line selection into
  one cursor per line; `⌘⌥↑` / `⌘⌥↓` adds cursors above/below (`⌥⇧↑` / `⌥⇧↓`
  move the line);
  `⌃G` selects the next occurrence and `⌃⌘G` selects all occurrences.
- **Add Prefix / Suffix to Lines:** Wraps every selected line (or every cursor
  line) with a chosen prefix and/or suffix in a single undoable CodeMirror
  transaction.
- **Keymap presets:** Switch between **JetBrains macOS** (`⌘,` IDE Settings &
  Project Structure, `⌘B` go to definition / usages, `⌥⏎` instant `<10ms`
  deterministic quick-fix, `⇧F6` rename symbol, `⌥⌘L` format, `⌘F8` or 1-click
  gutter breakpoint toggle, `⌘D` duplicate line/selection / compare files,
  `⌘⇧V` clipboard history, `⌘⌫` delete line) and **Standard** (`F12`, `⌘.`,
  `F2`, `⇧⌥F`, `F9`, `⌘D` next occurrence).
- **Vim preset:** the third preset (Settings › Keymap › Vim, or ⌘K › Switch keymap
  preset). The editor edits like Vim (`@replit/codemirror-vim`, MIT, fetched only once
  Vim is chosen): Normal / Insert / Visual modes with the mode shown under the editor,
  motions, operators, counts, registers, `.`, `u` / `⌃R`, `/` search, and `:w` saves
  through the IDE's own save (format on save, Local History). Every other key keeps
  its JetBrains binding, as IdeaVim does; Vim binds no `⌘` key, so `⌘1`, `⌘B`, `⌥⌘B`,
  `⌘J` and `⌘S` work in Normal mode (`lib/components/cm-ide-vim.ts`).
- **Quick open (one panel, ⇧⇧ Search Everywhere):** `⌘P` files (both presets), `⌘E`
  recent files (Standard `⌃R`), and `⌘G` (Standard `⌃G`) opens it in `:line[:column]`
  mode. Settings › Keymap lists every key for the active preset (`shell/ideShortcuts.ts`
  is the one table).
- **Standard preset window & debug keys:** `⌘B` project explorer, `⌘J` tool dock,
  `` ⌃` `` terminal, `⇧⌘H` replace in path; `F5` debug / continue, `⌃F5` run, `⇧F5`
  stop, `⇧⌘F5` restart, `F9` breakpoint, `F10` / `F11` / `⇧F11` step over / into / out.
- **Header:** the project button (projects, workspaces, folders, SSH hosts), the
  branch of the open file's repository (ahead / behind, `*` for uncommitted changes;
  opens the branch menu), a search field for Search everywhere, the run group, and
  icons for **Debug**, **Security** (with its number of findings), **Agent** and ⋯.
  Key hints follow the chosen keymap. In a narrow window search is an icon.
- **Run group:** the target button lists targets, **Edit configurations…**, SDKs and
  environment. **Stop** takes the place of **Run** while something runs or is being
  debugged; the target menu's **Run another** starts a second one beside it.
- **Filter the files:** the funnel over the tree, `⌘F` in it, or simply typing on a row
  opens the filter; `Esc` clears it, a second `Esc` puts it away. On a phone it always
  shows. **Select Opened File** appears beside the funnel while the pointer or the focus is
  in the pane.
- **Open files:** one row with the tabs and the active file's ⋯ (contextual tools such as
  JSON formatting and the selection's **Agent** / **Edit** / **Wrap** join it). Back /
  Forward, the splits and the list of open tabs appear at its end on hover or focus.
- **Problems:** one line per problem. Hover or focus a row for **Apply Quick Fix**, copy and
  **Ask Agent**, which its ⋯ lists too. The funnel in the panel's title row filters by
  severity, file and text; ⋯ beside it holds next / previous, **Group by file** and
  **Clear diagnostics**.
- **Bottom row:** the tool panels (**Terminal**, **Problems**, **Git**, **Run**, and
  the others while in use) under the explorer and the editor. A click opens the
  panel, ✕ in its title row closes it, and **+** lists every panel: picking one
  opens it, unticking one takes it off the row; it also maximizes the panel. Then the
  open file's path and the symbol around the cursor (a folder lists its files, a symbol
  its siblings). On the
  right, `Ln, Col` opens Go to line, the indentation text opens indentation, soft
  wrap and line endings (`CRLF` or `Mixed` is written out when it is not `LF`), and
  the language opens its server (state, restart, trust) and settings. Agents working
  and sessions that need you show here too. A phone keeps its **Tools** page.
- **Run target:** **Current file** is the default run/debug target; a
  configuration wins once you pick it. The breakpoint list is the project tree's
  **Breakpoints** tab (the debugger's ⋯ › Breakpoints opens it).
- **Navigation & agent keys (both presets):** `⌘G` Go to Line[:Column] (while the
  editor's find panel is open, `⌘G` is *find next* instead), `⌘L` add the selection
  (or the current line) to the AI agent, `⇧⌘L` show/hide the agent dock. The bare
  `⌃R` (Run) / `⌃D` (Debug) and F-key debugger keys act only outside text fields:
  in the agent composer, the commit box or a search field they stay text editing
  (`⌃D` is forward-delete on macOS).
- **6 Color Schemes, Semantic Coloring & Rainbow Brackets:** Choose between
  **Follow Otto Dark/Light**, **JetBrains Islands Dark**, **JetBrains Darcula**,
  **JetBrains Islands Light**, **VS Code Dark Modern**, and **VS Code Light Modern**
  in `⌘,` (`Editor → Color Scheme`), with distinct semantic token coloring
  (`package` vs exported struct field vs function call in Go, `@Annotation` gold
  vs instance field purple in Java) and 4-stop depth-cycled **Rainbow Brackets**
  (`()`, `[]`, `{}`).

### 3. SDKs & Toolchains Manager

Detects `os` (`darwin` / `linux`) and `arch` (`aarch64` / `x86_64`) on the
active Local or Remote SSH target and manages isolated SDKs, language servers,
debuggers, and formatters under `<data_dir>/toolchains/<ecosystem>/` locally
or `~/.otto/toolchains/<ecosystem>/` on SSH targets — without polluting
global system directories:

| Ecosystem | Components |
|-----------|------------|
| **Java / JVM** | Adoptium Temurin JDK (17, 21 LTS), Maven, Gradle, Eclipse `jdtls`, `java-debug-adapter` |
| **Kotlin** | Kotlin Compiler (`kotlinc` / `KOTLIN_HOME`, SDKMAN / Homebrew / official archive), JetBrains' `kotlin-lsp` (alpha; Toolchains installs 271.2085.0 from JetBrains' CDN, checksum-verified; it runs with a 1 GiB heap, `-Xmx1024m` in `IJ_JAVA_OPTIONS` unless that already sets `-Xmx`; `kotlin-language-server` is used when only that is installed; SSH hosts still get `kotlin-language-server`, and their Toolchains row names it), `ktfmt` / `ktlint`, Gradle Kotlin DSL (`build.gradle.kts`) & Version Catalog (`gradle/libs.versions.toml`), mixed Java/Kotlin Maven & Gradle modules, JUnit 5 (incl. backtick names) gutter runs; Kotest gutter Run / Debug on every spec, container and test whose name is a fixed string (all ten spec styles; Gradle `--tests 'pkg.Spec.a -- b'`, Maven `-Dtest=Spec` + `KOTEST_INCLUDE_PATTERN`; Debug through the build tool's own debug switch with the JDWP bridge attached; needs Kotest 6.1+, older projects keep spec items with a note; names with templates, dots or ` -- ` and `withData` rows run through their container), JVM JDWP debugging via `java-debug` |
| **Spring Boot** | Auto-detected from `@SpringBootApplication`, `pom.xml`, and `build.gradle*` (including multi-module sub-projects); Spring Boot run/debug configs & gutter icons with profile activation (`SPRING_PROFILES_ACTIVE` / `-Dspring-boot.run.profiles`), `application*.{properties,yml}` completion, hover, diagnostics (with deprecated-property Quick Fixes in `.properties`), bidirectional `@Value` / `@ConfigurationProperties` ↔ config navigation, loopback-only Actuator inspector (Health incl. 503 DOWN/OUT_OF_SERVICE, Endpoints/Mappings, Beans, redacted Env), and DevTools classpath trigger touch |
| **Python** | `uv`, standalone CPython (3.11 / 3.12 / 3.13), `pyright`, `ruff`, `debugpy` |
| **Rust** | `rustup` (`rustc` + `cargo`), `rust-analyzer`, `CodeLLDB` (`codelldb`) |
| **Zig** | Official Zig SDK tarball (`ziglang.org/download/index.json`, SHA-256 verified; 0.16.0 by default, 0.14.0 and 0.13.0 offered), local SDK registration, `zls` (Zig-version-matched), `CodeLLDB` (`codelldb`) / `lldb-dap` / built-in `otto-lldb-dap` with Zig LLDB type formatters |
| **C / C++ & Unreal Engine** | Clang / GCC / LLVM toolchain discovery & local registration, a managed **LLVM** download on the Mac (see below), `clangd` 23.1.0 (SHA-256 verified) (auto `--compile-commands-dir` including CMake/Meson/Unreal `Intermediate/ProjectFiles` + `textDocument/switchSourceHeader` `⌥O`), `clang-format`, CMake (Presets & CTest), Meson, Make, `vcpkg.json` / `conanfile.txt` / `.uproject` deps, `CodeLLDB` / `lldb-dap` / built-in `otto-lldb-dap` with C++ STL & Unreal pretty-printers, PID/process-name attach, and core-dump debugging |
| **.NET (C# / F# / Unity / Unreal)** | Official .NET SDK tarball (`builds.dotnet.microsoft.com`, 10.0 LTS by default and 11.0 STS; 8.0 and 9.0 are end of life), local SDK registration (`DOTNET_ROOT`), SDK-matched `csharp-ls` + `fsautocomplete` (with OmniSharp / Roslyn fallback), NuGet inspector & OSV vulnerabilities, `netcoredbg` (and `vsdbg` fallback) with `VSTEST_HOST_DEBUG` test debugging (several test projects or frameworks run as Debug All steps) & explicit PID attach, and **Unity Editor attach** through DotRush's Mono debugger (`monodbg` 2026.11, installed on request from the .NET page; see §6) |
| **Go** | Official Go SDK tarball, local SDK registration (`POST /ide/toolchains/local`), `gopls`, Delve (`dlv`), `gofumpt` |
| **Node / TypeScript & Web Frameworks** | Node LTS (22), `pnpm`, `typescript-language-server`, `svelteserver` (Svelte/SvelteKit, untrusted mode), `vue-language-server` (Vue/Nuxt standalone mode), `ngserver` (Angular with `--tsProbeLocations`/`--ngProbeLocations`), `vscode-langservers-extracted`, `prettier`, `js-debug` & built-in `otto-node-cdp` (Node + Browser CDP attach with Vite/webpack URL mapping) |
| **Shell (Bash / Zsh)** | `bash-language-server`, `shellcheck`, `shfmt`, built-in `otto-sh-dap` (`DEBUG` trap DAP debugger) |
| **JSON & CSV / TSV** | `vscode-json-language-server`, live JSONPath breadcrumb (JSONC files — `.jsonc`, `tsconfig*.json`, `jsconfig*.json`, `.vscode/*.json`, `devcontainer.json`, `.eslintrc.json` — allow comments and trailing commas in the built-in syntax check), Pretty / Minify / Sort Keys, `$ref` navigation, virtualized `IdeCsvView` (`Table ↔ Text` toggle, rainbow columns, sort/filter, inline cell edit + undo, column stats) |

**Tools that follow the SDK.** When the project's Go moves ahead of the Go that
gopls or Delve were built with, the Toolchains window marks them **Outdated**
("built with go1.22, project uses go1.25") and offers **Update**, which rebuilds
them with the project's own Go (`POST /ide/toolchains/install` with `go_root`).
On this Mac, Otto compares Delve with the project's Go before each Go debug session.
If Delve is too old, Otto first builds the newest one with the project's Go into its
own toolchains folder and starts the session with that; the console says so, and the
Delve you installed yourself is not changed. The first start then takes as long as
the download and build. Without a network the old Delve is started: when it refuses
the launch ("too old for Go 1.25"), **Update Delve** rebuilds it and starts the same
session again. On an SSH target only that button updates it. A Python debugger
without the `debugpy` module is listed as the built-in bdb bridge.

**Managed LLVM (C / C++).** **Download LLVM 23.1.5…** (the C/C++ toolchain's
**+** menu in Settings → Languages → C / C++, or Download in Project SDKs and
the Toolchains window) installs one pinned upstream archive: LLVM 23.1.5 on Apple
Silicon (`LLVM-23.1.5-macOS-ARM64.tar.zst`, 871 MB) and LLVM 20.1.7 on Intel
Macs (`LLVM-20.1.7-macOS-X64.tar.xz`, the last LLVM with a macOS x64 build). The
exact file name, byte size and SHA-256 are compiled into Otto
(`crates/otto-ide/src/toolchains/llvm_manifest.rs`); nothing is derived from a
version string. The confirm names the release, the file and its sizes. Before
downloading, Otto checks Apple's Command Line Tools (`xcrun --show-sdk-path`)
and the free disk (download + install + 10 %); the download is capped at the
pinned size and refused on a hash mismatch ("The downloaded LLVM archive does not
match the expected file (SHA-256 mismatch). Nothing was installed."). Only
`clang`, `clang++`, `clangd`, `clang-format`, `clang-tidy`,
`clang-apply-replacements`, `llvm-symbolizer` and clang's resource headers are
unpacked into `<data_dir>/toolchains/cpp/sdks/llvm-<ver>` (≈ 444 MB); before the
install is accepted each tool runs and `clang++ -std=c++20` compiles and runs a
test program. The upstream `.tar.zst` uses a 1 GiB zstd window, so the daemon
holds about 1 GiB more memory while it unpacks. When the job ends the project's
C/C++ toolchain is set to it (with Undo). Linux pins (23.1.5 x64 / arm64) are in
the manifest, but SSH hosts are not offered the download yet (a direct request
fails the job with "Managed LLVM downloads install on this Mac only…"). Verified
end to end on Apple Silicon only: the Intel Mac and Linux entries are pinned
(name, size, SHA-256 checked against upstream) but have not been installed.

The project's selected C/C++ toolchain decides what runs: `CC` / `CXX` and
`PATH` (so `clang-format` / `clang-tidy`) come from its `bin/`, clangd is
`<toolchain>/bin/clangd` when it has one (else the managed or system clangd),
and for the managed LLVM `SDKROOT` is set to `xcrun --show-sdk-path`. Choosing
another toolchain restarts clangd for that project (`otto/lspEvicted`
`toolchain_changed`). Debugging on macOS keeps Apple's `lldb-dap`. **Remove**
on the SDK deletes the folder.

Installed `<data_dir>/toolchains/**/bin` directories and custom registered local
SDKs (`POST /ide/toolchains/local`) are automatically prepended to `PATH` (setting
`GOROOT` / `JAVA_HOME` / `NODE_HOME` as appropriate) across IDE runs, debug
sessions, terminals, and `/ws/lsp`.

### 4. Cached Shell Environment, Environments & Run Configurations

Because `ottod` runs under macOS `launchd` / `Otto.app`, `std::env` lacks user
variables exported in `~/.zshenv`, `~/.zprofile`, or `~/.zshrc` (such as
`GOPRIVATE` or app-specific debug params). `otto-ide` captures a **cached
login+interactive `$SHELL -lic` environment snapshot** once (`3s` timeout,
viewable at `GET /ide/shell-env` and reloadable via `POST /ide/shell-env/reload`,
never spawned per request) and merges:

`daemon base env → cached login shell env → selected SDK env → project .env file → Run/Debug config overrides`

into **all** Run executions, DAP Debug sessions, IDE Terminals, and local LSP
servers (`gopls`, `jdtls`, `kotlin-language-server`, `rust-analyzer`, `zls`, `clangd`, `csharp-ls`, `pyright`, `tsserver`).
When that PATH has no `mvn` / `gradle` (a slow capture falls back to `-lc`, which
skips `~/.zshrc` and so sdkman's init), a local run looks in
`~/.sdkman/candidates/{maven,gradle}/current/bin`, then `/opt/homebrew/bin` and
`/usr/local/bin`. A program that is still missing fails with a hint to add its
folder under Shell env & vars › Custom PATH entries.

Per-project configuration is persisted in SQLite (`0214_ide_configs.sql`), with
secret environment variable values stored in the macOS Keychain via
`otto-keychain` (`ide-env:<project_hash>:<key>`):

- Select SDK/toolchain overrides per project (`java_home`, `kotlin_home`, `go_root`,
  `rust_toolchain`, `zig_home`, `cpp_toolchain`, `dotnet_root`, `node_home`, `python_interpreter`, `dotenv_path`,
  `extra_path`, `inherit_shell_env`, `additional_roots`).
- Create project-local Python virtual environments (`POST /ide/environments/python-venv`
  via `uv venv` or `python3 -m venv`), discover `.env*` files, and configure
  environment variables (marking secrets so plaintext never touches SQLite).
- Instant (`< 25ms`, pure file-stat/manifest scan with zero subprocess spawns)
  runner discovery across primary and attached folders plus reusable **Run
  Configurations** (`go_test`, `go_run`, `java_junit`, `java_main`, `maven`,
  `gradle`, `cargo_test`, `cargo_run`, `zig_build`, `zig_run`, `zig_test`, `cmake`, `ctest`, `cpp_run`, `make`, `meson`, `unreal`, `dotnet_build`, `dotnet_run`, `dotnet_test`, `node`, `npm`, `vitest`, `jest`, `playwright`, `karma`, `pytest`,
  `python`, `shell`, `compound`, `custom`), launched in the **Run** bottom dock
  (`POST /ide/runs`) with live output and structured test-result trees, or
  stopped via `POST /ide/runs/{run_id}/stop`. The panel's run picker also lists the
  project's runs started in another window or on another device; choosing one shows
  its output here. Nothing opens by itself.
- Environments, run configurations, toolchains, plugins and scans changed in another
  window show here without a reload (`resource_changed`). A form with unsaved edits
  keeps them and offers **Load saved version**.
- **Stop, then Stop again to kill.** Stop sends SIGTERM to a local run's whole
  process group and gives the program 30 s to shut down (a Go service can take
  ~15 s to drain); meanwhile the run says **Stopping…** and the Stop button turns
  into **Kill** (the Run panel, the toolbar and Services). A second press
  (`?force=true`) SIGKILLs the whole group at once; nobody pressing it, the group
  is killed when the 30 s end. **Restart** (the Run panel's Re-run on a live run)
  stops, waits for the end and starts again; pressed while the old program is
  still stopping it kills it now, then starts once. For a debug session the
  second Stop is `kill`: no graceful `terminate`, a short `disconnect` that
  ends the debuggee, then its processes are killed. A remote (SSH) run's `ssh`
  is killed at the first Stop, as before.
- **Services** (**+** in the bottom row; it stays there once opened):
  every run configuration of the open project (saved and detected), one row each
  with its kind and state — Running, Debugging, Paused, Stopping…, Exited (code),
  Stopped — and Run / Debug, or Stop / Restart while it runs. Several services
  run at once. Live services sit in **Running** at the top, the rest
  alphabetically (case-insensitive) in one group per project folder; a filter
  matches the name, kind or folder. Clicking a service with a run shows its
  output in the Run panel, a debugging one its debug session. ⋯ has **Save
  configuration** for a detected one (it then stays in the list) and **Edit
  configurations…**. Run states come from one `GET /ide/runs/events` stream
  while the list is on screen (no polling; it reconnects by itself after a drop).
  Filter, selection, scroll and
  collapsed groups are kept per project (local storage, the 40 most recent
  projects). On a phone each row has one action (Run, or Stop/Kill) plus ⋯.
  Saved configurations live in the daemon's database per project
  (`ide_run_configs`); nothing starts on its own.
- **Run on another Mac…** (the run menu; on a phone, the ⋯ menu) opens a form with
  the project and the selected configuration's command, shows what would be sent,
  and runs it on a Mac you paired. See [Remote work](./remote-work.md).
- Maven / Gradle runs read the JUnit XML reports the run wrote (`TEST-*.xml`
  under `**/target/surefire-reports` and `**/build/test-results/**`) for one row
  per test with its time and failure message, instead of the console's one row
  per class. A test run with a filter (`go_test`, `cargo_test`, `zig_test`, `ctest`, `cpp_run`, `meson`, `dotnet_test`, `pytest`,
  `vitest`, `jest`, `playwright`, `karma`, `java_junit`, `maven`, `gradle`) that exits 0 with no tests fails
  with `No tests matched '<filter>'` instead of showing green. A test run that
  exits 0 while a test failed fails too when it is a `cargo llvm-cov --ignore-run-fail` coverage
  run (Run shows "Failed — tests failed"); any other runner's exit 0 stands.
- **Rerun Failed** in the Run bar starts the run's configuration again on its
  failed tests only (`POST /ide/runs` with `rerun_failed_of`): Go `-run
  '^(TestA|TestB)$'` (a failed subtest reruns its top-level test), Cargo
  `-- <names> --exact`, pytest `-k`, Vitest/Jest `-t`, Maven
  `-Dtest=Class#a+b`. Other runners do not offer it. The clock button lists the
  **test history**: the last 10 finished sessions of the configuration
  (`GET /ide/runs/{run_id}/history`, in memory, 200 at most). A session no
  longer kept as a run opens read-only: its tests, no console output.
- **Run with Coverage** (the Run toolbar ⋯, a folder's menu, ⌘K) reads the
  report the run wrote — Go `-coverprofile`, lcov (cargo-llvm-cov, pytest-cov,
  Vitest, Jest), JaCoCo XML (Maven `jacoco:report`, Gradle
  `jacocoTestReport` with its XML report on) and Cobertura XML (coverage.py
  `xml`, coverlet) — into green / yellow / red gutter bars (covered, partly
  covered, not covered) and a per-directory **Coverage** tree in the Run panel
  (the `% lines` toggle), `GET /ide/runs/{run_id}/coverage`. The bars and
  the tree need a local target; a file's bars go once it is edited (its lines
  moved), and a report over 256 MiB is skipped. Without a report (an SSH
  target, c8, a Vitest npm script, Jest with the text reporter only) the run
  still shows the percentage the tool printed (`coverage: N% of statements`,
  `TOTAL … N%`, `All files | N`). Vitest keeps its default reporters, so
  `coverage/index.html` is still written, and adds lcov there.
  Maven writes no report when a test fails (the build stops before
  `jacoco:report`); Vitest gets `--coverage.reportOnFailure` and
  cargo-llvm-cov `--ignore-run-fail`, so they do.
- A config's `before_launch` hook runs before the program, in its own process
  group, with its stdout/stderr streamed into the Run console. A non-zero exit
  fails the run (`before_launch failed (exit N)`); a hook that never exits
  fails after 30 min. When the hook's shell exits, anything it left running in
  the background is killed too, so a hook must not be used to start a server
  that should outlive it. **Stop** during the hook, or during the Go / Java
  compile step that precedes `go_run` / `java_main`, kills that step's whole
  process group at once and the program is never started.
- Child output is read as lossy UTF-8 (invalid bytes show as `�`) with each
  line capped at 16 KiB, so a program printing binary data or an endless line
  keeps running and keeps streaming.

### 5. Gutter Run / Debug

`gutter.rs` scans open source files and emits runnable entry points and test
items directly into the editor gutter:

- **Rust:** `fn main()`, `#[test]`, `#[tokio::test]`, `mod tests`
- **Zig:** `pub fn main()`, `test "name" { ... }`, `test Decl { ... }`
- **C / C++:** `int main(...)`, GoogleTest `TEST(...)` / `TEST_F(...)` / `TEST_P(...)` / `TYPED_TEST(...)` (plus suite gutter), Catch2 `TEST_CASE("...")` / `SCENARIO("...")`.
  Run and Debug of a file in a CMake project build the executable target that compiles it (by exact source path, or the configured build's `compile_commands.json`). A source inside a CMake or Meson project that maps to no executable (a library file, a never-configured project's variable or glob sources, any Meson source, any project source over SSH) fails with the reason and what to run instead; only a file outside any build project compiles on its own.
- **Go:** `func main()`, `func TestXxx(t *testing.T)`, `func BenchmarkXxx(b *testing.B)`
- **Python:** `if __name__ == "__main__":`, `def test_*`, `class Test*`
- **Java:** `public static void main`, `@Test`, `@ParameterizedTest`
- **JS / TS:** `describe(...)`, `it(...)`, `test(...)`
- **Shell (Bash / Zsh):** runnable scripts and functions (plus custom `gutter_detectors` contributed by runtime IDE plugins)

Clicking the gutter play button offers **Run** or **Debug** for that exact item.
That item then becomes the toolbar's selected target (listed under **From the
editor**), so the toolbar Run / Debug and `⌃R` / `⌃D` repeat it, like an
IntelliJ temporary configuration. Debugging a JUnit test runs it through a small
JUnit 5 Launcher / JUnit 4 `JUnitCore` launcher compiled next to the module's
classes, so it stops inside the test.

How each item runs:

- **Rust:** the file's place under its nearest `Cargo.toml` picks the cargo
  target: `src/main.rs` → `--bin <package>`, `src/bin/x.rs` → `--bin x`,
  `examples/x.rs` → `--example x`, `tests/x.rs` → `--test x`, other `src/**`
  files → `--lib` (or the package binary when there is no `lib.rs`). The test
  filter is the module path from `<crate>/src/`, and an `#[ignore]` test runs with
  `--include-ignored`. Debug builds the same target, so it launches that target's
  executable.
- **Python:** a run uses the nearest `.venv` / `venv` (with `pyvenv.cfg`) found
  up from its folder inside the workspace roots, so a test in `tests/` gets the
  project venv. A package's `__main__.py` runs as `python3 -m <package>` from
  above the package. A pytest Run and Debug start from pytest's rootdir (the
  nearest folder with `pytest.ini` / `pyproject.toml` / `tox.ini` / `setup.cfg` /
  `setup.py`, else the highest `conftest.py`, local targets only), so a test in
  `tests/` imports the project code and gets the root fixtures. pytest Debug under
  `debugpy` launches the `pytest` module without a `program` (debugpy rejects
  both); the built-in bdb bridge runs pytest itself in-process when the venv has
  it, so breakpoints bind in the test and in the project code. pyright gets the workspace venv
  through `workspace/configuration`, which Otto now advertises for Python
  (root-owned sessions only).
- **JS / TS:** a test runs from its nearest `package.json` folder with that
  package's runner: Jest when it depends on `jest` and not `vitest`, else
  Vitest, always through `npx --no-install` (a missing runner fails instead of
  downloading one). The name is regex-escaped for `-t` /
  `--test-name-pattern`. Debug launches the runner's own entry
  (`node_modules/jest/bin/jest.js --runInBand` or `node_modules/vitest/vitest.mjs
  run --no-file-parallelism` with Vitest's `--inspect-brk`, so the bridge attaches
  to the worker that runs the test); only `node:test` files use `node --test`.
  Vitest transforms the file; the Node bridge reads each script's source map (inline
  `data:` or a `.map` file next to it, never a remote one, not under
  `node_modules`), so a breakpoint in a TypeScript test binds at the line you set
  and the paused frame shows the TypeScript line. V8 pauses before every script
  with a source map runs (`beforeScriptWithSourceMapExecution`) so the bridge binds
  it first. A breakpoint stays hollow ("Not bound yet") until a loaded script has
  its line. The built-in browser CDP bridge still reads no source maps.
- **Shell:** `Run fn()` sources the script and calls the function, so it is
  offered only when sourcing runs nothing else: the top level holds just function
  definitions, assignments, `set`/`shopt`/`export`/`readonly`/`declare`,
  `source`/`.` and comments, or the script guards its entry point with
  `BASH_SOURCE[0]`. A script ending in `main "$@"` shows only `Run <script>`. The
  shell debugger matches breakpoints by real path, so a file sourced through `..`
  or a symlinked folder stops too (breakpoints inside a `$(…)` subshell still
  don't stop).

### 6. Full DAP Debugger & Tabbed/Split Dock

`crates/otto-ide/src/dap/` speaks framing-accurate `Content-Length` JSON-RPC
Debug Adapter Protocol over stdio (or over `ssh -T` for Remote SSH targets)
plus zero-install built-in bridges across every major ecosystem: `dlv dap` (Go),
`java-debug-adapter` or built-in `otto-jdi-jdwp` (`jdb`/JDWP for Java),
`debugpy.adapter` or built-in `otto-py-bdb` (Python stdlib `bdb`), `js-debug`
or built-in `otto-node-cdp` (`node --inspect-brk=0` CDP), `codelldb` /
`lldb-dap` or built-in `otto-lldb-dap` (`/usr/bin/lldb` for Rust, Zig, and C/C++ / Unreal, with Zig, C++ STL, and Unreal LLDB pretty-printers, PID/process-name attach, post-mortem core-dump loading, `POST /ide/debug/sessions/{id}/set-variable`, and Zig panic / C++ `__cxa_throw` exception breakpoints), and
`otto-sh-dap` (`DEBUG` trap for Bash/Zsh), plus a deterministic mock adapter.

**Several debug sessions at once** (as in JetBrains). Debug a second target —
another run configuration, test or program, from any project folder of the
window, in any language (two Go services and an Angular app, say) — and the first
keeps running. Only a second run of the *same* launch (same run configuration, or
same program and test) asks "Stop and debug again". Each session has its own
threads, frames, variables, watch values (the watch expressions are shared and
evaluated in the shown session), REPL lines and console. With two or more, a row
of chips under the debugger toolbar lists them: name (the run configuration's, else
the program or test) · language · state (`starting`, `running`, `paused`,
`exited`). Click a chip to show that session — the toolbar, the phone's touch
debug bar (which names it), ⌃/F-key shortcuts and the editor's paused line all
follow the shown session; right-click it for Restart, Stop or Close (an exited one). ⋯ has **Stop
all debug sessions** and, on an exited session, **Close this session**. When a
session stops at a breakpoint and no other session is paused, it is shown; when
another one is already paused it is only marked (an orange outline) so the view
is not taken away. Breakpoints are shared, and each goes to the session it belongs to: a breakpoint
in a file of a session's project folder (the window folder holding its working
directory; nested folders: the deepest) goes only to that session, so two Go
services from two projects each get their own; one in a file of no session's
folder goes to every session of its language (a `.ts` one never reaches Delve).
A session that starts or ends moves the breakpoints at once. A breakpoint is shown
verified once any session bound it.
The shown session is kept per project across page, window and project switches, a
reload and a restart (re-attached when the debugger opens); each session's
selected thread and frame are the daemon's. One person can have 8 live sessions:
a ninth start says "8 debug sessions are already running: stop one to start
another". An agent debugging through the IDE drives its own session even while
you look at another. A session you started in another window is listed here too, and
shown when no other session is; it opens files in this window's editor only once you
drive it from here: select it, step or continue it, or change a breakpoint while it is
shown. It then gets this window's breakpoints, and the ones it already had appear here.

**Rust** builds that Debug starts ask cargo for full debug info
(`CARGO_PROFILE_DEV_DEBUG=2`, `CARGO_PROFILE_TEST_DEBUG=2`), so local variables
show even where a cargo config or manifest says `debug = "line-tables-only"`.
Run and your own builds keep that setting; a value you set for either variable
in the project's environment wins. The first Debug after changing it compiles
the dependencies once more.

**Attach to process…** (the launch-target menu's footer, the phone ⋯ › Run
target, or ⌘K; offered to the root user on a local project only) debugs a
program that is already running. Pick the debugger (Go, Python, Java/Kotlin over
JDWP, Node.js, or C/C++/Rust/Zig through LLDB), then **Process** (Go and native:
a filterable list of your own processes), **Port** (headless `dlv`, `python -m debugpy --listen`,
JDWP, `node --inspect`; a process whose command line already opens a debug port
fills it in) or **Core file** (native: the core and the executable for its
symbols). Gutter breakpoints apply. Python attach by PID and .NET attach are not
offered. When the debug adapter declares DAP `readMemory` / `disassemble`
(lldb-dap and CodeLLDB do; the built-in `otto-lldb-dap` bridge does not), the
debugger's ⋯ has **Memory view** (a hex dump, 256 bytes a page, at an address, at
an expression's address such as `&buf`, or at a variable's: **View memory** in
its row menu) and **Disassembly view** (48 instructions starting 16 before the
selected frame's, `file:line` markers where the source line changes, the current
instruction marked ▶). They read while the program is paused, again on every
stop and frame change.

**Stop** on an attach session (a PID, port or gdb-remote attach) detaches: Otto
sends `disconnect` with `terminateDebuggee: false` and never `terminate`, and
the built-in Java bridge sends JDWP `Dispose` instead of `Exit`, so the process
keeps running. Only Otto's own processes (the adapter, a `dotnet test` it
started) are ended.

**Apply code changes** (Java HotSwap, under the debugger's ⋯ while the program is
paused or running): Otto saves the open edits, builds the program again the way its
Debug start did (Maven, Gradle or javac), and redefines every loaded class whose
class file changed through JDWP `RedefineClasses`. The breakpoints of those classes
are set again, and a toast and the console say what was reloaded. Method bodies only,
as in IntelliJ: adding or removing a method or field, or changing a signature, a
modifier or the class hierarchy, is refused with the reason, and the program keeps
its old code until you restart. A frame already running in a changed method keeps
the old code until it returns. Offered for a Java program the built-in JDWP bridge
launched after a local build; not for an attach, a Kotest run or an SSH target.

**Debug All Tests** of a .NET solution or folder with several test projects (or
one multi-targeted project), and of a `build.zig` project with several test
suites, is one session that debugs one step at a time: one step per (test
project, target framework), or per Zig test suite. The debugger panel shows
"Step 2 of 4 · Api.Tests (net10.0)" and a chip per finished step (✓ passed, ✗
failed with counts, – no tests, ! couldn't start); **Skip to next step** is under
⋯, Stop ends the whole run (the rest is skipped) and Restart starts again from
step 1 with a fresh build. Breakpoints edited during a step apply to the next.
The run ends with its summary and up to 5 failed tests, each with Debug (a
single-test session on the same project and framework). The exit code decides a
step's result: VSTest `dotnet test` 0 / 1, Microsoft.Testing.Platform 0 / 2 / 8
(no tests), Zig 0 / 1. .NET builds once (`dotnet build -c Debug`), then reads
each project's frameworks and, per framework, `IsTestingPlatformApplication`:
a VSTest step runs `dotnet test --no-build -f <tfm>` with `VSTEST_HOST_DEBUG=1`
and attaches to its one test host (60 s for the host to start), an MTP step
launches the built test app. Zig compiles every suite once through Otto's
no-exec build runner (Zig 0.14 and 0.16; 0.15 and 0.17 are not supported — the
message says which are, and Run works for every version), with `src/main.zig`'s
suite last. SSH targets use the same steps (not verified live on SSH).

**Playwright and Karma / Angular tests** debug through Microsoft's js-debug
(installed from Toolchains, 1.2 MB, its pinned SHA-256 checked; a Debug without
it fails with "Debugging tests needs js-debug" and offers the install). js-debug
debugs every process of the run as a child target: Otto opens one more DAP
connection to js-debug per process it announces (`startDebugging`), sends it
the breakpoints, and lists the processes above the Frames ("Playwright worker
[pid]", "Karma: Chrome"). One process is in focus; a stop of another while the
focus is paused waits and takes the focus when the focused one resumes or ends.
A breakpoint turns solid once any process has bound it (through the TypeScript
source maps); one that never binds stays hollow with js-debug's reason.

- **Playwright** (gutter ▶ on a `test(` / `test.describe(` line, or toolbar Debug
  on a Playwright configuration): js-debug runs
  `node_modules/@playwright/test/cli.js test <file>:<line> --workers=1
  --timeout=0 --reporter=list --headed` from the package root (the toolbar keeps
  the configuration's files, `--project` and `-g`, and drops `--workers`,
  `--timeout`, `--ui`, `--debug`). `PWDEBUG` is removed, Playwright's own
  frames are skipped, and the reporter output goes to the Debug console.
- **Karma in an Angular CLI project** (gutter ▶ on `describe(` / `it(`, or toolbar
  Debug on "Karma / Angular Test"): Otto starts `ng test --watch
  [--include=<spec>]`, waits up to 5 minutes for Karma's URL, then js-debug opens
  `debug.html?spec=<Jasmine full name>` (the suites' titles and the spec's,
  joined by spaces; none for a suite file or the toolbar) in Chrome with a
  temporary profile and pipe debugging (no CDP port). Karma's `/base/` maps to
  the `angular.json` folder, which binds breakpoints in the spec and in the code
  it tests. With `@angular/build:karma` and `@angular-devkit/build-angular:karma`
  Karma starts no browser (`--browsers=false`); `@angular/build:unit-test` with
  `runner: "karma"` rejects that flag, so its configured browser runs the tests
  too (the Debug console says so). Chrome is `CHROME_PATH`, else the installed
  Google Chrome. **Stop** ends `ng test`, the debug browser and js-debug.
- Not supported: plain Karma without `angular.json` (Run-only: "Debug supports
  Karma in Angular CLI projects…"), and Playwright / Karma Debug on SSH targets
  (use Run there).

**Unity Editor attach** (this Mac; *verified against a Mono stand-in, not a
real Unity Editor*). A Unity project folder (`Assets/` + `ProjectSettings/`)
gets the launch target **Attach to Unity Editor**, which reads "· 6000.0.23f1 ·
running" or "· not running" when the target menu opens (from the project's
`Library/EditorInstance.json`: the PID must be alive and run an executable
inside the Editor's `app_path`). It is debug-only: Run is disabled ("Attach
targets can only be debugged"); **Debug** (⌃D) attaches to the Editor's Mono
soft debugger on `127.0.0.1:56000 + pid % 1000` (Unity's formula) through
DotRush's open-source Mono debug adapter `monodbg` (MIT), run as `dotnet
monodbg.dll`. The adapter is not bundled: its release also carries Microsoft's
`VSCodeDebugProtocol` library under Microsoft's own terms, so **Toolchains →
.NET → Unity debugger** (or **Install Unity debugger** on the debugger's error
card) downloads the pinned DotRush `2026.11` bundle (8.7 MB, SHA-256 checked)
into `toolchains/dotnet/monodbg/2026.11/`, and the .NET 10 SDK too when no .NET
10+ runtime is found (`monodbg` is `net10.0`); that SDK sits beside the others
in `toolchains/dotnet/sdks/` and does not become the current .NET. The symbols come from every
`Library/ScriptAssemblies/*.dll` with a `.pdb` except Unity's own
(`Unity.*`, `UnityEngine.*`, `UnityEditor.*`), so `.asmdef` assemblies count.
Breakpoints, stepping, locals, watches, evaluate (method calls included),
conditional breakpoints, logpoints and exception breakpoints work as in any
session. **Stop detaches**: the Editor keeps running. Messages: no Editor has
the project open ("No Unity Editor has this project open. Open it in Unity,
then attach."), and a refused attach ("Couldn't attach to the Unity Editor on
port N. Set Code Optimization to Debug (bug icon, bottom right of the Editor)
and try again."). Attach to a local process needs a root caller, like PID
attach. **Not verified** (no Unity Editor was available when this shipped):
the real Editor's script reload (domain reload) while attached, Play mode, the
Release code-optimization message against a real Editor, and `Vector3`-style
engine types. **Out of scope:** players (on this Mac or other devices),
iOS/Android/console players, IL2CPP builds and SSH targets. The old raw
`unity://attach` is still refused.

A Java Debug (or `java_main` Run) of a file in a Maven module takes the classpath
from Maven itself (run from the reactor root with `-pl <module> -am`, using
`mvnw` when the build has one). An app launch (a `main` under `src/main`) runs
`mvn -q compile dependency:build-classpath dependency:list` and gets
`target/classes:<deps>` with every scope but test (`provided` included, as
`spring-boot:run` does), so no test classes, test resources or test-scoped JARs;
a test, or a `main` under `src/test`, runs `test-compile` with the test
scope and gets `target/test-classes:target/classes:<deps>`. Without a `pom.xml` or Maven, or
when Maven can't resolve the module (an attached repo that was never installed),
Otto compiles with its own `javac -g` instead; a failure shows the first 20 lines
of the build output.

- **1-Click Gutter Breakpoints:** Clicking anywhere beside or on line numbers in
  `.cm-gutters` toggles verified breakpoints in 1 click (persisted across tab
  switches and restarts); right-clicking edits conditions (`condition`), hit
  counts (`hit_condition`), logpoints (`log_message`), and exception filters.
- **Execution controls & Tabbed/Split layout:** Switch between `Debugger`
  (`Frames` | `Variables & Watches` with draggable column resizer and hideable
  panes), full-width `Console` (with automatic multi-line JSON log pretty
  formatting), or side-by-side **Split** mode alongside a draggable bottom-dock
  height resizer, inline ghost variable values, and an integrated **Git** dock
  tab reusing Otto's `DiffViewer` + stage/commit controls.

### 6b. DB Watch: what did my code just write?

The **DB Watch** dock tab answers one question while you debug or test: which
rows did the code write, and what changed in them. It compares the tables
your code touches at every debugger stop.

**Zero clicks the first time.** Start a debug session of a test that starts a
Testcontainers database (or `miniredis`). At the **first stop**, DB Watch picks
that run's own database and the tables the code touches (names found in SQL
strings and ORM calls, kept only when the database really has them) and
takes the baseline. Every later stop is a checkpoint, taken by the daemon, so
it works while the **Debug** tab is the one showing. The Debug panel shows one
line, for example `DB · session_info +1 · session_route ~1 · Open`, and the
DB Watch tab shows the changed-row count.

**It never watches a database you did not pick.** A saved connection is only
watched after you choose it in **Target ▾**, which shows each one's host and
environment. Picking a target (and its tables) reads no rows: reading starts when
you press **Start watching**. Only a database really on this Mac re-arms by
itself when a debug session or run starts: this run's container, or a saved
connection on a loopback host with no SSH tunnel (an SSH-tunnelled `127.0.0.1`
is remote). A remembered remote connection, whatever its environment tag, is
not contacted on its own: the panel and the Debug strip show "Remote database
‹name› — click to watch", and the click watches it for this session. A
connection tagged production asks you to type its name every time (the confirm
says who asks, which tables and that it reads at every stop) and is never
remembered. Another project's plain Docker container is listed but never
chosen for you.

**The panel, one row:**

- **Target ▾**: the database, with its environment. Groups: this run's
  containers, saved connections, other local containers.
- **Tables ▾**: the tables ranked from your code (the paused file first), with
  checkmarks; **Add table…** lists the target's real tables; a Redis watch uses
  a key prefix or pattern (**Key pattern…**). Names the code mentions that the
  database does not have are counted at the bottom, not offered.
- **Since last stop | Since start** once there have been two stops.
- **Snapshot** takes a checkpoint now (**Start watching** while nothing is armed).
- **⋯**: poll every 3 s (never on production), keep Testcontainers alive after a
  run, copy the changes as text, open the saved connection in DB Explorer,
  stop watching (the project then stops re-arming by itself).

**Each table** shows its counts and an honest window ("all 37 rows", or
"newest 150 by id of ~1.2k — older rows not compared"). Added rows are green,
removed rows red, and a changed row shows its key and only the cells that
changed, `status: open → closed`; a nested document changes leaf by leaf
(`context.geo.city: Valletta → Sliema`). Click a row for the whole record, one
field per line with the changed fields first. A table's **⋯** has
**Filter rows…** (`column = value` only), **Show current rows**, **Copy query**
and **Stop watching this table**.

Otto remembers, per project in this browser, the target you picked (never a
production one, and for a Testcontainer only "this run's container") and the
tables. No secrets are stored. Values are shown raw to you; what an agent reads
through the agent-debug `db` command is masked by the daemon.

### Debugging with an agent

Ask an agent in an Otto session to debug with Otto ("use Otto to debug why
`POST /orders` returns 500", "debug `TestFlowComponent` with Otto — the component
test, build tag component"). Nothing happens unless you ask: the agent first
asks to drive Otto (one **Allow** for the session), then:

1. **The IDE opens** on the agent's folder — beside the conversation when it
   runs in the IDE's agent dock, else in its own window.
2. **One confirm per start**, attributed to the agent: the exact command line,
   working directory, build flags (tags merged as the gutter does), extra
   environment and how many breakpoints. It runs on your Mac as you, outside
   the agent's sandbox, so it asks every time — a restart asks again. Extra
   variables are shown in full and quoted. Loader, toolchain, proxy and
   credential-file variables (`PATH`, `DYLD_*`, `GOFLAGS`, `GO_BUILD_FLAGS`,
   `OTTO_*`, `NODE_OPTIONS`, `DOCKER_HOST`, `KUBECONFIG`, …) are refused; secrets belong in the project environment, which the daemon applies.
   A production network bridge or SSH target also asks for the typed confirm.
3. **The agent's breakpoints** appear in the gutter, marked as its own. A test
   (including a testify suite method or a Go test behind `//go:build component`)
   stops at the first one. A service returns as soon as it is ready (its output
   prints the agent's `ready_pattern`, or its `ready_port` accepts connections),
   then the agent sends the request through the API client (`→ POST
   localhost:8080/orders (Claude)` in the console). The request waits as long as
   you keep the app paused — up to 10 minutes.
4. **At each stop** you see the usual IDE stop (line, frames, variables, DB
   Watch) and the agent explains it in the conversation. Reply ("what is
   `cfg.Tax`?", "proceed", "step into") or press **Proceed** on the driving bar.
5. **Taking over** is just using the debugger: your own Step/Continue work as
   always, and the agent sees that you moved it. **Stop** on the driving bar ends
   its control; the session stays yours.

Evaluating an expression can run code in the program, so each one asks, showing
the exact expression; so does a breakpoint condition, hit count or log message
(the start confirm lists them first, and setting one later asks again; a new start clears the
agent's earlier breakpoints). An agent's start shows its arguments and environment whole — if they
are too long to read (more than 8 KB together) the start is refused, as is a request body over 8 KB. Reading a variable by path never asks. Values the agent
reads (locals, inspected paths, responses, DB rows) are redacted by name and
shape before they reach it; what you see in the IDE is never redacted.
Everything the agent reads goes to its model provider, as with any agent read.
Local projects only: no SSH targets and no attach in this version.

### 7. LSP Intelligence, Quick-Doc, Manifest Inspector & Local History

Combines live LSP multiplexing with zero-roundtrip editor intelligence:

- **Live WebSocket bridge (`WS /ws/lsp?lang=&root=&connection_id=`):** Multiplexes
  live `didOpen` / `didChange` diagnostics, hover, and completions per
  `(user, lang, root, ssh_target)`, automatically discovering binaries in
  `<data_dir>/toolchains/**/bin` and active runtime IDE plugins, and spawning
  over SSH when `connection_id` is set. Go, Rust, Java, TypeScript/JavaScript,
  Python, shell, CSS/SCSS/Less and HTML buffers attach, plus any plugin language
  `/lsp/capabilities` lists. A dropped socket (deploy, server crash, eviction)
  re-attaches every open editor with backoff; a server that fails to start says
  so once per language ("<Lang> language server failed to start", with Retry).
  A split view of one file syncs it once (the first view owns `didChange`).
  Diagnostics for files no editor shows (background tabs, files the server
  checks on its own) still land in **Problems**. The IDE's own writes (save,
  rename, Replace in Path, file moves), git checkout / pull / stash and any
  change another program makes in a local project open in the IDE (build output
  left out) send `workspace/didChangeWatchedFiles`, so gopls and pyright see
  closed files change. A dependency opened by `⌘B` (Go module cache, GOROOT, `site-packages`)
  is served by the workspace's server, not a new one per module.
- **ESLint:** a JavaScript / TypeScript file in a package whose `package.json`
  lists `eslint` also gets `vscode-eslint-language-server` (shipped by the
  `vscode-langservers-extracted` install that serves CSS / HTML / JSON), one
  server per package, loading the project's own `node_modules/eslint` (never a
  downloaded one; nothing runs, and no trust notice asks, until `npm install` has
  put `node_modules/eslint` in the package or above it). Its problems show in the
  gutter and **Problems** (source `eslint`) as you type, each config file
  (`eslint.config.js`) applies to its own package, and its fixes (fix, disable
  for this line / file, fix all) are in `⌥⏎`. **Settings › Editor › General &
  Font → Fix ESLint problems on save** (off by default) applies ESLint's fix-all
  before the active file is saved. Local projects only, and only once the
  project is trusted (an ESLint config is JavaScript).
- **Inlay hints, usage lenses and hierarchies:** once the file's language server
  answers, its `textDocument/inlayHint` hints for the visible lines (parameter
  names, inferred and chained-call types) and its "N references" / "N
  implementations" code lenses replace Otto's same-file parameter guesses and "N
  in file" counts (rust-analyzer, tsserver and gopls hints; rust-analyzer,
  tsserver and jdtls lenses; gopls and pyright have no usage lenses, so Go and
  Python keep the in-file count). **Inlay hints** and **CodeVision** stay the
  switches. A lens click lists its places in **Usages**. **Call Hierarchy**
  (editor menu, ⌘K, ⌃⌥H, Standard ⌥⇧H) and **Type Hierarchy** (editor menu, ⌘K)
  draw the server's `callHierarchy/*` / `typeHierarchy/*` answer as a tree in
  the **Usages** dock: Callers / Callees, Subtypes / Supertypes, each node
  loading its next level as it opens; a row opens its call site or declaration.
  A server without that hierarchy (pyright has no type hierarchy) says so.
- **Structured IDE intelligence (`/api/v1/ide/lsp/*`):** Provides document
  outline symbols (TS class fields, abstract methods, enum members and typed
  arrow functions included), workspace symbol search, go-to-definition, find
  usages (`⌥F7`, feeding the **Usages** bottom dock: the attached language
  server's `textDocument/references`, else a whole-word match labelled
  **text match**), cross-file symbol rename (`⇧F6`: the
  editor's language server answers `textDocument/rename` when one is attached;
  otherwise a whole-word match in files of the same language, labelled
  **Text match**; Rename applies only a previewed result), formatting,
  Lombok/`src.zip`/Maven/Gradle-aware Java & polyglot diagnostics
  (`POST /ide/lsp/diagnostics`), compact JetBrains-style **Quick-Doc hover**
  (`POST /ide/lsp/hover`, isolated strictly to the hovered declaration with zero
  neighbor-comment bleed), and `⌥⏎` **Quick Fixes** applied as native
  `⌘Z`-undoable CodeMirror transactions: the language server's own `quickfix`
  code actions first (also on the hover's Quick Fix line and Problems › Apply
  Quick Fix), then Otto's `<10ms` deterministic fixes. Below the fixes `⌥⏎`
  lists the server's **Refactor** and **Source** actions for the selection or the
  caret (gopls extract / fill struct / add test, rust-analyzer assists, jdtls
  extract method / generate, tsserver extract / move to a new file), resolving an
  action's edit (`codeAction/resolve`) when its row is highlighted; the editor
  menu's **Refactor ▸** lists the same refactorings; **Problems › Quick fixes**
  lists the fixes only. `⌥⌘V` / `⌥⌘C` / `⌥⌘M` / `⌥⌘N` ask the server for
  Extract variable / Extract constant / Extract function (method) / Inline at the
  selection: the one action of that kind runs, several (or none of that kind)
  open `⌥⏎` on its Refactor rows, and with no server nothing happens. An edit to
  the open file applies as one `⌘Z` step; an edit to several, closed or new
  files opens the Rename preview first, which names the files written straight
  to disk and the ones created (`⌘Z` undoes only open tabs; Local History keeps
  the version each closed file had). Each touched file gets a "Before <action>"
  Local History entry. Command-only actions (tsserver refactors, gopls Add test)
  are offered to the root user on a local project only; every server edit is
  written through the IDE's own file writes, which refuse a path outside the
  project's folders. Where no server answers, Refactor ▸ offers only Rename and
  the file operations; Otto no longer guesses extract, inline, introduce or
  generate edits from the text. That leaves Rename, Move, Copy and Safe Delete
  for Python (pyright offers no extract or inline), Bash and languages with no
  language server, SSH projects with none installed, and every non-root user of
  a local project (local language servers run for root only). "Remove unused import"
  is offered only for an import nothing uses, and "Prefix with `_`" only with an
  unused-variable diagnostic; `⌥⇧⏎` applies only a fix marked Preferred.
  Completion filters the server's list by what you typed before capping it, and
  lists each entry once. Optimize Imports leaves Python files with
  parenthesised or `\`-continued imports alone.
- **Settings (`⌘,`), Named Multi-Repo Projects, Build Tools & Dependency Inspector:**
  Two-pane IntelliJ-style Settings & Project Structure modal (`Project` /
  per-module SDKs with auto-detected host SDKs, `Languages & Frameworks`,
  `Build Tools`), named multi-repo workspace projects (`/ide/projects*`), a
  collapsible right-hand **Maven / Gradle** tool window (`POST /ide/build-tools/model`)
  with Maven & Spring Boot profile activation, and inline **Dependency &
  Vulnerability Intelligence** (`/ide/deps/*`) with `[Text | Dependency Analyzer]`
  tabs on `go.mod`, `pom.xml`, `build.gradle*`, `Cargo.toml`, `package.json`,
  and `pyproject.toml`. For Cargo the inspector reads `[target.*.dependencies]`
  and `[dependencies.<name>]` tables too, and checks the version resolved in the
  nearest `Cargo.lock` (not the `Cargo.toml` requirement) against OSV; the
  suggested fix is the one from the advisory range that covers that version.
- **Interactive Comparison Tool & Backend Local History (`/ide/history/*`):**
  Side-by-side diff modal (`IdeComparisonModal`) with per-hunk `>>` / `<<`
  apply/revert arrows and an editable right-hand buffer, backed by a content-addressed
  daemon Local History journal that snapshots every save, refactor, and
  deletion so deleted files can be restored with 1 click from folder **Local
  History (`Deleted`)**. An open Local History adds snapshots taken elsewhere every
  few seconds; the snapshot and filter you chose stay.
- **Rust: Clippy on save, Expand macro recursively.** Settings › Languages &
  Frameworks › Rust › **Check with Clippy on save** makes rust-analyzer's check
  on save run `cargo clippy` instead of `cargo check` (its `check.command`);
  Clippy's lints land in Problems and the gutter. The switch reaches a running
  rust-analyzer (the pool answers its `workspace/configuration` with the
  editor's settings), and it applies only where the check on save already runs
  (not for another user's session). It needs the clippy component (`rustup
  component add clippy`). In a `.rs` file, the editor's ⋯ › **Expand macro
  recursively** asks rust-analyzer (`rust-analyzer/expandMacro`) for the macro
  at the caret — a macro call, or a proc-macro derive with the caret on its
  name — and shows the expansion read-only in the **Macro Expansion** dock tab.
  rust-analyzer gives nothing for built-in derives such as `Debug`.

### 8. Share with Friends (Live Collaboration)

Hosts start a collaborative room (`POST /api/v1/ide/collab/rooms`) scoped to a
target root with a chosen default guest role (`viewer` or `editor`) and copy a
capability invite link (`#/ide?collab=<room_id>&token=<invite_token>`):

- Guests join through `/api/v1/ide/collab/guest/{room_id}/join` without needing
  an Otto user account, authenticating subsequent calls via the
  `X-Ide-Collab-Token` header (a `?token=` query is refused: a write-capable
  token in a URL ends up in logs). Guest snapshots carry the shared root but
  no host user id, workspace, connection id or extra roots.
- Seats and streams are bounded: 32 peers, 40 open event streams per room; a
  guest whose event stream has been closed for 90 s loses its seat (peers get
  `peer_left`). Edits are refused (`409`) while slow readers hold more than
  64 MiB of unread buffer events.
- Live colored peer cursors, multi-range selections, active file indicators,
  **Follow peer**, real-time buffer edits, and shared debug session snapshots
  stream over `GET /api/v1/ide/collab/guest/{room_id}/events` (`text/event-stream`).
- Guests work in the files the host has open (there is no guest file tree) and
  follow cursors and the host's debugger; the guest page hides the project
  tree, switcher, Run/Debug toolbar, agent, terminal and other tool tabs, which
  have no guest routes. **Viewers** are read-only: any edit or debug action from
  a `viewer` peer is rejected with `403 Forbidden`. Hosts can promote/demote
  individual peers (`POST /ide/collab/rooms/{room_id}/role`) or close the room
  (`DELETE /ide/collab/rooms/{room_id}`, revoking all guest tokens).
- Concurrent edits: when a peer's edit arrives while your own text is not yet in
  the room, both are kept if they touch different parts of the file; when they
  overlap, the peer's version is kept and a notice says so.
- The invite link is built on the address the IDE page is open at. From the
  desktop app (or `127.0.0.1`) it only opens on this Mac — the Share dialog says
  so; open Otto over the network listener to invite someone else. After a reload
  the host's Share dialog shows the same link again (`GET /ide/collab/rooms`
  returns `share_hash` for the caller's own rooms).

### 9. Runtime IDE Plugins

Install an `otto-ide-plugin.json` extension into `<data_dir>/ide-plugins/<slug>/`
(from a local path, `https://` Git repository, or the built-in catalog:
`catalog:kotlin-ide`, `catalog:makefile-docker-pack`, `catalog:graphql-ide`,
`catalog:protobuf-grpc-ide`) or declare an `"ide"` contribution block inside
`~/otto-plugins/*/otto-plugin.json` — with zero app rebuild:

- Contributes custom `languages`, `lsp_servers` (such as Kotlin
  `kotlin-language-server` or C/C++ `clangd`, automatically picked up by
  `/ws/lsp` and `/lsp/capabilities`), `dap_adapters`, `gutter_detectors`,
  `keymaps`, `snippets`, and `panels`.
- Reference plugins ship under `examples/ide-plugins/kotlin-ide` and
  `examples/ide-plugins/makefile-docker-pack`.
- A gutter detector's first matched capture group names the item (a pattern may
  offer alternatives, like the Kotlin pack's ``fun `backticked name`()`` or
  `fun testXxx()`). Only `kind: "test"` items carry a test filter; a Gradle runner
  turns a bare method name into `--tests *.<name>`. Leave `command_template` empty
  for Maven/Gradle so the run uses the build's own wrapper from the module's folder.
- Enable, disable (`POST /ide/plugins/{slug}/toggle`), or uninstall
  (`DELETE /ide/plugins/{slug}`) at runtime.

### 10. Unified Otto Threads AI Coding Agent (`⇧⌘L`, `⌘L` adds the selection) & Inline Edit (`⌘I`)

Drag the divider to widen the Agent pane while keeping room for the editor.
Focus the divider to adjust with the arrow keys or press Enter to reset it.
Click a local file reference in the conversation to open it in the editor
at the specified line and column. On narrow screens a successful open
dismisses the sheet so you can see the file. Reopen Agent to continue the
conversation with your draft intact.


`IdeAgentPanel.svelte` and `IdeInlinePromptBar.svelte` share the **exact same
Otto Threads pool** as `#/threads` (`threadsSessionStore`), uniting structured
runtime sessions (`/api/v1/workspaces/{id}/runtime-sessions` across `claude`,
`codex`, `agy`, `grok`, `opencode`, `pi` and `muse`) with 1:1 attachment and
composer capability parity, the shared `ModelPicker`, and the thread switcher:

- **6-source context marking (`ideAgentController.svelte.ts`):**
  1. **Editor selection (`⌘L` / contextual selection bar / right-click menu):**
     attaches `@relPath:Lstart-Lend` with exact line offsets.
  2. **Project Explorer & open tabs:** attaches full files (`@relPath`, bounded
     per chip and capped at 12 chips / 28 KB total `<ide_context>` payload).
  3. **Structure outline symbols:** attaches `@relPath#SymbolName` slices.
  4. **Problems panel (`Fix with Agent`):** attaches `⚠ relPath:line` with
     surrounding source context and pre-fills the repair prompt.
  5. **Run & Tests panel (`Fix` on failed tests):** attaches `✗ TestName` with
     extracted failure output.
  6. **DAP Debugger (`Ask Agent` while paused):** attaches `⏸ func @ file:line`
     with active stack frames and local scope variables.
- **Proposal diff preview & native `⌘Z`-undoable apply (`ideDiffApplier.ts`):**
  Strips echoed `<ide_context>` blocks before parsing fenced code proposals
  (`path=...`, positional path, `title="..."`, `:Lstart-Lend`, or active-file /
  selection fallback), renders `+added` / `-removed` unified diffs, and applies
  accepted edits through a single CodeMirror transaction (`applyAgentEdit`) so
  `⌘Z` or the card's **Undo** button reverts the change in one step.
- **Inline selection edit (`⌘I`):** Opens `IdeInlinePromptBar` anchored above
  the active editor with multi-line prompt support, compact unified diff
  preview, **Accept** / **Discard**, and 1-click **In Chat `⌘L`** handoff.

### 11. Performance, Virtualization & Memory Bounds

- **Zero idle polling & zero closed-dock overhead:** `IdeAgentPanel`,
  `IdeInlinePromptBar`, and all six IDE modals are lazy-loaded via
  `lazyComponent` + `<LazyMount>`; runtime event subscriptions mount only while
  the Agent dock or inline bar is open, and debugger polling runs strictly while
  an active non-terminal session exists. A file on screen without
  unsaved edits follows the disk through the project's file watcher
  (`POST /ide/fs/watch` `files`), so it costs no request until it changes. Only a file the
  watcher can't follow (Remote SSH, outside the project) is asked about, every 5 s (30 s
  over SSH) while the page is visible, with a read that answers `304` and no body.
- **Virtualization & keystroke path:** `IdeProjectTree` windows visible rows
  past `150` entries (`< 140` DOM rows on 2,500+ file trees); `ideBufferPerf.ts`
  stores live keystrokes in a non-reactive `Map` (`250ms` debounced sync +
  abortable `280ms` gutter/symbol loads); `CodeEditor` caps cached IDE editor
  states (`8`, skipping docs `> 200 KB`) and renders modified-line gutter bars
  (`cm-ide-diff-gutter`) under `3,000` lines.
- **Bounded daemon state (`crates/otto-ide`):** Run stdout (`2,000`-line
  `VecDeque` ring with incremental $O(1)$-per-line test tracking, live
  `GET /ide/runs/{run_id}/events` SSE streaming, and optional
  `GET /ide/runs/{run_id}?tail_lines=`), finished runs (`MAX_FINISHED_RUNS = 8`),
  debug output (`400` entries / `256 KiB`), terminated DAP sessions (`4`),
  external incremental Go/Java build caches outside user repositories (Go:
  `≤ 64` binaries, `≤ 2 GiB`, `14`-day age limit, staleness taken from
  `go list -deps`, so `//go:embed` assets, cgo sources and `replace`d modules
  rebuild), collab
  rooms (`32` rooms, `2h` idle TTL, `32` buffers / `16 MiB` per room, zero buffer
  clones on cursor moves), and pooled module-scoped LSP servers
  (`MAX_SERVERS_PER_OWNER = 3`, `MAX_GLOBAL_SERVERS = 3`, ESLint apart at
  `MAX_ESLINT_SERVERS = 2` so it never evicts tsserver, `1.2 GiB` combined LSP
  RSS budget, observable via `GET /ide/lsp/status`) are all strictly bounded
  with zero stale FS/tree caches.
- **LSP eviction rules:** the RSS budget only ever stops servers no editor
  socket is attached to — a server an open editor uses is never killed for
  memory. When a new server needs a slot over the count caps, a socket-less
  server goes first; only when every server is in use does the least recently
  used one go, and its sockets first receive `otto/lspEvicted { reason, lang,
  root }` (`server_cap`, `build_tags_changed`, `shutdown`; see
  `docs/contracts/ws.md` §1c) before the socket closes.

### 12. Preview (Markdown, HTML, images, JSON, Mermaid, D2, tables)

For HTML mockups or a ZIP of pages and assets, open **Scratches → Mockups**.
The [mockup preview](./scratches.md#review-mockups-on-another-computer)
supports a full view, folder browsing and comments from another signed-in
browser. Each design set occupies a single file in the project.

A previewable file gets three icon buttons at the end of the tab strip:
**Editor**, **Editor and preview** (Split) and **Preview**. The pressed one is
what the pane shows. In the stacked phone layout the control shows Editor and
Preview (there is no room for Split); the tab strip's ▾ menu lists the same
modes. The ⋯ menu and ⌘K add **IDE: Open Preview** and **IDE: Open Preview to
the Side**. There is no keyboard shortcut: `⇧⌘V` is clipboard history in the
IDE and `⌘K` opens the app's command bar, so a `⌘K V` chord can't exist.

- **Formats:** Markdown (`.md .markdown .mdx`), HTML (`.html .htm`), SVG,
  images (`png jpg jpeg gif webp avif ico bmp`), PDF, JSON (`.json
  .geojson`), Mermaid (`.mmd .mermaid`), D2 (`.d2`, drawn by Canvas' D2
  renderer in `ide/editor/IdeD2Preview.svelte`), CSV/TSV/JSONL. Code files have no
  control; build manifests (`package.json`, `go.mod`, …) keep their own Text |
  Dependency Analyzer switch.
- **Defaults and memory:** text formats open in Editor; images, PDF, SVG and
  CSV/TSV open in Preview. Images and PDF have no editable source, so they
  always preview. The choice is remembered per file kind (all Markdown
  files, all HTML files, …) in the browser's local storage.
- **Live:** the preview renders the open buffer, unsaved edits included,
  about 200 ms after typing settles, and does no work while the window is
  hidden. Markdown, HTML, Mermaid or SVG over 1 MB renders when you press
  **Render preview** (and **Render again** after edits), not on every pause.
- **Markdown** uses the vault's renderer: GFM tables and task lists, fenced
  code highlighted like the rest of the app, heading anchors, and
  ` ```mermaid ` fences drawn as diagrams. Relative links and images resolve
  against the file's folder (a leading `/` means the project root). A link to
  another file opens it in the IDE, `#anchor` scrolls the preview, and web
  links open in the system browser. Images load through the daemon's
  authenticated `GET /fs/raw`, so they show for **local** projects only; on a
  remote SSH project the preview says so. In Split the preview follows the
  section the cursor is in.
- **HTML sandbox:** the page renders in an `<iframe srcdoc>` that never gets
  `allow-same-origin`, so it can't reach Otto's DOM, storage or API token and
  can't navigate the app. A strict CSP blocks every network fetch except
  `https:`/`data:` images, styles and fonts. Scripts are **off** by default;
  **Scripts: On** adds `allow-scripts` for that file and remembers it. The
  page's inline scripts then run in an isolated frame with no network at all,
  `https:` images, styles and fonts included. Relative
  files (images, CSS, JS next to the page) aren't loaded, and the bar says
  so. The frame keeps a white page in either theme, so a page's own colours
  stay its author's.
- **CSV/TSV/JSONL:** Preview is the editable table grid (it replaces the old
  Table | Text switch). Split shows a read-only table beside the text.
- **JSON** shows a collapsible tree. Invalid JSON shows the parse error and its
  line and column, and the source stays editable.
- Code: `ui/src/lib/components/FilePreview.svelte` (shared with the Threads
  file viewer), `ui/src/lib/components/preview/`,
  `ui/src/lib/components/filePreviewKind.ts`,
  `ui/src/modules/ide/editor/IdePreviewPane.svelte`,
  `IdePreviewModeToggle.svelte`, `idePreviewMode.svelte.ts`.

### 13. Makefiles, config files and writing Markdown

- **Makefiles** (`Makefile`, `makefile`, `GNUmakefile`, `Makefile.*`, `*.mk`,
  `*.make`, `*.mak`) get their own language, loaded with the file type:
  comments, directives (`include`, `export`, `override`, `define…endef`,
  `ifeq…endif`), variable definitions for every assignment operator, references
  (`$(NAME)`, `${NAME}`, `$@ $< $^`…) with function names (`$(shell …)`,
  `$(call …)`) apart, targets, special targets (`.PHONY`), prerequisites, and
  recipe lines as shell with the Makefile references inside still coloured.
  A trailing `\` carries a line's kind to the next.
- A Makefile has no debugger, folds or diagnostics, so its editor drops those
  gutters: the text starts next to the line numbers, with one narrow column
  before them for a ▶ on each target that runs `make <target>` in the file's folder (`-f` for a
  file make would not pick by itself) in the Run panel.
- **Structure** lists a Makefile's targets, then its variables. ⌘-click or Go to
  definition (⌘B / F12) on a reference, a prerequisite or a `$(call name)` jumps
  to its definition — in the file, else in a file it `include`s — and hovering
  one shows its defining line. All of it is read from the buffer: no language
  server and no request (`lib/components/makefileModel.ts`, `cm-lang-makefile.ts`).
- **Config and infrastructure files** get their own language too, chosen by file
  name first, then extension (`lib/components/langForPath.ts`), each loaded with
  its file type: Java `.properties` (keys, `=` / `:` / space separators, `#` and
  `!` comments, escapes, `\` continuations, `${placeholders}`, and a value that
  is JSON highlighted as JSON — past column 300 a value is one colour, so 4 KB lines
  scroll smoothly), YAML (anchors / aliases, tags, block scalars, documents),
  TOML (tables, dotted keys, inline tables, multi-line strings, dates), INI /
  `.cfg` / `.conf` / `.cnf` / systemd units / `.editorconfig` / `.npmrc` /
  `hosts` / `~/.ssh/config`, `.env` and `.env.*`, ignore files (`.gitignore`,
  `.dockerignore`, `.gitattributes`, `CODEOWNERS`), `requirements*.txt`,
  `Dockerfile*` / `Containerfile` (RUN bodies as shell), nginx (`nginx.conf`,
  `sites-available/`, `conf.d/`), `.proto`, Terraform / HCL (`.tf`, `.tfvars`,
  `.hcl`), `.diff` / `.patch`, PowerShell, `.bat` / `.cmd`, and lock files that
  are TOML (`Cargo.lock`, `poetry.lock`, `uv.lock`), YAML (`yarn.lock`) or JSON.
  XML-family files (`.plist`, `.xsd`, `.csproj`…) use the HTML grammar,
  `.groovy` / `Jenkinsfile` the Groovy mode (local projects also get Otto's own Jenkinsfile language server, see `ci.md`), Svelte / Vue the HTML one. A file with
  no known name whose first lines read like `key = value`, `[section]` and
  `# comments` (or YAML, JSON, a shebang) is sniffed and coloured as such.
- **Structure** lists a `.properties` file's keys (dotted keys grouped by their
  first segment), YAML's top two levels (by document in a multi-document file),
  TOML tables and INI sections with their keys; a click jumps. A YAML syntax
  error shows in Problems (`lib/components/configModel.ts`). YAML, TOML, INI,
  HCL, proto and nginx fold by indentation or section.
- **Gutters follow the language**: only a language with a debugger, a runner or
  a language server keeps the breakpoint / ▶ column and the lint column; every
  other file (config, data, prose, plain text) drops them by default, so its
  text starts next to the line numbers (only a fold column when it folds).
  Breakpoints and ▶ stand before the line numbers; folds, warnings and change
  marks stand between the numbers and the code.
- Every language colours what scrolls into view in the same frame (no plain
  lines filled in later), and the time from opening a file to its screen being
  coloured is recorded as `ui.highlight` in Diagnostics.
- **Markdown** (`.md`, `.markdown`): a formatting row above the editor —
  Heading ▾ (H1–H3), Bold (⌘B), Italic, Code, Link, Bulleted / Numbered list,
  Checklist, Quote, Table, and ⋯ (Format table, Code block, Divider, Callout).
  It hides in Preview; on a phone it scrolls inside itself with 44 px buttons.
  Markdown has no breakpoint or lint column, so its text starts next to the
  fold markers.
  ⌘I, ⌘E and ⌘K keep their IDE meanings (Edit with AI, Recent files, the command
  bar).
- Typing help: Enter continues a list, checklist or quote (an empty item ends
  it) and closes an open code fence; Tab / ⇧Tab indent list items and move
  between table cells (past the last cell a new row); typing `` ` ``, `*`, `_` or
  `~` over a selection wraps it; a URL pasted over a selection makes a link.
  `/` at the start of an empty line opens the block menu (Heading 1–3, Table,
  Code block, Checklist, Quote, Divider, Callout).
- Code: `ui/src/lib/components/cm-md-assist.ts`,
  `ui/src/modules/ide/editor/IdeMarkdownBar.svelte`. Headings are in Structure;
  Split and Preview are section 12.

### 14. Jupyter notebooks

Open a `.ipynb` file: the notebook view runs its cells on a real Jupyter kernel
over the Jupyter messaging protocol (Otto's own Rust client, no `jupyter`
install needed).

1. **Pick the kernel** in the toolbar select. *Jupyter kernels* lists every
   kernelspec found by reading `kernel.json` files (the user dir
   `~/Library/Jupyter/kernels`, each Python env's `share/jupyter/kernels`,
   `/usr/local/share` and `/usr/share/jupyter/kernels`, `JUPYTER_PATH` from the
   project environment) plus ipykernel for any Python env that has it. *Built-in*
   lists Otto's zero-install Python kernel, only for envs without ipykernel (no
   IPython; **⋯ → Install ipykernel…** installs it with pip, or `uv pip` in a uv env,
   in the Run panel). The notebook's `metadata.kernelspec` picks the default (same
   name, else the same language); a choice is written back to the metadata. The
   select's tooltip shows the kernel's full command.
2. **Run** a cell (⇧⏎ / ⌘⏎) or **Run All**. Outputs stream while the cell runs;
   `%matplotlib inline`, `%timeit`, `!cmd` and `?obj` work because the kernel does
   them. `input()` shows a field under the cell (a password field for `getpass`).
   The chip next to the select shows starting / idle / busy / dead.
3. **Interrupt** stops the running cell (`SIGINT` to the kernel's process group,
   or `interrupt_request` for `interrupt_mode: message` kernels). **Restart** starts
   a fresh kernel and keeps the outputs; **⋯ → Restart & Run All** reruns everything.
4. A kernelspec stored **inside the project** asks once before its first start
   ("Start kernel 'x' from this project? It runs: …"); the answer is remembered for
   that project and spec contents. Specs outside the project and the project venv's
   own ipykernel don't ask.

Limits: local workspaces only (no Jupyter Server URLs, no SSH kernels); one
kernel per open notebook, stopped when the tab closes or the daemon stops; 12 at
most — a 13th notebook stops the least recently used idle kernel, and is refused
("12 kernels are running…") only while all 12 run a cell; widgets and JavaScript outputs are never run (their text form shows);
HTML outputs render in a script-less sandboxed iframe. **Debug Cell** runs the cell
in an isolated Python process on the built-in kernel; on Jupyter kernels it is
not available yet. The kernel env is the project's run environment only (the
spec's `env` expands `${VAR}` from it, never from the daemon).

### 14b. Python console

A REPL on the same kernels the notebooks use: the dock's **Python Console** tab
(⌘K › Open Python console, or **+** in the bottom row). It runs on the project's Jupyter
kernel (ipykernel of the project venv) or, without ipykernel, on the built-in one;
the select switches between them. Nothing starts until code runs.

1. Type Python and press **⏎** (⇧⏎ adds a line; ↑ / ↓ recall earlier input). Outputs,
   tracebacks, figures and `input()` show as in a notebook cell.
2. In a `.py` file, **Execute Selection in Python Console** (editor context menu,
   `⌥⇧E` in both presets, or ⌘K) runs the selection, or the current line.
3. **Variables** opens the kernel's variables beside the log; **Interrupt** and
   **Restart** work as in a notebook; **⋯ › Stop kernel** ends the kernel and
   **Clear console** empties the log.

The console is one kernel per project (counted in the 12) under the key
`<project>/.otto-python-console`, which is never a file. Switching to another
project stops its kernel and empties the log. A project kernelspec asks before it
starts, as for notebooks. A run while another runs is refused (wait for it or
Interrupt). Local projects only, like notebooks.

### 14c. Run a .sql file

1. In a `.sql` file, the editor's ⋯ › **Run SQL statement** runs the selection,
   or the statement at the caret (a caret just past a line's `;` means that
   line); **Run SQL file** runs the whole buffer as one batch.
2. The first run of a file asks which saved MySQL, PostgreSQL or ClickHouse
   connection it runs on; the choice is remembered for that file on this device.
   The connection button in the **SQL** dock tab changes it.
3. The **SQL** dock tab shows the statement and its result in the DB Explorer's
   result grid (switch, filter, export), read-only: cell edits stay in the
   Explorer, behind its review.

A run is the Explorer's own (`POST /connections/{id}/db/query`) with its guards
unchanged: the Explorer's pre-run confirms (an open-ended transaction,
destructive SQL on an unguarded connection), a Read-only connection's refusal,
the typed confirmation a write on a Production connection needs, and an
approved reviewed change where access is enforced. Statements run on the
connection's default database; qualify names or `USE` another one in the batch.

### 14d. Go Optimization (escape analysis, struct layout, pprof)

A Go project (a root `go.mod` / `go.work`, or a Go file open) gets a **Go Optimization** tool window in the dock
(⋯ › Go Optimization, or ⌘K "Go optimization"). Local projects only; nothing runs until you press **Run** /
**Capture**, and **Stop** kills the tool's whole process group. Each run uses the project's run environment
(its Go SDK, `GOFLAGS`, `GOPRIVATE`…).

- **Scope** (escape analysis and struct layout): whole project (every `go.mod` up to four levels down), uncommitted
  Go files (from the Git status), the current file, or a custom file / folder. A file scope analyses its package and
  keeps that file's results.
- **Escape analysis** runs `go build -o /dev/null -gcflags=-m` and lists the compiler's notes grouped by file:
  escapes to heap, moved to heap, leaking params (shown by default), plus stays-on-stack, inlining and other notes
  behind the filter chips. Click a row to open the line. ⋯ › **Mark heap escapes in the editor** puts them in the
  findings gutter. At most 20 000 notes per run.
- **Struct layout** reads every struct's field sizes and alignments with `go/types` (a small standard-library-only
  probe run with `go run` over `go list -export` data, so nothing is downloaded — the `fieldalignment` analyzer
  lives in `golang.org/x/tools` and is not part of a Go install) and lists the structs a different field order makes
  smaller: size now, smallest size, saving, fields, and the smallest order (zero-size fields first, then by
  alignment). **Apply reorder** applies the shown draft (one undo step in an open file); a declaration like
  `a, b int` or fields sharing a line get no draft.
- **Profiles**: capture CPU / heap / allocations / block / mutex profiles from a test or benchmark
  (`go test -count=1 -run … -bench … -cpuprofile …`, the test binary kept out of the project), or any profile —
  goroutines too — from a running service's `/debug/pprof` (`go tool pprof -proto`; the service needs
  `net/http/pprof`). Profiles are stored per project under the IDE's data (`ide-go-profiles/`, 30 profiles /
  256 MB per project, 64 MB each). Open one for its **Top** functions (flat / cum, click to open the source line)
  or its **Flame graph** (click a frame to zoom, the breadcrumb zooms out); switch the sample type (e.g.
  `alloc_space` / `inuse_space`).
- Kept per project, across page switches, reloads and restarts: the tool, scope, filters, last results, selection,
  folded files, scroll, the selected profile, its view and zoom, and the capture form.

## API & WebSocket summary

Full schemas and route tables live in [`docs/contracts/api.md`](../contracts/api.md)
(**IDE** section) and [`docs/contracts/ws.md`](../contracts/ws.md) (§1c).

- Target, Named Projects, Multi-Folder, FS, Local History, Search & Gutter:
  `GET /ide/fs/tree`, `GET /ide/fs/file`, `PUT /ide/fs/file`,
  `GET /ide/fs/git-changes` (a remote project's change marks),
  `POST /ide/fs/mutate`, `POST /ide/fs/complete`, `GET /ide/history/list`,
  `GET /ide/history/entry`, `POST /ide/history/restore`,
  `POST /ide/history/snapshot`, `GET /ide/projects`, `POST /ide/projects`,
  `DELETE /ide/projects/{id}`, `POST /ide/projects/scan-repos`,
  `POST /ide/projects/modules/languages`,
  `POST /ide/projects/folders`, `DELETE /ide/projects/folders`,
  `POST /ide/projects/folders/bulk`, `POST /ide/search`, `POST /ide/replace`,
  `POST /ide/gutter`.
- Toolchains, Shell Env, Build Tools, Dependencies & Environments:
  `GET /ide/toolchains`, `POST /ide/toolchains/install`,
  `POST /ide/toolchains/local`, `DELETE /ide/toolchains/local`,
  `GET /ide/toolchains/jobs/{job_id}`, `POST /ide/toolchains/python-venv`,
  `GET /ide/shell-env`, `POST /ide/shell-env/reload`, `POST /ide/deps/inspect`,
  `POST /ide/deps/action`, `POST /ide/build-tools/model`,
  `POST /ide/spring/actuator`, `POST /ide/spring/devtools-restart`,
  `GET /ide/environments`, `PUT /ide/environments`,
  `POST /ide/environments/python-venv`, `POST /ide/run-configs`,
  `DELETE /ide/run-configs/{id}`.
- Go Optimization: `POST /ide/go-opt/escape`, `POST /ide/go-opt/structs`,
  `POST /ide/go-opt/cancel`, `POST /ide/go-opt/profiles`,
  `POST /ide/go-opt/profiles/capture`, `POST /ide/go-opt/profiles/view`,
  `POST /ide/go-opt/profiles/delete`.
- Run & DAP Debugger: `POST /ide/runs`, `GET /ide/runs/{run_id}`,
  `GET /ide/runs/{run_id}/events`, `POST /ide/runs/{run_id}/stop?force=`,
  `GET /ide/runs`, `GET /ide/runs/events` (Services),
  `GET /ide/runs/{run_id}/coverage`, `GET /ide/runs/{run_id}/history`,
  `POST /ide/debug/sessions`,
  `GET /ide/debug/sessions`, `GET /ide/debug/sessions/{id}`,
  `GET /ide/debug/sessions/{id}/events`,
  `PUT /ide/debug/sessions/{id}/breakpoints`,
  `POST /ide/debug/sessions/{id}/command`,
  `POST /ide/debug/sessions/{id}/variables`,
  `POST /ide/debug/sessions/{id}/set-variable`,
  `POST /ide/debug/sessions/{id}/evaluate`.
- LSP Intelligence: `GET /ide/lsp/status`, `POST /ide/lsp/symbols`, `POST /ide/lsp/definition`,
  `POST /ide/lsp/implementation`, `POST /ide/lsp/references`,
  `POST /ide/lsp/rename`, `POST /ide/lsp/format`, `POST /ide/lsp/code-actions`,
  `POST /ide/lsp/diagnostics`, `POST /ide/lsp/hover`,
  plus `WS /ws/lsp?lang=&root=&connection_id=`.
- Collaboration: `POST /ide/collab/rooms`, `GET /ide/collab/rooms`,
  `POST /ide/collab/rooms/{room_id}/role`, `DELETE /ide/collab/rooms/{room_id}`,
  and public guest routes `/ide/collab/guest/{room_id}/join`,
  `/ide/collab/guest/{room_id}/state`, `/ide/collab/guest/{room_id}/events`,
  `/ide/collab/guest/{room_id}/cursor`, `/ide/collab/guest/{room_id}/edit`,
  `/ide/collab/guest/{room_id}/debug-action`.
- Runtime IDE Plugins: `GET /ide/plugins`, `POST /ide/plugins/install`,
  `POST /ide/plugins/{slug}/toggle`, `DELETE /ide/plugins/{slug}`.
- DB Watch (§6b): `POST /ide/db-watch/detect` (targets + ranked objects in
  code), `POST /ide/db-watch/objects` (the target's real tables),
  `POST|GET /ide/db-watch/watches`, `GET|PATCH|DELETE /ide/db-watch/watches/{id}`,
  `POST /ide/db-watch/watches/{id}/snapshot`, and the `ide_db_watch_checkpoint`
  event (the old stateless `POST /ide/db-watch/snapshot` is gone). Read-only on MySQL, PostgreSQL, MongoDB, Redis and ClickHouse.

## Troubleshooting

- **"Language server unavailable" banner:** Click **Toolchains** in the IDE
  toolbar and install the matching language server (for example `rust-analyzer`,
  `zls`, `clangd`, `csharp-ls`, `kotlin-language-server`, `gopls`, `pyright`, `jdtls`, or `typescript-language-server`, or install/enable
  a runtime IDE plugin for additional languages). The
  editor reconnects automatically once the install job finishes. A rustup
  `rust-analyzer` proxy only counts as installed once `rust-analyzer --version`
  succeeds (`rustup component add rust-analyzer`).
- **"<server> needs trust" for `zls`, `kotlin-language-server`,
  `vue-language-server` or a .NET language server:** the project has not
  been trusted to run its build or plugins; click **Trust project…** (see
  *Language servers that run project code* above). If it then reads
  "<server> unavailable", install the server.
- **One language server per build:** `jdtls` is rooted at the Maven reactor
  (the parent `pom.xml` that lists the module in `<modules>`) or the Gradle
  `settings.gradle*` dir, and `rust-analyzer` at the Cargo `[workspace]`, so
  the modules of one build share a server. The root never climbs above the
  project's allowed roots.
- **jdtls and Lombok / Eclipse files:** jdtls starts with
  `-javaagent:<newest lombok jar in ~/.m2>` when one is there, so Lombok
  members resolve, and with `java.import.generatesMetadataFilesAtProjectRoot=false`,
  so `.project`, `.classpath` and `.settings` go to its `-data` dir, not the repo.
  It also runs with `java.autobuild.enabled=false`: Otto builds with Maven,
  Gradle or javac itself, so jdtls never deletes and rewrites a module's
  `target/classes` under a program that Run or Debug started (open files still
  get jdtls's errors).
- **Remote SSH target fails to connect:** Verify the SSH connection succeeds in
  **Connections** first (`BatchMode=yes` key auth is used for non-interactive
  LSP/DAP/command execution) and confirm your role grants `discover` and `shell`
  on enforced connections.
- **Remote guest cannot reach a Share with Friends link:** Like Session Rooms,
  `ottod` listens on loopback by default; remote guests outside your Mac need an
  active tunnel or tailnet listener (see [Remote / mobile access](./remote-mobile-access.md)).
