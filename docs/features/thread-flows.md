# Thread Flows

A Thread Flow works toward one goal inside Threads. It plans the work, writes a
checklist of what must be true when it is done, builds, and then proves each
check with evidence before it moves on. A check that keeps failing comes back
to you with what it would take to fix. At the end you get a report and, for a
change to a repository, a pull request. The daemon keeps the run and opens
worker threads for the agent turns; the Flow Monitor shows all of it.

## Start a flow

1. Open **Threads → New Thread** in a project workspace. Choose a repository
   folder inside that workspace. Install and sign in to an enabled structured
   agent CLI for the providers you want to use.
2. Pick a preset under **Flows**, open **All presets & shortcuts…**, or type
   a shortcut such as `/feat Add an audit column` in the composer.
3. Describe the work and its acceptance criteria. The quick settings let you
   add skills and evidence links and adjust parallelism, worktree count,
   review rounds and question delegation. Turn on **Pause after planning** to
   look over the checklist before any code changes. Send the prompt or choose
   **Launch flow**.

You need workspace Editor access and Agents Edit to start or control a run.
Workspace Viewer and Agents View grant access to its progress and evidence.
For regular non-root accounts, use a project workspace. The REST API can also
attach a run to a Threads runtime thread owned by the caller in that workspace.
[Threads setup](./threads.md) · [Structured agent runtime](./threads-structured-runtime.md)

## How a flow runs

Every built-in flow goes through the same stages:

**Understand → Blueprint → Build → Verify → Review → Summary**

| Stage | What happens |
|---|---|
| Understand | A plan, a measured baseline, a reproduction, a scope or an audit, depending on the preset. Scans read and run commands without changing your files. Feature, bug-fix and refactor flows also challenge the plan here. |
| Blueprint | The plan becomes the goal, the tasks, the checklist and the stages this run needs. |
| Build | Tasks run in parallel worktrees and are merged into your folder by the files each task owns. |
| Verify | Every open check is verified with evidence. Failing checks go back to agents to fix, a few rounds at most, then to you. |
| Review | Reviewers look at the change through the lenses that fit it, a second agent confirms each finding, and fixers fix the confirmed ones. Then the checklist is verified again. |
| Summary | The final report, and the offer to open a pull request. |

The blueprint can drop stages a run does not need, for example Review for a
one-line docs change, and says why. The flow bar and the Steps tab list only
the stages that run; the dropped ones sit behind **N not needed** with their
reasons. A read-only preset never builds, Verify runs whenever a check is
open, and Summary always runs. A looping stage shows its round, such as
**Verify · round 2**.

With **Pause after planning** on, the run stops after the blueprint and asks
you to review the checklist. Edit, add or drop checks, then answer
**Continue** in Questions.

## Built-in presets

| Preset | Shortcut | How it understands the work |
|---|---|---|
| Feature Implementation | `/feat` | Plans the design and has it challenged before the blueprint. |
| Performance Optimization | `/perf` | Measures a baseline first; the checklist carries measured targets. |
| Read-only PR Review | `/review` | Establishes the review scope. Never changes files: it reports. |
| Test Coverage | `/tests` | Finds coverage gaps and weak assertions. |
| Bug Hunt & Fix | `/bugfix` | Reproduces the bug, finds the root cause and has the diagnosis challenged. |
| Refactor & Migration | `/refactor` | Plans the change and its blast radius, and has the plan challenged. |
| Security Audit | `/security` | Reviews source and configuration defensively; a second agent confirms each finding before it becomes a task. |
| Review & Fix Loop | `/fixloop` | Establishes the scope of the working copy, then reviews and fixes it. |
| Architecture Docs | `/docs` | Inspects the source, entry points and contracts the docs should describe. |
| Release Readiness | `/release` | Audits the release diff, changelog and rollout assumptions. |
| Moonshot | `/moonshot` | For a target ordinary tuning will not reach. See [Moonshot](#moonshot). |

After Understand, each runs the same Blueprint, Build, Verify, Review and
Summary stages.

## The checklist

The **Checklist** tab is first in the Flow Monitor and opens by default while
a run with checks is going. It shows the goal, a count such as
"7 of 9 passed · 1 failing · 1 needs you", and the checks in groups: **Needs
you**, **Failing**, **Pending**, **Passed**, and a folded **Skipped or not
relevant**. Each group is ordered high, medium, then low priority.

The blueprint writes the checks from your acceptance criteria, from what any
change must keep doing (the repository builds, its tests and linters pass),
from what each selected skill requires, and, when the change has something
you can see or call, from at least one visible check. Each check says how it
is judged:

| Kind | Passes when |
|---|---|
| Command | The command runs and exits 0. |
| API | Requests on `{{base_url}}` that the daemon runs through the API client (the verifier starts the service), or a command that sends the request, return the expected fields. |
| UI | The verifier captures at least one screenshot this round, using what your repository can already run (Playwright, its own end-to-end tests). When nothing can capture it, the check is yours to judge instead. |
| Metric | A measuring command reports a number that meets the target. Otto reads the number from the command's own output; an agent's stated figure never counts. |
| Code reading | An agent that did not write the change confirms it in the code and cites file and line. |
| You judge | Only you can decide. These sit under **Needs you** from the start, with what to look at. |

Priority never makes Otto skip a check. It tells you how much a failing check
is worth when you decide what to do with it.

The blueprint derives checks rather than picking a few: each requirement in
your request, each task's normal case, error paths and edge cases, the
behaviour around the files it touches, the repository's build, tests, lint,
types and formatting, and the states of anything you can see or call. A small
change gets a few checks and a large one dozens. Each check records the rung
it stands on, strongest first: shape, static analysis, test, formal, runtime,
feedback loop, and agent judgment, which is kept for what no tool can decide.
Before the plan is accepted, one coverage turn by the plan reviewer adds what
is missing, replaces checks that would still pass if the work were broken, and
marks tests to confirm against a reverted change.

While the run is not finished you can change the checklist at any time:

- **Add check** adds one of your own.
- **Edit…** in a row's **⋯** menu changes it. Changing what a check verifies
  sends it back to pending.
- **Mark not relevant** drops it from this run; **Reopen** checks it again.

The next verification round picks up your changes.

### Evidence

Open a row to see its evidence, newest round first: the command, its exit
code and the end of its output; the measured value against the baseline and
target; screenshots as thumbnails that open large; HTML snapshots of the page being
judged, shown in a sandboxed frame with scripts off, that also open large;
an API check's run by the daemon, each request with its method, URL, status,
time, assertions ✓/✗ and the start of the response, with **Open in API client**
to open the automation; and a link to the verifier's thread. The last three rounds are kept on the check. Files are kept
with the run and removed when the run is deleted.

### When a check keeps failing

A failing check goes back to the agents as a fix task with its evidence. Each
check gets **Verify fix rounds** tries (three by default, set in the preset's
Advanced settings). When the rounds run out, or a round changes nothing, Otto
writes down why the check still fails, what fixing it would take, the effort
and the risk, and the run waits for you. Each stuck check offers:

- **Fix it**: the agents get another set of rounds.
- **Skip** (in **⋯**): accept it as unmet. The summary lists it as an open risk.
- **Not relevant** (in **⋯**): out of scope for this change.

A check that already failed before the flow changed anything is marked as
such and comes to you instead of to a fixer, unless a task was meant to fix it.

For a check you judge, choose **Passed**, or in **⋯** **Fails…** with a note
(the note becomes the evidence for a fix round), **Skip** or **Not relevant**.
Unanswered checks of this kind never stop the run midway; it waits for them
once, before the summary.

The run continues once no check needs a decision and no blocking question is
open. The flow bar's alert counts checks that need you together with open
questions, and opens the checklist first.

Review stops after a round with no confirmed blocker or major finding, often
round 1. Confirmed minor findings from that round get one fix pass and no
further review round; the closing checklist verification covers them. Only a
round with a confirmed blocker or major finding gets a fix and another review
round, up to the preset's fix rounds. Each reviewer also gives the change a
score out of 10 through its lens. The score is the reviewer's opinion and
never decides when review stops. The Findings tab shows the latest round's
scores and their average, with earlier rounds on expand.

Review findings that are still open after the review rounds come to you as a
question: **Fix more** or **Accept as known issue**.

## Summary and pull request

The Summary tab shows the report: the goal, what changed, every check with
its status and evidence, the checks skipped or marked not relevant and who
decided, the findings and what became of them, the review scores per round and
why review stopped, measured before-and-after numbers, and open risks. Below it are token use, the heavy-lock state and
machine health.

When the run changed files in a Git repository registered in Otto, the
Summary's main action is **Create pull request**. Before anything is sent it
shows the repository and target branch, the new `flow/…` branch, the commit
message, the title and description (drafted from the report, editable), and
the files. Otto builds the commit in a separate worktree from your current
commit: your checkout is never committed in or switched, and the flow's
changes stay uncommitted in it. Two cases are shown first:

- A changed file already had uncommitted edits of yours when the run started.
  The pull request is refused with those files listed; commit your own work
  first, or open the pull request by hand.
- Your branch has commits the target branch lacks. They are listed as part of
  the pull request.

When the folder's repository is not registered in Otto, the sheet says so and
lists the changed files. Once created, the Summary links the pull request.
One pull request per run, or per repository (below).

## Several repositories

Start a flow in a folder that is not itself a repository but holds several
side by side (services, up to three folders down) and it works over all of
them. Each task works in one repository: the blueprint names it, and every
file the task owns lies inside it. Tasks and the Checklist are grouped by
repository. Verification, the gate and review run in a copy of the folder
with every repository side by side, so a check that spans services can start
them together; loose files in the folder (a compose file, shared docs) are
copied in read-only and no task can own them. Fix tasks own one repository
each. Summary lists the repositories the run wrote to, each with its own
**Create pull request**, preview and link; one that fails to open leaves the
others as they are. Moonshot is refused in such a folder: start it inside one
repository. A flow started inside a repository works as before.

## Moonshot

Moonshot (`/moonshot`) chases a measured target that ordinary tuning will
not reach, such as "make this endpoint 100x faster".

- **Understand** changes nothing. It finds where the time or memory goes,
  says what would have to be true to reach the target, and names the command
  that measures it. When the repository has no way to measure, writing one is
  the first task, on its own, and it ships with the change. The baseline is
  measured with it before anything else is tried.
- **Blueprint** turns the target into a metric check, adds guardrail checks
  (tests stay green, the API keeps its contract), and proposes ranked bets:
  each a task with a hypothesis, an expected gain, a cost and a point at which
  to give up.
- **Build** tries the top bets in parallel and measures each one. A bet that
  does not beat the best result so far by the minimum gain (5% by default) is
  discarded, its numbers kept. Winners are combined best first and measured
  again together; nothing reaches your folder unmeasured.
- **Verify** measures the combined result. On a miss, the planner sees every
  bet with its numbers and proposes the next ones, for up to four rounds.
- When the rounds run out, or two rounds in a row gain too little, the run
  stops on the target check with how far it got, the bets tried and the next
  ones with their costs. You choose to keep going, keep what was won, or drop
  the target.

The summary lists every bet with its measured result, whether it was kept and
why, and the overall gain. Guardrail checks fail and get fixed like any other
check.

## Custom presets and shortcuts

In **All presets & shortcuts…**, select **New** or **Duplicate** to make a
workspace preset. Configure the steps, roles, skills, standing instructions and
limits, then **Save** and **Use**. Editing a built-in creates a workspace
override. **Reset built-in** removes that override, so the workspace inherits
the shared version again; an override saved before this pipeline keeps its old
steps until you reset it. Global preset edits require root access through the
API. Existing runs keep their saved configuration.

Open **Checks** in the editor to give a preset standing checks, such as "the
linter passes", that every run starts with. The plan links each to the tasks it
concerns, and may set one aside as not relevant to that run with its reason;
reopen it from the Checklist if you disagree. The plan cannot change or remove
them.

Every task-list step returns a blueprint, so custom presets get a checklist
too. A run without checks, such as one started before checklists existed,
uses the older build gate at its verify step.

Use a slash command such as `/docs` or a key chord such as `alt+shift+d`. A
shortcut selects the preset in the new-thread composer. Add a prompt to launch
it. Clear the shortcut to keep the preset available through the picker. For API
launches, exact preset IDs take priority, then workspace shortcuts, then global
shortcuts.

## The story

The flow's root thread reads as the whole run, top to bottom: what you asked,
then each stage (with its round on a loop) and every worker thread it opened,
in order — who it is (role, provider · model), what it worked on, its state,
time and tokens. Questions and answers, check decisions, review scores and the
pull request sit between them where they happened. A thread the flow used for
several turns (a repair turn, a follow-up) is one entry.

A finished entry is one line with what it came to; open it (click, or Enter on
the row) to read the thread itself — the prompt it was given and everything it
did, in the normal Threads view — and write to it with its own composer. A
running entry is open. **Open thread** shows it full size.

- While the flow's turn runs in a thread you can still write to it. A steered
  message reaches the agent within that turn; a queued one runs right after
  it, and the flow then asks the agent for its report again — it never takes
  the reply to your message as the report. Approvals and questions in it stay
  answerable.
- After the turn, a message starts a normal turn in that thread. The flow does
  not read it — except after a failure: **Continue** takes the failed step's
  latest worker's reply after the failure as the step's result if it is the
  JSON report. **Use last reply** imports from the root thread.

The stage chips in the flow bar jump to their stage in the story.

## Follow the run

The flow bar shows the stages, checks passed, task and question counts, token
usage, lock wait and machine health. Choose **Monitor** for the Flow Monitor.

| Tab | What to inspect or do |
|---|---|
| Checklist | The goal and every check with its evidence. Decide on stuck checks, answer checks you judge, add or edit checks. |
| Tasks | Each slice's status, owned paths, assigned agent, skill evidence and review notes. Open linked worker threads to see the work. |
| Steps | The stages that run, with their rounds and summaries. Every agent is in the story. |
| Questions | Answer or dismiss an open clarification. Work resumes when every blocking question is settled. If enabled, the conductor answers eligible questions from project evidence and hands the rest to you. |
| Findings | Reviewers, and each finding's claim, location, verifier evidence, duplicates and fix. |
| Summary | The report, the pull request, measured comparisons, token estimates, and disk, CPU and RAM readings. |

Use **Pause** to stop active workers while keeping pending work and their
checkouts. **Resume** continues from saved checkpoints. **Skip step** is
available for skippable stages. **Cancel** stops the run and queues cleanup of
its scratch worktrees. Changes already merged into your folder stay there.
After a daemon restart, previously active runs pause, and waiting runs keep
their questions and decisions; a verify round in progress is not counted twice.

Git write tasks use separate worktrees, even with a worktree limit of one.
Merging back checks the original branch and HEAD, file ownership, and overlap
with working-copy changes while preserving your index. Non-Git work runs
serially in the selected directory. Delta re-review requires Git.

## Models, token use and command budgets

Choose a provider, model and effort per role. Explicit model picks stay
pinned. For an unset model with a provider catalog, Otto skips recognizable
lower-tier options when selecting the default. A provider without a catalog
uses its configured default.

Each stage gets a written method for its preset's kind of work, and workers
get the whole request, the part of the plan about their task, the files to
read first and their linked checks. A shared repository digest, deduplication
before skeptic review and fresh threads for delta reviews keep repeated
context down. The planner, plan reviewer, verifier and skeptic default to high
effort when the preset leaves effort unset. The verifier never reuses the
thread that built the change. The token savings shown in the monitor are
estimates. An optional token cap counts input
plus output, with cached input counted once. Otto permits one unsettled turn
at a time under a token cap, warns in daemon logs near 80%, and stops
dispatching at the cap. The last turn can exceed it.

With **Queue heavy builds & tests** enabled, build gates, check
verification that runs commands, coverage implementation turns and
performance summary turns share a daemon-wide FIFO heavy lock. The API can
also lease it for an active flow agent. Lock wait is reported separately
and extends the wall-clock time available for a turn without spending its
active-time budget. Each step sets an active-time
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
  pause/resume/cancel/skip, question answers, task updates, checks (add with
  `POST /thread-flows/{run_id}/checks`; edit, mark not relevant, reopen or
  decide with `PATCH /thread-flows/{run_id}/checks/{cid}`), evidence files
  (`GET /thread-flows/{run_id}/checks/{cid}/evidence/{round}/{name}`), the
  pull request (`POST /thread-flows/{run_id}/pull-request`, previewed with
  `dry_run`), finding reports and transitions, and heavy-lock acquire,
  release and status. Snapshots carry the run's `checks`.
  [Thread Flows REST contract](../contracts/api.md#thread-flows)
- **WebSocket** publishes `thread_flow_updated` on `/ws/events` after the row and
  its audit event commit; kind `check` carries the full check row. Match
  `run_id` or `root_session_id` and refresh the REST snapshot after reconnect
  or resync.
  [Thread Flow event contract](../contracts/ws.md#thread-flow-updates)
- **Outward MCP** reads with `otto.list_thread_flow_presets`,
  `otto.list_thread_flows` and `otto.get_thread_flow` (checks included). The
  governed write tools are `otto.start_thread_flow`, `otto.control_thread_flow`,
  `otto.answer_flow_question`, `otto.update_flow_task`,
  `otto.update_flow_check` (add, edit or decide on a check) and
  `otto.report_flow_finding`. A flow's verifier runs an API check's requests
  with `otto.run_flow_api_check` (its own run's checks only, loopback only). Workspace-pinned tokens supply the workspace
  constraint on run-ID calls.
  [Thread Flows REST and MCP contract](../contracts/api.md#thread-flows) · [MCP Control Plane](./mcp-control-plane.md)

## Troubleshooting

| Symptom | What to check |
|---|---|
| A preset or launch is unavailable | Check the workspace, Agents grant, selected folder and installed provider. A model catalog with no eligible default needs an explicit model. |
| Waiting for input | Open **Checklist** for checks that need a decision, then **Questions** for blocking items. A manually paused flow also needs **Resume**. |
| The checklist is empty | The plan has not produced one yet, or the run started before checklists existed. A blueprint without checks gets one repair turn; after that the run uses the older build gate and says so in the stage summary. |
| A metric check fails with "No measurement" | Its command exited 0 but printed no `OTTO_METRIC <name>=<number>` line, or the value was not a number. Fix the measuring command (Edit… in the row) and reopen the check. |
| A UI check has no screenshot | The verifier captures with what the repository can run. Name the command in the check's **How**, or turn it into a check you judge. |
| Waiting for a build or test | Check the heavy-lock holder and queue. Waiting time is tracked separately from active time. |
| Paused for resources | Free space on the workspace or scratch volume, or lower memory use. Resume when the warning clears. |
| A Git task could not merge | Inspect the error and owned paths. Your branch, HEAD, or overlapping files may have changed. Git-based runs need an initial commit. |
| Create pull request is refused | A changed file had your own uncommitted edits when the run started, the repository is not registered in Otto, or the run already has a pull request. The sheet names the reason. |
