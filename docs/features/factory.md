# Factory

Factory is a queue of **work items**. Each item is one unit of software work
that a person tracks from request to pull request:
`spec → plan → build → verify → review → ship`. The item is the durable
record. Behind it runs one [Thread Flows](./thread-flows.md) run, the engine
that does the work.

## Setup

- A project workspace (not Scratch) with a registered Git repository whose
  folder is inside the workspace folder.
- The Agents feature: View to read, Edit and workspace Editor to create and
  act.
- A structured agent CLI enabled for Thread Flows.

## Walkthrough

1. **Create.** Write the request, then pick the repository, a kind
   (`feature`, `bug`, `performance`, `chore`), a depth and an autonomy. The
   item gets the next `F-<n>` key of the workspace and starts its run
   (`start: false` leaves it `queued`). Kind picks the preset: bug →
   Bug Hunt & Fix, performance → Performance Optimization, otherwise
   Feature Implementation. Depth sets the team and the rounds:
   - `quick`: one agent, the correctness lens, no review-fix rounds;
   - `standard`: the preset as it is;
   - `deep`: up to four agents, three review-fix rounds, four verify-fix
     rounds.

   Autonomy:
   - `ask_every_gate` pauses after planning for your approval;
   - `ask_before_ship` is the default;
   - `hands_off` lets the lead answer its own questions.

   No autonomy opens a pull request by itself.
2. **Follow it.** The item shows its stage, state and the one line of what
   is happening now. The detail shows each stage's summary and time, the
   plan and tasks, the changed files with a per-file diff, the checks (with
   who ran them), the verify rounds, the review findings with the code at
   each line, the agents with their live activity, the log, and the
   estimated cost.
3. **Gates.** When the run needs you, the item turns `needs_you` and
   raises a gate:
   - a blocking question;
   - plan approval;
   - a verified finding that no fixer took (fix it, accept it as a known
     issue, or dismiss it);
   - a check that needs a decision;
   - a pause or a daemon restart (resume);
   - a provider limit (the item waits);
   - a conflict;
   - "ready for a pull request".

   Each action says what it costs before you press it.
4. **Steer.** Send directions to the lead at any time while the run is open,
   or pause, resume, stop and retry.
5. **Ship.** "Open pull request…" shows the preview: the repository and the
   base, the branch, the files, files that mix your own edits with the run's
   (these block creation), and who will see it. The body lists the request,
   the checks and the accepted findings as known issues. Nothing is sent
   until you confirm. You can also finish without a pull request; the
   changes stay on the item's branch.
6. **Archive.** A done, stopped or failed item can be deleted. This only
   archives it: the run, branch and pull request are untouched, and its
   number is never reused.

## API and events

The routes are under `/api/v1`:

- `/workspaces/{wid}/factory/items`
- `/factory/items/{id}`, with `…/control`, `…/gates/{gate_id}`,
  `…/directions`, `…/diff`, `…/pull-request/preview` and `…/pull-request`

See [api.md § Factory](../contracts/api.md#factory). Live updates come as
`factory_item_updated` on `/ws/events`
([ws.md](../contracts/ws.md#factory-item-updates)).

## The screens

| Page | Address | What it is for |
|------|---------|----------------|
| Work | `#/factory` | The queue or the board. A waiting row shows its place, why it waits and **Start now**. **Earlier flow runs** lists runs that were not started from a work item. |
| New work item | `#/factory/new` | The request with files, the repository, the flow, and **How it will run** beside it. |
| Flows | `#/factory/flows/<id>` | Every flow, built in and yours, with the full editor. |
| Settings | `#/factory/settings` | What is in force right now, the workspace's defaults and limits, and the folders searched for repositories. |
| Work item | `#/factory/<id>` | The stages, then **Setup** (how it runs) and **Run details** (the checklist, tasks, agents, questions, findings and summary of its run). |
| Earlier run | `#/factory/run/<id>` | The same run details for a run without a work item. |

- **How it will run** comes from the preview route: the limits, each role's
  model and where it was decided, the steps, and whether the item starts now
  or waits. **Customize…** changes any value for this item only. Changed
  values are listed with a **Reset** each, and **Save as a new flow…** keeps
  them.
- **Setup** shows the same panel on the item. It can be edited until the item
  starts. After that it shows the settings the run was started with; the run
  does not record who chose each model, so none is named.
- **Your own flow**: open Flows, then **+**, or duplicate a built-in flow.
  An edited built-in flow can be reset to its default.
- `#/factory?new=1` opens New work item, prefilled when another page left a
  draft (`ui/src/lib/stores/factoryDraft.svelte.ts`).

## Limits (slice 1)

- Otto never merges and never deploys; `deploy` is in the stage type but not
  offered.
- Checks are run by the agents (`run_by: "agent"`). Only when the run's
  settings turn on daemon-run checks (`checks_run_by_daemon`, off by
  default) does Otto run command checks itself (`run_by: "otto"`, with the
  measured duration).
- Each item's run works on its own branch, `factory/<key>` (e.g.
  `factory/F-12`), in its own worktree: your checkout is not touched.
- There are no acceptance criteria, risks or time estimates.
- Cost is an estimate (tokens × model price) and is shown with "≈".
- A pull request's state is not followed after it opens.
- A run removed by Settings → Storage leaves the item with its last summary.

## Troubleshooting

- **`403` on create**: the repository's folder is outside the workspace, or
  you are not an Editor of the workspace.
- **The item is `failed` right after create**: the run could not start;
  `error` says why (for example, no agent CLI).
- **`409` on a gate**: someone resolved it already; refetch the item.
- **The preview cannot open**: `reason` says why. Most often, files mix your
  edits with the run's, or the run has not finished.
