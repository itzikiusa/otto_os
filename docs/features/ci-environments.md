# CI/CD — versions per environment

The **Environments** tab of a Jenkins job on the CI/CD page (`#/ci`) shows,
per environment, the version git says that environment should run: the head of
its branch (and folder) in the **deploy repository** your pipeline commits a
version into. It is optional — a job with no linked repository has no
Environments tab and nothing else changes for it. Otto only reads git; it never
commits or pushes to either repository.

API: [`docs/contracts/api.md` → "Jenkins — versions per environment"](../contracts/api.md).
Code: `crates/otto-jenkins/src/envs.rs` (model, routes) and `envs/git.rs`
(git reads, cache); UI `ui/src/modules/ci/jenkins/env/`.

## Setup

1. **Presets, once per connection.** In a job's link editor choose **Create
   presets…** (or **Edit presets…**): a name, the deploy repository, the version
   file (`values.yml` by default) and the dotted **version key** inside it
   (empty = read the version from the head commit's subject, the word after
   `ver:` / `version:`), then one row per environment:
   - **Branch** template, e.g. `eu/production/{project}/{name}` — or a
     constant such as `main` when environments are folders on one branch;
   - **Path** template, the folder (or file) inside the repository where that
     environment lives, e.g. `apps/{project}/{name}` or
     `envs/production/{name}/values.yaml`; empty = the repository root;
   - **Argo CD application** template (optional), e.g. `{name}-prod-{project}`.

   Only `{name}` and `{project}` exist as fillers. The version file is read
   at the path itself when its last part has a dot (it names a file), else at
   `<path>/<version file>`.
2. **Link the job** (the build page's ⋯ → **Link deploy repository…**; once
   linked, the job has an **Environments** tab and edits its link there). Give its **deploy name** (fills `{name}` — the name of the
   service as it appears in the deploy repository) and **project** (fills
   `{project}`). Every field can still be changed for this job: **Change for
   this job…** turns the preset list into the job's own (skip an environment,
   type a branch or path by hand), and the deploy repository, version file and
   key can be overridden.
3. **Source repository** (optional): the service's repository, its folder in a
   monorepo, and the **releases filter** — plain "name contains" words,
   comma-separated, any of them, not case-sensitive, not a pattern
   (`release, hf`).

Git uses this Mac's own access (your SSH key, or your credential helper for
https). A password inside an https address is refused, because the address is
stored in plain text; SSH runs in BatchMode, so a key that needs a passphrase
not held by your agent fails instead of waiting.

## What the tab shows

- One row per environment: **version in git**, the **build** inside that
  version (`6.0.1-334-abc1234` → #334; click to open it), when it
  **changed**, the **branch · path** (a link to that location on GitHub,
  GitLab, Bitbucket Cloud or Bitbucket Server; plain text for other hosts), and
  the **commit**. With a branch per environment, changed and commit are the
  branch head; with folders on one branch, the last commit that touched the
  environment's folder (the Live column still compares Argo CD with the head).
  A missing branch, file or key shows why instead of a version.
- A **Live** column appears only when an Argo CD provider is passed to the tab;
  without one it is absent.
- **Compare**: pick two rows. The card shows what moving the first one's version
  into the second would change: the version file's difference between their
  branches and paths (two branches, two folders on one branch, or both), and,
  with a source repository, the source commits between the two versions (the
  hex tail of each version is its source commit; with a folder, only commits
  touching it). **Swap** reverses the direction. With an empty releases filter
  the compare searches only the last 30 branches by name, and the card says so.
- **Source repository**: its branches and tags matching the filter, with the
  commit and the environments whose version was built from it. Branches / Tags
  narrows the kind.

The tab keeps, per connection and job, the two rows compared, the filter and
kind, and its scroll — across tabs, pages, windows, reloads and restarts.

## How it is read

Only when the tab opens (a read under a minute old is shown again without a new
one), on **Refresh**, or when a "deploy…" stage of the build on screen ends (from
the stages the build page already follows) — never on a timer.

1. `git ls-remote` for the environment branches' heads.
2. A fetch of only the heads the cache does not hold yet (depth 1; 100 commits
   when an environment has a path, to find when its folder last changed), into a bare
   repository Otto owns: `<data dir>/jenkins/env-git/<hash of the URL>.git`. The
   cache is a partial clone (`blob:none`): commits and trees come down, file
   contents only when read, so only the version files at the environments'
   paths are fetched. A server without partial-clone support sends the whole
   snapshot, which still works.
3. The head commit and the version file of each environment, read locally.

The source card uses `git ls-remote` only. A compare with a source repository
fetches the history of the matching release branches and tags (commits only;
trees too when a folder narrows it).

Every git call is the daemon's hardened git (no hooks, no fsmonitor, no `ext::`
transport, no prompts) with a 30 s budget per network call and 10 s per local
one.

## Agents

`otto.ci_environments { controller_id, job }` (sessions: `otto_ci_environments`)
returns the same rows as the tab — read-only, default-enabled, not listed in
review sessions. Links and presets are changed only by a person: the write
routes refuse an agent session's credential.

## Storage

The git cache is listed in Settings → Storage through
`otto_jenkins::envs::git::cache_usage` / `clear_cache`. Clearing it is safe:
the next read fetches what it needs again.

## Capabilities and limits

- One deployment per job in this version (a job that deploys to two preset
  sets can list its environments by hand meanwhile).
- The build number and source commit come from the version's shape
  (`<release>-<build>-<commit>`); other shapes show the version without them.
- Otto does not yet suggest the deploy name and presets from a build's log, nor
  refresh when a deploy stage ends; Refresh does.
- The source card does not show when a branch changed or its last build (that
  needs a fetch, or the build-facts cache).

## Troubleshooting

| Symptom | Cause / fix |
|---|---|
| "git ls-remote: … Permission denied (publickey)" | This Mac's SSH key is not allowed on the repository, or it needs a passphrase not loaded into the agent (`ssh-add`). |
| "timed out after 30s" | The git host did not answer; check the address and your network / VPN. |
| A row says "No such branch" | The filled branch does not exist: check the deploy name, project and template, or type the branch for this job. |
| Version shows "—" | The version key is not in the file at that path and the commit subject has no `ver:`; fix the key or the path. |
| Source commits: "… is not on a branch or tag the releases filter matches" | Widen the releases filter so it includes the branches the versions were built from. |
