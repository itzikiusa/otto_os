# Thread Flows as goal loops

Status: design, 2026-12-08. Branch `feat/flows-goal-loop`.

## Why

A Thread Flow today is a preset list of up to twelve hardcoded steps run once,
top to bottom. The owner's verdict after running Performance Optimization: the
steps shown are partly irrelevant, the scanning and implementation are basic,
and nothing proves the work is right. Three causes in the code:

- **Fixed steps.** A preset is a static step array (`presets.rs`). The
  performance preset is the feature preset with the first step swapped, so it
  still runs a six-lens review that includes security and usability.
- **Starved agents.** Each step's instruction is one sentence. A worker gets
  the request cut to 4,000 characters and a digest of the branch name plus five
  manifest names (`token_opt::slice_brief`, `task_digest`); the repository
  digest is capped at 8 KiB and 160 paths.
- **No verification loop.** The only gate is the build gate. When it fails on
  changed code the run fails and waits for a manual resume (`review.rs`, gate
  returns `Err(Conflict)`); when checks already failed at the start it
  continues. Per-task skill checks are self-reported and never compared with
  executed commands. There is no checklist, no evidence and no pull-request
  step.

## What the owner asked for

In his words, condensed:

- A flow describes a **goal loop** with a **verification loop**: a checklist
  with evidence.
- Planning creates the task list and the verification checklist. The checks
  depend on the skills the work needs and on proper behaviour in general.
- There is a **visible verification**: UI when that is how the behaviour is
  seen, or an API call with its fields.
- If verification does not pass, the flow does not go to the next step; the
  work goes back to the agents to fix.
- Review follows, with the same loop. Then a final summary with the option to
  create a PR or PRs.
- This holds for every flow. The list of steps is dynamic.
- Scanning and implementation must be a lot better; the token saving went too
  far.
- A new flow for "delusional programming", for example "improve the
  performance of the API by 100x".
- The person can edit the checklist, add checks, or mark one not relevant.
- Every check has a priority. Low priority is still checked; priority tells
  the person how much a failing check is worth fixing ("if low priority will
  take 10 days to fix, I would skip it").
- When a check keeps failing, or the 100x target is not reached, the flow
  stops on it and the person decides.

## Goals

1. Every run has a goal and a checklist; each check ends with evidence a
   person can inspect, or with a recorded human decision.
2. A failing check sends work back to agents, bounded, and never passes
   silently.
3. The stages a run shows are the ones that run does.
4. Agents get enough instruction and context to do thorough work.
5. A finished run can become a pull request from the Summary.
6. A moonshot flow that chases a measured target through experiments.

## Non-goals

- Merging Thread Flows with the Workflows engine. The criterion vocabulary is
  borrowed; the engines stay separate.
- A task that spans repositories. Several repositories side by side are
  supported with one task per repository (see "Several repositories").
- An MCP tool that lets an agent drive the live browser. Screenshots come
  from what the repository can already run (see Evidence).
- Changing how worktrees, file ownership, heavy lock, watchdog and token
  accounting work.

## Anti-goals

- A check marked passed because an agent said so. A pass needs evidence the
  daemon can tie to something that happened.
- A run that loops forever or burns tokens on a check nobody would pay for.
- More chrome. The monitor gains one tab and loses stage noise.
- Old runs and saved custom presets breaking.

## Approaches

**A. Bolt a checklist onto the linear engine.** Add a check table and one more
step kind, leave presets as they are. Small, but the loop stays an exception:
"go back and fix" has to rewind a one-pass index loop, and the irrelevant
steps stay.

**B. One canonical loop for every flow, configured by the plan (chosen).**
All built-in presets share one short pipeline. The plan decides which stages
this run needs, which review lenses apply, the tasks and the checklist. Verify
and Review are loops with a shared stop rule. The existing step executors are
kept and re-arranged; the new code is the checklist, the verify loop and the
blueprint.

**C. Rebuild flows as generated Workflows graphs.** Workflows already has
goals, criteria and check rounds. It lacks per-task worktrees, file ownership,
integration checks, heavy lock and the flow monitor. Converging the engines is
a larger project than the feature and risks both.

B is chosen: it gives the loop the owner described for every flow, deletes
stage noise instead of adding to it, and reuses the executors that already
work. From C it borrows the criterion fields and the "exit code is ground
truth" rule for command checks.

## The loop

```
Understand -> (Plan review) -> Blueprint -> Build -> Verify (loop) -> Review (loop) -> Summary
                                  |                     |                 |
                             tasks + checklist      fix rounds       fix rounds, then
                             + which stages run     or decision      the checklist again
```

| Stage | Step kind used | What it does |
|---|---|---|
| Understand | `plan` or `scan` | Plan, baseline, reproduction, scope or audit, by preset. Scans keep shell access in an isolated worktree. |
| Plan review | `plan_review` | Challenges the plan. On by default for feature, bug fix and refactor. |
| Blueprint | `task_list` | Returns the goal, tasks, checklist and stage choices as one JSON object. |
| Build | `implement` | Tasks in worktrees, integrated by ownership. Per-task review runs inside this stage when the blueprint asks for it. |
| Verify | `verify_gate` | The checklist loop below. |
| Review | `fix_loop` | Lens review, skeptic verification, fixes; then the checklist is verified again. |
| Summary | `final_summary` | Report, and the pull-request offer. |

Step rows are still created when the run starts, so their order and the
"rows match the configuration" invariant hold. What makes the list dynamic:

- The blueprint returns `stages`: whether Build, per-task review and Review
  run, with a one-line reason for each stage it drops, and the review lenses
  that apply to this change. Dropped stages become `skipped` with the reason
  in `output_summary`.
- The UI lists the stages that run. Stages the plan dropped sit behind one
  "N not needed" disclosure with their reasons.
- Constraints the blueprint cannot override: a read-only preset never builds;
  Verify runs whenever there is at least one open check; Summary always runs.

Security Audit keeps its skeptic pass between the scan and the blueprint
(findings are verified before they become tasks).

The blueprint belongs to the step kind, not to the preset: every `task_list`
step returns it, so custom presets and stored overrides of built-ins get a
checklist too. On such a step list the stage choices apply by kind: dropping
Review skips every `full_review`, `verify_findings` and `fix_loop` step;
dropping per-task review skips a `task_review` step. A preset with checks but
no `verify_gate` step is still verified, through Summary's precondition
(below). A run that was already past its task list when the daemon was
upgraded has no checks and behaves as before.

## Checklist

A check is one falsifiable statement about the result.

| Field | Meaning |
|---|---|
| `title`, `detail` | What must be true, and how to judge it. |
| `kind` | `command`: a command exits 0. `api`: a request returns the stated fields. `ui`: a behaviour is visible, shown by captured images. `metric`: a measured number meets a target. `inspect`: an independent agent confirms it by reading the code and cites file and line. `human`: only the person can judge. |
| `priority` | `high`, `medium`, `low`. Orders the work and informs decisions. It never makes the engine skip a check. |
| `command`, `how`, `expect` | The command, the procedure, the expected fields or look. |
| `metric` | `baseline`, `target`, `unit`, `direction` (lower or higher is better), and `best`, the best measured value so far. |
| `source` | `plan`, `skill:<name>`, `review`, `user`. |
| `task_ids` | Tasks expected to make it pass. Implementers see the checks linked to their task. |
| `status` | `pending`, `passed`, `failed`, `needs_decision`, `skipped`, `not_relevant`. |
| `attempts`, `evidence`, `triage`, `decision` | Verification history (below). |

Where checks come from, in the blueprint prompt:

1. The acceptance criteria in the request.
2. Proper behaviour in general: the repository builds, its existing tests and
   linters pass. The commands are found in the repository (manifests,
   `AGENTS.md`, scripts), never assumed.
3. Each selected skill: what that skill says a correct result must satisfy.
   The existing per-task `skill_checks` become checks with source
   `skill:<name>`.
4. At least one visible check when the change has a user-facing or API
   surface: `ui` with what to capture, or `api` with the request and the
   fields to assert.
5. For performance work, `metric` checks with the measured baseline and a
   target, plus the command that measures them.

When Plan review runs before the blueprint it challenges the plan; the
blueprint prompt itself must apply one test to every check it writes: would
this check fail if the work were broken?

### Editing

At any time while the run is not finished, the person can add a check, edit
one, mark it not relevant, or reopen it. Editing what a check verifies resets
it to `pending`. The engine reads the checklist fresh every round. A launch
toggle, **Pause after planning** (off by default), makes the run wait after
the blueprint so the checklist can be reviewed before any code changes.
Checks added after Verify has finished are picked up by the verification that
closes Review, or by Summary's precondition when Review does not run: Summary
does not start while a check is `pending`, it sends the run back through the
verify loop first. Adding checks to a finished run is out of scope.

### Verify loop

```
round = 1
loop
  open = checks that are pending, or failed with rounds left
  if none: stage done
  verify the open checks                (verifier agents; never the implementer's thread)
  record result and evidence per check
  if all passed: run one regression pass when fixes happened, then done
  if rounds are used up, or a round changed nothing:
      triage the stuck checks, mark them needs_decision, wait for the person
  else
      turn failed checks into fix tasks, build them, round += 1
```

- **Verifier.** A new role, `verifier` (falls back to the skeptic's
  assignment). It works in a detached worktree at the integrated tree, like
  the gate does now, with a fresh thread. Checks are grouped so one turn
  verifies a batch; `metric` batches and heavy `command` batches hold the
  heavy lock.
- **What counts as a pass.**
  - `command`, `metric`, `api`: the assertion is one command whose exit
    code is the verdict (no pipes or chaining, as the gate requires today;
    an `api` check that needs a request and an assertion is a script in the
    repository or two commands, the last one asserting). The reply names the
    command; the daemon finds it among the commands it observed in that
    thread with exit 0, using the existing attestation
    (`validate_gate_checks`, `command_matches_any_evidence`).
  - The executor today keeps only the command strings. It will also keep the
    last 2 KiB of each observed command's output. A `metric` command prints a
    final line `OTTO_METRIC <name>=<number>`; the daemon reads the value from
    the output it observed and compares it with the target itself. The
    verifier's own figure is never used. The same tail is the evidence shown
    for `command` and `api` checks.
  - `ui`: at least one image file that exists, was produced in this round,
    and is copied into the evidence store.
  - `inspect`: a note that cites file and line, from a thread that did not
    write the change.
  - `human`: never passed by an agent. It is listed under "Needs you" from
    the start with the instructions for the person, who can answer at any
    time: **Passed**, **Fails** (with a note, which sends it to a fix round
    as the evidence), **Skip** or **Not relevant**. Unanswered human checks
    do not stop Verify or Review. The run waits for them once, before
    Summary.
- **Checks that already fail.** Today's gate excuses checks that failed
  before the flow changed anything. The same rule holds: a `command` check
  that fails on the untouched baseline is recorded as failing before the
  work, shown as such, and goes to the person as a decision rather than to a
  fixer, unless a task is linked to it.
- **Fix tasks.** Failed checks are batched into fix tasks by the owned files
  of their linked tasks, as `split_fixes` batches findings by folder. A fix
  task owns the whole flow folder, so it can change a test with the code, and
  fix tasks run one at a time through `run_task`, each from the tree the
  previous one integrated. The fixer receives the failing evidence and names
  the files it changed; the run records the paths it wrote.
- **Rounds.** `verify_fix_rounds`, default 3, per stage entry.
- **Triage.** One turn, only when checks are stuck: for each, why it still
  fails, what it would take, effort (`small`, `medium`, `large`) and risk.
  Stored on the check.
- **Decision.** The run goes to `waiting_input`. The person sees every stuck
  check on one screen with its priority, evidence and triage, and picks per
  check: **Fix it** (grants another set of rounds), **Skip** (accepted as
  unmet, listed as an open risk in the summary), or **Not relevant** (out of
  scope). The run resumes when no check needs a decision and no blocking
  question is open.
- **Old gate.** A run with no checks (old runs, custom presets without a
  blueprint) reaches `verify_gate` and runs today's gate unchanged.

### Review loop

The existing fix loop (lens review, skeptic, fix, delta review) stays, with
three changes:

- The lenses are the ones the blueprint chose for this change.
- On a run with checks the old build gate is not used. Review starts from the
  tree Verify has just passed. After each review fix round the `command`
  checks run again before the delta review, and a failure goes to the verify
  fix path instead of failing the run.
- After the last fix round the checklist is verified again (all non-human
  checks once). Regressions go through the same fix rounds and decision.
  Fixes made in this closing verification get a per-task review each, not
  another lens round.
- Blocker and major findings still verified when the rounds run out go to the
  person the same way (**Fix more** or **Accept as known issue**). Minor ones
  are listed in the summary.

## Evidence

Each verification appends an evidence entry to the check: round, kind
(`command`, `http`, `image`, `metric`, `note`), a one-line summary, the
command and exit code, an output tail of at most 2 KiB, the measured value,
the verifier's thread, and file names. The last three rounds are kept on the
row.

Files (screenshots, response bodies, logs) are written by the verifier under
`.otto-flow-evidence/<check id>/` in its worktree. After the turn the daemon
copies the files the reply names into
`<data dir>/thread-flow-evidence/<run id>/<check id>/<round>/`, accepting
images, JSON, text and logs up to 5 MB each and ten per check per round. They
are served by an authorised route and removed when the run is deleted. The
evidence folder is excluded from slices and diffs like other private
artifacts.

Agents have no screenshot tool of their own. A `ui` check's `how` names what
the repository can run (Playwright, the project's own end-to-end harness, a
CLI capture). When the blueprint finds no way to capture, it writes the check
as `human` with the steps to look at it.

## Better work

- **Playbooks.** Each stage gets a method, written per preset category, in
  place of the one-sentence instruction: how to do the job, what evidence to
  return, what is not acceptable. A performance scan measures before it
  proposes, attributes time to causes, ranks candidates by measured share, and
  names the harness that Verify will reuse. An implementer reads the listed
  files and their callers first, finishes the task without stubs, runs the
  linked checks itself and reports the commands. Playbooks are built-in text
  per category; a preset's own instructions are appended as today.
- **Context.** Workers receive the whole request (up to 32,000 characters),
  the part of the plan that concerns their task, a `read_first` file list and
  notes from the blueprint, and their linked checks. The repository digest
  (at most 8 KiB) carries the branch, status, manifests, the repositories'
  roots and folders two levels deep, never a file list: agents list files
  themselves. Lists a prompt budget would cut (the coverage turn's tasks and
  checklist, the summary's checklist, a triage's checks) go to the agent whole
  as JSON files in `.otto/context/<run>/` inside the agent's working
  directory (every provider reads its own workspace; agy refuses paths outside
  it). The folder ignores itself with a `*` .gitignore, so no status, diff,
  review or pull request picks it up, and it is removed with the run's
  worktrees. The prompt carries the path and one title per item. Earlier-stage summaries grow
  from 24,000 to 60,000 bytes.
- **Independent verification.** The thread that verifies is never the thread
  that built.
- **Effort.** Planner, plan reviewer, verifier and skeptic default to high
  effort when the preset leaves effort unset.
- The token cap stays the way to bound a run. Runs will cost more; an estimate
  of 1.5 to 2.5 times today's tokens, not measured.

## Summary and pull request

The summary report contains the goal, what changed, the checklist with status,
priority and evidence, every skipped or not-relevant check with who decided,
findings and their disposition, measured comparisons from metric checks, and
open risks.

When the run changed files in a Git repository that Otto knows, the Summary
tab's main action is **Create pull request**. It shows, before anything is
sent: the repository and target branch, the branch that will be created or
used, the commit message, the PR title and description (drafted from the
summary, editable), and the files. On confirm the daemon creates the branch
if the checkout is on the default branch, commits the files the flow
integrated, pushes, and opens the PR through the existing
`create_pr_for_repo`. The PR is recorded on the run and linked from the
Summary. Commits and PR text carry no AI attribution. When the folder's
repository is not registered in Otto, the action is replaced by a line saying
so with the changed files listed.

The person's checkout is never committed in or switched. The daemon builds
the commit in a temporary worktree: a new branch `flow/<slug>` cut from the
checkout's HEAD, carrying only the difference between the run's baseline tree
and its integrated tree for the files the run's tasks own. Two cases are
shown before confirmation:

- A file the run changed already had uncommitted edits when the run started.
  The PR is refused with those files listed; the person commits their own
  work first, or opens the PR by hand.
- HEAD has commits that the target branch lacks. The preview lists them as
  part of the PR, and the person confirms or cancels.

After the PR is created the flow's changes are still uncommitted in the
checkout; the Summary says so and names the branch that holds them.

One PR per run. Splitting a run into several PRs is deferred: the checklist
was verified on the combined change, and a slice of it has no evidence.

## Moonshot

A built-in preset, **Moonshot** (`/moonshot`), for a target that ordinary
tuning will not reach.

- **Understand** is read-only, like every scan. It attributes the cost
  (where the time or memory goes) with what the repository already has,
  states what would have to be true to reach the target, and names the
  measurement command, or specifies the harness when the repository has
  none.
- **Harness first.** When a harness has to be written it is the first Build
  task, on its own, and it is part of the change (and of the PR). The
  verifier then measures the baseline with it, before any bet starts; until
  then the target check has no baseline.
- **Blueprint** returns the target as a `metric` check, guardrail checks
  (tests stay green, the API contract holds), and a ranked set of **bets**:
  each a task with a hypothesis, an expected multiplier, a cost and a kill
  criterion.
- **Build** runs the top bets in parallel worktrees. After a bet is built, a
  short measurement turn runs the harness in that worktree under the heavy
  lock, by the verifier. A bet whose observed value does not beat the
  current best by the preset's minimum gain is discarded and its numbers are
  kept. Winners are taken best first: the first is integrated; each further
  one is applied on top of the integrated tree in a scratch worktree and
  measured again there, and is integrated only if the combined number still
  gains. Nothing reaches the checkout unmeasured, so nothing is rolled back.
- **Verify** measures the integrated result. While the target check fails and
  rounds remain, the miss sends the run back to the **planner**, not to a
  fixer: it sees the ledger of bets with their numbers and returns the next
  bets. `explore_rounds` defaults to 4.
- When rounds are used up or two rounds in a row gain less than the minimum,
  the run stops on the target check with the multiplier reached, the ledger
  and the next bets with their costs. The person chooses to continue, keep
  what was won, or drop the target.
- The summary shows the ledger (bet, measured multiplier, kept or discarded,
  why) and the cumulative result.

Preset settings that carry this: `explore_on_miss` and
`keep_only_measured_wins`, with `min_gain_pct` (default 5) and
`explore_rounds`. Guardrail checks use the normal fix path. The ledger is
the task list itself: a bet is a task with its hypothesis, expected and
measured values, and outcome.

## Surfaces

### Data

- New table `thread_flow_checks` in a new migration after 0259, in the
  JSON-row shape of the other flow tables. It is archived automatically.
- `FlowRunSnapshot.checks`; `ThreadFlowRun.goal` and
  `ThreadFlowRun.pull_requests`; `ThreadFlowTask` gains `context` and, for
  bets, `bet` (a check's `task_ids` holds the link to tasks); `FlowRoles.verifier`;
  `FlowPresetConfig` gains `verify_fix_rounds`, `pause_after_planning`,
  `explore_on_miss`, `keep_only_measured_wins`, `min_gain_pct` and
  `explore_rounds`. Every new field has a serde default so stored rows and
  older clients keep working.
- At most 200 checks per run.

### REST, WebSocket, MCP

- `POST /thread-flows/{run_id}/checks` adds a check.
- `PATCH /thread-flows/{run_id}/checks/{check_id}` edits fields, sets not
  relevant or reopens, or records a decision.
- `GET /thread-flows/{run_id}/checks/{check_id}/evidence/{round}/{name}`
  serves a file.
- `POST /thread-flows/{run_id}/pull-request` previews with `dry_run` and
  creates on confirm.
- `thread_flow_updated` gains kind `check` with the full row.
- One governed MCP tool, `otto.update_flow_check` (add, edit, decide), in
  both catalogs, approval-gated like `otto.update_flow_task`.
  `otto.get_thread_flow` returns checks through the snapshot.
- Same permissions as today: Agents Edit to change, Agents View to read.
- Contracts in `docs/contracts/api.md` and `ws.md`, UI types in
  `ui/src/lib/api/types/thread-flows.ts`, and `docs/features/thread-flows.md`
  change together.

### UI

The monitor gains a **Checklist** tab, first in the row and the default while
a run is active.

```
Goal  p95 of GET /wallet/balance at or under 40 ms, no behaviour change
7 of 9 passed · 1 failing · 1 needs you                          [ Add check ]

NEEDS YOU
  HIGH  p95 <= 40 ms                      metric   61 ms after 3 rounds
        Why: the remaining time is one synchronous ledger read.
        To fix: move the read behind the cache · effort large · risk medium
        [ Fix it ]  ... Skip · Not relevant

FAILING (round 2 of 3)
  MED   Balance response keeps "currency"   api    field missing  > evidence

PASSED
  HIGH  go test ./... passes                command   exit 0      > evidence
  LOW   Settings page shows the new toggle  ui        2 images    > evidence
SKIPPED OR NOT RELEVANT (2)  >
```

- A row expands to its detail, evidence (command, exit code and output tail;
  image thumbnails that open large; request and response; baseline, value and
  target), earlier rounds, and linked tasks. Row menu: Edit, Mark not
  relevant, Reopen.
- The flow banner and the Agents tab list the stages that run, with the round
  on a looping stage ("Verify · round 2"), and the "N not needed" disclosure.
- The banner's alert counts checks that need a decision together with open
  questions, and opens the Checklist tab.
- Summary tab: the report, then **Create pull request** as its one main
  action, or the PR link once it exists.
- Launch card: the shorter stage list, and the **Pause after planning**
  toggle.
- Loading, empty ("The plan has not produced a checklist yet"), failure and
  loaded states; light and dark; keyboard reachable; narrow widths; long
  lists scroll inside the tab.

## Visible verification (added 2026-12-08, after the first live run)

The owner asked to see the verification, not only its verdict: "prepare html
for the feature, see how it looks", or "postman (otto api) validation,
including some automation".

### HTML preview for UI checks

- A `ui` check's evidence may include a self-contained HTML file (inline
  CSS, images as data URIs, at most 2 MB) next to images: a snapshot of the
  page or state being judged, or a small page that shows the feature.
- The Checklist row shows it in the existing sandboxed frame
  (`HtmlFrame`, `sandbox=""`, no scripts, loaded as text) and opens it
  large. The evidence route sends a sandbox CSP for every file.
- A `ui` check passes with at least one image or one HTML file produced in
  the round. The verifier's method: capture with the repository's tooling
  when it has any, and save the HTML snapshot whenever the thing judged is a
  web page.

### API checks through Otto's API client

- An `api` check may carry `requests`: an ordered list of
  `{name, method, url, headers, body, assertions, extract}` in the shape of
  the API client's automation steps (assertion kinds `status`, `json_path`,
  `duration_ms`; variables extracted from one step feed the next). URLs use
  `{{base_url}}`. A check with requests needs no `command`.
- The daemon runs them, not an agent. The verifier starts the service in its
  worktree and asks the daemon to run the check, giving only the check id and
  a loopback `base_url`; the daemon executes the requests that are stored on
  the check (the ones the person sees in the checklist), through the API
  client. This is a flow-scoped tool for the run's own verifier thread: it
  needs no approval card, because it changes nothing and runs only what the
  plan recorded. Approval-gated API tools are not used; a flow worker cannot
  wait on a card.
- Loopback is allowed for these runs only. Any other host follows the
  workspace's API client rules; Otto's own port and cloud metadata addresses
  stay blocked.
- The requests are saved in the API client as a collection named after the
  run, with one automation per check, and each verification is an automation
  run there. The Checklist row shows each step (method, URL, status, time,
  assertions, response excerpt) and links to the automation, where the
  person can read the full responses and run it again.
- The check passes only when the daemon's own run of this round passed every
  assertion. Nothing the verifier says counts.

### Left out

- A daemon-side screenshot of an HTML file or URL for agents (none exists;
  the live browser is person-only). Screenshots still come from the
  repository's tooling.
- Starting the service from the daemon. The verifier's shell does it.

## Per-task verification, review score, several repositories (added 2026-12-08)

The owner's words: "the tasks/verification can be per task … we have 20
tasks, involving 4 services, group them, or by feature. 1. create relevant
agents to implement. 2. once an agent completes, verify vs the verification
that all is done and the requirement is met, send back to the agent if not.
3. complete re-verification once all is complete, send back to agents if not
(or new agents). 4. review: 3 rounds is not a must; if no issues after round
1 — and we should have minimal issues, as verification should have caught a
lot — we stop after 1; a score should be given. 5. offer PR; more than one
microservice should be supported."

### Groups

The blueprint gives every task a `group`: the service it belongs to, or the
feature slice when the work is in one service. Tasks and checks are shown
grouped (a check's group is that of its linked tasks; checks that span
groups or link to none are "Whole change"). A group is a label, not a unit
of execution: tasks still run in parallel by ownership.

### Verify each task when its agent finishes

- When an implementer finishes a task, the checks linked to that task alone
  are verified at once, in that task's worktree, by the verifier (never the
  implementer's thread), with the same pass rules and evidence as the Verify
  stage.
- A failed check goes back to the same implementer thread with the evidence.
  The task is not integrated until its checks pass or its attempts
  (`MAX_TASK_FIXES`) are used up; then it is integrated as it stands and the
  failing checks stay `failed` for the Verify stage, which has fixers and
  the decision.
- This replaces the opinion-based per-task review as the default per-task
  gate. A blueprint can still ask for a per-task review; it runs after the
  task's checks pass.
- Checks linked to several tasks, or to none, are verified only in the
  Verify stage, which re-verifies everything on the integrated tree. A check
  that passed per task is verified again there: integration can break it.

### Review: stop when clean, give a score

- After a round and its skeptic pass, review ends when no confirmed blocker
  or major finding exists. Confirmed minors are fixed in one pass with no
  further lens round. A further round happens only after confirmed blocker
  or major findings, up to `review_fix_iterations`.
- Each lens returns a score from 0 to 10 with a one-line reason. Scores are
  stored per round and lens and shown in Findings and Summary with the reason
  review stopped. The score is the reviewer's opinion; the stop rule uses
  confirmed findings only.

### Several repositories (stage 1)

- A flow started in a folder that is not a repository but contains
  repositories (services side by side) runs in multi-repository mode. A flow
  started inside a repository behaves exactly as before.
- Every task belongs to one repository: all its files fall under one of
  them, and the blueprint names it. Each repository has its own baseline,
  worktrees, integration lock, written-files record and end tree.
- Verification, the gate and review get a workspace that mirrors the parent
  folder, one worktree per repository, so a check that spans services can run
  with all of them side by side. Loose files in the parent folder are copied
  in read-only and cannot be owned by a task.
- Fix tasks own one repository each.
- Summary offers one pull request per repository the run wrote to, each with
  its own preview and confirmation; one failing leaves the others
  unaffected.
- Not in stage 1: a task that spans repositories, Moonshot on a
  multi-repository run, linked or ordered PRs, repositories outside the flow
  folder.

## A thorough checklist, and checks that come with the preset (added 2026-12-08)

The owner, after the first live run produced three checks: "normally, we will
have dozens", and "allow the user to have preset verifications (if not
relevant, they will be skipped)".

### Coverage rules for the blueprint

The blueprint derives checks; it does not pick a few. It must write:

- at least one check for every requirement and constraint stated in the
  request, quoting the requirement in the check's detail;
- for every task: the behaviour it adds or changes in the normal case, each
  error path, and the edge cases of its inputs (empty, large, duplicate,
  concurrent, unauthorised, malformed, where they apply);
- regressions: the existing behaviour around every file the tasks touch that
  must not change, tied to the existing tests when they cover it and to a new
  command when they do not;
- the general set found in the repository: build, the test suites, lint,
  types, formatting, each as its own check;
- one check per rule of every selected skill that applies to the change;
- for a user-facing change: each state of the surface (loading, empty,
  failure, loaded), narrow width, and the visible check;
- for an API change: each response field and status, compatibility with
  existing clients, and the request-based check;
- for performance work: the metric, and guardrails for correctness and for
  the other paths that share the changed code.

There is no target number; a small change has few checks and a twenty-task
change has dozens. At Deep depth, before the blueprint is accepted, one coverage turn by the
plan reviewer (falling back to the planner's assignment) reads the request,
tasks and checklist and returns only what is missing or unfalsifiable; the
additions are merged. Checks stay one statement each and cheap to run:
many checks may share one command (a test suite run once verifies every
check that names it; the verifier runs each distinct command once per round).

### Preset checks

- A preset carries `checks`: standing checks with the same fields a person
  can add by hand (title, detail, kind, priority, command, how, expect,
  metric, requests). The preset editor has a "Checks" section to add, edit
  and remove them. Built-in presets ship with none.
- Every run of the preset starts with these checks, source `preset`. The
  blueprint sees them, links each to the tasks it concerns, and may mark one
  not relevant to this run with a reason; such a check is `not_relevant`
  with the reason shown, and the person can reopen it. The blueprint cannot
  edit or delete a preset check.

## The verification ladder (added 2026-12-08, the owner's list)

The owner gave the list the planner must verify from. It is a ladder: use the
highest rung that can decide the thing; agent judgment is the last rung,
"only for things no tool above can decide".

1. **Codebase shape** (the right thing is the easy thing): types that make
   illegal states unrepresentable; refactoring to deep modules and clear
   boundaries; codemods that edit the syntax tree for repo-wide changes;
   deleting dead code and legacy APIs so agents cannot copy the wrong pattern.
2. **Static analysis** (before anything runs): type checking, custom lint
   rules, formatters; architecture, import-boundary and dependency rules;
   dead-code and unused-export detection.
3. **Testing** (behaviour on examples): integration and end-to-end tests
   over unit tests; snapshot and golden tests; property-based testing and
   fuzzing; model-based, differential and contract tests; mutation testing,
   which checks the tests would catch a bug.
4. **Formal methods** (behaviour on all inputs): model checking (TLA+),
   proof assistants, SMT solvers, design by contract.
5. **Runtime** (what actually happens): runtime verification, assertions,
   invariants; deterministic simulation, record and replay; observability
   and tracing, feature flags, canary releases.
6. **The feedback loop** (what makes the above usable by agents): CI gates,
   hermetic and reproducible builds, sandboxed environments; fast test loops,
   evals.
7. **Agent judgment**: rules, skills, prompts and code review.

How the flow uses it:

- **Understand** inventories which rungs the repository already has (type
  checker, linters and their rules, boundary checks, test kinds, property or
  mutation tooling, contracts, runtime assertions, CI gates) and how each is
  run. The inventory goes to the blueprint.
- **Blueprint.** For everything that must hold, the planner walks the ladder
  from the top and writes the check on the highest rung the repository
  supports, or can gain cheaply as part of this change. Rung 1 items are
  usually tasks, not checks (change the types so the bad state cannot be
  written; delete the legacy path); a task may also add the means of
  verification (a property test, a lint rule, a contract test) when the
  change warrants it. Formal methods are proposed only where the repository
  already uses them or the problem is a protocol or invariant that examples
  cannot cover.
- Every check records its rung: `method` is one of `shape`, `static`,
  `test`, `formal`, `runtime`, `loop`, `judgment`. A `judgment`
  check states why no tool can decide it.
- The **coverage turn** (Deep depth only) also challenges the rungs: a `judgment` check that a
  tool could decide is replaced by one that does, and tests that would pass
  with the change reverted are flagged (mutation testing where the
  repository has it; otherwise the verifier reverts the change in its
  scratch worktree and confirms the test fails, for high-priority checks).
- The Checklist shows the rung on each check and the mix in its header; the
  Summary reports how much of the change was decided by tools and how much by
  judgment.

## The story in the main thread (added 2026-12-08)

The owner: "in the main workflow thread, i want to see the whole threads which
we opened, and the entire flow, not only see there the tasks, and links from
there, but the full: first prompt given, that he opened the first planning
thread and so on, for each one, with full history. user may still interact
with it."

- The root thread's body is the story: the request, a header per stage (round
  on a loop), one entry per worker thread in the order it was opened, and the
  run's questions, check decisions, review scores and pull requests between
  them by time. It is built from the snapshot (`flows/flowStory.ts`); no wire
  field was added. A turn's stage is the stage whose title starts its label
  (the time window settles a tie); its round is read from the engine's job key
  (`lens-2-…`, `verifier-3-…`).
- An open entry is the worker thread itself through the Threads embed
  (`EmbeddedRuntimeThread`): the same timeline, tool rows, images and composer.
  Closed entries mount and load nothing; running ones start open.
- **Interaction rules**, read from the daemon:
  - The engine's turn waits until the thread settles, including anything
    queued (`unattended.rs` header), and the step's reply is the LAST turn's
    (`unattended.rs` `settled_turn` → `step_runner.rs` `outcome` →
    `engine/agents.rs` `agent_turn`). A steer joins the flow's own turn and
    needs nothing. A queued message (the composer's default mid-turn delivery,
    and what a provider that cannot steer falls back to) runs as a turn of its
    own, so the settle reports `person_turn`: a user-origin turn after the
    flow's that a sub-thread's reply did not start (`drain.rs` records those).
    The engine then does not parse that reply, even valid JSON; it asks the
    same thread for its report (`FollowUp::Report`), which costs one turn and
    counts no failure. So the composer stays open while a flow turn runs, with
    a line saying what happens; approval and question cards stay answerable.
  - After the turn the thread is closed (`executor.rs` `runner.close`); a
    message reopens it and runs a normal turn the flow does not read. If the
    engine starts another turn in that thread meanwhile (a follow-up), its
    `run_turn` is refused (`unattended.rs:275`) and the engine retries in a
    fresh thread (`engine/agents.rs:192`): no wrong reply, only lost context.
  - After a failure, plain **Continue** reads the failed step's latest worker
    for a completed reply after the failure and adopts it if it is the JSON
    report (`service.rs:692`); the entry says so. **Use last reply** reads the
    root thread only.
- Folded away: the Agents tab's per-agent cards (the tab is now **Steps**,
  with a link to the story), the banner's stage links into a guessed phase
  thread (`flowPhaseThreads.ts`, removed: a chip now scrolls to its stage),
  flow workers in the root's "Delegated work" strip, and the inline monitor in
  an empty root (the monitor stays in the inspector).

## Compatibility

- Running and finished runs keep their stored configuration and step rows.
- Workspace overrides of built-in presets keep their stored steps; **Reset
  built-in** moves them to the new pipeline.
- Built-in preset IDs and shortcuts do not change. `moonshot` is new.
- The migration only adds a table.

## Verification of this work

- Engine tests with the scripted executor in `engine/tests.rs`: blueprint
  parsing and repair; a failing check that passes after one fix round; a pass
  claimed without an observed command is rejected; a stuck check reaches
  triage and each of the three decisions; a human check; an edit during a
  run; regression after review fixes; the old gate for a run without checks;
  moonshot keep, discard and replan.
- Store and API tests for the new routes, permissions and row caps.
- UI unit tests for the model functions; the existing flows end-to-end spec
  extended with a checklist run on mocked API, in light and dark.
- One live run on a small fixture repository with a real provider before
  release, using the least scarce account.

## Order of work

1. Data model, store, REST, WebSocket, contracts, UI types.
2. Blueprint, canonical presets, playbooks and context (engine prompts), and
   the Checklist tab, side by side.
3. Verify loop, triage and decisions.
4. Review loop changes, summary report, pull request.
5. Moonshot.

## Left to the builder

- Module layout inside `otto-flows` (a new `engine/verify.rs` and
  `playbooks.rs` are the expected shape).
- The exact JSON field names of the blueprint and verifier replies, kept
  lenient in the way the existing reports are.
- Batch sizes for verification turns.
- Whether the Checklist view reuses `CriteriaTable.svelte` or stands alone.
- Wording of the playbooks, within the methods stated above.

## Calls made without the owner

1. Seven stages for every built-in flow; per-task review folded into Build.
2. Priority never makes the engine skip; it informs the person.
3. No approval stop by default; **Pause after planning** is opt-in.
4. Three fix rounds before a decision; four explore rounds for Moonshot.
5. One PR per run; splitting is deferred.
6. Screenshots come from the repository's own tooling; otherwise the check
   is `human`.
7. The preset is named Moonshot.
8. No "economy" switch; the token cap bounds cost.
9. Measured values and assertions are read by the daemon from command output
   it observed; an agent's stated number is never evidence.
10. A human check never stops the run midway; the run waits for unanswered
    ones once, before Summary.
11. The PR is built on a separate branch from the run's own changes; the
    checkout is not committed in, and a file that mixed the person's
    uncommitted edits with the run's blocks the PR.
12. Every task-list step produces a checklist, in custom presets too.
13. A Moonshot harness is the first build task and ships with the change.
