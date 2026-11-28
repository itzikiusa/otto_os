# Jenkins

Design: `jenkins-devops.md` (§4 layer 1 for this page's authoring section).
Controllers and the console are described in `docs/contracts/api.md`
"Jenkins console".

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
