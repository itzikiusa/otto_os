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
- **By**: whose change the row deploys, the author of the version's source
  commit, read from the source repository's cache (which the releases card
  below fetches, and whose read names the rows' commits right after its fetch;
  no extra network git for the table). While the cache lacks
  that commit, or with no source repository, it names the deploy commit's
  author; the tooltip says which (commit, subject, author, date). Beneath it,
  for a row with a build, **approved by** the person who answered that
  build's input step (`GET …/input/answered`, read once per build after the
  rows paint): the last approval whose stage or message names every word of
  the environment's name; else the last one at or before the row's change
  (tooltip: "Approved the build"); else, with no change time, every approver
  of the build. A row deployed before any approval (staging) shows none.
  Jenkins does not export an answered step's submitted values, so a `farm`
  pick cannot name the environment. Phone: the line under the location.
- A **Live** column appears only when an Argo CD provider is passed to the tab;
  without one it is absent.
- **Compare**: pick two rows. The card shows what moving the first one's version
  into the second would change: the version file's difference between their
  branches and paths (two branches, two folders on one branch, or both), and,
  with a source repository, the source commits between the two versions (the
  hex tail of each version is its source commit; with a folder, only commits
  touching it). **Swap** reverses the direction. With an empty releases filter
  the compare searches only the last 30 branches by name, and the card says so.
- **Source repository**: its branches and tags matching the filter, newest
  first, each with when it was made (an annotated tag's own date, else its
  commit's; hover for the exact time), the commit and the environments whose
  version was built from it. Branches / Tags narrows the kind.

The tab keeps, per connection and job, the two rows compared, the filter and
kind, and its scroll — across tabs, pages, windows, reloads and restarts.

## How it is read

**The daemon answers from its saved copy at once and refreshes behind it.** It
keeps its last answer for each link (the table) and each source repository +
filter (the card) on disk, beside the git cache
(`<data dir>/jenkins/env-git/answers/`), so it survives a restart. The tab's
reads ask for it (`kept=1`); a plain read — `otto.ci_environments`, a
script — waits for git and gets what the deploy repository says now. A
`kept=1` request answers from it with no network git — "read … ago · refreshing…" — and starts
one read behind it (one at a time: a second request joins it). The tab then
asks once more for that read's result (`fresh=1`) and swaps the rows in, the
selection, compare picks and scroll unchanged. Refresh asks for a fresh read
directly. Only a link never read before waits for the network; the source
card's first read answers as soon as `ls-remote` lists the refs (one network
git), dated where the cache already holds them, and the dates of the rest land
with the follow-up.

A read starts when a linked job's page opens (so the tab finds it fresh), when
the tab opens (a read under a minute old is shown again without a new one), on
**Refresh**, or when a "deploy…" stage of the build on screen ends (from the
stages the build page already follows) — never on a timer.

Every network git costs a whole SSH handshake (about 2 s against a hosted
remote; hosts refuse SSH connection sharing), so a read keeps them few: **one,
first read or not, whatever the number of environments** (two when a version
file is over 32 KB).

1. One `git fetch` of the environment branches (depth 1; 100 commits when an
   environment has a path, to find when its folder last changed) into a bare
   repository Otto owns: `<data dir>/jenkins/env-git/<hash of the URL>.git`. It
   learns the heads and brings what the cache lacks in one go; the refs it
   writes are the heads. The cache is a partial clone: commits and trees come
   down with the files up to 32 KB (`blob:limit=32k`), with paths too (100
   commits of history: only files that changed in them add to it), so the
   version files (a few KB) arrive in this same fetch while rendered
   manifests and bundles stay out. A server without partial-clone support
   sends the whole snapshot, which still works.
2. Only for a version file that did not come along (over 32 KB): one fetch
   of those files by id, from the trees already there. If
   the server refuses that, each file is fetched on its own when read.
3. The head commit, last change and version file of each environment, read
   locally, all environments at once.

When a linked branch does not exist, that fetch fails as a whole: the heads
are then read with `git ls-remote` and the other branches fetched (two more
network gits), the row says "No such branch", and a branch deleted on the
remote is dropped from the cache.

A **compare** reads its two rows from the cache the table's read left (no
network; it reads the deploy repository only when the cache lacks a branch,
e.g. after a Storage clean-up). Its source half needs nothing from the
network once both source commits are in the cache (after the source card or
an earlier compare); otherwise it lists the release branches and tags
(`ls-remote`) and fetches the history of the matching ones (commits only;
trees too when a folder narrows it), plus, whatever the filter, the refs that
hold a source commit the cache lacks: the branches and tags whose tip is that
commit, else (the branch moved on) the first 10 branches whose name contains
the version's release (`6.00.09` in `6.00.09-370-879dcda3`).

The **source card** lists the refs with `git ls-remote` (the first 500 by name
when more match), then fetches the history of the listed ones the cache lacks
in one fetch — the same history a compare fetches, so the next compare needs
none — and reads all their dates with one local git. The rows' source commits
ride in that fetch the same way (by tip, else by release), so the table's By
column and the compare find them even when the filter matches only marker
tags on other commits; the card still lists only the filter's refs. A re-read with no new
ref is one network git, a new tag two. If that fetch fails or times out, the
list keeps only the dates the cache already had. The table and the card are separate
requests: the table never waits for the card, and a long first history fetch
of the source repository does not hold up the deploy repository's fetches
(each cache repository has its own writer lock).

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
- Otto refreshes Environments when a deployment stage finishes, including
  a nested stage, and re-reads its saved copy every minute while the tab is
  open. You can also refresh manually.
- The source card does not show a branch's last build (that needs the
  build-facts cache). Its first read of a big repository with an empty filter
  fetches the history of up to 500 refs (commits only); past the 30 s budget
  it shows the names without dates, and tries again on the next read.

## Troubleshooting

| Symptom | Cause / fix |
|---|---|
| "git ls-remote: … Permission denied (publickey)" | This Mac's SSH key is not allowed on the repository, or it needs a passphrase not loaded into the agent (`ssh-add`). |
| "timed out after 30s" | The git host did not answer; check the address and your network / VPN. |
| A row says "No such branch" | The filled branch does not exist: check the deploy name, project and template, or type the branch for this job. |
| Version shows "—" | The version key is not in the file at that path and the commit subject has no `ver:`; fix the key or the path. |
| Source commits: "… is not in the source repository's history Otto read …" | The commit is on no branch or tag the filter matches, no ref has it as its tip, and no branch is named for its release: it may be on a branch that no longer exists. Widen the releases filter to include the branch it was built from, if there is one. |
