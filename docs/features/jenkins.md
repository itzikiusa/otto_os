# Jenkins

Design: `jenkins-devops.md` (§4 layer 1 for this page's authoring section).
Controllers and the console are described in `docs/contracts/api.md`
"Jenkins console".

## The Jenkins page

Sidebar → Infrastructure → **Jenkins** (feature `jenkins`). With no
controller the page offers **Add controller** (Admin). With one it opens on
the controller's **most recent failed or running build** (else the job you
had open, else the newest build).

- **Header.** The controller picker (several controllers), its environment
  badge (prod has the red line under the header), and one primary action,
  **Build** (**Build…** when the job has parameters). ⋯ holds Abort (a running
  build), Rebuild (Pipeline jobs), Scan repository now (a branch of a
  multibranch project; also on the multibranch row's menu), Open in Jenkins,
  Copy link and Controllers….
- **Jobs pane.** Folders, multibranch projects and their branches as a tree
  (three levels at once, deeper levels on expand), each job with its last
  build's status word, a filter that keeps a match's parents, and the strip
  **Queue n · Agents x/y online**. The strip opens a popover with what waits
  and why ("Waiting for next available executor on ‘linux’") and every agent
  with its executors, labels and offline reason.
- **Build page.** Status, a build picker (the newest 30), duration (and the
  estimate while running), causes ("Rebuilt #4"), branch and commit, the
  parameters (a password shows as "set"). Below: the stage graph (Pipeline
  Graph View; Stage View's flat list as a fallback; a one-line notice with
  neither), then **Log · Tests · Artefacts · Changes**. The log is the
  **whole log** or **this stage** (needs Graph View); a failed build lands on
  its failing stage — the failing parallel branch, not its parent — and the
  log follows its end while you are at the bottom.
- **Build, Abort, Rebuild** always confirm (Build lists the values it sends;
  on a **prod** controller you type the job's full name). They are shown only
  when your Otto account has Jenkins Edit **and** the controller's Jenkins
  user may build the job (Jenkins draws its Build link for it). Rebuild is
  Jenkins' own (`replay/rebuild`): the same script and parameters, passwords
  included. The API refuses all three for an agent session's credential.
- **Load.** One log poller per build in a window, every 1 s while the page
  is visible and 5 s while hidden, stopping when Jenkins says the log is
  complete; the pane keeps the last 2,000 lines (plus what is on screen) and
  says how many earlier lines it let go, with **Open the full log in
  Jenkins**. A running build's header and stages are re-read every 3 s (5 s
  hidden); the strip every 15 s while visible.
- **Phone and tablet.** The job list is the page on a phone; a job pushes its
  build with "‹ Jobs". The stage graph scrolls sideways.

Live check: `ui/e2e/desktop-jenkins-console.spec.ts` against the sandbox
(`dev/jenkins-sandbox`), which it skips without.

## Jenkinsfile authoring in the IDE

**Colouring.** `Jenkinsfile`, `*.jenkinsfile` and `*.groovy` use CodeMirror's
Groovy mode (`@codemirror/legacy-modes`): GStrings with `${…}`, slashy
strings, closures and annotations, with indentation folding.

**Language server.** Otto's own, `ottod lsp jenkinsfile` (crate
`otto-jenkins`, modules `dsl` and `lsp`), started by the IDE's
language-server pool for local projects like any other server (registry
entry `jenkinsfile`; its command is the running daemon's binary). It reads
only the text the editor sends: no secrets, no network, no project code, so
it needs no trust. It answers:

- **Structure** (also through `POST /ide/lsp/symbols`): a Declarative file
  lists `pipeline` → its sections (`agent`, `options`, `parameters`…) →
  stages (nested, `parallel` and `matrix` stages) → steps (`sh` with its
  script, block steps with their own steps) → `post` conditions. A Scripted
  file or shared-library code lists `node` / `stage` / `parallel` branches
  → steps, plus functions (`def call(…)`) and classes.
- **Syntax errors** it is sure of: an unclosed or mismatched bracket, an
  unterminated string or comment, placed on that token (source
  `Jenkinsfile`). Anything else it cannot read it skips; it never guesses.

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
| Jenkins: no controller | None connected: add one on the Jenkins page |
| Jenkins: no access | The Otto account has no Jenkins permission |

Jenkins' compile check for Scripted pipelines
(`{job}/descriptorByName/…CpsFlowDefinition/checkScriptCompile`) is not
used: for a user without Job/Configure it answers `success` without
checking (measured on the 2.580.3 sandbox).

**Measured** (debug build, sandbox 2.580.3, 2026-11-28): the server's RSS is
about 20 MiB in the IDE and 35 MiB holding a 3,005-line Jenkinsfile
(design budget 60 MiB); a change plus a full outline of that file answers in
about 24 ms; a save with a broken `steps` shows the linter's error in about
0.8 s.

## Pipeline advice rules (in the editor)

The Jenkinsfile server checks six rules from Jenkins' own guides as you
type (`otto-jenkins` module `rules`; a file with a syntax error gets none
until its brackets close). Each finding shows in Problems and the gutter
with its rule ID (`Jenkinsfile · JX001`); the editor and gutter tooltips
link the ID to the guide it comes from. ⌥⏎ (or Problems → Apply Quick Fix)
offers its fix:

| ID | Finds | Fix |
|---|---|---|
| JX001 | A credential variable (`environment { X = credentials(…) }`, its `_USR` / `_PSW`, a `withCredentials` variable) interpolated by Groovy into a `sh` / `bat` / `powershell` / `pwsh` script | **Use a single-quoted script**: `"…${TOKEN}…"` → `'…${TOKEN}…'`, so the shell reads it from the environment. Offered only when every interpolation is an environment variable (`env.X`, `params.X`, an `environment` / `withCredentials` / `withEnv` name); otherwise the message explains `withEnv` |
| JX002 | `params.X` interpolated into such a script (injection) | The same conversion, `params.X` → `$X` |
| JX003 | A Declarative pipeline with no `timeout` in `options`, unless every stage has one (its own `options`, all its nested stages, or steps all inside a `timeout { }` step) | Add `timeout(time: 1, unit: 'HOURS')` to `options` (a new `options` block after `agent` when there is none) |
| JX005 | An image with no tag or tagged `latest` in `agent { docker … }`, `docker.image('…')` or an agent pod's YAML (`kubernetes { yaml … }`) | **Pin to its current digest**: the IDE asks the daemon (`GET /jenkins/image-digest`), which reads the digest from the image's public registry under netguard Strict (anonymous token, no credentials; a private or local registry is refused with the reason), and writes `node@sha256:…` |
| JX008 | Two or more consecutive `sh` (or `echo`) steps with the same options (nothing, not even a comment, between them; never `returnStdout` / `returnStatus`) | Merge them into one `sh '''…'''` (`"""…"""` for GStrings; one `echo` with `\n`); a mix of plain and GString scripts gets the finding without a fix |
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
and `agent { kubernetes }` whatever the image; those two forms are covered
by unit tests. With credentials interpolated, Jenkins itself warns in the
console ("Warning: A secret was passed to "sh" using Groovy String
interpolation, which is insecure."); after the fix the warning is gone and
the value is still masked.

The project-wide **Security → Pipeline rules** source (baseline, SARIF,
schedules) and the other JX rules come in a later release.
