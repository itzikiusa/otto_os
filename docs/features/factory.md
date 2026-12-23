# Factory

Factory is a queue of **work items**. Each item is one unit of software work
that a person tracks from request to pull request:
`spec → plan → build → verify → review → ship`. The item is the durable
record. Behind it runs one [Thread Flows](./thread-flows.md) run, the engine
that does the work.

## Setup

- A project workspace (not Scratch).
- Something to work on: a repository of the workspace, any other repository
  on this Mac, or a plain folder.
- The Agents feature: View to read, Edit and workspace Editor to create and
  act.
- A structured agent CLI enabled for Thread Flows.

## Walkthrough

1. **Create.** Write the request, then pick where to work, a kind
   (`feature`, `bug`, `performance`, `chore`), a depth and an autonomy. The
   item gets the next `F-<n>` key of the workspace and starts its run, or
   waits for a free slot (`start: false` leaves it `queued` until you start
   it). Kind picks the flow: bug → Bug Hunt & Fix, performance → Performance
   Optimization, otherwise Feature Implementation. The workspace settings can
   name another flow per kind, and an item can name its own. Depth sets the team and the rounds:
   - `quick` only lowers: at most one agent and one worktree, two verify-fix
     rounds and no review-fix rounds, with the correctness lens alone;
   - `standard`: the flow as it is;
   - `deep` only raises: at least four agents and four worktrees, three
     review-fix rounds, four verify-fix rounds and two discovery passes. A
     flow that already asks for more keeps its own numbers.

   Depth also fills the budgets nobody set: 60 minutes and 5M tokens for
   `quick`, 3 hours and 20M for `standard`, 8 hours and 60M for `deep`. A
   budget set on the flow, the workspace or the item is a limit and stands.

   Autonomy:
   - `ask_every_gate` pauses after planning for your approval;
   - `ask_before_ship` is the default;
   - `hands_off` lets the lead answer its own questions.

   No autonomy opens a pull request by itself.
   **Quick** is for a small change: Otto's feature flow then plans in one step
   (Spec says that Spec and Plan are done together), Verify checks a single
   task instead of a separate checker after Build, and the summary is short.
   A step you added or changed in the flow always runs.
2. **Follow it.** The item shows its stage, state and the one line of what
   is happening now. The detail shows each stage's summary and time, the
   plan and tasks, the changed files with a per-file diff, the checks (with
   who ran them), the verify rounds, the review findings with the code at
   each line, the agents with their live activity, the log, and the
   estimated cost. A stage or task that goes again says which attempt it is
   on and why ("Attempt 3 of 4, because check … failed"). Plan lists what each
   task does, its files and what has to pass. Review lists the reviewers of
   every round with their scores, also when they found nothing.
3. **Gates.** When the run needs you, the item turns `needs_you` and
   raises a gate:
   - a blocking question;
   - plan approval (the checks it counts are exactly the ones that will run);
   - a verified finding that no fixer took (fix it, accept it as a known
     issue, or dismiss it). An optional note is listed in Review and
     mentioned at the last gate, but asks nothing;
   - a check that needs a decision;
   - a command an agent may not run without permission: the gate shows the
     whole command, why it was asked and what it would delete, with **Allow
     once** and **Deny**. With `hands_off`, Otto and an AI of another role
     decide the safe ones; the log has every decision
     ([how](thread-flows.md#change-direction));
   - a pause or a daemon restart (resume);
   - a provider limit (the item waits);
   - a conflict;
   - "ready for a pull request".

   Each action says what it costs before you press it. The person who created
   the item also gets one notification while it needs them, and one when it
   fails. It opens the item. Pausing or stopping it yourself sends none.
4. **Steer.** Send directions to the lead at any time while the run is open,
   or pause, resume and stop. A failed item has **Continue**: the failed step
   runs again and finished work is kept. A stopped item cannot be
   resumed, but it can **start over**.
5. **Ship.** Once the run has finished, "Open pull request…" shows the
   preview: the repository and the base, the branch, the files, files that
   mix your own edits with the run's (these block creation), and who will see
   it. The body says why, what changed, how it was tested (only what ran and
   passed) and the known issues: accepted findings and checks that did not
   pass or run. Nothing is sent until you confirm. When no pull request can
   be opened (no remote, no Git account), the item says why instead. You can
   also finish without a pull request; the changes stay on the item's branch,
   and Ship gives the commands to look at it and to merge it into your
   checkout.
6. **Archive.** A done, stopped or failed item can be deleted. This only
   archives it: the run, branch and pull request are untouched, and its
   number is never reused.

## Restarts, stops and starting over

- When Otto restarts, an item that was working goes on by itself. Otto leaves
  it to you, and tells you, when it had asked you something, its own copy of
  the repository is gone, it works in your own folder, more items are running
  than the workspace allows, or it was cut short twice within 10 minutes.
  In an archived workspace nothing goes on by itself.
- A **stopped** or **failed** item can **start over**: the same request with a
  fresh run on a new branch. A failed or paused one can also continue where it
  stopped.
- A task that was built again shows which attempt this is and why.

## When a task needs another file

A task lists the files it may change. When its agent also changes a few that
no other task lists (a test or a lock file beside them), Otto adds them to the
task: they are reviewed and checked with the rest, and the task says so. It
asks you first when a file belongs to another task, would be deleted, is
hidden (CI, hooks, tool settings), or when there are more than ten. You can
allow the change, have the task built again without it, or stop the item.

## Where an item works

- **A repository of the workspace**, wherever its folder is.
- **Any other repository on this Mac.** The picker lists those of your other
  workspaces and the Git folders it finds in your home folder, the folders of
  your workspaces and beside repositories Otto knows, five levels deep. It
  does not open Desktop, Documents, Downloads, Movies, Music, Pictures,
  Public, iCloud or other volumes, which macOS asks you about: add one of
  those in Settings to search it. Search takes words in any order
  (`checkout gate`), the name first. You can also paste an absolute or `~`
  path there or in **Browse…**, and it says when the path does not exist, is
  not allowed or is not in Git. When nothing matches, it names the folders it
  searched and offers **Add a folder to search…**. A folder Otto made for a
  run is never offered or registered: `/feat` from an agent's thread hands
  over the repository its run works on. Picking a repository never adds it: a
  start adds a repository Otto does not know to this workspace. One that
  belongs to another workspace stays there.
- **A folder outside Git.** Agents change its files directly, one at a time.
  There is no branch, diff or pull request, and "How it will run" says so
  before you start.

Only a signed-in person can pick a folder. An agent creating an item is held
to the workspace folder. Folders with credentials, Otto's own data, your home
folder as a whole and `.git` folders are refused, also when the repository is
registered in the workspace. A run's agents are confined
to the run's own folder, as in any session: for a repository outside the
workspace that is the run's own worktree of it.

## The base branch

A base branch named by the item, or by the workspace settings, is what the run
is built from and where its pull request goes. If the item names one that the
repository does not have, the item is refused (or fails, when the branch went
away while it waited). If the workspace's branch is not in this repository, its
default branch is used; the preview and the item's log say so. When nobody
names one, the run starts from what is checked out. In New work item a folder
or branch that does not exist is said beside its field and blocks Create.

## How it runs

Everything a flow sets can be changed for one item: steps, models per role,
limits, budgets, skills, links, instructions and attachments. The flow comes
first, then the workspace's defaults, depth, autonomy, the lead you picked,
and last what the item sets itself. A number you set by hand is never
overridden by "Quick". The preview uses the same code as the start, so what it
shows is what runs.

How an item runs can change until it has a run, also after a start that
failed: fix it and press **Try again**. The run starts for whoever last changed
what runs, or pressed start, with their access and not the creator's; the log
says so. Only a signed-in person can create, change or delete a flow, because
waiting items run what it says.

## Workspace settings and the queue

The settings hold the default flow per kind, depth, autonomy, base branch and
models per role, the budgets, and how much runs at once:

- **Items at once** (default 3). Further items wait with their place in the
  queue and start by themselves, oldest first, when an item finishes, stops
  or is paused by a person. An item that a daemon restart paused keeps its
  slot until it goes on or you stop it. An item that needs you keeps its slot, also while its finished
  run waits for a pull request: open it or finish without one to free it.
- **Agents at once** lowers the limit of every flow. A number set on the item
  itself still wins, when a person set it. In an item an agent wrote, the
  workspace's agents at once and budgets hold: it can only ask for less.
- **Start automatically** off holds the whole queue.

When the provider is away (being updated, for example), waiting items do not
fail. The queue goes on hold, each item says why, and Otto tries one again
after a few seconds, then less often, up to every 10 minutes. You get one
notice, and the queue goes on by itself when a start works.

Agents may keep at most 20 items waiting in a workspace in one person's name.
Nothing starts in an archived workspace. An item works in the folder it was
created for: when that repository's path leads elsewhere by then, it fails and
says so.

"Start now" ignores the limit, and says so first. **Run next** moves a waiting item to the front,
and **Hold** takes it out of the queue until you queue or start it. The queue survives a daemon restart; items
that were queued before this version stay where they are until you start them.

## API and events

The routes are under `/api/v1`:

- `/workspaces/{wid}/factory/items`, `…/preview`, `…/repos`, `…/settings`
  and `…/runs` (flow runs started outside Factory)
- `/factory/items/{id}`, with `…/control`, `…/gates/{gate_id}`,
  `…/directions`, `…/diff`, `…/pull-request/preview` and `…/pull-request`

See [api.md § Factory](../contracts/api.md#factory). Live updates come as
`factory_item_updated` on `/ws/events`
([ws.md](../contracts/ws.md#factory-item-updates)), for the queue and for an
item opened by its link.

The state of a pull request is read from its host when the Ship stage opens and
every two minutes while it is on screen, until the request is merged or closed.
A failed read keeps the last known state.

## The screens

| Page | Address | What it is for |
|------|---------|----------------|
| Work | `#/factory` | The queue or the board. A waiting row shows its place, why it waits, **Start now** and **Run next**; held items have a group of their own (**On hold**) with **Put in the queue**; a failed row has **Continue**, a paused one **Resume** (one a restart or a limit paused is under **Needs you** and counts in the badge) and a stopped one **Start over**. Times are the agents' working time. **Earlier flow runs** lists runs that were not started from a work item; the filter searches them too. |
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
- **Your own flow**: open Flows, then **New flow**, and choose the flow it
  starts from. An edited built-in flow can be reset to its default.
- **Shortcut**: a word such as `/feat` that starts the flow from a thread's
  message. It is set on the flow and must be unique.
- **The draft** of a new work item stays in this browser over a reload, per
  workspace, until the item is created. Files are not kept.
- `#/factory?new=1` opens New work item, prefilled when another page left a
  draft (`ui/src/lib/stores/factoryDraft.svelte.ts`).

## Limits (slice 1)

- Otto never merges and never deploys; `deploy` is in the stage type but not
  offered.
- Otto runs an item's command checks itself (`run_by: "otto"`, with the
  measured duration), in a fresh checkout of the work. When that checkout
  lacks the project's installed packages, the command goes to a verifier
  agent, which installs them (`run_by: "agent"`). An agent also judges the
  checks no command can decide. An item that sets `checks_run_by_daemon` to
  `false` leaves every check to agents.
- Each item's run works on its own branch, `factory/<key>` (e.g.
  `factory/F-12`), in its own worktree: your checkout is not touched.
- There are no acceptance criteria, risks or time estimates.
- Cost is an estimate and is shown with "≈": each turn's own figure where
  the agent CLI reports one, else its tokens at the list price of the model
  that answered (cached tokens at the cache price).
- A pull request's state is not followed after it opens.
- A run removed by Settings → Storage leaves a finished item with its last
  summary. An item that was still open settles as stopped and frees its slot.

## Troubleshooting

- **`403` on create**: you are not an Editor of the workspace, the folder is
  one agents may not work in, or an agent named a place outside the workspace
  folder. The message says which.
- **An item stays `queued`**: `queue_reason` says why (no free slot,
  automatic start is off, or starts are on hold because the provider is away). Without a reason it was created with
  `start: false`: start it, or put it in the queue.
- **The item is `failed` right after create**: the run could not start;
  `error` says why (for example, a model that does not exist). Change its Setup and try
  again.
- **`409` on a gate**: someone resolved it already; refetch the item.
- **The preview cannot open**: `reason` says why. Most often, files mix your
  edits with the run's, or the run has not finished.
