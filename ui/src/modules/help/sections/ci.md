---
id: ci
title: CI/CD
group: Infrastructure
route: ci
summary: Follow Jenkins builds, Argo CD deployments and GitHub Actions runs.
---

## What it's for

Open **CI/CD** in the sidebar, under **Infrastructure**. Choose a connection in the toolbar
to see its console. If your saved connection is unavailable, select
**Choose connection**. The connection determines what you see.

- **Jenkins** shows jobs, builds, stage graphs, tests and logs.
- **Argo CD** shows applications, their health and sync status.
- **GitHub Actions** shows workflow runs, jobs and logs.

In the [IDE](#/walkthroughs/ide), Jenkinsfiles get syntax highlighting, an outline,
completion and hover from the controller's own step catalog, the
controller's linter on save, and six advice rules with quick fixes. **Try on
controller (Replay)** runs an edited Jenkinsfile on the controller without a
commit.

## Getting started

1. With CI Admin access, choose **Add connection**. If a console is already
   open, find **Add connection…** in the connection switcher.
2. Choose **Jenkins**, **Argo CD** or **GitHub Actions**. The remaining steps
   below apply to Jenkins.
3. Enter a name, the
   URL, the Jenkins username and an API token (in Jenkins: your name →
   Security → API Token). The token is kept in the macOS Keychain.
4. Pick an environment: `dev`, `staging` or `prod` (prod gets the red
   treatment and typed confirmations). For a controller on `localhost` or
   your network, turn on **Allow a private or local address**; a controller on
   another machine needs `https`.
   If the server is behind Cloudflare Access, choose a **Sign-in** or add one
   there. See [Settings](#/walkthroughs/settings).
5. **Save & test** shows the Jenkins version, the user and what it may do:
   read, build, replay.
6. Jenkins remembers the build you were viewing. To open the latest failed or running build on reload, turn on **Open on the latest failed or running build** in the jobs pane menu.

## Edit a saved connection

Choose **Edit connection…** in the connection switcher. On a phone or when a saved selection is unavailable, use **More actions → Edit connection…**. Filter by name, provider or environment. You can edit a different entry without leaving the current console.

CI Admin lets you edit Jenkins and Argo CD connections. CI Edit lets you edit your own GitHub Actions connections. If a GitHub account was removed, choose an available replacement before saving.

## Jenkins builds and jobs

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
- You pick the agent, model and access (**Asks before acting** by default). The agent
  gets no Jenkins credential. **Open in IDE** shows its proposed Jenkinsfile
  as a diff to apply.

**Jenkinsfiles in the IDE**
- Syntax highlighting and the **Structure** outline (Declarative and Scripted).
- Completion of steps, their parameters, directives, `env.` and `params.`
  from the controller's step catalog (Otto's bundled baseline when no
  controller can be asked); hover shows a step's signature and help.
- Go to definition (F12; ⌘B with the JetBrains keymap) into a shared
  library's `vars/` and `src/`.
- **Jenkins: ‹controller› ▾** in the status strip picks the controller for the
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
  [MCP](#/walkthroughs/mcp) → **Tools**.
- No agent tool builds, aborts or replays.

## Keyboard shortcuts

| Keys | Action |
| --- | --- |
| `⌘F` | Focus **Find in log** from a Jenkins build log. |
| `Enter` / `⇧Enter` | Move to the next or previous match in **Find in log**. |
| `Esc` | Clear the search text in **Find in log**. |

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

- [Containers](#/walkthroughs/containers)
- [IDE](#/walkthroughs/ide)
- [MCP](#/walkthroughs/mcp)
- [Kubernetes](#/walkthroughs/kubernetes)
- [Threads](#/walkthroughs/threads)
