# Thread Flows

A Thread Flow is the engine behind [Factory](./factory.md): one run works toward
one goal. It plans the work, writes a
checklist of what must be true when it is done, builds, and then proves each
check with evidence before it moves on. You start and follow runs in Factory;
Threads keeps the conversations. A check that keeps failing comes back to you with what
it would take to fix. At the end you get a report and, for an eligible change,
the option to preview and open a pull request.

## Start a flow

1. Open **Factory** in a project workspace and choose **New work item**. The
   repository folder must be inside that workspace. Install and sign in to an
   enabled structured agent CLI for the providers you want to use.
2. Describe the work and its acceptance criteria, attach images or PDFs, and
   pick a flow. The flow's options cover skills and evidence links,
   parallelism, worktree count, review rounds and question delegation. Turn on
   **Pause after planning** to look over the checklist before any code changes.
3. Start it. Every agent that starts a fresh thread sees the attachments, and
   the run's history shows them under your request.

**From Threads.** With a draft on the new-thread stage, choose
**+ → Send to Factory…**: the text, attachments and folder open in New work
item. Nothing starts until you start it there. A draft that begins with a
flow's shortcut (`/feat Add an audit column`) shows **Send to Factory with
Feature Implementation**; pressing Enter asks whether to send it there or
start a plain thread. Type `/` in a thread to see the workspace's shortcuts
under **Send to Factory**.

You need workspace Editor access and Agents Edit to start or control a run.
Workspace Viewer and Agents View grant access to its progress and evidence.
For regular non-root accounts, use a project workspace. The REST API can also
attach a run to a Threads runtime thread owned by the caller in that workspace.
[Threads setup](./threads.md) · [Structured agent runtime](./threads-structured-runtime.md)

### Example performance run

Start a work item with the Performance Optimization flow and a request such as
the following, in a Git workspace.

> Speed up cold symbol lookup on the same 50,000 files. Find 100
> distinct bottlenecks if the source supports them. Target 10× on the
> recorded workload. Preserve result order, duplicate handling and errors.
> Show the commands, before and after timings and any remaining gaps.

For a request like this one, set six agents, six worktrees for a writable run,
five discovery passes, a target of 100 distinct candidates, AI answers, up to
five verification attempts and, with recording enabled, a 10× replay target in
the flow's options. Set model assignments on the flow itself.
If the provider catalog rules out a selected model or effort, correct the
role in the preset before launch. An unavailable catalog leaves the final
check to the provider.

- **Discovery passes** search the source. With one planner model, six
  agents and five passes, a run has 30 scan turns. One worker
  measures a baseline in a private checkout when possible. The others
  investigate different costs, from repeated database work to UI updates.
  With Blueprint and independent review enabled, a skeptic checks each
  batch of up to 12 claims against the original source before anyone edits
  it. Verdicts appear as each batch finishes. The first five passes trace
  a hot path, vary size and distribution, compare cold and warm runs under
  contention, challenge assumptions, then look for remaining costs. Each
  sees earlier verdicts and the gap to the target.
  The 30 turns above count scanners only. Reviews, retries and answers
  can add time and cost. A scan-only preset leaves candidates unverified.
- **Candidate target** counts distinct initial leads with a real source
  location, a claim and evidence. For example, two scanners can flag one
  lookup at the loop header and again at the call site. Flow compares
  nearby code excerpts and descriptions, then asks the reviewer to check
  independence within each batch. These checks can miss paraphrases.
  A checklist row is a test of the change.
  A confirmed finding has survived independent review. The report shows a
  shortfall if the team cannot support the requested number of candidates.
  For example, 100 candidates and 32 confirmed findings mean that only
  32 have supporting review verdicts. Review checks supported claims again
  against integrated work. If one fix passes that second review, 31 confirmed
  problems still lack a verified fix. Search **Findings** by file, line, text or
  verdict to compare both assessments.
- **Verify attempts** limits how many times a failing check can be tried
  before a decision. **Review rounds** governs the later review and fix
  loop. Passing checks can finish early. The numbers are independent.
- **Speedup goal** applies to the recorded replay. A 14× isolated result
  followed by 8× on the integrated change falls short of 10×. If no stable
  recording was made, the goal stays unverified. A finished run can still
  fall short. See [the speedup check](#the-speedup-check-and-the-noise-band).

For a short investigation, set a single pass and leave the target at zero.
The ordinary performance scan uses the preset's planner choices.
See the [acceptance checks](../design/thread-flow-factory-validation.md)
for examples and repeatable browser tests.

## How a flow runs

Every built-in flow goes through the same stages:

**Understand → Blueprint → Build → Verify → Review → Summary**

Feature, performance, bug-fix, refactor, port and Moonshot flows start
Understand with [Collect Facts](#collect-facts).

| Stage | What happens |
|---|---|
| Understand | A plan, a measured baseline, a reproduction, a scope or an audit, depending on the preset. Scans read and run commands without changing your files. Feature, bug-fix and refactor flows also challenge the plan here. Refactor, port and performance flows then record what the code does now (see [Record and replay](#record-and-replay)). |
| Blueprint | The planner goes on in its own conversation. The plan becomes the goal, the tasks, the checklist and the stages this run needs. |
| Build | One task for each repository, with its tests. A repository is split only when the parts have nothing in common; a mockup is a task of its own. Tasks run in worktrees and are merged into your folder by the files each task owns. When a Review step follows, the reviewers read each repository as soon as its tasks are done, and what they find is fixed before Build ends. |
| Verify | Every open check is verified with evidence. Failing checks go back to agents to fix, a few rounds at most, then to you. |
| Review | Reviewers look at the change through the lenses that fit it, a second agent confirms each finding, and fixers fix the confirmed ones (notes stay for you). Then the checklist is verified again. |
| Summary | The final report, and the offer to open a pull request. |

The blueprint can drop stages a run does not need, for example Review for a
one-line docs change, and says why. The run's Steps tab lists only
the stages that run; the dropped ones sit behind **N not needed** with their
reasons. A read-only preset never builds, Verify runs whenever a check is
open, and built-in runs include Summary. A looping stage shows its round, such as
**Verify · round 2**.

With **Pause after planning** on, the run stops after the blueprint and asks
you to review the checklist. Edit, add or drop checks, then answer
**Continue** in Questions.

### Collect Facts

A plan is only as good as what it knows. The lead writes down what the plan
depends on and nobody can read in the code, and read-only collectors look the
answers up: Git history, logs and traces, the production settings, the database
and the tickets.

Planning does not wait for them. The plan starts at once, is told which
questions are still open, and says what to do for either answer. Each answer
goes on the fact sheet as soon as it is there, and the agents that start after
it get it. Verify waits for the last one. When reviewers already read the code
by then, the Review step holds it against what came after. A step that measures or scans waits
for all facts, and so does the plan in a run of one agent at a time.

- **Every fact has its proof**: a line of a file, a commit, or the query with
  its result. Otto opens each cited line and commit itself and drops a fact
  whose quote is not there. Known secrets are masked.
- **What a collector may do** is fixed. It changes nothing. In a
  database it may run one statement that reads, whatever your own rules allow,
  and never one that can show other people's queries or password hashes. No
  clock ends a slow query. What Otto cannot parse is refused, also when it is
  harmless; the fact is then not known.
- **No access is no error.** A source the person cannot read, or a collector
  whose provider is at its limit, is named as not available, and the run goes
  on. Only Claude gets these tools: with another
  provider's collector the enabled Claude does it, or the facts are missing.
- The **fact sheet** goes to the agents that scan, plan, build, review and fix.
  A long one is shortened in the prompt, and the complete one is a file beside
  it. What the planner still does not know is looked up once more beside the
  build; the plan is not changed for it. What stays unknown is an **open risk** in the plan and the summary; a default
  in the code never stands in for the production value.
- When the sheet has the production settings, measurements run with them beside
  the code's defaults. The summary always says what the test setup cannot show:
  partitions, data size, network and load.

Every serious confirmed finding gets a task, or a reason that the plan reviewer
accepts. The summary lists what was left out, why, and the expected gain. Quick
runs skip Collect Facts, and you can turn the step off in a flow.

## Built-in presets

| Preset | Shortcut | How it understands the work |
|---|---|---|
| Feature Implementation | `/feat` | Plans the design and has it challenged before the blueprint. |
| Performance Optimization | `/perf` | Measures a baseline first, then records the hot paths' behaviour and timing; the checklist carries measured targets and a speedup check against the recording. |
| Read-only PR Review | `/review` | Establishes the review scope. Never changes files: it reports. |
| Test Coverage | `/tests` | Finds coverage gaps and weak assertions. |
| Bug Hunt & Fix | `/bugfix` | Reproduces the bug, finds the root cause and has the diagnosis challenged. |
| Refactor & Migration | `/refactor` | Plans the change and its blast radius, has the plan challenged, and records what the code does; every recorded case must still match. Keeps the language. |
| Port to Another Language | `/port` | Like `/refactor`, for moving code to the language your request names, one unit at a time; the cases recorded from the original are replayed against the port. |
| Security Review | `/security` | Reviews source and configuration defensively; a second agent confirms each finding before it becomes a task. With confirmed targets (set up before the run starts), Otto's own checks and pentest lanes test them first and every finding is triaged confirmed, questionable or dismissed; exports SARIF 2.1.0, Markdown or JSON. |
| Review & Fix Loop | `/fixloop` | Establishes the scope of the working copy, then reviews and fixes it. |
| Architecture Docs | `/docs` | Inspects the source, entry points and contracts the docs should describe. |
| Release Readiness | `/release` | Audits the release diff, changelog and rollout assumptions. |
| Moonshot | `/moonshot` | For a target ordinary tuning will not reach. See [Moonshot](#moonshot). |

After Understand, each runs the same Blueprint, Build, Verify, Review and
Summary stages.

## The checklist

The run page's **Checklist** tab shows a count such as
"7 of 9 passed · 1 failing · 1 needs you", and the checks in groups: **Needs
you**, **Failing**, **Pending**, **Passed**, and a folded **Skipped or not
relevant**. Each group is ordered high, medium, then low priority.

The blueprint writes the checks from your acceptance criteria, from what any
change must keep doing (the repository builds, its tests and linters pass),
from what each selected skill requires, and, when the change has something
you can see or call, from at least one visible check. A flow that recorded
the code's behaviour also has the replay checks Otto adds itself (source
`record`, see [Record and replay](#record-and-replay)). Each check says how it
is judged:

| Kind | Passes when |
|---|---|
| Command | The command runs and exits 0. |
| API | Requests on `{{base_url}}` that the daemon runs through the API client (the verifier starts the service), or a command that sends the request, return the expected fields. |
| UI | The verifier captures at least one screenshot this round, using what your repository can already run (Playwright, its own end-to-end tests). When nothing can capture it, the check is yours to judge instead. |
| Metric | A measuring command reports a number that meets the target. Otto reads the number from the command's own output; an agent's stated figure never counts. |
| Code reading | An agent that did not write the change confirms it in the code and cites file and line. |
| You judge | Only you can decide. These sit under **Needs you** from the start, with what to look at. |

A command or metric check passes only on one command Otto saw run, so the
plan is sent back once, with the reason, when a check's command is a pipe, a
heredoc or a chain (one leading `cd <dir> &&` is fine).

Priority never makes Otto skip a check. It tells you how much a failing check
is worth when you decide what to do with it.

The blueprint picks the checks that matter most, about 3 to 8 for each task's
worth of request, so that you can read and approve them: what the request asks
for, the case most likely to break, the existing behaviour most at risk, the
repository's build, tests, lint and types, and one look at anything you can
see or call. Other cases belong in the tests the tasks write. It is told not
to write mutation tests, or a check that a file is unchanged unless your
request says so. Each check records the rung
it stands on, strongest first: shape, static analysis, test, formal, runtime,
feedback loop, and agent judgment, which is kept for what no tool can decide.
The plan review also asks which requested behaviour would have no proof, which
rule of the plan is wrong for a repeated, zero, empty, late, reordered or
switched-off case, and where each stored or shown value comes from. The
blueprint answers each point. At Deep, one more coverage turn by the plan
reviewer adds the checks that are missing, replaces checks that would still
pass if the work were broken, and marks tests to confirm against a reverted
change.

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

Selecting another evidence file opens a preview inside Otto. Text logs
show up to the first 128 KiB as plain text. Use **Download** for the full
file or to open binary evidence in a compatible app.

### Run by Otto

A preset can have command checks run by Otto itself instead of a verifier
agent (the preset's `checks_run_by_daemon`, off by default; Factory turns it
on for its items). A pass then costs seconds
of machine time and no agent turn; the evidence says **Run by Otto · 6s**
(an agent-run check says **Run by the agent**).

- **A pass counts once per tree.** What passed when Otto ran it is not run
  again on that same tree, whichever step asks: a task's check answers for
  Verify when the merged tree is the same. The evidence then says "earlier on
  this same code". Only Otto's own runs count, never what an agent says it
  ran. A failed check is always run again, and so are **Fix it** and a
  reopened check.
- **Finished repositories are checked during Build.** In a run over several
  repositories, once every task in one is done and what its reviewers found is
  fixed, Otto runs its command checks while the others are still built, so a problem shows early. Verify keeps the
  result when nothing in the repositories of that check changed since: a pass
  stands, a failure goes straight to its fix. A check that names a repository
  still being built, and everything only a verifier agent or you can judge,
  waits for Verify.
- **Its own temp folder.** Each command gets a private `TMPDIR`, removed when
  it ends, so agents and checks running beside it cannot delete its files.
- **Not what an agent wrote later.** A command an agent added or changed after
  the plan stays with the verifier agent.
- **Missing packages are not a failure.** Otto's checkout is fresh. A command
  that fails because a tool or package is not installed goes to the verifier
  agent, which can install it.
- **Same confinement as a session.** The command runs as `/bin/sh -c` with
  the Seatbelt profile a session of the verifier's provider (else of the
  run's other providers, the first that is confined) would get in that
  folder (Settings → process sandbox). With the sandbox off for sessions it
  runs unconfined, as an agent would — never with more than an agent's
  privileges. The daemon's environment is scrubbed; `PATH` is the cached
  login shell's, so `cargo` and `npm` resolve.
- **Where.** In the round's checkout of the tree being verified, else the
  run's folder.
- **No time limit.** A command runs until it ends; the run shows for how long.
  One that seems to hang is asked about (see [What runs long](#what-runs-long)).
  A heavy one (a workspace build, a benchmark) waits its turn at the
  heavy-command lock agents use and keeps it while it is asked about. At most
  two light commands start at once; one that takes longer than five minutes no
  longer counts. A decision to stop it, a pause or a cancel kills the command's
  whole process group. Identical commands across checks run once.
- **Output.** The first 1 KiB and the end, at most 8 KiB, with secrets
  redacted as in transcripts.
- **Failures.** A failure goes to the builder or a fixer with the command,
  exit code and output; afterwards Otto runs only the failed checks again
  (plus passes whose tasks' files a fix changed). A failing check is also
  run once on the starting tree: if it fails there in the same way, and never
  passed in this run, it is marked pre-existing, not charged to the change.
  Lines that look new get one short turn of a light model, because logs carry
  times, ports and process ids: it says which of them are a new failure.
  Without its answer they count as new, and the fixer reads that nobody judged
  them. A
  check for something a task adds fails there too, which says nothing.
- **Blocked.** When the command could not start (not installed), the sandbox
  denied it, or it needs network, a running service or a variable — and no
  test runner judged it — the check shows **Blocked: needs …** and waits for
  your decision instead of looping through fixes.

Checks that are not commands (screenshots, API runs, inspections, judgement)
keep the verifier agent.

### When a check keeps failing

A failing check goes back to the agents as a fix task with its evidence. Each
check gets **Verify fix rounds** tries (three by default, set in the preset's
Advanced settings). When the rounds run out, or a round changes nothing, Otto
writes down why the check still fails, what fixing it would take, the effort
and the risk, and the run waits for you. Each stuck check offers:

- **Fix it**: the agents get another set of rounds.
- **Skip** (in **⋯**): accept it as unmet. The summary lists it as an open risk.
- **Not relevant** (in **⋯**): out of scope for this change.

A check that already failed in the same way before the flow changed anything
is marked as such and comes to you instead of to a fixer, unless a task was meant to fix it.

For a check you judge, choose **Passed**, or in **⋯** **Fails…** with a note
(the note becomes the evidence for a fix round), **Skip** or **Not relevant**.
Unanswered checks of this kind never stop the run midway; it waits for them
once, before the summary.

The run continues once no check needs a decision and no blocking question is
open. **N need you** on the run page counts checks that need you together
with open questions, and opens the checklist first.

In Git, the reviewers already read each finished repository during Build. The
Review step then reads only what changed since and what crosses repositories;
with nothing new it only settles the open findings. One fix task takes all
findings of a repository, and repositories are fixed side by side.

Review stops after a round with no confirmed blocker or major finding, often
round 1. Confirmed minor findings from that round get one fix pass and no
further review round; the closing checklist verification covers them. A
**note**, the lowest severity, is never fixed by itself: it stays in Findings
for you. A fixer gets the list of approved checks its fix must not break, and
two reviewers who say the same about the same line make one finding. Only a
round with a confirmed blocker or major finding gets a fix and another review
round, up to the preset's fix rounds. Each reviewer also gives the change a
score out of 10 through its lens. The score is the reviewer's opinion and
never decides when review stops. The Findings tab shows the latest round's
scores and their average, with earlier rounds on expand.

Review findings that are still open after the review rounds come to you as a
question: **Fix more** or **Accept as known issue**.

## Depth, budgets and stopped runs

Every preset has a **depth**: Quick, Standard (default) or Deep. Depth says how
long the run is expected to work and how many checks an agent has to judge a
task carries (a check decided by its command is cheap and not counted):

| | Expected time | Judged checks per task |
|---|---|---|
| Quick | 1 h | 2 |
| Standard | 3 h | 4 |
| Deep | 8 h | 8 |

The expected time is no limit. A run that works longer says so once, the lead
decides which of the tasks that have not started come first, and it goes on.

The plan is fitted to that number before you are asked to approve it: repeats
are merged, then the least important are left out and named in the Blueprint
step's summary. Nothing is dropped after the approval. As many judged checks
again may cover the change as a whole.

At Quick, a preset's unchanged built-in Plan step and the Blueprint right after
it are one agent turn: the Plan step says so and shows the plan. A step you
changed, or put between them, runs as usual. With a single task, Verify is the
one that checks it; the task has no checker of its own before the merge.

Quick also runs one lead (no extra planners, no Plan Review step), one fix
round and one review pass. Only Deep has a blueprint coverage reviewer. Any value
can be set on the preset (`run_budget_secs`, `run_budget_tokens`,
`max_checks_per_task`).

- **Run budget.** A run pauses at a time or token budget only when you set one,
  on the run, its preset or in the Factory's settings. Only the time the run works counts: time it waits for
  your answer, or is paused, does not. When it is reached the run is parked
  with "Budget reached" and its result, everything saved. Resume grants one
  full budget more. At four fifths of it the run says so, and the lead decides
  which of the tasks that have not started come first. Empty or 0 is no budget.
- **Questions.** A blocking question waits for you. A preset or run can set
  `question_auto_answer_secs`: the question then shows "auto-answers in N
  min" and the lead answers with its recommended option after that time,
  saying you did not answer. A run that delegates questions answers at once.
  A question that would skip, disable, ignore or remove a test or check, or
  that pushes, merges, deploys, publishes, resets, drops or touches
  production, credentials or secrets, always waits for you, whatever its
  options say. You can still override an answer with a direction.
- **Stopped runs.** A stop Resume can fix (the checkout of a run from
  before own branches moved, a provider limit, a missing tool, a budget) parks the run and says what Resume will do;
  everything is kept. Other errors fail it. Either way the run shows a
  **result**: what was asked, the tasks integrated and the files changed,
  checks passed / failed / pending, what was not done with each task's state
  and fix rounds, where the work is (the run's branch and worktree, or your
  checkout for read-only and older runs), heavy-lock waits, why it stopped
  and the next action.

### What runs long

The budget you set for the whole run is the only time limit. A slow test suite, a query of several
minutes or a long turn is normal and is never cut. What seems to hang is asked
about while it goes on running, and somebody decides:

- **When.** Otto compares the time with what it knows: an earlier attempt of
  this run, the same command on the starting tree, earlier runs in this folder,
  else the planner's estimate with its reason. Unknown stays unknown. It also
  looks at the output and the CPU time of the processes. Something past its
  expected time that shows neither for four minutes (twelve for an agent that
  only thinks) gets a question; something that works gets one much later, at
  three times its expected time, or after an hour when nobody knows it.
- **Who.** The lead when the run delegates its questions, else you. You may
  also decide before anybody asks.
- **What.** Keep waiting, with the time to look again; look closer (the
  processes and where they stand) and then decide; stop it and run it again,
  also as another command; or stop it and go on without it. A check that is
  given up reads **Not verified** with the reason and is never counted as
  passed. When only another command passed in its place, that is not verified
  either; when that one fails, the check fails.
- **No answer** cuts nothing. The same question comes back with growing gaps,
  and "look again in 30 minutes" also holds after a restart. A command that
  was stopped before says so the next time, with the last line it printed.
- **Meanwhile** the other tasks and checks go on. Only a heavy command keeps
  the others of its kind waiting; the question says how many.

The run page shows all of it: **Overview** has what runs now and what ran long
before, **Questions** has what waits for you, and a work item shows the same
question as a gate. A round of fixes in Verify starts when the round's commands
have ended, so a slow one holds that round back.

A database query an agent runs through Otto counts as alive while its server
says so. Stopping it ends it on the server.

## The run's own branch

A flow that writes never works in your checkout. When it starts it cuts its
own local branch, `otto/flow-<short run id>` (or the name the caller gave;
`-2`, `-3`… when taken), from your checkout's current commit and checks it
out in its own worktree under Otto's data folder, beside the per-task
worktrees. Tasks integrate into that worktree and each integration is a
commit on the branch (`Flow task N: <title>`, no hooks). Checks, review and
the summary run there.

- **Keep working.** Switch branches, commit or pull in your checkout while the
  flow runs: the run does not read it again and cannot fail because of it.
- **Uncommitted changes are not included.** The branch starts from your last
  commit; the run says so (`branch_notice`) and posts it to the thread.
  Commit them first if the flow needs them.
- **Getting the work.** The branch is a normal local branch: check it out in
  the Git page, open a pull request from it, or press **Apply to my
  checkout** in the pull-request sheet. Applying fast-forwards your branch,
  or merges when both moved and nothing conflicts; it refuses — never forces,
  stashes or resets — when your checkout has uncommitted changes or the
  branch conflicts with it, naming the files.
- **Conflicts between tasks.** A task whose files changed on the branch since
  it started is merged three-way; when that conflicts the run pauses with the
  files named, and Resume rebuilds the task from the branch.
- **When the run ends** (completed or cancelled) anything left in its worktree
  is committed as `wip: Otto flow leftovers` and the worktree is removed. The
  branch is never deleted. Resume re-attaches the worktree, or checks the
  branch out again if it was removed.
- **Several repositories** get one branch and worktree each
  ([how the plan adds them](#several-repositories)).
- Read-only flows (reviews) keep reading your checkout as it is, uncommitted
  edits included. Runs started before own branches worked in the checkout and
  keep its old guard ("This run started before flows worked on their own
  branch…"): return to the branch it started on to continue one, or start a
  new run.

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
the files. For a run on its own branch the pull request is that branch as it
is: Otto pushes it and opens the pull request; your checkout is not touched.
For a run from before own branches Otto builds the commit in a separate
worktree from your current commit and two cases are shown first:

- A changed file already had uncommitted edits of yours when the run started.
  The pull request is refused with those files listed; commit your own work
  first, or open the pull request by hand.
- Your branch has commits the target branch lacks. They are listed as part of
  the pull request.

When the folder's repository is not registered in Otto, the sheet says so and
lists the changed files. Once created, the Summary links the pull request.
One pull request per run, or per repository (below).

## Several repositories

**From one repository.** With `planner_picks_repos` on (**The plan can add
repositories**; off for a flow, on for a Factory item) you start in one
repository and the plan names the others that must change. An agent only
proposes: Otto takes a repository when the person the run works for could have
picked it, it is still the same folder, and it has a commit; anything else is
left out with a note. At most 12 are added. Read-only flows, Moonshot, Security
Review and flows that record behaviour first stay in one repository.

**While the run is open** the plan can change as well. An agent that finds
something missing asks for a repository, a task or a check in its result, at
most ten times in a run. The lead decides while the other tasks go on, and the
change is applied once no task is at work. Dropping a task, or dropping or weakening a check, also needs the
plan reviewer, and your own checks only you can change. Every change stays on
the run (`plan_changes`) with who asked, what was decided and what it did.

**From a folder of repositories.**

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

## Record and replay

Refactor, port and performance flows record what the code does before
anything changes, then replay that recording after every change. The
recording, not an agent's word, decides whether behaviour stayed the same.

1. **Record Behaviour** (a step in Understand, after the plan or the baseline
   scan) runs in a separate checkout of the starting tree. Its agent picks the
   entry points whose behaviour must not change and writes cases for normal,
   edge and error inputs. Each case runs the code through a process boundary:
   the program's command line, a test runner (its exit code and failures, not
   a listing of the tests, which changes when a test is added), a small
   harness script that calls the unit on listed inputs, or an HTTP call to a
   service the case starts. Every case works from a fresh checkout with
   nothing built: when the program needs building, the subject or the case
   builds it. It then runs `ottod cases record` on them.
2. Otto checks that it saw that command run and pass with at least one
   recorded case, and that the recording it keeps is the one that command
   printed the digest for. It keeps the recording with the run and adds
   standing checks with source `record` to the checklist:
   - **Behaviour matches the recording (N cases)**: a high-priority command
     check that replays every case and passes only when all of them give the
     same exit code and output as before.
   - On a run of a Performance preset (`/perf`, or a custom preset in that
     category), a speedup metric check: **At least 2x faster than the
     recording** when your request names a target, else **Faster than the
     recording, beyond its noise**. It times the change against the original
     in the Record step's checkout of the starting tree, so a performance run
     keeps that one extra checkout until the run ends. Other runs remove it
     right after the step.
3. The blueprint may link these checks to tasks but cannot drop or change
   them. Builders get the replay command and run it on their own change: a
   replay check the plan left unlinked goes to every task, except on `/port`,
   where the plan links it to the tasks after which the port can answer the
   cases. You can still edit or drop them, like any check.

The step's summary lists the recorded cases (name and command, up to 20) in
"Recorded N cases: … Standing checks every change must pass: …", or ends with
"No replay check: <why>. The flow goes on without one." The recording is kept under
`~/Library/Application Support/Otto/otto-runs/thread-flow-evidence/<run>/cases/`
and removed with the run. Agents can read it but not write it: the sandbox
denies agent sessions writes anywhere under `thread-flow-evidence/`, and
builders and fixers are told that a wrong or missing case is reported, not
changed.

**The language stays the same** unless your request asks otherwise. A
refactor keeps the programming language and the public API; a performance
flow optimises in the code's own language. To move code to another language,
use `/port` and name the target language in the request. It ports one unit
per task behind the same interface, so the program works at every step, and
replays the cases recorded from the original against the port. The plan
names the exact command that will run the port, and that command must build
what it needs in a fresh checkout: the toolchain's run form (`go run .`,
`cargo run -q --release --`) or a launcher script committed with the port.
A bare path to a build output such as `./port` fails wherever nothing was
built, as in the closing verification. Every case invokes the
program through `{subject}`, and the Record step returns that command as the
port's subject. Without it the run gets no replay check ("No replay check: a
port needs the command that will run it (replay_subject)"). Error kinds
and exit codes must match; message text need not. When the target is Rust or
Go and [rust-anything](https://github.com/erkamyaman/rust-anything) or
[go-anything](https://github.com/boracomet/go-anything) is installed, the
agents use it for function-level recording and make its gate command a check.
A performance run that ports hot functions does the same with
[fast-anything](https://github.com/EL4CTEO/fast-anything). Otherwise they use
`ottod cases`.

### The speedup check and the noise band

The speedup check replays the cases first; a change that no longer matches is
never timed. After one discarded warm-up round of the original, it times the
whole set of cases in rounds, alternating between the original (in the Record
step's checkout, passed as `--baseline '<folder>'`) and the change, in the
same session, so both sides see the same machine load. It compares the two medians. The noise band is
the wider of the two sides' spreads: how much the original's rounds differ
from each other, or the change's. The check passes only when the speedup is
at or above both your target and 1 + the noise band.

Each round of the original is checked against the recording too. If it no
longer gives the recorded results, the check stops with "the baseline no
longer matches the recording" and reports no speedup. Otto also refuses a
passing speedup when the original's checkout has tracked changes against the
starting tree, or is gone.

When the check fails, its output says why:

- **slower**: slower than the original, beyond the noise.
- **inconclusive: inside the noise band**: the difference is too small to
  tell apart from noise. Make the cases heavier or run on a quieter machine.
- **faster, but below the required**: faster, short of your target.

### `ottod cases`

The tool behind the checks. You can run it yourself on any program in any
language: a case is one shell command, so its exit code and output are the
whole contract.

```
ottod cases record --out <dir> [--subject <command>] [--runs <n>] <cases.jsonl>
ottod cases replay --from <dir> [--subject <command>] [--digest <sha256>]
                   [--bench [--runs <n>] [--min-speedup <x>] [--baseline <folder>]]
```

- **record** runs every case `--runs` times (2 by default; use 5 for a
  recording you will bench by hand) and writes the outputs and `manifest.json` to
  `<dir>`. A case whose runs differ in exit code or output is **unstable**:
  it is listed and left out of replay. It prints the recording's digest,
  "recorded N cases (M unstable)" and `OTTO_METRIC cases_recorded=N`.
- **replay** reruns every stable case once and compares the exit code and
  standard output (standard error too when the case asks). It prints each
  mismatch with the first differing line, then "matched A of B cases" and
  `OTTO_METRIC cases_matched=A`.
- **replay --bench** then times the cases (5 rounds by default) and prints
  `OTTO_METRIC speedup=…` and `OTTO_METRIC noise_pct=…` as its last two
  lines. `--min-speedup` sets the target (1.0 by default). With
  `--baseline <folder>`, a folder holding the original code, the original
  (with the recorded subject) is warmed up once, then it and the change are
  timed in alternating rounds; a folder that does not exist is refused (exit
  2). Without `--baseline`, for use by hand, the change is compared with the
  timings stored at record time, leaving out the first (cold) recorded run
  when there are 3 or more.
- **Every replay checks the recording first.** The manifest holds a checksum
  of every stored output and helper script, so an edited recording fails with
  "the recording was modified" before anything runs. `--digest` also locks
  the replay to one manifest.
- **Exit codes.** 0 means recorded, or matched (and fast enough). 1 means the
  verdict failed: no stable case, a mismatch, a modified recording, a baseline
  that no longer matches, or a speedup that is inconclusive, slower or below
  the target. 2 means bad arguments (including a `--baseline` that is not a
  folder, or a `--subject` some case would ignore), a bad cases file or an
  unreadable recording.

`cases.jsonl` holds one JSON object per line:

| Field | Meaning |
|---|---|
| `name` | Unique name of the case. |
| `cmd` | The shell command (`/bin/sh -c`), run in the current directory. |
| `stdin` | Optional text sent to the command. |
| `timeout_secs` | Optional; 120 by default. A case that times out never matches. |
| `compare_stderr` | Optional; `false` by default. Compare standard error as well. |

Two placeholders go in `cmd`:

- `{subject}` is the program under test, as written. On record it is the
  `--subject` value (required when a case uses it). On replay it is the
  recorded subject unless `--subject` names another, which is how a port is
  replayed against the original's cases. Replay refuses `--subject` (exit 2)
  when a case does not use `{subject}`: that case would replay the original.
- `{recording}` is the recording folder, already quoted: do not put quotes
  around it. Helper scripts in a `harness/` folder next to `cases.jsonl` are
  copied into the recording, so cases call them as
  `{recording}/harness/<file>`. Helpers must not write into `harness/`: any
  extra or changed file there makes the recording "modified". Cases run with
  `PYTHONDONTWRITEBYTECODE=1` so Python helpers leave no bytecode behind.

Cases must be deterministic: no clocks, random values, temporary paths or
network in the output. Output over 8 MiB per stream is reported and never
counts as a match. A case that leaves a detached process holding its output
open past the timeout is reported as timed out.

**Same-language refactor.** A command-line tool keeps its behaviour while its
code is restructured:

```jsonl
{"name": "plain", "cmd": "{subject} 'Hello World'"}
{"name": "accents", "cmd": "{subject} 'Crème brûlée'"}
{"name": "empty-is-an-error", "cmd": "{subject} ''"}
{"name": "from-stdin", "cmd": "{subject} -", "stdin": "a b c\n"}
```

```
ottod cases record --out rec --subject 'python3 slug.py' cases.jsonl
# … refactor …
ottod cases replay --from rec
```

**Port to another language.** The same cases, recorded from the original and
replayed against the port by naming its command. This works because every
case invokes the program through `{subject}`:

```
ottod cases record --out rec --subject 'python3 slug.py' cases.jsonl
# … port to Rust …
ottod cases replay --from rec --subject 'cargo run -q --release --'
```

A unit with no command line of its own gets a harness script that calls it on
listed inputs and prints the results, for example
`{"name": "leap-day", "cmd": "python3 {recording}/harness/dates.py 2024-02-29"}`.
Such a case does not use `{subject}`, so it suits a same-language change but
not a port.

**Performance.** `primes.py` counts the primes up to n by trial division.
Its eight cases cover small to large n, 0, a negative number, a non-number
(with `compare_stderr`) and a helper script:

```jsonl
{"name": "small", "cmd": "{subject} 10"}
{"name": "huge", "cmd": "{subject} 200000"}
{"name": "not-a-number", "cmd": "{subject} abc", "compare_stderr": true}
{"name": "table", "cmd": "sh {recording}/harness/table.sh {subject}"}
```

Record in a copy of the original (`orig/`) with more runs, change the code
in the working copy (`changed/`, here a sieve in the same language), then
bench it from there against the original:

```
cd orig && ottod cases record --out ../rec --runs 5 --subject 'python3 primes.py' cases.jsonl
cd ../changed && ottod cases replay --from ../rec --bench --baseline ../orig
```

It ends like this (an example: the numbers come from a test run on a busy
machine, not from the current build, and yours will differ):

```
matched 8 of 8 cases
OTTO_METRIC cases_matched=8
baseline 483.8 ms (median of 5 rounds in the baseline checkout, alternated), now 247.7 ms (median of 5)
passed: 1.95x, needed 1.11x (noise band ±11.0%)
OTTO_METRIC speedup=1.95
OTTO_METRIC noise_pct=11.0
```

Run from an unchanged copy of the original, the same command ends with a
line such as "inconclusive: inside the noise band (±4.5%), 0.99x" and exit 1.
Add
`--min-speedup 2` to require a target.

### Limits

- Cases see a program from outside: exit code and output. Otto does not
  record calls inside a process; an agent's harness script, or rust-anything,
  go-anything or fast-anything, does that.
- Side effects (webhooks, mail, database contents) are not recorded or stood
  in for. A case sees them only when its command prints them.
- There are no held-out cases: the agents that change the code can read every
  recorded case.
- The cases are written by an agent with a model; there is no planner that
  works without one.
- Recording needs a Git checkout of the starting tree and a flow that may run
  commands, so read-only presets and folders outside Git get no replay check.
- The speedup check refuses an original whose checkout has tracked changes,
  but untracked changes there (an ignored build output, a swapped binary) are
  not detected.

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

## Custom flows and shortcuts

**Factory → Flows** lists the built-in flows and your own. Create one, or
duplicate one, to make a workspace flow, then set its steps, roles, skills,
standing instructions and limits. Editing a built-in creates a workspace
override. Resetting it removes that override, so the workspace inherits the
shared version again; an override saved before this pipeline keeps its old
steps until you reset it. Global edits require root access through the API.
Existing runs keep their saved configuration.

Open **Checks** in the editor to give a preset standing checks, such as "the
linter passes", that every run starts with. The plan links each to the tasks it
concerns, and may set one aside as not relevant to that run with its reason;
reopen it from the Checklist if you disagree. The plan cannot change or remove
them.

Every task-list step returns a blueprint, so custom presets get a checklist
too. A run without checks, such as one started before checklists existed,
uses the older build gate at its verify step.

A flow's shortcut (`/docs`) is how the new-thread stage recognises it in a
draft. For API launches, exact preset IDs take priority, then workspace
shortcuts, then global shortcuts.

## The run page

Open a run from its work item, or at `#/factory/run/<runId>` for a run without
one. The line on top says how it stands and holds its actions: **Redirect…**,
**Pause**, **Resume** or **Continue**, and in **⋯** the lead thread, **Use last
reply**, **Skip step…** and **Stop run…**. **N need you** goes to the first
check or question that waits for you. Your tab is kept as updates arrive.

| Tab | What to inspect or do |
|---|---|
| Overview | Active workers, queue, progress, shared waits and decisions. Open a worker row for the provider, files, token use, last update and a link to its thread. |
| Checklist | Every check with its evidence. Decide on stuck checks, answer checks you judge, add or edit checks. |
| Tasks | **List**: each slice's status, owned paths, assigned agent, skill evidence and review notes. **Graph**: select a stage to see its output, choose a shared check to see the tasks connected to it, open a branch or **View check** to compare isolated and integrated evidence, or **Show timeline** to inspect overlap, gaps and shared waits. |
| Steps | **Stages**: the ones that run, with their rounds and summaries. **History**: the whole run in order (below). |
| Questions | Answer or dismiss an open clarification. Work resumes when every blocking question is settled. If enabled, the conductor answers eligible questions from project evidence and hands the rest to you. |
| Findings | Reviewers, and each finding's claim, location, verifier evidence, duplicates and fix. |
| Summary | **Summary**: the written report, the pull request, measured comparisons, token estimates, and disk, CPU and RAM readings. **Report**: targets, measurements, outstanding work, directions and usage. **Save HTML** creates a local, self-contained snapshot with a stage graph, links and a filter for unresolved checks. Review its contents before sharing. It contains project text and stays at the time of export. |

**Elapsed** runs from launch through the last update or finish, including
pauses. **Worker time** adds up every turn's active time. Six agents active
for one minute each add six minutes of worker time in one elapsed minute.
**Peak overlap** counts simultaneous turns, including turns waiting for
input or a shared lock. **Shared waits** filters the timeline to turns that
queued for the daemon lock. Expand a row to read its cumulative wait.
Time without an agent turn may include setup, integration and pauses.

**Pause** stops active workers while keeping pending work and their checkouts.
**Resume** continues from saved checkpoints. **Skip step…** is available for
skippable stages. **Stop run…** ends the run and queues cleanup of its scratch
worktrees. Changes already merged into your folder stay there.
After a daemon restart, previously active runs pause, and waiting runs keep
their questions and decisions; a verify round in progress is not counted twice.

Git write tasks use separate worktrees, even with a worktree limit of one.
Merging back checks the original branch and HEAD, file ownership, and overlap
with working-copy changes while preserving your index. Non-Git work runs
serially in the selected directory. Delta re-review requires Git.

### Change direction

Choose **Redirect** and describe what should change. For example, “Prioritize
cold startup on the same corpus. Report warm startup separately.” **Guide
next turns** saves the instruction for future turns. Workers already running
finish with their current brief.

For a larger change, check **Pause and rethink the approach**. This interrupts
current work. **Resume** runs a read-only planner before continuing. Read
the revised approach under **Latest direction** or in **Report**. Completed
work, task ownership, outstanding checks and required approvals stay in place.
Changing the plan does not undo edits already merged into your checkout.

**Let AI answer questions** applies to routine clarifications, including
questions recovered from interrupted turns. The conductor reads earlier
decisions, and the following turns receive its answer. One shared question
gets one decision. While AI is deciding, the question appears in Questions
without an answer form. Otto asks you if no usable answer is available.
Explicit planning stops, human checks and unresolved failures still require
your decision. A direction never counts as approval.

**Permission requests.** Agents run without permission prompts, but their CLI
still asks for a command its own safety check cannot clear. With **Let AI
answer questions** on, Otto decides these without you where it is safe:

1. A fixed check in Otto reads the command. Only a command that reads, or that
   changes files in the task's own worktree or in a temporary folder the agent
   made itself, goes on. A path that is not certain (a variable, `cd` and a
   wildcard, a script, `xargs`) is denied, and the agent is told to write it
   in full. The check knows the plain spellings of a command, on purpose:
   what it does not know goes on to the AI or to you.
2. An AI of another role, never the one that asks, allows it once or denies it
   with a reason. The agent reads the reason and goes on.

Everything else waits for you: pushing and publishing, other systems, databases
and containers, credentials, Git's own data (a worktree shares it with your
repository), any path outside those folders, work that is not committed, and
whatever the AI cannot judge in time. So does every request when the option is
off. Only Claude Code tells Otto the exact command, so requests of other CLIs
always wait for you. The time an agent waits is not counted as work. What you write when you stop a
run at a request stays with that request.

### The history

**Steps → History** shows the whole run, top to bottom. It starts with what you
asked, then each stage (with its round on a loop) and every worker thread it
opened, in order — who it is (role, provider · model), what it worked on, its
state, time and tokens. Questions and answers, check decisions, review scores
and the pull request sit between them where they happened. A thread the run
used for several turns (a repair turn, a follow-up) is one entry.

Each entry starts collapsed. Click it or press Enter on the row to read
the prompt, follow the conversation and write to that worker with its own
composer. **Open thread** shows it full size in Threads.

- While the run's turn is active in a thread you can still write to it. A
  steered message reaches the agent within that turn; a queued one runs right
  after it, and the run then asks the agent for its report again — it never
  takes the reply to your message as the report. Approvals and questions in it
  stay answerable.
- After the turn, a message starts a normal turn in that thread. The run does
  not read it — except after a failure: **Continue** takes the failed step's
  latest worker's reply after the failure as the step's result if it is the
  JSON report. **Use last reply** imports from the lead thread.

## A run's threads in Threads

The lead thread and every worker are ordinary structured threads. In the
Threads list they fold into one **Factory runs** group, closed by default. A
run that waits for you, or a thread of it that does, opens the group and counts
in the **Needs you** filter. The **Factory** entry in the sidebar counts the
work items that need you and the runs without one that wait for an answer. A run's workers stay out of History. Each
of these threads shows one line under its title: the run it is part of, the
run's status and **Open in Factory**. A thread of your own that you attached a
run to stays in the main list, with the same line.

## Choosing workers

In the options of a flow with **Multiple planners** enabled on a plan
or scan, set **Planners** to 10 and **Parallel agents** to 10 to request ten
simultaneous jobs. Planners beyond the preset’s assigned models repeat the
planner role. Existing assigned models keep their settings. After all
planners finish an ordinary plan or scan, one separate agent combines their answers. Each planner
gets room in the comparison, and long excerpts are marked as truncated.

**Parallel agents** limits jobs that may run together. The **Worktrees**
setting also caps isolated Git jobs. Non-Git writes run one at a time.
Linked plans, task batches and reviews run up to the linked thread
limit in Settings → Threads. A full group can refuse new work. Close an
unused linked thread before resuming. A provider’s own limits on nested
subagents are separate. A worker waiting for input or a build lock appears
separately from working agents. A failed run can resume from its saved
answers, even after restarting Otto. If the launch preview says six active
and three writing, **Raise worktrees to 6** lets up to six disjoint Git
tasks write in parallel. More slots cannot make dependent tasks independent.
With a token budget, Otto waits for each turn's usage before starting the next.

## Models, token use and command budgets

Choose a provider, model and effort per role. Explicit model picks stay
pinned. For an unset model with a provider catalog, Otto skips recognizable
lower-tier options when selecting the default. A provider without a catalog
uses its configured default.

Each stage gets a written method for its preset's kind of work, and workers
get the whole request, the part of the plan about their task, the files to
read first and their linked checks. A shared repository digest, deduplication
before skeptic review and fresh threads for delta reviews keep repeated
context down. The planner, scanner, conductor, plan reviewer, verifier and skeptic default to high
effort when the preset leaves effort unset. The verifier never reuses the
thread that built the change. The token savings shown on the run page are
estimates. An optional token cap counts input
plus output, with cached input counted once. Otto permits one unsettled turn
at a time under a token cap, warns in daemon logs near 80%, and stops
dispatching at the cap. The last turn can exceed it.

With **Queue heavy builds & tests** enabled, build gates, performance
measurements, shared builds and wide suites queue for a daemon-wide
first-in, first-out lock. Independent writers, source inspection and
focused tests in private Git checkouts can proceed while a shared job waits.
For example, `cargo test -p my_crate --lib` can run independently while
`cargo test --workspace` uses the shared slot. A command already using
the project's `heavy.sh` uses the wrapper's own queue. Its wait is internal
to that process. Otto reports its own lock waits separately.

**What agents share.** Most tokens of a run are input that several agents read
again. A run saves them where the result stays the same:

- The prompts of one role start with the same bytes. An agent that goes on in
  a conversation, or starts as a copy of one, is not sent that part again.
- When three or more agents read the same code, one of them reads it first and
  judges nothing. The others start as copies of that conversation. Only Claude
  Code does this: a copy on Codex cannot use the cache of the conversation it
  came from and costs more than a fresh start, and the other CLIs cannot copy.
- The blueprint goes on in the conversation its plan was made in, and is sent
  only what came after the plan. With several planners, or another model for
  the blueprint, it starts fresh with the whole plan.
- A conversation is compacted at 200,000 tokens, or 250,000 for a role that
  writes code. On a Claude model with a window of a million tokens it is
  600,000, or 400,000 for a role that writes code.
- A fix, or a second look at one, goes on in its own earlier conversation while
  that costs less than a fresh one. Above 250,000 tokens (200,000 for a role
  that writes no code), a fresh agent starts from a short handover.
- Reviewers read again only what changed, and a skeptic gets only the fields it
  needs.

Who judges work never starts from the conversation that made it. A copy or a
continued conversation has the permissions of its new role, never those of the
one it came from. A role can run on one of your own accounts of its provider;
copies are made only within one account.

Checks with the same command share a verifier turn. Large integrated
checklists can run independent batches in parallel on copies of one Git
tree. Each batch publishes its results as it finishes. Shared work follows
the local batches. The daemon schedules whole verifier turns and cannot
intercept arbitrary shell commands an agent starts. The API can also lease
the shared slot for an active flow agent. Lock wait is reported separately
and does not count as a turn's working time.

The watchdog samples free space on the workspace and scratch volumes and
checks host RAM. It pauses an active flow when free disk falls below the
configured floor or RAM use exceeds the ceiling. CPU load is displayed.
The default thresholds are 20 GB free and 92% RAM use. A quiet
worker gets a progress check after ten minutes and is shown as stalled after
twenty; being quiet never ends it.

## REST, WebSocket and MCP

- **REST** provides preset CRUD, workspace run listing and start, snapshots,
  pause/resume/cancel/skip, run guidance and rethink
  (`POST /thread-flows/{run_id}/directions`), question answers, decisions about
  what runs long (`POST /thread-flows/{run_id}/waits/{wait_id}/answer`, a person's own), task updates, checks (add with
  `POST /thread-flows/{run_id}/checks`; edit, mark not relevant, reopen or
  decide with `PATCH /thread-flows/{run_id}/checks/{cid}`), evidence files
  (`GET /thread-flows/{run_id}/checks/{cid}/evidence/{round}/{name}`), the
  pull request (`POST /thread-flows/{run_id}/pull-request`, previewed with
  `dry_run`; only a signed-in person opens it), finding reports and transitions, and heavy-lock acquire,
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
  `otto.report_flow_finding`. Only a person steers a run or settles what it
  asks: the control, answer and check-decision routes refuse an agent, and
  those tools always ask you first. A flow's verifier runs an API check's requests
  with `otto.run_flow_api_check` (its own run's checks only, loopback only). A Security Review's threads send their test cases with `otto.security_run_cases` (their own run only; Otto sends within the confirmed set-up). Workspace-pinned tokens supply the workspace
  constraint on run-ID calls.
  [Thread Flows REST and MCP contract](../contracts/api.md#thread-flows) · [MCP](./mcp-control-plane.md)

## Troubleshooting

| Symptom | What to check |
|---|---|
| A preset or launch is unavailable | Check the workspace, Agents grant, selected folder and installed provider. A model catalog with no eligible default needs an explicit model. |
| Waiting for input | Open **Checklist** for checks that need a decision, then **Questions** for blocking items. A manually paused run also needs **Resume**. |
| The checklist is empty | The plan has not produced one yet, or the run started before checklists existed. A blueprint without checks gets one repair turn; after that the run uses the older build gate and says so in the stage summary. |
| A metric check fails with "No measurement" | Its command exited 0 but printed no `OTTO_METRIC <name>=<number>` line, or the value was not a number. Fix the measuring command (Edit… in the row) and reopen the check. |
| No replay check was added | The Record step's summary says why: the record command was not run or failed, it recorded no case, the kept recording did not match the digest the command printed, a `/port` run had no command for the port, or the agent found nothing it could record through a process boundary. Read-only presets and folders outside Git never get one. Add your own command check if you need one. |
| A case is unstable | Its runs gave different exit codes or output, so it is left out of replay. Remove clocks, random values, temporary paths and network from what it prints, or drop it. |
| "the recording was modified" | A stored output, helper script or the manifest no longer matches its checksum. Recordings are not edited: start a new run to record again, or drop the check. |
| The speedup check says "inconclusive" | The change is within the noise band of the timing rounds. Use heavier cases, or run on a quieter machine. |
| "the baseline no longer matches the recording" | The original in the Record step's checkout no longer gives the recorded results, so it is not timed. Something changed files in that checkout; start a new run to record again. |
| The speedup check fails with "The checkout of the original was modified" | Tracked files in the Record step's checkout differ from the starting tree, or the checkout is gone, so a speedup against it proves nothing. Start a new run to record again. |
| A case "timed out … a process it started kept its output open" | The case started a background process that held its output open. Stop it inside the case, or send its output elsewhere. |
| "--subject was given but case … does not use {subject}" | Replay against another command needs every case to invoke the program through `{subject}`. Record again with such cases. |
| A UI check has no screenshot | The verifier captures with what the repository can run. Name the command in the check's **How**, or turn it into a check you judge. |
| Waiting for a build or test | Check the heavy-lock holder and queue. Waiting time is tracked separately from active time. |
| Paused for resources | Free space on the workspace or scratch volume, or lower memory use. Resume when the warning clears. |
| A Git task could not merge | Inspect the error and owned paths. Your branch, HEAD, or overlapping files may have changed. Git-based runs need an initial commit. |
| Create pull request is refused | A changed file had your own uncommitted edits when the run started, the repository is not registered in Otto, or the run already has a pull request. The sheet names the reason. |
| The **Flows** strip or the Flow tab is gone from Threads | Flows start and are followed in **Factory**. Runs started earlier are there too, and their threads link to them. |
