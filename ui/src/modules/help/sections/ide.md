---
id: ide
title: IDE
group: Build
route: ide
summary: Multi-language IDE with rectangular & multi-cursor editing, LSP navigation and refactoring, full DAP debugging, SDK downloads, remote SSH workspaces and live peer collaboration.
---

## What it's for

**IDE** brings JetBrains-grade code editing, navigation, testing and step-through debugging directly into Otto for **Java & Spring Boot**, **Kotlin**, **Go**, **Rust**, **Zig**, **C / C++ & Unreal Engine**, **.NET (C# / F# / Unity / Unreal)**, **JavaScript / TypeScript & Web Frameworks** and **Python & Jupyter Notebooks** — locally or over an SSH connection, with zero external window switching.

## Getting started

1. Open **IDE** from the **Build** section of the sidebar (or click **Open in IDE** from any file tab in **Threads**). Check the current folder in the project switcher. Otto can reopen a previous project.
2. Browse files, symbol structure or breakpoints with the icons above the file tree, press `⌥O` to switch between C/C++ headers and sources, or press `⇧⇧` (**Search everywhere**) to jump to any file, symbol, text match or IDE action.
3. Click any gutter **Run** icon next to a `main` function or unit test (`@Test`, `func Test*`, `#[test]`, `test "..."`, `TEST(...)`, `TEST_CASE(...)`, `[Fact]`/`[Test]`/`[TestMethod]`, `def test_*`, `it(...)`) to run or debug it in one click.
4. Need a missing compiler, language server or debugger? Open **⋯ → Toolchains & SDKs** to download architecture-matched JDKs, Kotlin (JetBrains' `kotlin-lsp`), Go, Rust, Zig (`zls`), C/C++ (`clangd`, `CodeLLDB`), .NET (`csharp-ls` / `netcoredbg`, and the Unity debugger), Node.js or Python toolchains directly onto your Mac or remote SSH host.

## Open a folder that Scan missed

1. Open the project switcher and choose **New project…**. On a phone, tap **Files** to return to the file list, then open the switcher at the bottom. It shows **Scratches** for a new profile. **Project name** is optional. Leave it blank to use the primary folder name. If you select multiple folders, Otto adds the number of other folders to that name.
2. In **Project folder or parent directory**, paste the folder path or choose **Browse…**. Select **Scan**.
3. Select **Use this folder** to open that exact directory. To choose a child directory without relying on detection, turn on **All folders**. This includes hidden folders. Use **Refresh** if you change the path.
4. Check the selected folders. If there are several, choose **Set primary** on the one to open first. Select **Create project**.
5. Open a file in **Files**. To switch back, open the project switcher and select the previous project.

## Everything it can do

- **Tool panels** — The row at the bottom opens **Terminal**, **Problems**, **Git** and **Run**. Choose **+** for the others, such as **SQL** or **Devices**. The text on its right shows the cursor position, indentation and language; click it to change wrap, line endings or the language server. The open file’s path stands between them.
- **Find a file in the tree** — Start typing on a tree row, press `⌘F` there, or use the funnel icon. `Esc` clears the filter and then closes it.
- **Multi-cursor & column editing** — Hold `⌥` and drag vertically across lines for rectangular box selection, `⌥`-click to place carets, or press `⌥⇧I` to split a multi-line selection into per-line cursors. To add a prefix or suffix, select text in an editable file and choose **Wrap** in the editor header. Fill **Before each line**, **After each line** or both, then choose **Apply to lines**. You can undo the changes in one step.
- **Changes in the file tree** — A closed folder names its changed file (or how many changed) right after its own name; click it to go straight there. The line above the tree totals the project and steps through the changed files. **Next change** and **Previous change** in **⌘K** walk through every changed place.
- **LSP intelligence & refactoring** — Hover types, completions, inline diagnostics, **Go to definition** (`⌘B`), **Find usages** (`⌥F7`), **Workspace rename** (`⇧F6`) with multi-file diff preview, **Quick fixes** (`⌥⏎`) and **Format file** (`⌥⌘L`). The language server's own refactorings (extract, inline, move to a new file…) are in `⌥⏎` and **Refactor ▸**; `⌥⌘V` / `⌥⌘C` / `⌥⌘M` / `⌥⌘N` ask it for Extract variable / constant / function and Inline. Without a language server for the file (Python's pyright has no extract or inline), or as a non-root user on this Mac, only Rename, Move, Copy and Safe Delete are there.
- **Full DAP debugger** — Line, conditional, hit-count and logpoint breakpoints (`⌘F8`), step over/into/out, call stack frames, expandable local/global scopes, watch expressions, an interactive **Evaluate** REPL and inline ghost variable values next to paused source lines.
- **Environments, Jupyter & ML workflow** — Bind per-project SDK homes, `.venv` / `conda` / `uv` / `poetry` interpreters (or create a `.venv` in one click), `.env` files, Keychain-backed secret variables and named run/debug configurations (including auto-detected `train.py` / `finetune.py` unbuffered training runs, loopback TensorBoard and Jupyter Lab). Open `.ipynb` notebooks directly in Otto on a real Jupyter kernel — any installed kernelspec (ipykernel, R, Bash, …) or the ipykernel in your project's Python env — with `%magic`, `!shell` and `?help`, outputs that stream while the cell runs, `input()` prompts, interrupt/restart, a kernel status chip, rich inline outputs (matplotlib images, HTML tables, colored tracebacks), a live Variables inspector and GPU/Apple Silicon MPS detection. A Python env without ipykernel falls back to Otto's built-in kernel (no IPython; **⋯ → Install ipykernel…** upgrades it).
- **Remote SSH & live sharing** — Switch the target badge in the header to any saved SSH host to edit, search, build and debug remotely, or click **Share** to invite a teammate with viewer or co-debugger permissions and live multi-cursor presence.
- **Debugging with an agent** — Ask an agent to "use Otto to debug …": it opens the project, sets its breakpoints, and after your **Debug** confirm (one per start, showing the exact command) runs the test or service, sends the request and explains each stop. Reply or press **Proceed** on the driving bar; your own Step/Continue always win.
- **Runtime IDE plugins** — Install extension packs from a local folder, Git URL or curated catalog via **⋯ → Plugins** without rebuilding Otto.

## Check Go module checksums

1. To check a missing `go.sum` file or entry, save your edits. In **Files**, right-click the local `go.mod` and choose **Preview Go Mod Tidy…**.
2. Review the proposed changes. The preview uses `go mod tidy -diff` and may download dependencies. It leaves both module files unchanged. The command needs a Go version that supports `-diff` and the preview is available to the local Otto root user.
3. To apply the changes, close the preview, right-click the same file and choose **Go Mod Tidy**. Go may add or remove requirements in `go.mod` and write the checksums it needs. A module using only the standard library can have no `go.sum`.

## Security reports

1. To open a saved report, select the named local **project** in the IDE and choose **Security**. On a phone, open **Files**, choose the project at the bottom and select **⋯ → Security**.
2. Use **Report** to switch dates or read an imported report. On a phone, tap the displayed date. Opening a saved report does not start another scan.
3. Choose **Back to IDE** to return to your files. On a phone, tap the back arrow beside **Security**. Use **Scan now** (**Scan** on a phone with a saved report) only when you want a new report. In a project with multiple repositories, use **Scan options** to choose repositories for the next scan.

- **Report:** a snapshot saved with the named local project. You can import or export SARIF 2.1.0. **Truncated** means the report is incomplete.
- **Recent security reviews:** matching reviews for this project among the latest 100 runs in the active workspace.
- **Group vs occurrence:** a **group** collects related **occurrences** under the selected grouping (such as a rule or package). Expand a group to inspect individual file locations, code and fixes.
- **Review states:** every occurrence is **Open** or reviewed (**In progress** or **Not relevant**, with **False positive** as a subset of **Not relevant**). In **Review history → Record decision…**, **Confirmed** keeps an occurrence open. **Deferred** hides it until the start of the selected day in your local time. **Accepted risk** and **Duplicate** remove it from the open queue. Use **Include reviewed findings** and **Review status** to revisit reviewed items, or **Restore finding** to reopen one.

Expand the repository list to see **Reported findings** before filters and
review decisions. A zero count does not tell you which checks ran.
The **Actionable** view hides rows labeled runtime mitigated, low confidence
or unreachable. Choose **Relevance → All** to include those rows.

On a completed report, choose **Saved views → New view**.
Use **More conditions** to narrow the displayed rows to one producer, repository
name, path context, package, identifier or review state. The preview
counts occurrences across every page. **Show** applies the view.
**Clear view** returns to defaults and keeps your hidden severities.

These views are local to your project and device. The exported file
`otto-review-rules.json` contains display filters. Basic view exports use
version 1 and advanced views use version 2. Check the selected names and
IDs before sharing an export.

The build team’s **CI policy** uses a version 1 file to compare exported
totals against limits. A preview leaves builds alone. A pipeline that
applies the policy can fail a build.

**Detection rules** come from the report producer. The recorded producer
version alone cannot identify the rule package or advisory data used.
You can’t edit those rules here.

## Keyboard shortcuts

This guide uses **JetBrains**, the default keymap. To check shortcuts or switch presets, choose **⋯ → Open settings… → Keymap**. Choose **JetBrains**, **VS Code / Standard** or **Vim** under **Keymap preset**, then choose **OK**. Vim adds Vim editing modes to the JetBrains shortcuts.

| Shortcut | Action |
| --- | --- |
| `⇧⇧` | Search everywhere (files, symbols, text, actions) |
| `⌘S` | Save active file (prompts on external disk conflict) |
| `⌘E` | Recent files menu |
| `⌘B` / `⌥F7` | Go to definition / Find usages |
| `⇧F6` | Rename symbol across workspace |
| `⌥⏎` | Quick fixes and code actions |
| `⌥⌘L` | Format active file |
| `⌥ + drag` | Rectangular / column multi-line selection |
| `⌥⇧↑` / `⌥⇧↓` | Clone cursor above / below |
| `⌃G` / `⌃⌘G` | Select next / all occurrences |
| `⌥⇧I` | Split selection into cursors at end of each line |
| `⌃R` / `⌃D` | Run / Debug selected configuration |
| `⌘F8` | Toggle line breakpoint |
| `F8` / `F7` / `⇧F8` | Step over / Step into / Step out |
| `⌥⌘R` | Resume program execution |

With **VS Code / Standard**, use `⌃R` for Recent files, `F2` for Rename and `⌃F5` for Run. Press `F5` to start debugging or resume a paused program. Press `F9` to toggle a breakpoint and `F10`, `F11` or `⇧F11` to step over, into or out.

## Tips and limits

- **Safe conflict handling** — Every save verifies the file's SHA-256 digest on disk first so concurrent agent edits are never silently overwritten.
- **Secrets stay in Keychain** — Secret environment variables are stored in macOS Keychain (`otto-keychain`); only opaque key references live in SQLite.
- **Zig, Kotlin, Vue and .NET language servers wait for trust** — `zls` runs `build.zig`, `kotlin-lsp` (or the older `kotlin-language-server`) imports the Gradle / Maven build, `vue-language-server` loads the plugins `tsconfig.json` names and `csharp-ls` / `fsautocomplete` load the MSBuild project (its design-time build runs the project's targets), so they start only after you trust the project: click **Trust project…** in the notice above the editor (or the "needs trust" item in the status strip). Turn it off again with **Edit run configurations… → Project environment → Trust this project**. (For scripts: that switch is `OTTO_IDE_TRUST_PROJECT_EXECUTION=1`; `OTTO_IDE_TRUST_ZIG_BUILD`, `OTTO_IDE_TRUST_KOTLIN_LSP`, `OTTO_IDE_TRUST_VUE_LSP` and `OTTO_IDE_TRUST_DOTNET_LSP` set to `1` still work per language.)
- **Debugging Playwright and Karma tests** — Debug a Playwright test or an Angular Karma spec from the gutter ▶ (or its configuration in the toolbar). It needs js-debug (Toolchains offers the install), stops in your TypeScript, and lists each debugged process (the Playwright worker, the Karma Chrome page) above the Frames. Karma opens its own Chrome with a temporary profile; Stop closes it and `ng test`.
- **Running one Kotest test** — In a Kotest spec (any style: `FunSpec`, `DescribeSpec`, `BehaviorSpec`, `StringSpec`…), the gutter ▶ sits on the class, every `context` / `describe` / `given` container and every `test` / `it` / `then` / `"name" {` test. **Run** runs only that test (or that container's tests) through Gradle or Maven, on this Mac or an SSH target; **Debug** starts the same build with its debug switch and stops at your breakpoints in the test's code. Names built at run time (`"case $n"`, `withData` rows) and names with a `.` run through their container. Needs Kotest 6.1 or newer; an older project keeps the spec's ▶ with a note.
- **What Debug does not do** — plain Karma without the Angular CLI, and Playwright or Karma on an SSH target, can be Run but not debugged.
- **Attach to Unity Editor** — in a Unity project, pick **Attach to Unity Editor** in the launch target menu (it says whether an Editor has the project open) and press **Debug**; Run is disabled for it, and **Stop** detaches and leaves the Editor running. The first time, **Install Unity debugger** downloads DotRush's Mono debugger (MIT; includes Microsoft components under their own license terms) and .NET 10 if needed. Set the Editor's Code Optimization to Debug. Checked against a Mono stand-in, not a real Unity Editor: script reload, Play mode and Release mode are unverified; players, IL2CPP and SSH are not supported.
- **Debug All Tests across projects and suites** — a .NET solution or folder with several test projects (or target frameworks), and a Zig `build.zig` with several test suites, debug one step at a time in one session: "Step 2 of 4 · Api.Tests (net10.0)", a result chip per finished step, **Skip to next step** under ⋯, and at the end the failed tests with **Debug** for each. Debugging Zig tests needs Zig 0.14 or 0.16 (Otto installs 0.16.0); on other versions the tests still run.
- **C/C++ toolchains** — Otto detects Clang or GCC from Xcode Command Line Tools, Homebrew or your Linux package manager. On a Mac, **Download LLVM 23.1.5…** in Settings → Languages → C / C++ installs a pinned, SHA-256-checked LLVM (clang, clangd, clang-format, clang-tidy) and selects it for the project (tested on Apple Silicon; not offered on SSH hosts); the selected toolchain decides which compiler, clangd and clang-format run. Debugging keeps Apple's lldb-dap.
- **Notebook kernels** — Pick the kernel in the notebook toolbar (Jupyter kernels first, the built-in one only for envs without ipykernel); the notebook remembers it in its metadata. A kernelspec stored inside the project asks once before its first start. Each open notebook runs one kernel, which stops when its tab closes; with 12 running, opening another stops the one used longest ago that is not running a cell. Debug Cell works on the built-in kernel only for now; widgets and JavaScript outputs show as text.

## Related

- [Threads](#/walkthroughs/threads) — Inspect agent changes and jump straight into **IDE** at the exact file and line via **Open in IDE**.
- [Agents](#/walkthroughs/agents) — Run live terminal sessions side by side with your project.
- [Git](#/walkthroughs/git) — Review diffs, stage hunks and open pull requests once your changes pass tests.
- [Connections](#/walkthroughs/connections) — Manage SSH hosts available as remote IDE targets.
