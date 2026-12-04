# Thread Flows

Thread Flows run a preset sequence of planning, implementation and review
inside Threads. The daemon persists the run and its board, and opens worker
threads for the agent turns. Use the Flow Monitor to follow the work, answer
clarifications and inspect the evidence.

## Start a flow

1. Open **Threads → New Thread** in a project workspace. Choose a repository
   folder inside that workspace. Install and sign in to an enabled structured
   agent CLI for the providers you want to use.
2. Pick a preset under **Flows**, open **All presets & shortcuts…**, or type
   a shortcut such as `/feat Add an audit column` in the composer.
3. Describe the work and its acceptance criteria. The quick settings let you
   add skills and evidence links and adjust parallelism, worktree count,
   review rounds and question delegation. Send the prompt or choose
   **Launch flow**.

You need workspace Editor access and Agents Edit to start or control a run.
Workspace Viewer and Agents View grant access to its progress and evidence.
For regular non-root accounts, use a project workspace. The REST API can also
attach a run to a Threads runtime thread owned by the caller in that workspace.
[Threads setup](./threads.md) · [Structured agent runtime](./threads-structured-runtime.md)

## Built-in presets

| Preset | Shortcut | What it runs |
|---|---|---|
| Feature Implementation | `/feat` | Plan and challenge the design, create scoped tasks, implement and review them, then run the build gate and verified fix rounds. |
| Performance Optimization | `/perf` | Capture a baseline, implement and review changes, and report comparable before-and-after measurements when available. |
| Read-only PR Review | `/review` | Establish review scope, run checks in a disposable Git checkout, and verify findings across review lenses. |
| Test Coverage | `/tests` | Find coverage gaps, implement tests, run the gate, and review assertions and reliability. |
| Bug Hunt & Fix | `/bugfix` | Investigate and review the diagnosis, implement a fix with regression coverage, and validate it. |
| Refactor & Migration | `/refactor` | Plan the change, split work by ownership, and check behavior through build, review and fix rounds. |
| Security Audit | `/security` | Review source and configuration defensively, verify findings, apply scoped hardening and review the result. |
| Review & Fix Loop | `/fixloop` | Run the build gate, verify findings, fix them by file ownership and review each delta. |
| Architecture Docs | `/docs` | Inspect source and contracts, draft documentation by slice and review it against the implementation. |
| Release Readiness | `/release` | Audit the release scope, run build, lint and tests, verify fixes and summarize readiness. |

## Custom presets and shortcuts

In **All presets & shortcuts…**, select **New** or **Duplicate** to make a
workspace preset. Configure the steps, roles, skills, standing instructions and
limits, then **Save** and **Use**. Editing a built-in creates a workspace
override. **Reset built-in** removes that override, so the workspace inherits
the shared version again. Global preset edits require root access through the
API. Existing runs keep their saved configuration.

Use a slash command such as `/docs` or a key chord such as `alt+shift+d`. A
shortcut selects the preset in the new-thread composer. Add a prompt to launch
it. Clear the shortcut to keep the preset available through the picker. For API
launches, exact preset IDs take priority, then workspace shortcuts, then global
shortcuts.

## Follow the run

The flow bar shows the current phase, task and question counts, token usage,
lock wait and machine health. Choose **Open Flow Monitor** for the board.

| Tab | What to inspect or do |
|---|---|
| Tasks | Check each slice's status, owned paths, assigned agent, skill and evaluation evidence, and review notes. Open linked worker threads to see the underlying work. |
| Questions | Answer or dismiss an open clarification. Dispatch resumes when all blocking questions settle. If enabled, the conductor tries to resolve eligible questions from project evidence and hands undecided questions back to you. |
| Findings | Track reviewers and inspect claims, source locations, verifier evidence, duplicates and fix dispositions. |
| Summary | Read the final Markdown report, performance comparisons when available, token estimates, and disk, CPU and RAM readings. |

Use **Pause** to stop active workers while retaining pending work and their
checkouts. **Resume** continues from saved checkpoints. **Skip step** is
available for skippable phases. **Cancel** stops the run and queues cleanup of
its scratch worktrees. Changes already integrated into the caller's checkout
remain there. After a daemon restart, previously active runs pause, and
waiting runs retain their questions.

Git write tasks use separate worktrees, even with a worktree limit of one.
Integration checks the original branch and HEAD, file ownership, and overlap
with working-copy changes while preserving the caller's index. Non-Git work
runs serially in the selected directory. Delta re-review requires Git.

## Models, token use and command budgets

Choose a provider, model and effort per role. Explicit model picks stay
pinned. For an unset model with a provider catalog, Otto skips recognizable
lower-tier options when selecting the default. A provider without a catalog
uses its configured default.

The engine reduces repeated context through a shared repository digest capped
at 8 KiB, smaller task briefs, deduplication before skeptic review and fresh
threads with bounded change and caller context for delta reviews. The token
savings shown in the monitor are estimates. An optional token cap counts input
plus output, with cached input counted once. Otto permits one unsettled turn
at a time under a token cap, warns in daemon logs near 80%, and stops
dispatching at the cap. The last turn can exceed it.

With **Queue heavy builds & tests** enabled, build gates, coverage
implementation turns and performance summary turns share a daemon-wide FIFO
heavy lock. The API can also lease it for an active flow agent. Lock wait is
reported separately and extends the wall-clock time available for a turn
without spending its active-time budget. Each step sets an active-time
allowance for its workers. A step with a zero budget in the API inherits the
preset default. Parallel workers contribute to the same step's allowance.

The watchdog samples free space on the workspace and scratch volumes and
checks host RAM. It pauses an active flow when free disk falls below the
configured floor or RAM use exceeds the ceiling. CPU load is displayed.
The default thresholds are 20 GB free and 92% RAM use. Quiet workers get a
progress check before cancellation. A reported foreground command counts as
activity and still consumes its active-time allowance.

## REST, WebSocket and MCP

- **REST** provides preset CRUD, workspace run listing and start, snapshots,
  pause/resume/cancel/skip, question answers, task updates, finding reports and
  transitions, and heavy-lock acquire, release and status.
  [Thread Flows REST contract](../contracts/api.md#thread-flows)
- **WebSocket** publishes `thread_flow_updated` on `/ws/events` after the row and
  its audit event commit. Match `run_id` or `root_session_id` and refresh the
  REST snapshot after reconnect or resync.
  [Thread Flow event contract](../contracts/ws.md#thread-flow-updates)
- **Outward MCP** reads with `otto.list_thread_flow_presets`,
  `otto.list_thread_flows` and `otto.get_thread_flow`. The governed write tools
  are `otto.start_thread_flow`, `otto.control_thread_flow`,
  `otto.answer_flow_question`, `otto.update_flow_task` and
  `otto.report_flow_finding`. Workspace-pinned tokens supply the workspace
  constraint on run-ID calls.
  [Thread Flows REST and MCP contract](../contracts/api.md#thread-flows) · [MCP Control Plane](./mcp-control-plane.md)

## Troubleshooting

| Symptom | What to check |
|---|---|
| A preset or launch is unavailable | Check the workspace, Agents grant, selected folder and installed provider. A model catalog with no eligible default needs an explicit model. |
| Waiting for input | Open **Questions** and resolve the blocking items. A manually paused flow also needs **Resume**. |
| Waiting for a build or test | Check the heavy-lock holder and queue. Waiting time is tracked separately from active time. |
| Paused for resources | Free space on the workspace or scratch volume, or lower memory use. Resume when the warning clears. |
| A Git task could not integrate | Inspect the error and owned paths. The caller's branch, HEAD, or overlapping files may have changed. Git-based runs need an initial commit. |
| A gate failed or a comparison is empty | Inspect the worker thread and summary. Gates require successful observed command evidence for the checks the worker reports. Repositories with several build paths should name the required commands in their preset instructions. Comparisons depend on available baseline and follow-up measurements. |
