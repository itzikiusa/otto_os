# Git performance — budgets and measurements

Numbers from the otto-git test harness (`crates/otto-git/src/spawn_budget_tests.rs`).
Test repositories are built by the tests in temp dirs; nothing reads a real repo.
Timings are measurements on a dev Mac (Apple silicon, debug build, other builds
running beside it), not promises; the gates sit far above them so a busy machine
never fails a run. `OTTO_PERF_BUDGET_SCALE` widens the timing budgets as it does
for the UI perf specs; counts are never scaled.

## Wall-clock budgets (G-451)

`wall_clock_budgets_medium_tree` — 2,000 tracked files, two branches that differ
in 200; worst of five runs (the p95 by nearest rank). Runs with the normal suite.

| Action | Measured 2026-12-09 | Budget |
|---|---|---|
| Stage one file | 9 ms | 500 ms |
| Stage 200 files | 25 ms | 1,000 ms |
| Stage 200 files + commit | 57 ms | 1,500 ms |
| Branch switch (200 files differ) | 59 ms | 1,500 ms |

## Git processes per user scenario (G-491)

`spawn_budget_per_scenario` — the UI re-reads status after each mutation, so a
click counts as the verb plus a status. Counts don't flake; the budgets are tight.

| Scenario | Measured | Budget |
|---|---|---|
| Open a repository (status, first graph page, refs) | 2 (refs are read in-process) | 3 |
| Stage ten files one by one (+ status each) | 20 | 20 |
| Step through 5 commits (each one's diff) | 5 | 1 per commit |

Per-endpoint budgets stay in `spawn_budget_per_action`.

## Idle means idle (G-489)

`idle_watched_repos_spawn_nothing` — ten watched repositories, each opened once
with a dirty file (status may refresh the index's stat cache), and a reactor that
re-reads status on every change event as the page does. Over the next 3 s: 0
events and 0 git processes (measured and gated); a real edit afterwards is still
heard. Auto-fetch is out of scope (it lives in the server and has its own timer).

## Large tree (G-490)

`large_tree_status_timing` (100k tracked + 10k untracked, budget
`OTTO_STATUS_BUDGET_MS`, default 3,000 ms) is `#[ignore]`d per PR and already runs
in the nightly lane (`.github/workflows/nightly-bench.yml`, "Run large-tree status
timing"), with the timing in the job summary.

## Load: agents committing while a person works (G-452)

`load_scenario_agents_commit_while_a_person_works` (`#[ignore]`):

    OTTO_LOAD_SECS=60 cargo test -p otto-git --lib load_scenario -- --ignored --nocapture

N writer threads each edit and commit in their own linked worktree every 500 ms.
The person works in the main checkout, which is watched: status + the first
200-commit graph page every 250 ms (what the page re-reads after a change event)
and a stage + unstage every second. CPU is getrusage over the run: "Otto" is the
test process itself (Otto's code), "git" is every waited-for git child, the
writers' included. UI frame times are not in this harness; the UI perf specs
measure them.

Run 2026-12-09, 60 s per row, debug build, dev Mac with other agents' builds running:

| writers | person status+graph p50 / p95 / max | stage+unstage p95 | change events/min | person git spawns/min (harness's own reads) | agent commits/min | Otto CPU % | git CPU % (all children) | RSS MB start → end |
|---|---|---|---|---|---|---|---|---|
| 1 | 37 / 48 / 257 ms | 39 ms | 60 | 605 | 111 | 2 | 17 | 17 → 22 |
| 5 | 49 / 65 / 335 ms | 40 ms | 59 | 579 | 553 | 4 | 41 | 22 → 23 |
| 10 | 51 / 83 / 347 ms | 37 ms | 60 | 572 | 1,096 | 5 | 73 | 23 → 23 |

Reading it: the watcher's adaptive gap holds change events at one a second
however many agents commit (60/min at 1, 5 and 10 writers); the person's reads
slow by ~70 % at p95 from 1 to 10 writers, the cost being the agents' own git
processes (73 % of a core at 10), not Otto's (5 %). Memory is flat. The ten-minute
run the source item asks for is the same command with `OTTO_LOAD_SECS=600`.
