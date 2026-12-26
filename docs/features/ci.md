# CI/CD

CI/CD supports Jenkins, Argo CD and GitHub Actions. The page shell and
provider registry live in `ui/src/modules/ci/CiPage.svelte` and `providers.ts`.

Design: `jenkins-devops.md` (§4 layer 1 for this page's authoring section).
Controllers and the console are described in `docs/contracts/api.md`
"Jenkins console".

## The CI/CD page

Sidebar → Infrastructure → **CI/CD** (route `#/ci`; the 0.7.1-rc.1 route
`#/jenkins` still lands here; feature `ci`, which reads an rc.1 grant
stored as `jenkins`). To add a connection, choose **Add connection** as a CI
admin, then choose the provider.

To update an existing connection, open the connection switcher and choose
**Edit connection…**. On a phone choose **More actions → Edit connection…**.
Filter by name, provider or environment and select the saved entry. You can
edit another entry without switching to its console. CI admins can edit
Jenkins and Argo CD. CI Edit permission lets you edit your own GitHub Actions
connections. Viewers can switch connections. If a GitHub account was removed,
select an available account before saving. Cancel leaves the saved entry alone.

A Jenkins or Argo CD server behind Cloudflare Access needs a **Sign-in** in its
form. Otto then signs in by itself, you confirm the second factor, and a session
that ended reads "Signed out" with a **Sign in** button. See
[Sign-ins](./sign-ins.md).

## Jenkins

Otto opens **where you left it** (job, build, stage, tab, filter, folded groups, scrolls — see "Kept
state"); with no saved place, on the first job in **Waiting for input**, else
the first **Pinned** job, else the job you had open, else the newest build.
The jobs pane's ⋯ has **Open on the latest failed or running build**, the
0.7 landing, as a setting (per device): with it on, a reload opens there
instead of on the kept build.

- **Header.** The page title **CI/CD**, then the connection (a switcher menu
  when there are several, each with its provider, "Jenkins · prod", and
  **Add connection…**), its environment
  badge (prod has the red line under the header), and one primary action,
  **Build** (**Build…** when the job has parameters). ⋯ holds Abort (a running
  build), Rebuild (Pipeline jobs), Scan repository now (a branch of a
  multibranch project; also on the multibranch row's menu), Pin / Unpin,
  Open in Jenkins, Copy link and Connections….
- **Jobs pane.** A filter, then groups that fold (and stay folded):
  **Waiting for input** (builds paused on an input step), **Pinned** (yours,
  across every connection — another connection's pin says where and opens
  there), **Recent** (the last 8 builds you opened in this window, pinned
  jobs left out) and **All jobs**. Empty groups are left out; while the
  filter has text every group is open and shows only its matches. Filtering
  is local (no request). Each job row has a pin toggle; pins are stored by
  the daemon (`GET/POST/DELETE /jenkins/pins`). **Tab** in a filter with
  text, or ⌘K **Find builds…**, opens **Find builds**: one search across
  builds Otto has read (version, branch, commit, parameter value, person),
  on this connection or all of them (Tab switches); **Search all jobs…**
  reads the rest with a visible, stoppable progress line. Its query and
  scope are kept. **All jobs** holds folders, multibranch projects and their branches as a tree
  (two levels at once, deeper levels on expand and kept when the tree is
  read again), each job with its last build's status word (a branch job by
  its real name, `feature/x`, also in the filter and the prod typed
  confirmations), a filter that keeps a match's parents, and the strip
  **Queue n · Agents x/y online**. The strip opens a popover with what waits
  and why ("Waiting for next available executor on ‘linux’") and every agent
  with its executors, labels and offline reason.
- **Build page.** One facts row: status, the build picker, the version
  (the build's version, else its display name), duration (and the estimate
  while running), who started it, branch and commit, and the parameters
  behind one chip (a password shows as "set"; a value that looks like a
  secret is redacted, like failed-test text and commit messages — the same
  for `otto.jenkins_get_build`). The picker lists the last 15 builds with
  result, version, who, when and duration, a **Failed / Succeeded** filter
  and **Open full history**. Then a state banner (an input step waiting), the stage graph (Pipeline Graph View,
  nested stages — a matrix cell's — at any depth, the selected one scrolled
  into view, a fading edge where it continues; Stage View's flat list as a
  fallback; a one-line notice with neither), then
  **Log · Tests · Artefacts · Changes · Environments · History** (Environments
  only when the job has a linked repository; a tab is one entry in
  `ui/src/modules/ci/jenkins/buildTabs.ts`). **History** is the job's
  builds from the daemon's cache (`GET …/history`): a summary (success
  rate, median duration, the stage that fails most, a duration sparkline),
  a search (version, branch, commit, person), **All / Succeeded / Failed /
  Running / Aborted**, and one row per build with a tick per stage, so where
  each build stopped shows at a glance; **Load older builds** pages on. A stage graph or test report Jenkins
  fails to answer shows its own one-line error; the rest of the page stays.
  Artefacts download whatever their size (streamed through the daemon). The log
  is described in [The build log](#the-build-log); picking a stage in the graph
  opens that stage in it. While a build runs, a refresh Jenkins fails to answer keeps the
  page as it was with **Reconnecting…** and tries again, slower each time
  (up to 30 s). A parameter kind Otto cannot fill (File, Credentials,
  plugin kinds) shows read-only in the Build form and Jenkins uses its
  default.
- **View change** opens Git’s read-only diff for a failed or unstable Jenkins
  build. With its details visible, press ⌘K and choose **View change for
  build #…** to use the same action from the keyboard. The command leaves the
  palette when you leave the build. Otto verifies the full revision with
  Jenkins and checks for the exact commit in a registered local repository in
  the current workspace. Choose the repository if more than one is available.
  The selected build, failed stages and log line stay visible in the sheet.
  **Return to build** keeps the log position and stage selection without
  starting a build.
  On a linked repository, **Check open pull requests** reads the first 50 open
  PRs on request. A matching full head SHA shows **Same revision**. A shared
  branch name or abbreviated SHA shows **Possible**, including after a force
  push. The diff stays pinned to the build’s commit. Open the numbered link
  to read a PR in the browser.
- **Build, Abort, Rebuild** always confirm (Build lists the values it sends;
  on a **prod** controller you type the job's full name). They are shown only
  when your Otto account has CI Edit **and** the controller's Jenkins
  user may build the job (Jenkins draws its Build link for it). Rebuild is
  Jenkins' own (`replay/rebuild`): the same script and parameters, passwords
  included. The API refuses all three for an agent session's credential.
- **Load.** A running build's header and stages are re-read every 3 s (5 s
  hidden). While the page is visible the strip is re-read every 15 s, the open
  job's builds every 30 s, and pins and the job tree every minute, so a build
  started by a push and a new job appear by themselves. The log reads itself (see
  [The build log](#the-build-log)).
- **Kept state.** Per connection and per window, in memory and on disk
  (entries older than 30 days are dropped; sign-out clears them): the job,
  build, stage and tab, the filter, folded groups and open folders, the
  jobs list's scroll, Recent, History's search/filter/scroll/selected row,
  the Tests/Artefacts/Changes scroll, Find builds' query, and on a phone
  which level was shown. Returning to the page paints the kept build from
  memory with no request first, then refreshes once after the frame. A kept
  build Jenkins no longer has opens the job's newest, with a one-line note.
- **Saved answers.** The daemon keeps on disk what it read from Jenkins
  (`crates/otto-jenkins/src/kept.rs`, per controller and token): a job tree,
  job or build read seen before answers the page at once, also after a
  restart, and the page swaps in Jenkins' answer when it lands (a quiet "Refreshing…" next
  to the title meanwhile; open folders, selection and scroll stay). A finished
  build's header, stages, tests, changes and answered inputs are read from
  Jenkins once. A copy that may be old (a job tree, a running build, History
  rows, Environments) goes only to a read that asks for it (`kept=1`, the
  page's paint reads): the agent tools, workflows and scripts read plainly
  and get Jenkins' (or git's) answer now, so an agent never acts on "waiting
  for input" or "last build green" from an old copy. A running or paused
  build's log shows what the daemon already holds when its page opens
  (`kept=1` on the first outline read) while the due read from Jenkins runs
  behind; the page's next poll shows the new lines. Size and clean-up:
  Settings → Storage, "CI/CD saved answers".
- **Phone and tablet.** The job list is the page on a phone (60 px, two-line
  rows); a job pushes its build with "‹ Jobs", and back returns to the same
  scroll with the same groups open. The build's facts fold to status, build
  and version (ⓘ shows the rest); the stage graph and the tabs scroll
  sideways; History's rows stack.

Live check: `ui/e2e/desktop-jenkins-console.spec.ts` against the sandbox
(`dev/jenkins-sandbox`), which it skips without.

## Pins, build history and Find builds

Contract: `docs/contracts/api.md` "Jenkins: pins, build facts, history and
search". Code: `crates/otto-jenkins/src/facts.rs` (the cache), `history.rs`
(History, Find builds, the fill), `pins.rs`; migrations 0266 and 0274.

- **Pins** are saved in the daemon per person and controller, so a job pinned
  in one window is pinned in every window and on the phone. Pinning sends
  nothing to Jenkins. Pins from several controllers can be listed together
  (`GET /jenkins/pins`), each with its controller's name.
- **Build facts.** Otto keeps, per controller, job and build: result, start,
  duration, display name, description, **version**, branch, commit,
  parameters (redacted; passwords never read), who started it and, once a page
  asks, the stage ticks. They come from Jenkins' job API with a field list, a
  page at a time.
- **When Otto asks Jenkins.** A finished build is fetched once and never
  again. A job's first read is one request (its newest 50 builds). A refresh
  costs one request when nothing changed or one build is new (the job's
  newest build, read whole), plus one page when more builds are new or were
  still running. A job refreshed in the last 15 s is not asked again. Refreshes
  happen when a job is opened, every 30 s for the open job and on the 15 s status
  tick for pinned jobs while the page is visible, and in "Search all jobs".
- **History opens at once.** For a job Otto has read before (in this run or
  before a restart: the cache is in otto.db), History answers from the cache
  without waiting on Jenkins (the page reads with `kept=1`; a plain read, an
  agent's, waits); the refresh and missing stage ticks run behind and the rows
  they bring slide in (`X-Otto-Refreshing: 1`, then the page asks again with
  `fresh=1`) without moving the scroll position, the selection or
  the filters. Only a job Otto never read waits, for one request.
- **Whose rows.** Cached builds are served only while the controller keeps the
  address and Jenkins user that read them; another user starts the job over.
- **Version.** Read with a per-controller regex (`version_pattern` on the
  controller, **Version pattern** in Connections… → edit) from the display name, then the description, then the
  parameter values. The default reads `1.02.03` from
  `#12 - release/1.02.03 [abc1234] by someone` and from an image tag
  `1.02.03-12-abc1234`. Changing the pattern re-reads the cached builds.
- **History** (`…/history`): newest first, filter by result, text search,
  and the summary strip — success rate and median duration of the newest 30
  builds, the stage that fails most, duration bars. Paging past what Otto has
  cached reads the next older page from Jenkins; filters and search only read
  the cache. When Jenkins does not answer, the cached rows still show with the
  reason.
- **Find builds** (`/jenkins/search`) searches the cache across jobs, on one
  controller or all: version, branch, commit prefix, parameter value, person,
  display name, or an image tag (`<version>-<number>-<sha>` finds exactly
  that build). It covers jobs that were opened, pinned or filled.
- **Search all jobs** (`…/facts/fill`) fills the cache for every job of a
  controller: the job tree, then each job's newest 30 builds, four requests
  at a time, with a progress line, cancellable. A job whose newest build is
  already cached and finished costs nothing.
- **A controller by name.** Every `/jenkins/controllers/{id}/…` route (and
  so every agent tool that calls one) takes the controller's name as well as
  its id; a name two controllers share is refused with their ids.
- Removing a controller removes its pins and cached facts. Per job the cache
  keeps the newest 300 builds (ten History pages): a refresh that writes new
  builds drops the older ones, and paging back reads them from Jenkins again.

## The build log

The **Log** tab is the structured log (design `otto-ci-redesign` §4): the
daemon's log engine (`docs/contracts/api.md` "Jenkins log engine") parses
the console into stages and typed blocks, and the page loads three levels
only when they are needed — the stages, an open stage's blocks (in pages of
500), an open block's body — and the lines themselves in windows of 500
(at most 200 windows kept). Nothing holds the whole log, so a 100 MB console
opens like a small one; the list is virtualized (a few hundred rows mounted
at most). Code: `ui/src/modules/ci/jenkins/BuildLog.svelte` and
`ui/src/modules/ci/jenkins/log/`.

- **Stages and blocks.** A stage row has its status, start time and
  duration ("failed after 2 min 41 s"); a block row is one line — its kind
  (SH, HTTP, JSON, DOCKER, TEST, TRACE, LOOP, …), what ran, and the outcome on
  the right (exit code, HTTP status, "→ 1.27", counts, size, duration).
  Open by default: a stage that failed, runs or waits for input, and inside
  it a block that failed, runs or waits; everything else is closed.
  **Expand all / Collapse all** in the toolbar; **⌥-click** a row opens it and
  folds its siblings. `[Pipeline]` marker blocks show with **Show pipeline
  steps** (⋯).
- **Block bodies.** Shell: each `+ command` is a sub-header, a column layout
  a table. HTTP call: method, URL (a link), status; request and response
  headers and the body on demand. Loop: one row per check with its
  key=value fields, changed values marked; the last check open. JSON:
  pretty, foldable nodes. Docker build: one row per step (cached / done, time
  bar), each step's output on demand; push: layers and digest. YAML and files:
  highlighted with Otto's highlighter, numbered, folded past 12 lines. Tests:
  failures first, passing rows folded. Stack traces: the message, the
  application frames, library frames folded. Application logs: time, level,
  logger, message; long INFO runs folded. Git, Kubernetes / Helm rows, other
  tools' fold groups. An input step's block holds the approval card. Every
  renderer is loaded on first use; whatever a renderer does not format stays
  its lines. A block over the daemon's formatting size stays plain lines with
  **Format anyway**. ANSI colours are rendered (on the theme's colours) and
  URLs are links.
- **Toolbar** (one row): **Structured | Raw** (Raw is the untouched console,
  windowed the same way), **Find** (searched in the daemon over the whole log:
  count, ↩ / ⇧↩ next and previous, **Aa** match case; a hit in a closed stage
  or block opens it), **Errors n** and **Warnings n**, the filter menu (a
  stage, a block kind, "only lines containing…"; a filter shows each hit
  under its stage and block), the line count (and "12 MB of 104 MB" while
  the daemon still downloads a finished log), **Follow** while the build
  runs, timestamps (clock, time since start, off), expand / collapse all,
  **Download** (whole log, this stage, or the filtered result — streamed by
  the daemon) and ⋯ (wrap lines, show pipeline steps, timestamps, jump to the
  first error, jump to the end, open in Jenkins). ⌘F inside the log focuses
  its find field.
- **Where a download goes** (the log, and artefacts alike). In the desktop
  app the daemon writes the file straight into `~/Downloads`
  (`POST …/log/download/save`, `POST …/artifact/save`) and Finder shows
  it: nothing passes through the page, whatever its size; an existing file
  is never overwritten (`app-7 (1).log`); Cancel removes the part written.
  In a browser with a save picker (Chrome, Edge) it streams to the file you
  pick. Elsewhere (Safari, Firefox, a phone) the page still collects it and
  stops at 128 MB: open the build in Jenkins for a bigger file.
- **Where it opens.** Where you left it; else a failed build at its first
  error (its stage and block opened); else the stage picked in the stage
  graph; else a running build follows its end.
- **Kept per build** (`log/logViewState.svelte.ts`, localStorage key
  `otto_ci_logview_v1`; the last 150 builds, 30 days): Structured / Raw,
  which stages, blocks and sub-folds you opened or closed, the scroll
  position as a line anchor (new lines arriving do not move it), the find
  text and current hit, the filters and the timestamps mode. Wrap and "show
  pipeline steps" are kept for all builds.
- **Running builds.** The outline is read again every second while the page
  is visible (paused while hidden) until it is final; each read patches only
  what is open at the end (the last block page of a loaded stage, an open
  block that grew, the last window of lines).
- **Phone.** The log gets the room: no top toolbar; one bottom bar holds the
  build's primary action, Find, Filter (with the number of filters on),
  Download and ⋯ (Structured / Raw, Follow, expand / collapse, wrap,
  timestamps). Find turns the bar into the find field with ↑ ↓ and Done, the
  Match case / Errors / Warnings chips above it. Stage and block rows are at
  least 44 px; a block row puts its outcome on a second line; lines wrap and
  timestamps are off by default.

## Log engine (structured log)

The daemon reads a build's console into a cache file and parses it into an
outline (code: `crates/otto-jenkins/src/joblog/`; routes: `docs/contracts/api.md`
"Jenkins log engine"). The page loads it in three lazy levels — stages, a
stage's blocks, a block's lines — so no log is ever held whole in the window.

- **Download.** `logText/progressiveText` from where the last read stopped,
  at most 16 MiB / about 2 s per request; a 100 MB log fills over several
  calls and the outline reports `fetched` of `total` bytes. Hidden console
  notes are removed and CRLF becomes LF, so the file reads like
  `consoleText`. A running build parses only the new bytes each time.
- **Outline.** Stages (nested and parallel branches) → blocks, one per step
  (`sh`, `httpRequest`, `sleep`, `input`, `checkout`, …) or a run of
  `echo`-like steps; wrapper steps (`withCredentials`, `dir`, …) are
  structure. A sequence of blocks repeated three times or more (a poll loop)
  folds into one `loop` block with its checks. Each block has a kind, title,
  summary fields (command, HTTP status, Docker steps, test counts, approver,
  commit), status and error/warning counts.
- **Formatted body.** Opening a block runs the detectors over its lines only:
  HTTP calls, JSON, YAML and other files, tables, Docker build/push, test
  results, frontend builds, stack traces, key=value rows (changed keys marked),
  application logs, git, input, Kubernetes/Helm, and other CI tools' fold
  groups. A block over 2 MiB / 20,000 lines stays plain unless forced.
- **Safety.** No line is dropped or reordered: the blocks cover every line
  exactly once, in order. An unbalanced marker closes at its parent's end,
  stage nesting stops at 32 levels, each detector is bounded in size and time
  and leaves plain text when unsure.
- **Cache.** `<data_dir>/jenkins-logs/<controller>/`, one `.log` (and, once
  the build finished, an `.outline.json`) per build. A finished build is
  answered from disk while the log file is the size it was parsed at. Capped
  at 1 GiB: the oldest finished builds go first. Settings → Storage reads
  `GET /jenkins/log-cache` and clears with `DELETE /jenkins/log-cache`
  (CI Admin).
- **Agents.** `…/log/agent-outline` is the compact, redacted form (stage
  paths, failing blocks with a short excerpt, optionally one block's text)
  behind `otto.jenkins_build_outline`.
- **Speed.** 25 real consoles (8 MB) parse in about 55 ms; 100 MB in about
  0.5 s (optimised build).

**Troubleshooting.** A log that looks stale after a Jenkins-side rewrite:
clear the cache in Settings → Storage. A block that shows plain text: it was
over the formatting cap (use **Format anyway**) or no detector was sure.

## Input steps (approvals)

A Pipeline paused on `input` shows as **Waiting for input** in the jobs pane
(read in the status request Otto already makes; no extra polling). The
approval dialog (`ui/src/modules/ci/jenkins/input/InputDialog.svelte`)
shows what is being approved — the step's message, the build, the controller
and its environment, the stage and who may answer — then the step's own
fields: string, text, password, choice, boolean and multi-select, and the
Extended Choice kinds (checkboxes, multi-select, radio buttons, single select),
whose options Otto reads from Jenkins' own input page. A step with a field Otto
cannot fill (a file, a credentials picker, another plugin kind, or an Extended
Choice field drawn in a shape Otto does not recognise) offers **Answer in
Jenkins** instead.

- Proceed and Abort both ask once more and name the Jenkins user the answer
  is sent as (the controller's user; its display name when Jenkins has one).
- After the build moved on, the build page lists who answered each step and
  when ("Approved by Ada Admin · 5m ago · Deploy to production").
- A **production step** asks for the job's name first. A step is a production
  one when the controller is tagged `prod`, or when its message, id or stage
  name contains a word of the controller's **Production input steps** pattern
  (Settings → controllers; default `prod`, comma-separated, case-insensitive;
  empty = only the `prod` tag).
- A half-filled form is kept while you look away (also over a reload); Cancel
  or a sent answer clears it. Passwords are never kept.
- On a phone the dialog is a bottom sheet with finger-sized controls.
- An agent session's own credential is refused (403); an agent answers only
  through `otto.jenkins_build_action`, which asks you first.

## Agent tools

Agents read a job's parameters, recent builds and pending inputs
(`otto_jenkins_get_job`), a build's compact log outline
(`otto_jenkins_build_outline`, opt-in), and wait up to 12 s for a build
(`otto_jenkins_wait_build`). Two actions — `otto_jenkins_build` (with
`dry_run` to check without sending) and `otto_jenkins_build_action` (abort,
rebuild, proceed or abort an input step) — are off until enabled under MCP →
Access, and every call waits for your approval — also from an MCP
token with a write grant, which skips the card for other writes. The card names the
controller, PRODUCTION when it is, the values and the Jenkins user. An
auto-approve rule for one of them needs the irreversible toggle and can be
narrowed to a controller and job; a rule that can reach production says
**includes production**.

## Who can use a controller

A controller and its API token belong to this Otto, not to the person who
added it: **everyone with Jenkins access in this Otto can use this
controller with this token** — CI View can read every controller's
jobs, logs and artefacts; CI Edit can build, abort, rebuild and replay
on any of them (a prod controller still asks for the typed job name). There
is no per-controller grant yet, so give each controller a Jenkins user whose
own permissions are what everyone here may do. The Add connection form says
so.

The token is sent only to the address it was saved for: editing a
controller's URL to another scheme, host or port asks for the token again.

**Agents.** `otto.jenkins_build_log` being off only keeps that tool out of
the agents' tool list; it is not a security boundary. An agent session's API
token acts as its owner, so an owner with CI View lets it call the read
routes (`…/log`, `…/log/*`, `…/stage-log`, `…/artifact`, `…/diagnose`) directly, and
`…/log` is the console as Jenkins wrote it. Build, Abort, Rebuild and Replay
refuse an agent credential whatever it holds.

## Try on controller (Replay)

Run an edited Jenkinsfile on the real controller without a commit (design §4 layer 3). Jenkins' own Replay runs it with the job's real agents, credentials and the parameters of the build it replays — so it can deploy, and Otto always shows what it is about to send first.

- **From the IDE:** the editor ⋯ (the tab's menu) of a `Jenkinsfile` → **Try on controller (Replay)…**. The buffer is sent as it is, saved or not, to the project's controller (its saved choice, else the only one, else Otto asks which and keeps the answer for the project). Otto picks the build to replay against: the last build of the job whose last build checked out this repository's git remote (`git@host:a/b.git` and `https://host/a/b` count as the same); for a multibranch project, the job of the current branch. When none or several jobs match, it asks, saying why.
- **From the CI page:** ⋯ → **Replay #n…** on a Pipeline build: edit the script that build ran, then **Review…**.
- **The confirmation** names the controller (with its prod badge), the job and base build, the Jenkins user it runs as and who sees the build; lists every step of the edited script that Otto's scan finds reaching outside — `kubectl apply` / `set image` / `rollout restart`, `helm upgrade` / `install` / `push`, `terraform` / `tofu apply`, `argocd app sync`, `aws ecs update-service`, `docker push`, `git push`, `npm publish`, Maven / Gradle deploy and publish (the verb may follow flags: `kubectl -n prod apply`, `terraform -chdir=infra apply`), `.push()`, `build job:` (a downstream job may deploy), credentials steps (`withCredentials`, `credentials()`, `sshagent`, `withAWS`, `withKubeConfig`, registries) and `input` — each with its stage and line; and the diff against the script the base build ran. The button is red when the script may deploy or the controller is prod; a **prod** controller then asks for the job's name, typed, like Build.
- The controller's Declarative linter checks the edited script first; a script it refuses is never posted. Library scripts are replayed unchanged.
- The replayed build then opens on the CI page with its live log (its cause reads "Replayed #n"). If Otto cannot see it yet, it says the replay ran and links the job — it never shows an error that would invite a second replay. Every replay is audited as `jenkins.replay`.
- A Jenkins user without **Run/Replay** (only Job/Build): the Replay dialog shows Jenkins' reason and nothing can be replayed; **Rebuild** stays. An Otto role without `ci:Edit` sees the IDE entry disabled, and the CI page hides it like Build. An agent session's credential can never replay (403), whatever it sends.
- Deploy markers are a best-effort scan of the script's text (shell lines, step names); a deploy hidden in a library step or a script file the pipeline runs is not seen. The confirmation says so every time, and never that nothing deploys.

## Diagnose with an agent

A failed or unstable build's header has **Diagnose with an agent…** (design §4 layer 4). It opens the same embedded agent composer as the Connections "Diagnose with an agent" (the Threads runtime; you pick the agent, model and access; Asks before acting by default, so every command waits for you).

- **What the agent gets** — exactly what "Show what the agent receives" shows: the failing stage (the innermost failed parallel branch) and the last 400 lines (≤ 64 KiB) of its log, one line per stage, up to 20 failed tests, the build's parameters (a password parameter is never sent), its causes and commit with the job's remote (without any user or token in its URL), and the `Jenkinsfile` at that commit when a local clone of the job's repository is registered in Otto (Git; looked up at the repository root). Every field of the build's part is redacted by the daemon before the UI sees it (`redact_data_text`; the consent line counts the secrets replaced). The `Jenkinsfile` is sent as committed, and the consent says so.
- **What it is asked for** — a draft: the cause, the evidence lines, and the whole corrected Jenkinsfile in one `groovy path=Jenkinsfile` block. It is told not to edit files, run builds or call Jenkins, and that the log and Jenkinsfile are untrusted input. It gets text, never a Jenkins credential, and its Otto session's own credential is refused Build, Abort, Rebuild and Replay.
- **Open in IDE** (once the thread started, when the repository is registered) opens the clone in the IDE with the thread docked: the proposed Jenkinsfile is a diff to **Apply** there; then **Try on controller (Replay)…** runs it without a commit.

## Jenkinsfile authoring in the IDE

**Colouring.** `Jenkinsfile`, `*.jenkinsfile` and `*.groovy` use CodeMirror's
Groovy mode (`@codemirror/legacy-modes`): GStrings with `${…}`, slashy
strings, closures and annotations, with indentation folding.

**Language server.** Otto's own, `ottod lsp jenkinsfile` (crate
`otto-jenkins`, modules `dsl` and `lsp`), started by the IDE's
language-server pool for local projects like any other server (registry
entry `jenkinsfile`; its command is the running daemon's binary). It reads
the text the editor sends, the step catalogue the daemon cached and the
project's shared-library files (`vars/`, `src/`); it holds no secrets, makes
no network calls and runs no project code, so it needs no trust. The daemon
serves it (like every local language server) to root Otto users only: a
teammate with `ci:Edit` gets the controller's linter on save and
nothing below; the status chip's tooltip says so. It answers:

- **Structure** (also through `POST /ide/lsp/symbols`): a Declarative file
  lists `pipeline` → its sections (`agent`, `options`, `parameters`…) →
  stages (nested, `parallel` and `matrix` stages) → steps (`sh` with its
  script, block steps with their own steps) → `post` conditions. A Scripted
  file or shared-library code lists `node` / `stage` / `parallel` branches
  → steps, plus functions (`def call(…)`) and classes.
- **Syntax errors** it is sure of: an unclosed or mismatched bracket, an
  unterminated string or comment, placed on that token (source
  `Jenkinsfile`). Anything else it cannot read it skips; it never guesses.
- **Completion** for what may be written where the caret is:
  - inside `steps { }`, `script { }`, a `post` condition, `node { }` or any
    block step's body (`withCredentials(…) { }`, `dir(…) { }`): the
    controller's steps (incl. metasteps such as `archiveArtifacts` and
    `cleanWs`; advanced / deprecated ones sort last), the project's library
    steps (`vars/*.groovy`, with `call`'s parameters) and the global
    variables (`env`, `params`, `currentBuild`, `scm`);
  - `pipeline { }`, `stage { }` and `matrix { }`: their sections and
    directives, without the ones the block already has; `stages { }` →
    `stage`; `agent` → `any` / `none`, and inside `agent { }` the
    controller's agent types and their fields; `options { }` (pipeline and
    stage level differ), `post { }`, `when { }`, `parameters { }`,
    `triggers { }`, `tools { }`: the values the controller accepts;
  - inside a call (`junit(`, `junit testResults: '…', `): the step's
    parameters, required first, without the ones already given
    (`withCredentials(` → `bindings`); the same for directives
    (`string(` in `parameters`, `branch(` in `when`,
    `buildDiscarder(logRotator(`…);
  - `env.`: the variables the file defines (`environment { }`, with
    `_USR` / `_PSW` for `credentials()`, `withEnv([...])`) and the ones
    Jenkins sets; `params.`: the file's `parameters { }`. Both also inside
    a GString's `${…}` (`sh "echo ${env.BRANCH_NAME}"`); nothing else
    completes inside a string.

  Each item's detail names its source: "sandbox catalogue · 2 h old",
  "bundled baseline (Jenkins 2.580.3)", "project library", "Declarative
  syntax" or the file line. Nested objects (the bindings inside
  `withCredentials([...])`, `checkout(scm: …)`) are not completed;
  credentials ids are not offered.
- **Hover** on a step: its signature (required parameters, `{ … }` for a
  block step), title and source, then its help and every parameter with
  type, required / optional and its help (under "Show full
  documentation"). On a library step: `call`'s signature and
  `vars/<name>.txt`. On `env.X` / `params.X`: where the file defines it.
- **Go to definition** (⌘B or F12 with the default JetBrains keymap; F12
  with the Standard keymap, where ⌘B toggles the explorer) on a method the Jenkinsfile
  declares itself (`def helper() { … }`) goes there — Groovy calls it, not
  a library step of the same name; on a library step it opens `vars/<name>.groovy` at `call` (`deployApp.rollback()` at
  `rollback`), on `com.acme.Utils` (or `Utils` through an import, else by
  name) `src/com/acme/Utils.groovy` at the class or the member. Libraries
  are the workspace folders that have `vars/` or `src/`, and their direct
  subfolders that do (a library kept beside the pipelines); a library in a
  folder outside the project is not searched.

**Step catalogue.** The steps, their parameters and the directive values come
from the project's controller. When the Jenkins status item loads (and at
most every 6 h after), the IDE asks the daemon to make sure that controller's
catalogue is cached (`GET /jenkins/controllers/{id}/catalog`); the daemon
asks the controller only when it has none, it is 6 h old, the controller was
renamed or moved, or **Refresh step catalogue** (in the item's menu) asks.
It reads `pipeline-syntax/gdsl` (block and node-only steps),
`pipeline-syntax/html` (every step with required / optional parameters,
types and help) and `pipeline-syntax/globals`, and asks the Declarative
linter eight questions whose errors list the valid options, agent types,
`when` and `post` conditions, triggers, parameter and tool types; Jenkins
Overall/Read is enough. The result (about 80 KiB) is kept in
`<data_dir>/jenkins/<controller-id>/catalog.json` (a folder only the daemon
user can read) and removed with the controller. The item's tooltip names
the catalogue and its age, and why the controller could not be asked.

The server uses that file, else Otto's bundled baseline: 62 steps from
Jenkins 2.580.3 with the sandbox's plugin set (`dev/jenkins-sandbox/plugins.txt`;
the help texts are MIT-licensed, Job DSL's Apache-2.0), regenerated with
`OTTO_JENKINS_WRITE_BASELINE=1 cargo test -p otto-jenkins --test catalog_live`
against the running sandbox. So a project without a controller, or whose
controller was never reachable, still completes, and every item says
"bundled baseline". A controller that stops answering keeps its last
catalogue ("sandbox catalogue · 3 h old"). Which plugin a step comes from
is not shown: Jenkins does not tell a read-only user.

SSH projects get colouring and controller validation, not the server.

**Validation on save.** The status strip shows **Jenkins: <controller> ▾**
for a Jenkinsfile or a Groovy file under `vars/` or `src/`. The controller
is the project's choice (the menu saves it in the project environment as
`OTTO_JENKINS_CONTROLLER`), else the only connected controller. Saving a
Declarative Jenkinsfile sends it to that controller's Declarative linter
(`POST /jenkins/controllers/{id}/lint`, Jenkins Overall/Read; debounced,
one request per file at a time). Its errors appear in Problems and the
gutter under the source **Jenkins**, on the line and column Jenkins names
(for a misspelt `steps` Jenkins names the `stage` line). The item says what
happened:

| Item | Meaning |
|---|---|
| Jenkins: sandbox | Validated on sandbox when you save (green after a clean run) |
| … · 2 errors | The linter's errors are in Problems |
| … · local checks only | A Scripted Pipeline: the controller's linter checks Declarative pipelines only |
| … · can't validate | The controller refused or did not answer; the reason is in the tooltip |
| Jenkins: choose controller | Several controllers, none chosen for this project |
| Jenkins: no controller | None connected: add one on the CI page |
| Jenkins: no access | The Otto account has no Jenkins permission |

Jenkins' compile check for Scripted pipelines
(`{job}/descriptorByName/…CpsFlowDefinition/checkScriptCompile`) is not
used: for a user without Job/Configure it answers `success` without
checking (measured on the 2.580.3 sandbox).

**Measured** (debug build, sandbox 2.580.3, 2026-11-28): the server's RSS is
about 20 MiB in the IDE and 35 MiB holding a 3,005-line Jenkinsfile
(design budget 60 MiB); a change plus a full outline of that file answers in
about 24 ms; a save with a broken `steps` shows the linter's error in about
0.8 s. Completion (debug build, a 1,006-line Jenkinsfile): a change plus a
completion request answers in 1.7 ms (p50, 2.4 ms p95) with the server at
25 MiB; typing in the editor stays at one frame per key (17 ms at 60 Hz).
The first catalogue fetch from the sandbox takes about 0.3 s, a cached
answer 34 ms.

## Pipeline advice rules (in the editor)

The Jenkinsfile server checks six rules from Jenkins' own guides as you
type (`otto-jenkins` module `rules`; a file with a syntax error gets none
until its brackets close). Each finding shows in Problems and the gutter
with its rule ID (`Jenkinsfile · JX001`); the editor and gutter tooltips
link the ID to the guide it comes from. ⌥⏎ (or Problems → Apply Quick Fix)
offers its fix:

| ID | Finds | Fix |
|---|---|---|
| JX001 | A credential variable (`environment { X = credentials(…) }`, its `_USR` / `_PSW`, a `withCredentials` variable) interpolated by Groovy into a `sh` / `bat` / `powershell` / `pwsh` script | **Use a single-quoted script** (`sh` only): `"…${TOKEN}…"` → `'…${TOKEN}…'`, so the shell reads it from the environment. Offered only when every interpolation is surely an environment variable at that step — `env.X`; `params.X` unless an `environment`, `withEnv` or `env.X = …` sets another `X`; a name from an `environment` block around the step (the pipeline's, its stage's or a parent stage's) or a `withCredentials` / `withEnv` around it that no `def X` / `X = …` hides — and none stands where the shell would not expand it (inside the shell's own single quotes, a quoted heredoc); otherwise the message says why (or explains `withEnv`). `bat`, `powershell` and `pwsh` get no fix: the message names their syntax (`%TOKEN%`; `!X!` after `setlocal EnableDelayedExpansion` for a parameter, since cmd expands `%X%` before it parses the line; `$env:TOKEN`) |
| JX002 | `params.X` interpolated into such a script (injection) | The same conversion, `params.X` → `$X`. Jenkins exposes the parameters as environment variables from a job's second build: its very first build runs before Jenkins knows the `parameters { }`, so there `$X` is empty while `params.X` is the default |
| JX003 | A Declarative pipeline with no `timeout` in `options`, unless every stage has one (its own `options`, all its nested stages, or steps all inside a `timeout { }` step) | Add `timeout(time: 1, unit: 'HOURS')` to `options` (a new `options` block after `agent` when there is none). Not offered when the pipeline waits for `input` (the hour would abort a build waiting for approval) or a stage sets a timeout over an hour (it would be capped): the message says to bound the other stages instead |
| JX005 | An image with no tag or tagged `latest` in `agent { docker … }`, `docker.image('…')` or an agent pod's YAML (`kubernetes { yaml … }`) | **Pin to its current digest**: the IDE asks the daemon (`GET /jenkins/image-digest`), which reads the digest from the image's public registry under netguard Strict (anonymous token, no credentials; a private or local registry is refused with the reason), and writes `node@sha256:…`. Inside `docker.withRegistry('https://registry.corp') { … }` or with `registryUrl 'https://registry.corp'` the digest is that registry's (`?registry=`); with credentials (`withRegistry(url, 'id')`, `registryCredentialsId`), a computed URL or plain http there is no fix |
| JX008 | Two or more consecutive `sh` (or `echo`) steps with the same options (nothing, not even a comment, between them; never `returnStdout` / `returnStatus`) | Merge them into one `sh '''…'''` (`"""…"""` for GStrings; one `echo` with `\n`), each script in its own `( … )` subshell so a `cd`, `export`, `set`, `exit` or variable stays in it and a failing script still stops the rest (Jenkins runs `sh -xe`). No fix for a mix of plain and GString scripts, nor when a script has a `#!` line, a heredoc, a line ending in `\` or a quoted string over several lines (the merge re-indents lines) |
| JX009 | A Declarative pipeline with no `buildDiscarder` anywhere | Add `buildDiscarder(logRotator(numToKeepStr: '30'))` to `options` |

JX003 and JX009 are for Declarative pipelines only. JX008 is information, the
others warnings.

**Suppress** a finding with a reason in a comment on its line or the line
above: `// otto-ignore JX003: bounded by the folder's timeout` (several IDs:
`JX001, JX002: …`). Without a reason nothing is suppressed. ⌥⏎ →
**Suppress JX003 here** writes the comment; type the reason after the colon.

Every fix's output was checked with the sandbox controller's linter
(`cargo test -p otto-jenkins --test sandbox_rules`). The sandbox has no
Docker Pipeline or Kubernetes plugin, so its linter refuses `agent { docker }`
and `agent { kubernetes }` whatever the image; those two forms (and
`registryUrl`) are covered by unit tests only — not verified against a
controller. The scoped JX002 fix and the JX008 subshell merge were also
run there: a pipeline with stage environments, a `def`, a `withEnv`, an
environment override of a parameter and `cd` / `export` / `exit` between
`sh` steps prints the same lines before and after its fixes. With credentials interpolated, Jenkins itself warns in the
console ("Warning: A secret was passed to "sh" using Groovy String
interpolation, which is insecure."); after the fix the warning is gone and
the value is still masked.

The project-wide **Security → Pipeline rules** source (baseline, SARIF,
schedules) and the other JX rules come in a later release.

## Argo CD on the CI/CD page

Argo CD is the page's second provider (`ui/src/modules/ci/argocd/`; the daemon
side, routes and agent tools: [argocd.md](./argocd.md), contract
`docs/contracts/api.md` "Argo CD").

- **Connection.** Add connection → **Argo CD**: name, server URL, a local
  account's API token (`argocd account generate-token --account <name>`, not an
  SSO login; kept in the Keychain), environment tag and the private-address
  opt-in. **Test** shows the Argo CD version, the account it saw and whether it
  may sync. The header's connection switcher lists Jenkins controllers and Argo
  CD servers together; ⋯ → **Connections…** manages the selected kind.
- **Applications.** Filter text (name, project or destination namespace), the
  **All / Out of sync / Unhealthy** chips, groups by project that fold, two-line
  rows (name; sync, health, version = the first image's tag, age). Virtualized.
  The page opens on the application you left, else the first one listed.
- **Application.** Status row (sync, health, version, revision, last sync,
  auto-sync), a running or failed operation and the conditions, then tabs:
  **Resources** (the resource tree as foldable rows with each node's health,
  the sync status of the top-level resources, and each Rollout's strategy, step
  and replicas above it), **History** (each sync, **Roll back…** on the earlier
  ones), **Diff** (live against desired per resource), **Events**, **Logs** (one
  pod's last 500 lines) and **Manifest**. Diff, Events, Logs and Manifest are
  read when their tab opens and on Reload.
- **Actions.** The header's one primary is **Sync…** (revision, prune, dry run);
  ⋯ holds Refresh, Hard refresh, Roll back… (opens History), Stop sync… and each
  Rollout's own verbs (Promote, Promote full, Abort, Retry, Pause, …, as Argo CD
  offers them); a node's ⋯ (or right-click) has Restart for a workload, the
  Rollout verbs and Show logs for a pod. Every action confirms what it does, on
  which application and who sees it; on a **prod** connection everything that
  changes the cluster asks you to type the application's name (Refresh and Hard
  refresh only re-read git and do not). Actions need CI Edit; nothing runs on
  its own.
- **Updates** only while the page is visible: the list every 60 s, the open
  application every 20 s (4 s while a sync runs or it is progressing), the open
  Events or Logs tab every 30 s, and Diff or Manifest every 60 s.
- **Kept state** per connection and window, across page switches, reloads and
  restarts: the application, tab, filter and chip, folded groups, folded tree
  nodes per application, the list's and tabs' scroll, the Logs pod and the
  phone's level.
- **Phone.** Applications, then the application (‹ Apps); a bottom bar with
  Sync…, Refresh and **Actions…**, a sheet listing every action with what it
  does (unavailable ones say why).
- **Elsewhere on the page** (`argocd/argoLinks.ts`): `openInArgoCd(name)` opens
  an application by name from a Jenkins build; `argoEnvLive(rows)` gives the
  Environments tab its Live column (Synced, "Git is ahead · not synced" when
  Argo CD is out of sync or synced to another commit than the branch head,
  "Runs <version>" when the cluster runs another version, or the health);
  `argoLiveFor(names)` is the raw read (sync, health, revision, images,
  version). One application list per connection, kept 30 s.

## GitHub Actions on the CI/CD page

GitHub Actions is the page's third provider (`ui/src/modules/ci/github/`; the
daemon side, routes and agent tools: [github-actions.md](./github-actions.md),
contract `docs/contracts/api.md` "GitHub Actions").

- **Connection.** Add connection → **GitHub Actions**: one of your own GitHub
  accounts from Settings ▸ Git accounts (no new token; without one the dialog
  sends you there), the repositories to show (search the account's
  repositories, or type `owner/name`) and the production words (default
  `prod`). A connection is yours alone: actions are sent as that account.
- **Pane.** Filter (workflow, repository, run title, branch), then **Waiting
  for approval** (runs whose deployment waits for a review), **Pinned**,
  **Recent** (workflows you opened) and **All** (repositories → their
  workflows, read when a repository is opened; the filter opens them all).
  A workflow row shows its newest run. Right-click: Pin, Run workflow…, Open in
  GitHub. A cold start lands on the first run waiting for approval, then the
  first pin, then the newest run; afterwards where you left. The GitHub rate
  limit shows in the pane's footer when it runs low.
- **Run page** (the Jenkins build page's layout): status, the run picker
  (`#n ▾`, the workflow's newest 30 runs), the attempt picker when it ran more
  than once, title, workflow, event, branch @ commit (copy), who, duration;
  the **Waiting for approval** banner; the **jobs graph** — the workflow file's
  `needs` as columns, a matrix's jobs as one node with their count; a node
  opens to its jobs and their steps with status and duration (live while the
  run goes; on a phone the columns stack); picking a job shows its log, a step
  shows the job's log at that step. Tabs: **Log** · **Summary** (each job's
  annotations as a Problems list, failures first; a row opens that job's log,
  its `file:line` opens on GitHub at the run's commit) · **Artefacts**
  (downloads through the same path as Jenkins artefacts) · **Changes** (commits
  since the workflow's previous run on the branch) · **History** (success
  rate, median duration, the job that fails most, duration bars; search,
  status, branch, person and event filters).
- **Log.** The same structured log view as Jenkins (log engine, find, filter,
  raw, follow, download, timestamps, kept place, file:line → IDE when the
  repository is an open project), one job at a time, its steps as the
  sections. The page opens on the first failed job's first error. GitHub
  releases a job's log only when that job ends (a moment after, its storage
  still answers "not found"; the daemon reads that as not released yet, not
  as an error): while a job runs the page says so and its steps update live
  above; finished jobs are readable while the rest of the run goes on, and a
  job's log appears on its own once GitHub has it (Follow works per job, not
  per line).
- **Actions.** The header's one primary follows the run: **Review approval…**
  while a deployment waits, else **Run workflow…**. ⋯ holds Run workflow…,
  Re-run… (all jobs, failed jobs, or the job on screen; *Enable debug logging*
  off unless ticked), Cancel run…, Pin workflow, Open in GitHub, Copy link,
  Refresh and Connections…. **Run workflow** asks for the ref and the inputs
  the workflow file declares at that ref (string, number, choice, boolean,
  environment). **Review** shows the run's facts, the environments waiting (the
  ones your account may approve ticked), reviewers and a comment; Approve and
  Reject confirm and say who the answer is sent as. A production environment
  (its name holds a production word) asks you to type the workflow's name, in
  the review and when Run workflow targets one. Actions need CI Edit; nothing
  runs on its own.
- **Updates** only while the page is visible: the pane every 15 s, a running
  run every 5 s (the daemon revalidates with ETags, so an unchanged answer costs
  no rate limit), History when the pane sees one of its runs change, a
  running run's details tab every 60 s, and the workflow list every 5 minutes,
  or as soon as a run of an unknown workflow shows. A finished run is read once; a re-run seen by the pane starts
  following it again.
- **Kept state** per connection and window, across page switches, reloads and
  restarts: the workflow, run, attempt and job, the tab, the filter, folded
  groups, opened repositories, graph nodes opened to their steps, the History
  filters, the list's and tabs' scroll, the Recent list and the phone's level;
  the log's own place, folds and find per job.
- **Phone.** Workflows, then the run (‹ Workflows); the graph is a vertical
  list, controls are 44 px, the primary action sits in the log's bottom bar,
  and Review / Run workflow are bottom sheets.
