# Git & Pull Requests

Otto's Git feature is a full, GitKraken-style git client built into the desktop
app: browse and clone repos, stage/commit/discard, read diffs, walk the commit
graph, resolve merge conflicts, and **open pull requests** on GitHub, Bitbucket
Cloud, or GitLab — with an **agent-drafted title and description** generated from
your branch diff and the branch pushed for you automatically.

This is the definitive end-user + operator guide. It documents what the code in
`crates/otto-git/` and `ui/src/modules/git/` actually does — including the exact,
step-by-step way to set up a git token so PR creation works.

> Related docs: **[AI code review](./code-review.md)** (the Review tab and
> multi-agent PR review) and **[SSH & SFTP connections](./connections-ssh-sftp.md)**
> (SFTP file browsing over SSH — a *separate* feature, not part of this module).

---

## 1. Summary

| | |
|---|---|
| **What it is** | An embedded git client + hosted-provider PR client. |
| **Forges supported** | GitHub, **Bitbucket Cloud**, GitLab (incl. GitHub Enterprise and self-hosted GitLab via host heuristics). |
| **How PRs authenticate** | A per-user **git account** (a PAT/app password) stored in the macOS Keychain. |
| **Branch push on PR create** | Automatic (`git push --set-upstream` for a fresh branch) before the PR is opened. |
| **Agent drafting** | Draft message with agent runs Claude in the background with the branch diff to produce a title and Markdown body. The `pr_draft_model` setting defaults to `haiku`. |
| **Where it lives** | Open **Git** from the sidebar and manage accounts under **Settings → Git accounts**. |
| **Daemon** | `ottod` on `127.0.0.1:7700`; routes under `/api/v1` (contract endpoints #31–#56 plus the extras table). |

---

## 2. Overview & where it lives

The Git page is **workspace-independent**: it shows GitKraken-style top-level
**repo tabs** (one per open repo) above the active repo's view. With no tab open
it shows a landing page — a repo list plus the **Add repository** flow. Open
repos and the active tab **persist across app restarts** (stored in the UI's git
store via `localStorage`).

On desktop there are two rows. The top row is for repositories: Focus, the
repository tabs and when the open one was last fetched. The row underneath is
for the open repository: the branch button, the views, and a button for each
action.

- **Fetch** asks the remote for news.
- **Pull ↓3** brings in the incoming commits. The arrow beside it pulls once with
  merge, rebase or fast-forward only.
- **Push ↑2** sends the outgoing commits. It reads **Publish** when the branch has
  no upstream, and is highlighted when nothing is left to commit.
- **New branch**, **Stash** and **Pop**. The arrow at the end lists every stash.

While Fetch, Pull or Push runs, **Cancel** appears beside them. An action that
can't run now is dimmed, and its tooltip says why.

Choose the branch button to switch branches. **More actions → Customize view**
lets you choose which actions stay on the row; the others are in **More
actions**. As the panel narrows, buttons drop their words and keep their icon
and count. In a phone-width panel they move to **More actions**. Turn off **More
actions → Compact view** for roomier branches, history, changes and file rows.
This choice is saved on the device.

Each repository tab has **Changes**, **History**, **Pull requests** and **Review**.
New tabs open on the **History** graph even when there are uncommitted
changes. Wide screens show a summary of the checked-out commit. On phones
and narrow screens, tap a commit to open the details sheet.

- Choose the branch name above the graph to search branches, worktrees and
  repositories by several words. Use ↑/↓ and Enter to pick a result. A branch
  result jumps to its history without checking it out. Select **HEAD** to
  return to the checked-out commit. In the Branches filter, press ↓ to focus
  the first result, then Enter to preview a branch. Esc clears the filter.
- Open **Changes** to stage, review or commit. Its tab shows how many files
  changed. A `#/git/<repo>/changes` link opens it too.
- Or stay on the graph: choose the first row in History, such as **3 uncommitted
  files**. The files, their diffs and the commit card open beside the graph, and
  the new commit is selected when you commit. **Open in Changes** shows the same
  files full width. On a phone or in a narrow window the row opens Changes.
- With three or more changes, press `/` in the file list to filter by path or
  change type. Press ↓ to focus the first matching file. **Commit options →
  Include shown** adds matching files to the commit. Already included files stay included
  even when filtered out. **Show all** or Esc in the field clears the filter.
  Git may report an untracked directory as a single path ending in `/`.
  **Entire folder** means the checkbox affects all its non-ignored files.
- Choose a different starting view in **Customize view** to start in Changes
  or another destination.

A conflicted merge
surfaces a temporary **Resolve conflicts** view.

### Prepare context for an agent

In **Changes**, open a file and choose **Prepare this diff for an agent** from the
diff's ⋯ (**Diff options**).
The preview includes that file's displayed diff and surrounding lines. The action
requires a complete text diff. Summary-only and binary files stay read-only.
In **Focus**, open an issue and choose **Prepare this issue for an agent**.
The draft includes the key, summary, type, status and description.
Editors with a **Send to agent** selection button use this preview too.

Check the workspace and agent, then edit the draft. Changing the active pane
keeps the selected recipient. **Cancel** discards the draft and leaves the source
intact. **Paste into agent** reloads the diff or issue, or checks the selected
editor buffer. If the source still matches, Otto checks the chosen recipient.
If that conversation changed while the source was loading, the draft stays
open for you to review. Reopen the preview if the source changed.
Otto pastes without pressing Enter. Programs running inside
a shell may act on pasted lines immediately.

### Where everything lives

| Thing | Location |
|---|---|
| Git page (repo tabs + landing) | `ui/src/modules/git/GitPage.svelte`, `GitTabs.svelte` |
| Branch button and the action buttons of the second row | `ui/src/modules/git/GitRepoBar.svelte` (the actions run in `GitToolbar.svelte`, through `gitToolbarHandle.ts`) |
| One repo (Changes / History / Pull requests / Review) | `ui/src/modules/git/RepoView.svelte` |
| Stage/commit/discard panel | `ui/src/modules/git/WipPanel.svelte` |
| Commit graph + branch chips + context menus | `ui/src/modules/git/GraphView.svelte` (the shell: wiring and the windowed commit rows); `ui/src/modules/git/graph/RefSidebar.svelte` + `RefSideLists.svelte` (refs tree: branches, tags, stashes, worktrees, submodules, drag-to-merge via `refDrag.svelte.ts`); `graph/CommitDetailPane.svelte` (the uncommitted files, or a commit's header + diff); `graph/FileToolPane.svelte` (file history, blame, compare); `graph/RefPopover.svelte` + `refPopoverState.svelte.ts` (the "▾ +N" ref popover, viewport-clamped); `graph/RefChip.svelte` (one ref chip); `graph/graphData.svelte.ts` (refs, paged history, side lists, refresh) + `graphSync.svelte.ts` (auto-fetch re-sync, throttled background reload); `graph/graphRefIndex.svelte.ts` (chip classification, HEAD, lane names, landed marks); `graph/graphViewport.svelte.ts` (lane layout, row window, jump-to-commit); `graph/graphSelection.svelte.ts` (selection, deferred diff, reveal, deep link); `graph/graphActions.svelte.ts` (checkout, branch / tag / stash / worktree / submodule actions, pull, rebase); `graph/graphMenus.ts` (the commit / branch / tag / stash / worktree / submodule menus) |
| Diff rendering | `ui/src/modules/git/DiffViewer.svelte` |
| Create-PR sheet | `ui/src/modules/git/CreatePr.svelte` |
| PR list / PR detail | `ui/src/modules/git/PrList.svelte`, `PrDetail.svelte` |
| Merge-conflict resolver | `ui/src/modules/git/ConflictResolverView.svelte`, `ConflictFilePane.svelte`, `ConflictHunk.svelte` |
| **Git accounts settings (token setup)** | `ui/src/modules/git/GitAccounts.svelte` (mounted in `ui/src/modules/settings/Settings.svelte` as the **Git Accounts** page) |
| Daemon git router | `crates/otto-git/src/http.rs` |
| Local git (shells out to system `git`) | `crates/otto-git/src/local.rs` |
| Hosted-provider clients | `crates/otto-git/src/providers/{github,bitbucket,gitlab}.rs` |
| Remote-URL → provider detection | `crates/otto-git/src/providers/detect.rs` |
| Agent PR/commit drafting | `crates/otto-server/src/modules/pr_draft.rs` (`draft_pr`, `draft_commit_message`) |
| Secret (token) storage | `crates/otto-keychain/src/lib.rs` |
| API contract | `docs/contracts/api.md` (#31–#56 and the "Git — repos & PR extras" table) |

A repo only needs a bound git account for **remote** operations (push, pull over
HTTPS, listing/creating PRs). Pure local operations (status, diff, stage,
commit, branch, local merge) work with no account at all.

---

## 3. Setting up a git token for PRs

PR creation, PR listing, and HTTPS push all authenticate through a **git
account** — a label + username + token tied to one provider. The token is stored
in the macOS Keychain; the database holds only an opaque reference to it.

### 3.1 Where it goes in Otto

1. Open **Settings** (gear / settings nav).
2. Choose **Git accounts**.
3. Click **Add account**.
4. Pick the **Provider** (GitHub / Bitbucket / GitLab — segmented control). The
   provider **cannot be changed after creation**; delete and re-add to switch.
5. Fill in:
   - **Label** — any name you like (e.g. `work github`).
   - **Username** — your provider login (see per-provider notes below).
   - **Token** — paste the PAT / app password. This field is **write-only**: it
     is stored and never shown again. On **Edit**, leaving it blank keeps the
     existing token; entering a new one rotates it (the old Keychain entry is
     deleted).
   - **Organisation / Workspace / Group** (optional, the "namespace") — set this
     to enable the **Browse remote** repo picker (search + clone repos under that
     org/workspace/group).
   - **API base URL** (GitLab only, optional) — for self-hosted GitLab, e.g.
     `https://gitlab.example.com/api/v4`.
   - **Token expiry** (optional) — GitHub/GitLab auto-detect expiry server-side;
     set a date here to get a reminder (and for Bitbucket, which exposes no
     expiry, to get one at all).
6. **(Optional) Test connection.** Click **Test connection** in the form to
   verify the credentials before saving — Otto makes the provider's cheapest
   authenticated call (`GET /user`) and renders the verdict inline: green
   "ok — authenticated as <login>" (with token scopes where the provider exposes
   them via `X-OAuth-Scopes`) or the provider's error verbatim. A typed token
   tests the **draft** value (sent once, never persisted or logged); in Edit
   mode with the token left blank it tests the **stored** one. To check a saved
   account, right-click its row and choose **Test connection**.
7. Click **Add account**.

When you add or clone a repo, Otto auto-binds it to your first account matching
the repo's detected provider; you can also pick the account explicitly in the
Add-Repository sheet. PR/push operations on that repo then use that account's
token.

### 3.2 GitHub — Personal Access Token

GitHub uses `Authorization: Bearer <token>`. Either token type works:

**Classic PAT** (simplest):
1. Go to **github.com → Settings → Developer settings → Personal access tokens →
   Tokens (classic)** (`https://github.com/settings/tokens`).
2. **Generate new token (classic)**.
3. Select the **`repo`** scope (this covers reading/creating pull requests and
   pushing). For the optional org/repo **Browse remote** picker, `repo` is
   sufficient for private repos; public-only listing needs no extra scope.
4. Generate, copy the token (starts with `ghp_`), and paste it into Otto's
   **Token** field. **Username** = your GitHub login.

**Fine-grained PAT** (more scoped):
1. **github.com → Settings → Developer settings → Fine-grained tokens**
   (`https://github.com/settings/tokens?type=beta`).
2. Select the **resource owner** (you or your org) and the repositories to grant.
3. Under **Repository permissions**, grant at least:
   - **Contents: Read and write** (clone/push),
   - **Pull requests: Read and write** (list/create/comment/merge PRs).
4. Generate, copy (starts with `github_pat_`), paste into Otto.

> Otto reads GitHub's `github-authentication-token-expiration` response header on
> a cheap `GET /user` call to auto-fill the expiry for fine-grained / app tokens.

### 3.3 Bitbucket Cloud — App Password

Bitbucket uses **HTTP Basic auth** (`username:app-password`).

1. Go to **bitbucket.org → (avatar) → Personal settings → App passwords**
   (`https://bitbucket.org/account/settings/app-passwords/`).
2. **Create app password**.
3. Grant at least these scopes:
   - **Pull requests: Read** and **Write** (list / create / comment / merge PRs),
   - **Repositories: Read** and **Write** (clone / push).
4. Create, copy the app password, and paste it into Otto's **Token** field.
   **Username** = your Bitbucket **username** (not your email; this is sent as the
   Basic-auth user). The namespace field, if set, is your **Workspace** id.

> Bitbucket Cloud is the supported variant (`api.bitbucket.org/2.0`). Bitbucket
> **Server / Data Center** is *not* an auto-detected host. Bitbucket exposes no
> token-expiry endpoint, so set **Token expiry** manually if you want a reminder.

### 3.4 GitLab — Personal Access Token

GitLab uses a token sent on every API call.

1. Go to **gitlab.com → (avatar) → Edit profile → Access tokens**
   (`https://gitlab.com/-/user_settings/personal_access_tokens`).
2. **Add new token**.
3. Grant the **`api`** scope (full API access — needed to list/create/merge MRs
   and read repos). For pushing over HTTPS, `write_repository` is also relevant.
4. Create, copy, paste into Otto. **Username** = your GitLab username.
5. **Self-hosted GitLab:** set **API base URL** to your instance's API root, e.g.
   `https://gitlab.example.com/api/v4`. Otto also auto-detects any host whose name
   contains `gitlab` as a GitLab remote.

### 3.5 How the token is used to push

For HTTPS remotes, the daemon hands `git` a temporary `GIT_ASKPASS` helper script
and passes the token via the `OTTO_GIT_TOKEN` environment variable — the token is
**never written to disk** and never embedded in the remote URL. The askpass
script answers "Username" prompts with `x-token-auth` (or your account username)
and everything else with the token. This works uniformly for GitHub (any
username + PAT), Bitbucket (app password), and GitLab (PAT). SSH remotes don't
use the token at all — they go through your SSH agent, so an SSH-remote repo can
push/pull with no git account bound.

---

## 4. Repo tabs & browsing

### Adding a repository

For your first repository, choose **Add repository** and select a source.
When you already have tabs open, choose **Open a repository** (+), then
**Add a local repository…**, **Clone a repository…** or **Browse remote to clone…**.
On a phone, choose **Add or clone a repository…** from the repository title
menu or **More actions → Repository**.

- **Local folder** — point at an existing working tree already on disk.
  Otto reads its `origin` remote, detects the provider, and auto-binds a matching
  account. (The daemon refuses a path that isn't a git repo.)
- **Clone URL** — clone a remote into a chosen parent directory. The
  destination directory is **remembered** across sessions (`localStorage` key
  `otto_git_clone_dir`) so you never re-pick it; a **Browse…** folder picker is
  provided, and `~` is expanded to your home. The clone runs **asynchronously**:
  the repo row appears immediately and progress/done is reported via Notice
  toasts. (A clone into an already-existing destination is rejected with 409.)
- **Browse remote** — for an account with a namespace set, search repositories
  under that org/workspace/group and clone the one you pick.

### Repo tabs

- Tabs are **workspace-independent**: the list of open repos is global, not tied
  to the active workspace, and survives app restarts.
- The repo list itself comes from `GET /git/repos`, which returns every repo
  across all workspaces the caller may view (root sees all; a non-root user sees
  repos in workspaces they're a member of).
- A `#/git/:id` or `#/git/:id/:tab` deep link opens that repo as a tab.
- Auto-fetch runs while the Git page is showing: the selected repo every 60 s,
  other tabs used in the last 15 minutes every two minutes. Opening the page,
  opening a tab or returning focus checks immediately if a fetch is due. Hidden or
  unfocused windows pause automatic fetching. Turn off **More actions → Auto-fetch**
  to pause periodic checks. The toolbar shows **Auto-fetch paused**. Even then the
  selected repo is fetched once when the page or tab opens (at most once a minute).
- A ref change made outside Otto (a terminal commit, an agent session, another git
  client's fetch) reaches the open graph through the repo watcher: the status and
  the graph's refs re-sync without waiting for the next fetch.
- At most two fetches run at once; manual Fetch joins an existing request for that
  repo. Background errors retry quietly with backoff; manual failures still show
  an error. Fetch never checks out or pulls a branch.
- Every local branch displays its own ahead/behind counts in the branch tree and
  graph chips, updated after fetch without having to check it out.
- Reorder tabs by dragging, or from the keyboard: **⌥⇧←/→** on a focused tab,
  or **Move left / Move right** in the tab's right-click menu.
- That menu also holds the repository's own actions, the same as its row on the
  start page: **Open**, **Open pull requests**, **Hosting account**, **Copy path**
  and **Remove from Otto…**. If a repository can't load (its folder moved or was
  deleted), **Remove from Otto…** is also beside **Retry**.
- A push, checkout or pull from any surface — the toolbar, the graph, Create pull
  request or an agent command — goes through the git store
  (`ui/src/lib/stores/git.svelte.ts` over the typed client `ui/src/lib/api/git.ts`),
  which stores the fresh status and re-syncs every open graph of that repo. A
  rejected push from the toolbar offers **Pull** or **Force push with lease**.
- Long lists (the WIP file trees, the side-panel file tree, the PR file nav, blame)
  mount only the rows in view; **⌘F** still searches every row.

### The Graph view & branch chips

The **History** tab shows the commit graph with branch chips at each ref's
tip. When the branch list is folded, choose **Show Branches** to open it.
Right-clicking a commit, branch chip, or tag opens a
context menu (see §[Context menus](#context-menus)). Removing a repo
**unregisters** it only — `DELETE /repos/{id}` never touches the files on disk.

Selecting a commit opens its detail: sha, refs, subject, author and time over
a file navigator (`graph/CommitFileList.svelte`) — "N files +A −D", a
**Path / Tree** switch (Tree by default, remembered), Expand all / Collapse
all, folders with per-folder file counts and a status letter per file.
Picking a file shows **only that file's diff**, beside the list when the pane
is at least 760 px wide and below it otherwise. The initial History summary
waits for a file choice. Filter by path, including a renamed file's previous
path. Use the previous and next buttons to step through visible matches,
and toggle wrapping for long lines. **View all files** (remembered) stacks
every file's diff instead (large commits start collapsed).

Double-clicking a **remote** branch (`origin/x`, `upstream/x`) switches to the
local `x` when it exists; otherwise it creates `x` at that remote ref with
tracking (any remote, not just `origin`).

The graph reads `log --all --date-order`, so a parent never appears before all
of its children even with clock skew or rewritten committer dates (which used to
open phantom lanes). To keep that walk cheap on big histories Otto passes
`-c fetch.writeCommitGraph=true` on its fetch/pull and, the first time a repo
without a commit-graph is fetched, graphed (`log --all`), blamed or opened
(first status), writes one in the background
(`commit-graph write --reachable --changed-paths --split`, which also speeds up
file history and blame) — at most one write per repo at a time. Set
`OTTO_GIT_COMMIT_GRAPH=0` on the daemon to opt out.

**Status in big repos and many windows.** Every window re-reads status on each
`repo_status_changed`; the daemon runs ONE `git status` per repo for all of
them (concurrent reads share it) and reuses the result for up to 1 s until the
next change event or write (`x-otto-status-cache: hit|miss` on the response).
The watcher spaces its events by twice the repo's last status duration (at
least 400 ms, at most 5 s), so a tree whose status takes a second is not
re-walked back-to-back while a build writes non-ignored files. A response
carries at most 5,000 untracked rows (`untracked_truncated` /
`untracked_total` past that) — the WIP list says how many more there are.
`OTTO_GIT_FSMONITOR=1` adds `-c core.fsmonitor=true -c core.untrackedCache=true`
to status reads of repos whose index is over ~6 MB (never written to the repo
config; skipped when the config already names an fsmonitor or git is older
than 2.37). It is off by default: Otto reads status without optional locks, so
it cannot persist either cache into the index itself.

**A push never blocks local work.** Push, fetch, pull and tag push serialise
on a per-repo network lock, separate from the lock stage/commit/discard/
checkout take, so a push waiting on a slow remote (up to 180 s) no longer
holds up staging or committing. Pull takes both (it writes the worktree). Every
mutating route reads the status it returns after releasing its lock.

**The open diff re-reads only for its own file.** `repo_status_changed`
carries the paths a burst touched (absent when unknown — an index/HEAD move,
or more than 64 paths). The WIP panel re-reads the open file's diff only when
its path is among them, and only while the window is visible — a
visible-but-unfocused window (the diff beside your editor) refreshes live too;
a hidden window catches up once when it shows again.

**Every list on the page follows the repository.** Stashes, worktrees,
submodules, remotes, tags, bisect and the reflog in **Recovery** are read again,
quietly, when something moves them in a terminal or an agent does — also in an
open dialog, which keeps your place. The repository list and the open tabs
follow repositories added or removed in any window and any workspace; a tab
whose repository was removed closes with a short message. On the landing page
the rows on screen show their state ("3 files changed") without being opened.
The branch names on **Agents** and **Threads** rows come from the same source,
so a `git checkout` renames them at once. All lists of a window together keep
up to 24 repositories live, and the daemon watches 32 at a time (least recently
used first out); past that a row shows its last known state until it is opened.
After a lost connection, a daemon restart or a sleep, everything on screen is read again once.

**Forge reads are cached.** PR list, PR detail (comments, reviews,
discussions), PR commits and CI reads go through a per-account ETag cache: a
repeat within 15 s makes no request, an older entry revalidates with
`If-None-Match` (a GitHub 304 costs no rate-limit budget), and every write Otto
makes to a repository (comment, approve, merge, …) clears that repository's
entries first. Concurrent misses on one URL share a single request (N windows
opening one PR on a cold cache cost one GET), and GitHub's GraphQL
review-thread probe is memoised for the same 15 s (a resolve/unresolve or any
write to the repo drops it).

**Linked git worktrees** are first-class in Graph:

- Branches checked out in another worktree (not this tab's path) show a
  **worktree** pip/chip and an **open worktree** hint — they are **not** regular
  switchable branches.
- Clicking such a branch (or a row under **WORKTREES**, or double-clicking a
  worktree chip in the multi-ref popover) **opens that worktree as its own git
  tab** (register via `POST /workspaces/{id}/repos/detect` when needed). It does
  **not** run `checkout` — git refuses to check out a branch already held by
  another worktree.
- The **WORKTREES** section lists `git worktree list` entries; click opens,
  right-click removes/prunes. Each row shows what the tree holds that the
  repo may not have elsewhere: **●N** uncommitted + untracked files, **↑N**
  commits that no remote and not the default branch hold, and **local** when
  the branch is on no remote (hover for the full summary: upstream ahead /
  behind, commits not in the base, lock).
- **Remove** re-checks that one tree first (`GET …/worktrees/status`). A
  clean tree gets a plain confirm; a tree holding work gets a **Force
  remove** confirm listing each item (uncommitted changes, untracked files,
  commits that exist only there — a detached HEAD's would be orphaned — a
  lock, submodules). An unknown status or a `.git` link that doesn't point
  back to this repo is refused even with force. The branch is always kept.
  The folder is renamed to a hidden sibling and deleted in the background,
  so trees full of build output (`target/`, `node_modules`) remove instantly
  — before, `git worktree remove` deleted them under the 30 s git budget and
  was killed mid-delete, which is why large worktrees could not be removed.

**Stashes.** Clicking a stash (sidebar) or **Browse stashes (N)…** in the
menu beside **Stash** opens
the stash browser: every stash with message, branch, age and file count; the
selected one shows its files (tracked and untracked, with +/− counts) and its
patch, and **Apply**, **Pop** and **Drop** act on that stash by object ID
(Pop and Drop confirm first; a conflicting Pop keeps the entry).

**Deleting many branches.** The trash button on the LOCAL / REMOTE headers (or
**Delete multiple branches…** in a branch menu) opens a checklist. The
checked-out branch, `main` / `master` / the base branch and branches held by
another worktree can't be ticked. Unmerged locals get an explicit force
warning naming them; ticking **Also delete their remote branches** (or any
remote ref) confirms the exact `remote: branch` list first. Each branch is
deleted independently (`POST …/branches/delete`) and reported in its own
result row; branches git refused as not fully merged can be force-deleted
from the results.

### Merged branches ("landed" marks)

Each branch row in the sidebar can carry a small check mark followed by the
integration branches that already hold its tip — for example `develop · main`.
It answers "has this work landed anywhere yet?", so you can tell which branches
are safe to delete. Hover it for "Already in develop, main — safe to delete".

- **What is checked.** The **cleanup base** first, then whichever of
  `develop`, `main` and `master` exist — the local branch when there is one (a
  merge you have not pushed yet still counts), else `origin/<name>`. A git-flow
  release merged into `develop` therefore shows `develop` long before `main`
  holds it.
- **How it is computed.** A branch is "in" an integration branch when that
  branch's history already contains the tip. Otto runs two bulk
  `git branch --merged <base>` calls (local + remote) per integration branch,
  never one process per branch, and memoises the result per repo until a tip or
  the base moves (a fetch, commit or checkout). The marks refresh with the
  branch list.
- **What is never marked.** The integration branches themselves and their
  remote twins, and the base branch (it always "contains" itself).
- **Choosing the base.** By default the base is the repo's detected default
  branch: `origin/HEAD`, else the first local `main`/`master`/`develop`/`trunk`,
  else `origin/main`/`origin/master`. Right-click a branch → **Set "x" as
  cleanup base** to override it per repo, or right-click the current base →
  **Clear cleanup base (use default)**. The override is stored per repo
  (`PUT /repos/{id}/cleanup-base`, ws editor); an override that no longer
  resolves to a branch or commit silently falls back to the detected default.
  `GET /repos/{id}/cleanup-base` shows both the stored override and what it
  resolves to now.
- **Indicator only.** Nothing is deleted or moved. Deleting a branch is still
  your own right-click → Delete, which uses `git branch -d` first and asks
  separately before force-deleting a branch with unmerged commits.

### Searching the graph

In **History**, press ⌘F to focus the search box above the graph. On Windows
or Linux use Ctrl+F outside a terminal. Typing runs the
query **on the daemon** — `git log --all --grep=<text> --fixed-strings
--regexp-ignore-case` — rather than filtering the rows already on screen, so a
match is found even when it is thousands of commits back. Use **Search by** to
switch between **Message**, **Author**, **Path** and **Code**. Choose **Current
branch** to narrow the search and the graph together. Click a result or use
the arrow keys and press Enter to reveal the commit. Refocus the search box
to return to the same place in the results.
**Clear** resets the search. Message and author patterns are literal, so a
`*` or `(` matches itself. Git runs under `LC_ALL=C` and ignores case for ASCII
characters only.

### File history & blame

The ⋯ menu on any diff's file header opens:

- **History** — that file's commits (`log --follow --all -- <path>`), walking
  **through renames**; clicking a commit selects it in the graph.
- **Blame** — `git blame --porcelain <rev> -- <path>`, grouped into runs: one
  run per consecutive block of lines from the same commit, rendered next to
  **the code itself** (one row per source line, syntax-highlighted lazily; the
  run's `author · short sha · date` shows on its first line, the subject on
  hover). Clicking the commit selects it in the graph. The clock button on a
  run is **Blame before this change**: it re-blames the file at that commit's
  parent using porcelain `previous <sha> <path>`, so it follows renames;
  **Back** walks the trail back. Lines longer than 1000 characters are cut.

Both open as a right-side drawer over the graph; focus moves into it, and ✕ or
**Escape** closes it. The
revision blamed defaults to `HEAD`; a `-`-leading filename is handled (the path
always rides after `--`).

### Remotes

**Remotes** in the repo header lists the repo's remotes (`git remote -v`) with
separate fetch and push destinations when they differ. **Test** checks the
fetch URL before you add a remote. Editing the address clears the previous
result. Use **Edit URL** to change the fetch address, **Edit push URL** to set
a separate destination, **Rename** to change the name or **Remove** to remove
the remote. URLs are shown with any `user:password@`
userinfo stripped, and a new URL must be `https`/`http`/`ssh`/`git` or scp-like
`user@host:path` (`git@host:owner/repo.git` — the user part is required). Removing a remote keeps every local branch. Push
and checkout still address `origin` by name — re-pointing another remote does
not redirect them. With no remote at all, **Pull** and **Publish** are disabled
("Add a remote first"). In the Git page header, Remotes, Recovery tools and Copy
repository path share the header's single **⋯** menu.

---

## 5. Stage / commit / discard / diff

The **Changes** view shows the working tree from `git status`. A dirty checkout
starts with every change included. This leaves the Git index untouched until
you leave out a file or a part of one, or commit. On a wide screen the first
diff opens with the view and takes the width beside the file list. The commit message and actions sit below the file list. Otto keeps a
separate draft per branch in each repository across navigation and failed
commits. Switch back to recover your own draft or use **Copy draft from**
to reuse another branch's text in an empty message. A successful
local commit clears the submitted message, even if the push fails. Undo
restores the message unless you started another draft.

If the commit fails, choose **View report** beside **Commit failed** for the
full output. **Copy report** copies that output. **Back to draft** returns to
the message. If the failure arrives after you leave the editor, Otto can show
a short notification instead. Return to the same repository and branch to
resume your draft.

For a single wide diff, open **Commit options** and enable **Review files first**.
Work through the remaining files, stage individual hunks or include a file,
then finish review to write your message. Otto remembers this layout.
On a short screen, use **Edit** to return to the draft from the file list.

Each agent draft spends tokens. Press **Draft with agent** to start one. It
keeps running when you switch tabs or pages and appears when you return.
Cancel, closing the repository's tab, committing or leaving every file out
ends it.

The commit button names what it commits, such as **Commit 2 files**, and keeps
the commit on this computer. To send it to the displayed destination too, choose
**Commit and push** from the arrow beside it. Otto remembers that for the
repository and the button then reads **Commit 2 files and push**. Choose
**Commit only** from the arrow to go back. ⌘ Enter or Ctrl Enter also pushes
whenever there is a destination; the hint under the message says so. Otto checks the reviewed commit, branch,
remote and destination again before a regular push. If they changed, review
the updated target and retry. After a commit, History opens with the new commit selected and shows
**Create pull request** or **Open pull request** when available. Push and
Publish are on the row above. For a partial commit, choose **Leave this part
out** on a hunk. To start from nothing, choose **Pick hunks** in the diff's ⋯, then
**Include this part** on the hunks you want. If leaving a part out fails, the
staging goes back to what it was before you clicked and the error is shown.

Up to 20 changed files are one plain list ordered by file name: the box that
includes the file, its status letter (M/A/D/R, with A for a new file), its name
and its `+/−` line counts. The folder is in the tooltip, and beside the name
when two files share one. A larger change is grouped into **Included**, **Not
included** and **New files** sections, with a folder tree. **Commit options →
Group by folder** shows that tree for a small change too; the choice is
remembered per viewer.

The `+/−` total beside **N of M included** (in a grouped list, on the
**Included** header) counts every file in the proposed commit, even when a
filter hides some rows. Before staging, that includes new files and every
non-ignored file inside a new folder. After staging, it counts only the staged changes.
Otto reads summaries in the background, without fetching patches. Binary
files contribute no lines. If a new file exceeds 4 MiB or a count is
unavailable, Otto marks the count incomplete. In a grouped list **By folder**
in the header switches between the folder tree and a flat list. ↑/↓ move between rows across sections (with a diff open, the
diff follows), ←/→ fold a folder. The selected file's diff opens **beside**
the list when the pane is at least 760 px wide, below it otherwise.

The row above a diff has the file's path, **Unified** / **Side by side** and ⋯
(**Diff options**): **Find in diff** (also ⌘F), wrap long lines, hide
whitespace changes, open in the IDE, copy the path or the patch, History,
Blame, **Pick hunks** and **Close diff**. On a phone, **‹ Files** goes back.
Unified shows one line number per line: the new one, or the old one for a
deleted line.

- **Stage / unstage** selected paths (`POST /repos/{id}/stage`,
  `/unstage`). Each returns the fresh `RepoStatusResp` so the UI updates. The
  WIP panel offers this at every level: a checkbox per **file**, per
  **folder** in the tree view (stages/unstages the whole subtree in one
  call), the **+ / −** button on each section header, and **Include all** /
  **Leave all out** in **Commit options**. Shift-click a box for a range.
- **Discard** changes to selected paths (`POST /repos/{id}/discard`) — this
  reverts/removes working-tree changes, so it always confirms first. Offered at
  the same levels as staging: on a **file** and a **folder** (the whole
  subtree in one confirmed call) the trash button that shows on hover or
  keyboard focus, or the row's context menu; for a whole section its trash
  button, or **Commit options** (the way on a touch screen). In the **Unstaged** list it discards only the
  unstaged side (`keep_staged:true` — the file goes back to its staged version,
  so hunks you staged survive); in **Untracked** it deletes the files (the
  confirm says so); in the **Staged** list it reverts the whole change to the
  last commit.
  A collapsed untracked folder such as `.github/hooks/` selects the untracked
  files inside it. Ignored files and tracked edits stay in place. An embedded
  repository stops the operation before any files are removed.
  When a backup is available, use **Undo** in the confirmation toast or open
  **Recovery** within 30 days. Git needs a first commit and a resolved index
  to create this backup.
- A **partially staged** file (some hunks staged, some not) is one row
  in the plain list, its box half checked, with **Unstaged** / **Staged** above
  its diff; its menu has the actions of both sides. A grouped list shows it in
  **both** sections, marked *Partial*, and each opens its own side's diff.
- **Commit** the staged changes (`POST /repos/{id}/commit`, returns the new
  `{sha}`) — **⌘↵ / Ctrl+Enter** in the summary or description commits. Supports
  **amend**: the previous subject shows as the placeholder and an empty summary
  keeps the WHOLE previous message (subject and description); typing a summary
  rewords it. When the commit is already on the upstream, the composer warns
  that amending rewrites it and the next push needs a force push with lease.
- **Draft a commit message with an agent** — `POST /repos/{id}/draft-commit-message`
  produces a Conventional-Commits-style message from the **staged** diff (falling
  back to the full working diff when nothing is staged). If the bundled
  **`commit-message`** skill is installed (Skills Lab → Skills), its full method is
  prepended to the draft prompt, and the branch's Jira key (e.g. `PROJ-1234`) is
  injected into the subject. PR drafting (`/repos/{id}/pr/draft`) does the same
  with the **`pull-request`** skill — Jira key as the title prefix only (never in
  the body). Both skills honor the repo's existing commit convention and add **no
  AI attribution** (no `Co-Authored-By` / "Generated with" footer). When a skill
  isn't installed, drafting behaves exactly as before.
- **Push / pull / fetch** (`/push`, `/pull`, `/fetch`) — push auto-sets upstream
  for a branch that has none (also when Create-PR pushes a named source
  branch); each returns fresh status so the ahead/behind chip
  updates. Push and Pull are disabled on a detached HEAD. A push the remote
  **rejects** because it has commits your branch lacks is a 409, and the
  toolbar asks: **Pull** (the usual fix) or **Force push with lease** — for a
  branch you rewrote on purpose (amend, rebase). Force is never sent without
  that explicit pick and is always `--force-with-lease --force-if-includes`:
  it is refused (nothing overwritten) when someone pushed since you last
  fetched and integrated. A pull refused by a **dirty tree** comes back as a 409 with git's own
  message, and the UI offers **"Stash, pull & restore"** — a retry with
  `{auto_stash:true}` that stashes (untracked included), pulls, and restores
  the captured stash by its object ID. The backup remains in Stashes for recovery;
  the response `note` explains the outcome. The same offer
  appears when a dirty tree blocks a branch **switch** (**"Stash, switch &
  restore"** — `POST /checkout {auto_stash:true}`: stash, switch, restore;
  nothing is pulled — Pull is its own action).

Explicit **Drop** also identifies the selected stash by object ID, under Git's
reference lock, so another terminal pushing a stash cannot make it delete the
wrong entry. Interrupted multi-entry drops retain recovery metadata and object
references; opening Stashes attempts checked recovery without overwriting newer
external history. A recovery conflict explains what remains for inspection.
Identity-safe Drop currently supports files/SHA-1 repositories; SHA-256 or
reftable repositories receive an actionable error directing the user to native Git.

### Diffs

`GET /repos/{id}/diff?target=…` renders unified diffs for several targets:

| `target` | Shows |
|---|---|
| `worktree` (default) | Unstaged working-tree changes |
| `staged` | The staged index |
| `commit:<sha>` | A single commit |
| `range:<a>..<b>` | A commit range |

The diff is parsed into a structured `DiffResp` and rendered by `DiffViewer`.

**Hunk and line staging.** Every hunk header in a Changes diff names its lines
(**Lines 41 to 52**) and carries **Include this part** or **Leave this part
out**, and **Discard this part** for changes that are not included; clicking line numbers in
the gutter (shift-click for a range) narrows those to **Include 4 lines**. Each
posts `POST /repos/{id}/stage-hunk` with the hunk's `@@` header, and the daemon
rebuilds the patch from its OWN fresh `git diff` — never from the rendered
`DiffResp`, whose parser drops `\r` and the `\ No newline at end of file`
markers, so CRLF and newline-less files stage byte-exact with no phantom
follow-up diff. If the file changed since the diff was drawn the header no
longer matches and the call is a 409 with nothing applied ("The hunk no longer
applies — …; refresh and retry"); renamed and binary files can only be staged
whole. **Discard** confirms first and records a backup in **Recovery** before rewriting the
file. A path that ends up in both trees shows a **partial** badge, and its diff
gets an *Unstaged | Staged* toggle so the hunk buttons act on the side you are
looking at.

---

## 6. Merge-conflict resolution

Otto resolves conflicts entirely in-app, without dropping to a terminal — and
not just merge conflicts: **rebase, cherry-pick, revert, and stash-pop
conflicts** get the same first-class treatment. The repo status carries
`op_in_progress` (`merge` / `rebase` / `cherry_pick` / `revert`), the graph's
first row and the **Resolve conflicts** tab show the conflict count, and the WIP panel
lists conflicted files in their own **Conflicts** section (with "Ours"/"Theirs"
whole-file quick-resolves and an "Open resolver" entry) instead of mixing them
into the stage/unstage trees — staging a file that still contains conflict
markers is no longer one careless checkbox away.

1. **Start a local merge** — `POST /repos/{id}/merge` with a source/target branch
   and optional `auto_stash` (stash → merge → pop when the tree is dirty). A clean
   merge completes immediately; conflicts open the resolver. Starting a merge
   while another operation is unfinished is refused with a 409.
   - **Preview first (no mutation):** `POST /repos/{id}/merge/preview` does a
     dry-run via `git merge-tree` and reports whether the merge would conflict —
     no tree changes.
2. **Resolver view** (`ConflictResolverView.svelte`): left pane lists conflicted
   files with a resolved/unresolved indicator; right pane shows the selected
   file's hunks (`ConflictFilePane` / `ConflictHunk`). Its title and buttons name
   the actual operation (merge / rebase / cherry-pick / revert; stash-pop
   conflicts have nothing to abort or commit — resolutions are staged as you go).
   The sides are named by branch: a merge or pull shows the merged tip
   (`feature`, `origin/develop`); a rebase shows the branch being replayed and
   the branch it is replayed onto.
   - `GET /repos/{id}/conflict?path=…` returns one file's conflict content;
   - `POST /repos/{id}/conflict/resolve` writes your chosen resolution for a path
     and re-stages it — or takes a whole side with `side: "ours" | "theirs"`.
3. **Complete or abort:**
   - **Complete** (enabled once every file is resolved) →
     `POST /repos/{id}/merge/commit` commits the merge/squash or `--continue`s
     the rebase / cherry-pick / revert.
   - **Abort** → `POST /repos/{id}/merge/abort` aborts with the operation's own
     verb. With nothing in progress it refuses (409) — it never falls back to a
     hard reset that could destroy uncommitted work.
   - `GET /repos/{id}/merge/status` reports the in-progress state (`merging`,
     `op`, `conflicted_files`; used to restore the resolver after a reload).

> **Every conflict has a base.** Otto runs merge, rebase (plain and
> interactive), cherry-pick, revert, pull and stash apply/pop with
> `-c merge.conflictStyle=diff3`, so each conflict hunk carries the common
> ancestor's lines and the resolver shows **Base** next to Ours/Theirs.

> All mutating merge/conflict operations on a given repo are **serialized** by a
> per-repo lock in the daemon, so concurrent requests can't corrupt an in-progress
> merge.

---

## 7. Creating a pull request

Open **New pull request** from a repo's **Pull requests** tab (or from a
branch/commit context menu, which pre-fills the source branch).

**The flow:**

1. **Pick Source → Target.** The sheet loads the repo's branches; Source defaults
   to the current branch (or the one you opened it from), and Target auto-picks
   `develop`/`main`/`master` if present, else a different branch — never the
   source. Target also lists remote-only branches (`origin/master` → `master`).
   The branch/commit menus offer **Create pull request** only when the remote is
   GitHub, Bitbucket Cloud or GitLab, and the sheet refuses an unsupported
   remote before pushing anything.
2. **(Optional) Draft message with agent.** Click **Draft message with agent**.
   Otto:
   - computes the diff of the current branch against the chosen target
     (`POST /repos/{id}/pr/draft` → server `draft_pr`),
   - caps the diff at ~40 KB and feeds it to a **claude turn** with a prompt
     asking for an imperative title (~72 chars) and a Markdown body (summary +
     "What changed" bullets + "Testing" notes),
   - fills the **Title** and **Description** fields from the agent's JSON reply.
     You review and edit before creating. (If the branch has no changes vs the
     target, drafting returns an error.)

   The turn runs **headless** (`claude -p`, stream-json) — no terminal UI,
   so no start-up screen (an MCP-server approval dialog, a login notice) can
   swallow the prompt — and it is deliberately **lean**, which keeps it to
   seconds:
   - the model comes from the `pr_draft_model` setting (**Settings ▸ Providers ▸
     PR & commit draft model**), defaulting to `haiku` — drafting is a short,
     mechanical job that blocks a dialog, so it does NOT inherit your default
     agent model. Inheriting a reasoning model is what used to make drafting
     take minutes;
   - no MCP servers, tools, hooks, plugins or settings (`--strict-mcp-config
     --tools= --setting-sources=`), run in the temp dir with no session file:
     the diff and the `pull-request` skill are already in the prompt, and
     nothing is read from or written into the repository;
   - a 30 s limit: a CLI that has not answered by then fails with a clear error.

   The commit card's **Draft with agent** runs the same way and streams: the
   message appears in the fields as the model writes it (subject first), with
   **Agent drafting… · Cancel** beside it — Cancel keeps what has arrived — and a failed
   draft says why in one line, with **Retry**.

   If Usage recording is enabled, Otto counts the totals reported by Claude
   once per draft. A cancelled draft with no final usage report has no totals
   to record. Otto does not save a CLI transcript for either kind of draft.
3. **Create.** On **Create Pull Request**, Otto:
   - **pushes the source branch first** (`POST /repos/{id}/push`,
     `--set-upstream` for a fresh branch) so the provider can see it. A real push
     failure (e.g. auth) stops the flow before the PR call.
   - **opens the PR** (`POST /repos/{id}/prs` with `CreatePrReq` =
     `{title, description, source_branch, target_branch, draft?, reviewers?}`)
     on the bound provider.

The sheet also carries:

- **Open as draft** — a checkbox next to the action row, persisted **per repo**
  in localStorage (teams that always draft don't re-tick it). Mapping: GitHub
  sends the native `draft` flag; GitLab prefixes the title with `Draft: ` (and
  Otto strips that prefix when rendering titles, so lists stay clean); Bitbucket
  Cloud sends `draft` on the create payload — if the workspace plan rejects it,
  the provider's error surfaces verbatim.
- **Reviewers (optional)** — a chips input with typeahead backed by
  `GET /repos/{id}/collaborators?q=` (GitHub repo collaborators, GitLab project
  members, Bitbucket workspace members; 30 s per-repo cache). If the lookup
  fails the input degrades to free text and names pass through verbatim.
  Requests that fail after the PR opens (e.g. GitHub's second
  `requested_reviewers` call, or a name that doesn't resolve on GitLab/
  Bitbucket) come back as `reviewer_warnings` on the response and show as a
  warning toast — they never fail the PR creation.

**After creation**, the PR appears under **Pull requests**, a table across the
page: the pull request with its number and author, **Checks**, **Review**,
**Updated**, and one action. **Review** opens it, **See failure** opens it at
its checks, and **Merge…** opens the merge dialog, which asks before merging.
Select a row to open the pull request beside the list. **All pull requests**
goes back to the table with your search, filters and unsent drafts kept. On a
phone the rows stack.

The review state (such as **Approved**, **Changes requested** or **Waiting for
review**) is read from the list call itself (Bitbucket
`fields=+values.participants`; GitHub one GraphQL read per page; GitLab rows
don't have it). A provider's list has no check results, so the table asks for
the checks of the open rows on screen, a few at a time and once per commit. While the list is on screen it is re-read every two
minutes, and up to six rows whose checks were loaded ask for them again:
running ones first, then failed or missing ones, and passed ones after ten
minutes. **Refresh** asks about all of them at once. **Focus** re-reads the
pull requests about every six minutes and your issues every two; its
**Refresh** asks at once. From PR detail
you can read the diff, comments (inline + general, threaded), reviewers/approvals,
CI status, and mergeability; comment; approve; request changes; merge; or decline.

Inline comments carry the **diff side**: clicking a deleted line's gutter posts on
the old side with its old line number (GitHub `side: LEFT`, GitLab `old_line`,
Bitbucket `from`); a context line sends both numbers (GitLab requires it). The
head sha of the diff you are looking at goes with it, so the comment anchors to
that diff. Read back, each comment renders under exactly one row; comments the
forge reports as **outdated** are listed under *File comments* with an
"Outdated · line N" chip. A posted comment appears immediately and the PR then
refreshes quietly. On GitHub the PR detail's comment lists, reviews, review-thread
state and CI are fetched in parallel (Bitbucket fetches the PR and its comments
in parallel too).

### Reading a PR that keeps moving

- **The files follow a push.** While a PR is open its detail is re-read every
  couple of minutes, with its checks (every time while they run or fail, every
  ten minutes once they passed). When the head moved (someone pushed), the file list, the
  Files panel and the diff are re-read at the new head right away — before,
  they stayed on the old head until **Refresh**, while the PR list's stats and
  every file opened afterwards were already read at the new one. The header
  pill says what happened ("2 new commits · files updated"; a force-push
  counts every rewritten commit as new) and dismisses on click. Activity that
  doesn't move the head (comments, state, title) still only raises
  **Updated · Refresh** — nothing is swapped under you. A comment you were
  typing on a file the push changed keeps its text (the diff says to
  re-anchor it).
- **Changes since your review.** When you approve, request changes or comment
  through Otto, the head you were reading is remembered for that PR (in this
  browser). Once the author pushes past it, the Files tab shows **Since your
  review** (also first in the commit picker): the diff from that head to the
  current one, computed in your local clone (`range:<reviewed>..<head>`,
  fetched once when a commit is missing). After a force-push it works as long
  as the old head is still in your clone. **All commits** goes back.
- Under PR search, use **Failing** and **Drafts** to narrow the loaded list.
  Press ↓ from the search field to go to the first matching PR. Toggle a
  filter again to remove it. A state such as `is:merged` in search overrides
  the saved state and pauses the review queue while the search is active.
- **To review** (also **Review requested from you** in Filters) lists only the open PRs
  that ask *your forge account* for a review — the forge's own filter, by
  stable user id (Bitbucket `reviewers.uuid`, GitLab `reviewer_id`; GitHub
  keeps the rows whose `requested_reviewers` name you, which GitHub empties
  once you have reviewed). It pages like the normal list and is remembered
  per repo; **Clear filters** turns it off.
- On an open PR, open **Details** and choose **Edit reviewers** beside
  **Reviewers**. Use **Remove** or add people by name. Choose the save button
  for your provider, such as **Save to GitHub**. Review the additions and
  removals before confirming. The provider notifies the people added.
  GitHub requests or removes reviews by login. Bitbucket and GitLab
  rewrite the PR's whole reviewer list and refuse a name they can't resolve
  before anything is written. GitLab's details column lists approvers only,
  so a pending GitLab reviewer can be added but not removed from Otto.
- **Check out after a force-push.** "Check out" fetches and switches, never
  pulls. When your local branch and the PR's both have commits the other
  lacks (the PR branch was rewritten since an earlier checkout, or you
  committed on it), the toast says so and offers **Update…**: after a confirm
  it moves your checked-out branch to the PR's version, keeping your old tip
  on a backup branch `otto-backup/<branch>-<yyyymmdd>-<sha>` (and in the
  reflog) and your uncommitted changes in place. If the move would overwrite
  an uncommitted change, or the branch changed since you confirmed (an agent
  committed on it in a terminal meanwhile), nothing happens and you are told
  why; a commit that lands in the instant of the move itself gets a backup
  branch of its own (`also_kept`). Otto never deletes these backup branches.
  It is never done without asking.

### Ask the agent about a pull request

Each open PR has one agent thread you can talk to without leaving the PR. On a
desktop it lives in the PR workspace's left column, under the PR list and the
**Files** panel, in a region titled **Agent** (folded until first used,
resizable, its height remembered). Its thread bar can **maximise** it over the
whole workspace (**Back to the PR** returns) or **detach** it into Threads,
leaving an **Open here again** placeholder. At 1024 px and narrower the column
does not exist: the thread opens in a full-height sheet instead.

Ways to ask (each opens the panel, never a new page):

- **PR ⋯ menu:** **Ask a question** (opens the ask box), **Explain this PR**,
  **Fix findings with the agent…**.
- **Files panel:** right-click a file for **Explain this file**, or ⌘/Ctrl-click
  several files and use **Explain the N selected files** (also the ✦ button in
  the panel header, which explains the current file when nothing is picked).
- **Code tab:** select some diff rows and click the **Explain lines …** button
  that appears beside the selection.
- **The panel itself:** before a thread exists it offers three suggested asks
  and a free-text box; after that, the thread's own composer.

Every message carries the context the agent needs without the UI: the repo and
its clone path, the PR number, title, branches and head commit, and for file or
line asks the paths, the line range and the diff text (capped: 6,000 characters
of picked lines, 4,000 per file and 12,000 in all, at most 8 files inlined; the
message names anything it cut, and the agent reads the rest from the clone).

- **Explain / Ask** run read-only (`approval-required`, the most restrictive
  access mode: the agent reads files and asks before anything else).
- **Fix** asks first, naming the branch and the folder it will change, then runs
  with edits allowed (`auto-accept-edits`) in your clone of the repository.
- The agent **never commits, pushes or posts to the PR** on its own: anything
  outward stays with you.

There is **one thread per PR**: reopening the PR finds it again
(`GET /workspaces/{id}/runtime-sessions?source=pr-agent&origin_id=<repo>#<n>`),
and nothing is created until you ask something. The daemon closes an idle PR
thread after **12 hours** (setting `embedded_thread_auto_close_hours`, `0` =
never); a closed thread shows as history, and sending a message reopens it. In
**Threads** these threads are kept out of the main list, in the folded
**Pull requests** group (threads the agent opens from one join it too). While the
Agent region is folded, a dot on its header (and the ⋯ menu's **Ask a
question** hint) shows when the agent is working or needs you.

### Merge strategies

`POST /repos/{id}/prs/{number}/merge` takes `MergePrReq.strategy` —
`merge` (default), `squash`, or `rebase`:

| Otto strategy | GitHub | Bitbucket | GitLab |
|---|---|---|---|
| `merge` | `merge` | `merge_commit` | merge (no squash) |
| `squash` | `squash` | `squash` | `squash: true` |
| `rebase` | `rebase` | `fast_forward` (Bitbucket has no rebase-merge) | merge (squash off) |

**Bitbucket async merges.** On a large repository Bitbucket Cloud may answer the
merge with `202 Accepted` and finish it in the background. Otto then polls the
task-status URL from the `Location` header (same origin, same credentials) for up
to about 60 s: `SUCCESS` reports merged (204); `FAILED` reports **409** with
Bitbucket's reason (a conflict, a hook or a merge check); still pending reports
**409** "Bitbucket accepted the merge but hasn't finished it yet. Refresh the PR in
a moment." — never "merged" for a merge that may still fail.

### What about draft PRs?

**Supported.** Tick **Open as draft** in the create sheet (persisted per repo).
GitHub uses the native `draft` field, GitLab the `Draft: ` title-prefix
convention (stripped again when Otto renders titles), and Bitbucket Cloud the
`draft` create field (plans that reject it surface the provider error). Note the
distinction from the **"Draft message with agent"** button, which drafts the
**text** (title + description), not the PR's draft state.

---

## 8. API / contract reference

`docs/contracts/api.md` is authoritative. All paths are under `/api/v1`.

### Git accounts (#31–#33 + extras)

| Method & path | Auth | Notes |
|---|---|---|
| `GET /git/accounts` | member | Own accounts only; token never returned |
| `POST /git/accounts` | member | `CreateGitAccountReq` → token stored in Keychain |
| `PATCH /git/accounts/{id}` | member (owner) | Update; non-empty token rotates the secret |
| `DELETE /git/accounts/{id}` | member (owner) | Also deletes the Keychain entry |
| `GET /git/accounts/{id}/remote-repos?q=…` | member (owner) | Browse repos under the account namespace |

### Repos (#34–#36 + extras)

| Method & path | Auth | Notes |
|---|---|---|
| `GET /git/repos` | Git:View | All visible repos (workspace-independent) |
| `GET /workspaces/{id}/repos` | ws viewer | Repos in one workspace |
| `POST /workspaces/{id}/repos` | ws editor | `AddRepoReq` (`path` or `clone_url`; clone is async) |
| `POST /workspaces/{id}/repos/detect` | ws editor | Resolve + register the repo containing a path |
| `DELETE /repos/{id}` | ws editor | Unregister only — never deletes files |

### Local operations (#37–#47 + graph/merge extras)

| Method & path | Auth | Notes |
|---|---|---|
| `GET /repos/{id}/status` | ws viewer | `RepoStatusResp` |
| `GET /repos/{id}/branches` · `/refs` · `/log` | ws viewer | Branches, refs, commit log |
| `GET /repos/{id}/cleanup-base` | ws viewer | `CleanupBaseResp {base_branch, resolved}` — the per-repo override (`null` = follow the detected default) and what it resolves to now |
| `PUT /repos/{id}/cleanup-base` | ws editor | `SetCleanupBaseReq {base_branch?}` (empty/null clears) → `CleanupBaseResp`. Indicator-only: never deletes or moves a branch. `/refs` echoes the resolved base as `base_branch` and marks each `RefBranch` with `merged_into_base` and `merged_into: string[]` (see [Merged branches](#merged-branches-landed-marks)) |
| `GET /repos/{id}/diff?target=worktree\|staged\|commit:<sha>\|range:<a>..<b>` | ws viewer | `DiffResp` |
| `POST /repos/{id}/stage` · `/unstage` · `/discard` | ws editor | `StagePathsReq` → `RepoStatusResp` |
| `POST /repos/{id}/commit` | ws editor | `CommitReq` (`amend`) → `{sha}` |
| `POST /repos/{id}/push` · `/fetch` | ws editor | Returns fresh `RepoStatusResp` |
| `POST /repos/{id}/pull` | ws editor | Optional `{auto_stash}` → `{status, note?}` (stash → pull → pop on a dirty tree; `note` reports the stash outcome) |

> **Why a failed pull isn't a 502.** Git failures used to map wholesale to
> `Error::Upstream` → **502**, and the UI reads a 502 as "the git provider is
> unavailable" and raises the global outage banner. But a pull that stops on a
> dirty tree, an unconfigured upstream, divergent branches or an unfinished
> merge never dialled the remote at all — nothing is down. Those messages
> (matched on git's stable wording, `local_refusal` in `otto-git/src/local.rs`)
> now return **409** with git's own line, so you get "Please commit your changes
> or stash them before you merge" instead of a false provider outage. A real
> network/auth failure is still a 502 — and the UI's outage banner now listens
> only to provider-backed endpoints (PRs, collaborators), never to local git
> routes. Forge HTTP errors are classified by status too: 401/403 → 403 with a
> check-your-token hint, 404 → 404, "not mergeable"-style 405/409/422 → 409.

| `POST /repos/{id}/checkout` | ws editor | `CheckoutReq` (`create`) |
| `POST /repos/{id}/cherry-pick` · `/revert` | ws editor | `{sha}`; a conflicting pick/revert is a normal 200 — status carries `op_in_progress` + conflicted paths, resolved/aborted via the merge lifecycle routes. A pick/revert whose change is already in HEAD is skipped (`--skip`) and refused with 409, so the repo is never left mid-pick |
| `POST /repos/{id}/branch` · `/branch/rename` · `/branch/delete` | ws editor | Create / rename / delete branch |
| `POST /repos/{id}/branch/update-to-upstream` | ws editor | `{branch, ahead}` → `{status, backup, also_kept?}` — move the checked-out branch to its upstream after a force-push, old tip kept on `otto-backup/…` |
| `POST /repos/{id}/tag` · `/tag/push` · `/tag/delete` | ws editor | Create / push / delete tags |
| `POST /repos/{id}/stash` | ws editor | `{op: save\|pop\|apply\|drop, sha?}` — `save` runs `git stash push -u` (untracked included) and 400s with "nothing to stash" on a clean tree; mutating ops retry briefly on a concurrent `index.lock` |
| `POST /repos/{id}/merge` · `/merge/preview` · `/merge/abort` · `/merge/commit` | ws editor/viewer | Local merge + conflict lifecycle |
| `GET /repos/{id}/merge/status` · `/conflict` | ws viewer | Merge state / one file's conflict |
| `POST /repos/{id}/conflict/resolve` | ws editor | `ResolveConflictReq` |
| `POST /repos/{id}/rebase` | ws editor | `{onto, auto_stash?}` → `RepoStatusResp`; a conflicting rebase is a normal 200 with `op_in_progress:"rebase"` (continue/abort through the merge lifecycle routes) |
| `GET /repos/{id}/rebase-preview?onto=` | ws viewer | `{commits, onto_sha}` — what a rebase would replay, before anything moves |
| `GET /repos/{id}/pull-mode` | ws viewer | `{mode}` — the effective pull mode from the repo's own `pull.rebase` / `pull.ff` |
| `GET` · `POST /repos/{id}/remotes` | ws viewer / editor | `RemoteInfo[]`; POST `{op: add\|set_url\|remove, name, url?}`. URLs come back with userinfo stripped |
| `GET /repos/{id}/commit-config` | ws viewer | `{gpgsign, format, signing_key}` — what the repo's config says about signing |
| `GET /repos/{id}/blame?path=&rev=HEAD` | ws viewer | `BlameResp` — one row per RUN of lines sharing a commit |

### Pull requests (#48–#56 + extras)

| Method & path | Auth | Notes |
|---|---|---|
| `GET /repos/{id}/prs?state=open\|merged\|declined\|all&page=&per_page=[&review=me]` | ws viewer | `PrListResp {items, has_more, page, per_page}` (`per_page` 1..=100, default 50); `review=me` = open PRs asking your forge account for a review |
| `PUT /repos/{id}/prs/{number}/reviewers` | ws editor | `{add?, remove?}` reviewer names → 204 (outward; the UI confirms who first) |
| `POST /repos/{id}/prs` | ws editor | `CreatePrReq` → `PrSummary` |
| `GET /repos/{id}/prs/{number}/checks` | ws viewer | `PrChecksResp` — the aggregate plus one row per check-run / pipeline job / commit status |
| `GET /repos/{id}/prs/{number}/readiness` | ws viewer | `PrReadiness` — CI, approvals, mergeability, open blocker findings, and the local checkout's unpushed-commit count / branch freshness |
| `GET /repos/{id}/prs/{number}` | ws viewer | `PrDetail` (comments, reviewers, CI, mergeable) |
| `GET /repos/{id}/prs/{number}/diff` | ws viewer | `DiffResp` |
| `PATCH /repos/{id}/prs/{number}` | ws editor | `UpdatePrReq` (title/description) |
| `POST /repos/{id}/prs/{number}/comments` | ws editor | `NewPrCommentReq` (general / inline / reply) |
| `POST /repos/{id}/prs/{number}/approve` · `/request-changes` · `/merge` · `/decline` | ws editor | Review + merge actions |
| `GET /repos/{id}/prs/{number}/commits` | ws viewer | PR commits |
| `POST /repos/{id}/pr/draft` | ws editor | `DraftPrReq{base}` → `DraftPrResp{title,description,source_branch,target_branch}` |
| `POST /repos/{id}/draft-commit-message` | ws editor | Drafts a commit message from the staged diff |

PR-review-agent endpoints (the Review tab, multi-agent code review) are covered
in **[code-review.md](./code-review.md)**.

---

## 9. Capabilities & limitations

**You can:**

- Use GitHub, Bitbucket Cloud, and GitLab — including **GitHub Enterprise** and
  **self-hosted GitLab** (auto-detected by host name; set GitLab's API base URL).
- Browse, clone (async, with a remembered destination), register local repos,
  and keep many repos open as persistent tabs.
- Stage/unstage/discard, commit (and amend), diff, walk the graph, branch, tag,
  cherry-pick, revert, and stash — all in-app.
- Run a **local merge** and resolve conflicts visually, with a dry-run preview.
- **Open a PR** with the branch pushed for you and the title/description drafted
  by an agent from the branch diff — optionally **as a draft** and with
  **reviewers requested at creation** (typeahead from the forge's collaborator/
  member list).
- **Test a git account's credentials** from Settings → Git Accounts (row button
  for the stored token, form button for a not-yet-saved one).
- List/read/comment/approve/request-changes/merge (with a confirmation modal:
  per-check CI, approvals, mergeability, open blockers, unpushed commits;
  optional delete-source-branch)/decline PRs across all three forges, with CI
  status and mergeability shown; add or remove reviewers on an open PR; filter
  the list to the PRs that ask you for a review; and re-review only what
  changed since your review.
- Push/pull over HTTPS using a Keychain-stored token, or over SSH via your agent.
- Work in big repos without the UI stalling: the PR list and PR detail repaint
  instantly from a per-repo cache and revalidate in the background (fresh for
  45 s; your own approve/decline/merge/edit/comment drops it); a graph reload
  after a ref moved reads ONE 10k-commit page and splices it onto the history
  already paged in, and "load more" lays out only the new rows; diff lines over
  10 KB (minified bundles) show their first 10 KB with an **expand line**
  button; a status capped at 5,000 untracked rows says how many more there are.

**You cannot (by design / current behavior):**

- Use providers other than GitHub / Bitbucket Cloud / GitLab. Unrecognized
  hosts have no PR client — the PR tab says so explicitly ("PRs aren't available
  for `<host>`") instead of failing silently; **Bitbucket Server / Data Center
  is not supported.**
- Request team/group reviewers, get CODEOWNERS-derived suggestions, or remove
  a pending GitLab reviewer (GitLab's reviewer list shows approvers only).
- Push to a **protected branch** directly. In this repo `main` is PR-protected —
  **default to opening a PR over `main`**, not pushing to it.
- Use another user's bound git credential. A repo binds exactly one account, and
  its token may be **used only by the account owner or root** (the "S4" guard),
  even for other members of the same workspace.
- See a token after saving it — the Token field is write-only; rotate by entering
  a new value.

---

## 10. Security

- **Tokens never live in the repo or in plain files.** Each git-account token is
  stored as a macOS Keychain generic-password item under service
  `com.otto.daemon`, keyed `gitacct-<id>`. The SQLite DB stores only the opaque
  `token_ref`, never the secret. (`OTTO_SECRETS=file` swaps in a file-backed
  store for non-macOS dev only.)
- **Write-only entry.** The UI never reads tokens back; `GET /git/accounts` omits
  them. Editing without a new token keeps the old one; supplying one rotates it
  and deletes the prior Keychain entry. Deleting an account deletes its secret.
- **Token never on disk or in URLs during push.** HTTPS auth goes through a
  temporary `GIT_ASKPASS` script + the `OTTO_GIT_TOKEN` env var; any
  `user:pass@` embedded in a URL is stripped from logs/notices.
- **`OTTO_GIT_TOKEN` is visible to child processes** of the askpass'd git for the
  duration of the push/pull (env, not disk). On a single-user Mac this is
  acceptable; a future fd-passed secret is tracked as deferred.
- **Credential-use ownership (S4).** A repo's bound token is usable only by its
  owner or root — workspace membership alone does not grant push/PR rights through
  someone else's credential.
- **Loopback only.** `ottod` listens on `127.0.0.1:7700` unless you explicitly
  enable a network listener.

---

## 11. Troubleshooting

| Symptom | Likely cause & fix |
|---|---|
| **Not sure a token works at all** | Use **Test** on the account row (or **Test connection** in the form) — it runs `GET /user` with the token and shows who you authenticated as + scopes, or the provider's exact error. |
| **403 / "Bad credentials" creating or listing a PR** | Token missing the right scope. GitHub: `repo` (classic) or Contents+Pull-requests read/write (fine-grained). Bitbucket: Pull-requests read/write. GitLab: `api`. Re-add/edit the account with a fresh token. |
| **"rate limited — retry in Ns"** | The forge throttled the token. Wait the stated time; the daemon already retried once for short waits. |
| **"repo has no git account" (400) on PR routes** | The repo isn't bound to an account, or its provider doesn't match the account's. Bind a matching account (Add-Repository sheet or re-detect). |
| **403 even though the token is fine** | You're not the account **owner**. A repo's credential is usable only by the owner or root (S4). Have the owner act, or bind your own account. |
| **"Push rejected" dialog** | The remote has commits your branch doesn't. Pick **Pull** to bring them in, then push. Only if you rewrote the branch on purpose (amend/rebase) pick **Force push with lease**. |
| **"Force push refused"** | Someone pushed to the branch since you last fetched (or you fetched but didn't integrate it). Nothing was overwritten — fetch, look at their commits, then rebase onto them or pull. |
| **Push/fetch auth failed** | The error now ends with the next step. HTTPS: the token lacks write/Contents scope or expired (check the expiry chip on the account). SSH: fix your SSH agent (`ssh-add -l`) — no token is used. |
| **"failed to push … protected branch"** | The target branch is protected (e.g. `main`). Push a feature branch and **open a PR** instead. |
| **Draft button errors with "no changes between …"** | The current branch has no diff vs the chosen target. Pick a different target or commit something first. |
| **Clone "destination already exists" (409)** | The chosen folder already contains `<name>`. Pick a different clone directory or remove the existing one. |
| **PRs/clone work but "Browse remote" is empty** | Set the account's **Organisation / Workspace / Group** namespace; the picker needs it. |
| **Expiry shows "expired" but I rotated the token** | GitHub/GitLab auto-detect expiry; if a header isn't present (e.g. classic PAT without expiry) set/clear the date manually on the account. |
| **Self-hosted GitLab not recognized** | Ensure the host name contains `gitlab`, or set the account's **API base URL** to the instance API root. |
| **"… looks like a self-hosted GitLab: set this git account's API base URL"** | The remote isn't on gitlab.com but the bound GitLab account has no API base URL, so Otto would have called gitlab.com with your token. Set the account's **API base URL** (Settings → Git Accounts) to your instance. |
| **"git … timed out after Ns"** | The spawn exceeded its budget (30 s local, 180 s remote — env-overridable via `OTTO_GIT_TIMEOUT_SECS` / `OTTO_GIT_REMOTE_TIMEOUT_SECS`). Check VPN/SSH agent for remote ops; for a local write, remove a leftover `.git/index.lock` once no git process is running. |

---

## 12. Related docs

- **[AI code review](./code-review.md)** — the **Review** tab, multi-agent PR and
  local-working-tree review, findings lifecycle, and merge-readiness.
- **[SSH & SFTP connections](./connections-ssh-sftp.md)** — browsing remote files
  over SSH. SFTP is a **separate feature** from this Git module.


## Recovery tools

Use **Recovery tools** in the repository header for:

- **Recovery history:** inspect previous HEAD positions and create a recovery
  branch at a selected commit. Recovery leaves the current branch and files in place.
- **Interactive rebase:** enter an onto revision, preview the exact commits, move
  them up/down, and choose Pick, Squash into previous, or Edit. Starting requires
  a clean worktree and explicit confirmation; changed HEAD rejects the stale plan.
  Edit stops let you amend in Changes, then continue. Continue, Skip, and Abort are
  available when reopening the tools. Skip discards uncommitted work and confirms
  that consequence. Linear histories are supported; merge-containing plans explain
  that limitation before changing anything. No force push is performed.
- **Bisect:** select known good/bad revisions in a graph commit’s menu or enter
  revisions in the tool. Test each checked-out candidate and mark Works, Broken,
  or Cannot test. Current candidate and history survive closing Otto. End bisect
  restores the original branch; commit or stash test changes first. If all remaining
  candidates were skipped, Git’s diagnostic identifies the unresolved range.

The conflict resolver also handles binary files and deletion-versus-modification:
choose a whole side, keep edited working bytes, or explicitly delete the path. An
absent side is labeled as a deletion, and the pane says which side deleted the
file — "Mark file resolved" stays off until you pick a side. Resolving every file and reopening the view
still permits completion; a rebase stopping on another conflict refreshes its list.

Hunk/line operations now validate a byte-exact file-diff fingerprint. Concurrent
edits are rejected even when line counts and `@@` headers have not changed. Refresh
and review the new content before retrying. Unstaging a rename unstages both names.
GitHub branch cleanup after merge only deletes a verified same-repository source;
Otto skips fork cleanup rather than targeting a namesake in the base repository.

## First push from a new branch

Otto uses the selected destination’s last fetched branches to identify shared
history for the preview and the reviewed push. A commit on another remote
still counts as outgoing. Fetch first if the destination has changed. With
no matching history the entire branch is outgoing. More than 1,000 outgoing
commits still produce an incomplete check. Otto reads large patches in smaller
batches. If an individual patch exceeds 128 MiB, Otto marks its content
check incomplete and still checks the other commits and file sizes. Review
the changes, then cancel or choose **Push anyway**. Unattended pushes stop
for this review. A large file alone never prevents a manual push.

A stable Git URL alias can resolve once. If Git would rewrite the resolved
destination again or the target changes after review, Otto stops before
sending the reviewed push. Refresh the repository and check the destination.
