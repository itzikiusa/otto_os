# GitHub Actions

Otto shows a repository's GitHub Actions on the CI/CD page next to Jenkins
and Argo CD: the runs waiting, running and just finished, one run's jobs
graph (drawn from the workflow file's `needs`), each job's steps live, a
finished job's log through the same structured log view as Jenkins, the
annotations, artefacts and changes of a run, history with success rate and
median duration, and the everyday actions — run a workflow with its inputs,
re-run all / failed / one job, cancel, approve or reject a pending
deployment. Agents read through `otto.gha_*` tools and act only with a
person's approval or an auto-approve rule.

Code: `crates/otto-gha` (client, connections, run / graph / dispatch mapping,
the log front end, routes), the outward tools in
`crates/otto-mcp/src/outward/gha.rs`. API: `docs/contracts/api.md` "GitHub
Actions" (types in `ui/src/lib/api/types/gha.ts`).

## Setup

1. Add your GitHub account in **Settings ▸ Git accounts** (github.com; a
   GitHub Enterprise account with its own API address is not supported yet).
   A fine-grained token needs **Actions**, **Contents** and **Deployments**
   access on the repositories — read to look, write to act; a classic token
   needs `repo` and `workflow`.
2. On the CI/CD page add a **GitHub Actions** connection: pick that account,
   list the repositories (`owner/name`, at most 50) and, if you like, the
   production pattern (default `prod`: an environment whose name contains it
   is production).

A connection is **yours**: it uses your own git account's token (the Keychain
item otto-git keeps; Otto never copies it) and nobody else sees it. Another
person adds their own.

## What you can see

- **Status** — per repository, the runs waiting for a review, running, and
  the last ten finished. ONE request per repository, revalidated with its
  ETag (a `304` costs no rate limit); the page polls only while it is visible.
- **A run** — its attempts, the jobs and their steps (live while it runs),
  pending deployments with who may approve, and the **jobs graph**: the
  workflow file at the run's commit gives the nodes and `needs` edges; a
  matrix's jobs are one node, a reusable workflow's jobs group under the job
  that calls it. A job the file does not explain is drawn on its own.
- **Logs** — a job's log in the Jenkins log view (steps as stages, `##[group]`
  blocks, the `Run` command as a shell block, errors and warnings, Find, Raw,
  Download), downloaded once and then read from disk.
- **Annotations, artefacts, changes, history** — check-run annotations
  (failures first, redacted), artefacts to download or save, the commits since
  the previous run, and a workflow's last 100 (up to 300) runs with filters, success rate, median
  duration and the job that fails most (over the newest 10 failed runs).

**Logs and running jobs.** GitHub releases a job's log when the job ends —
before that (and for about a second after) its log address answers 404.
Otto shows the job's steps ticking live meanwhile and fetches each job's log
as soon as THAT job has finished, so finished jobs are readable while the run
still runs. There is no live tail of a running job.

## Actions

| Action | What GitHub does | Confirmation |
|---|---|---|
| Run workflow (ref, inputs) | `POST …/workflows/{id}/dispatches` | the workflow's name |
| Re-run all jobs / failed jobs / one job (debug logging off by default) | `POST …/runs/{id}/rerun`, `…/rerun-failed-jobs`, `…/jobs/{id}/rerun` | the workflow's name |
| Cancel | `POST …/runs/{id}/cancel` | the workflow's name |
| Approve / reject a deployment (with a comment) | `POST …/runs/{id}/pending_deployments` | the workflow's name; production marked |

Every action needs CI Edit, is refused to an agent's own credential, checks
what it will send first (a dry run answers the plan and sends nothing), and is
audited (`gha.*`, input values redacted).

## Agents

`otto.gha_list_runs` (connections, or one repository's runs / the status),
`otto.gha_get_run` (a run with its graph) and `otto.gha_run_outline` (a finished
job's compact log; opt-in like the Jenkins log tools) are reads.
`otto.gha_action` is approval-gated and irreversible: the card names the
connection, the repository and what runs; once approved it runs as the person
who approved. Auto-approve rules can name it per tool, narrowed with
`args_match`.

## Limits

- github.com only; one account per connection; at most 50 repositories.
- No live log of a running job (GitHub does not serve one).
- The step a log line belongs to is found from the `##[group]Run …` headers
  and the step times (whole seconds); a step that wrote nothing has no stage.
- A reusable workflow's inner `needs` are not drawn.
- Logs over 512 MiB are not downloaded: open them on GitHub.

## Troubleshooting

- **"GitHub refused … its token lacks the permission"** — give the token the
  scopes above (write to act) and replace it in Settings ▸ Git accounts.
- **"rate limit … is used up until HH:MM UTC"** — the account's hourly limit;
  the page shows how much is left when it runs low.
- **"… is not one of the repositories of …"** — add the repository to the
  connection first.
- **The log says it is not available yet** — the job is still running, or
  ended a moment ago; it appears on its own once GitHub releases it.
