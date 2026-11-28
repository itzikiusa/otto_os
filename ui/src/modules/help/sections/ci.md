---
id: ci
title: CI (Jenkins)
group: Infrastructure
route: ci
summary: Follow Jenkins builds — jobs, stage graph, live log, tests and artefacts — start, abort, rebuild and replay them, and write Jenkinsfiles with completion, lint and advice.
---

## What it's for

The CI page shows your CI connections' jobs and builds — today the provider
is Jenkins, so a connection is a Jenkins controller: the job
tree, the queue and agents, and for a build its stage graph, live log, test
results, artefacts and changes. You can start, abort, rebuild and replay
builds, each confirmed first.

In the [IDE](#/walkthroughs/ide), Jenkinsfiles get colouring, an outline,
completion and hover from the controller's own step catalogue, the
controller's linter on save, and six advice rules with quick fixes. **Try on
controller (Replay)** runs an edited Jenkinsfile on the controller without a
commit.

## Getting started

1. Open **CI** in the sidebar (Infrastructure group).
2. Choose **Add connection** (needs CI Admin in Otto). The provider is
   Jenkins. Enter a name, the
   URL, the Jenkins username and an API token (in Jenkins: your name →
   Security → API Token). The token is kept in the macOS Keychain.
3. Pick an environment: `dev`, `staging` or `prod` (prod gets the red
   treatment and typed confirmations). For a controller on `localhost` or
   your network, turn on **Allow a private or local address**; a controller on
   another machine needs `https`.
4. **Save & test** shows the Jenkins version, the user and what it may do:
   read, build, replay.
5. The page opens on the controller's most recent failed or running build.

## Everything it can do

**Jobs and builds**
- The jobs pane: folders, multibranch projects and their branches as a tree,
  each job with its last build's status, and a filter that keeps a match's
  parents.
- **Queue · Agents** at the foot of the pane: what waits and why, and every
  agent with its executors, labels and offline reason.
- The build page: status, a picker for the newest 30 builds, duration,
  causes, branch and commit, and the parameters (a password shows as "set").
- The stage graph: parallel branches in their stage's column, the running
  stage marked, a failed one in red. Click a stage to read its log.
- **Log · Tests · Artefacts · Changes**. The log is the whole log or one
  stage, and follows the end while you are at the bottom. A failed build
  opens on the branch that failed. A long log opens at its end.

**Build, Abort, Rebuild**
- **Build** (**Build…** for a job with parameters) lists the values it sends
  before it sends them. **Abort** and **Rebuild** are in ⋯.
- On a prod controller you type the job's full name to confirm.
- They show only when your Otto role has CI Edit and the controller's
  Jenkins user may build the job.

**Replay**
- **Replay #n…** in ⋯ edits the script a build ran and replays it. From a
  Jenkinsfile in the IDE: editor ⋯ → **Try on controller (Replay)…** sends
  the buffer, saved or not.
- The controller's linter checks the script first. The confirmation shows the
  controller, the job and build, the Jenkins user it runs as, the diff
  against the script that build ran, and every line that may deploy or use
  credentials (`kubectl apply`, `helm upgrade`, `docker push`,
  `withCredentials`, …).
- The new build opens with its live log.

**Diagnose with an agent**
- A failed build's **Diagnose with an agent…** starts an agent thread with the
  failing stage's last log lines, the stages, failed tests, parameters and
  the Jenkinsfile at that commit, redacted first. **Show what the agent
  receives** shows exactly that.
- You pick the agent, model and access (Supervised by default). The agent
  gets no Jenkins credential. **Open in IDE** shows its proposed Jenkinsfile
  as a diff to apply.

**Jenkinsfiles in the IDE**
- Colouring and the **Structure** outline (Declarative and Scripted).
- Completion of steps, their parameters, directives, `env.` and `params.`
  from the controller's step catalogue (Otto's bundled baseline when no
  controller can be asked); hover shows a step's signature and help.
- Go to definition (F12; ⌘B with the JetBrains keymap) into a shared
  library's `vars/` and `src/`.
- **Jenkins: <controller> ▾** in the status strip picks the controller for the
  project. Saving a Declarative Jenkinsfile runs its linter; errors land in
  Problems.
- Advice rules, with ⌥⏎ fixes: JX001 / JX002 (a credential or parameter
  interpolated into a shell script), JX003 (no timeout), JX005 (an image
  with no tag or `latest`), JX008 (consecutive `sh` steps), JX009 (no
  build discarder). Suppress one with `// otto-ignore JX003: <reason>`.

**Agents (Otto MCP tools)**
- Read-only: `jenkins_list_controllers`, `jenkins_list_jobs`,
  `jenkins_get_build`, `jenkins_lint` and `jenkins_steps`.
- `jenkins_build_log` is off until you enable it in
  [MCP Control Plane](#/walkthroughs/mcp) → Otto server.
- No agent tool builds, aborts or replays.

## Tips and limits

- **Controllers are shared.** Everyone with Jenkins access in this Otto uses
  every controller with its token: View can read, Edit can build. Give each
  controller a Jenkins user whose permissions suit everyone.
- **Two layers of access.** Otto's `jenkins` grant sets what you may ask
  for; the Jenkins user's permissions set what Jenkins does. A user without
  Run/Replay sees Replay disabled with Jenkins' reason.
- Changing a controller's address asks for the token again.
- No SSH tunnel to a controller yet.
- SSH projects get Jenkinsfile colouring and the controller check, not the
  completion server.
- Every build, abort, rebuild and replay is written to the audit log.

## Related

- [IDE](#/walkthroughs/ide)
- [MCP Control Plane](#/walkthroughs/mcp)
- [Kubernetes](#/walkthroughs/kubernetes)
- [Threads](#/walkthroughs/threads)
