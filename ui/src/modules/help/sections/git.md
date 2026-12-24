---
id: git
title: Git
group: Build
route: git
summary: A full git client with pull requests, AI code review and a merge-conflict resolver, for GitHub, Bitbucket Cloud and GitLab.
---

## What it's for

Git is where you work with repositories without leaving Otto. You can stage and commit, read diffs, walk the commit graph, resolve conflicts, and open, review and merge pull requests. Agents can draft commit messages and PR descriptions, and a team of review agents can check a PR or your uncommitted changes.

## Getting started

1. In **Git**, choose **Add repository** for your first repository. Choose **Local folder** for an existing checkout, **Browse remote** for an account's repositories or **Clone URL** for a repository address.
2. To work with pull requests or push over HTTPS, choose **Settings → Git accounts → Add account**. Pick GitHub, Bitbucket or GitLab, enter your username and token, and use **Test connection** to check it.
3. Open the repository and choose **Changes** to see your working changes. The first row in **History** opens the same files beside the graph.
4. Review the included files and write a message or choose **Draft with agent**. The commit button names how many files go in and commits on this computer. To publish too, check the destination, then choose **Commit and push** from the arrow beside it. Otto remembers that choice for the repository.
5. To propose a merge, choose **Pull requests → New pull request**. Check the source and target branches. **Draft message with agent** can fill in the title and description from your branch diff.

## Everything it can do

**Repositories and tabs**
- Keep many repositories open as tabs; tabs and the selected sub-tab are restored when you restart Otto.
- Add a repository three ways: a local folder, a clone from a URL (the clone folder is remembered), or **Browse remote** under an account's organisation, workspace or group.
- Switch repositories by selecting a tab. Use **Open a repository** (+) to reopen a repository, add a local folder or clone another repository. On a phone, use the repository title menu or **More actions → Repository**.
- To remove a repository, right-click its tab, or use its menu on the start page, and choose **Remove from Otto…**. This unregisters it from Otto. Your files stay on disk.
- Each repository has **Changes**, **History**, **Pull requests** and **Review**. **Resolve conflicts** appears during a conflict. **Focus** brings together work across repositories.
- **More actions → Auto-fetch** toggles background refresh. Even when paused, opening a repository can trigger a fetch. Fetch leaves the working tree alone.
- **Remotes**: list, add, change the URL of, and remove remotes.
- In **Recovery tools**, browse earlier HEAD positions and create a recovery branch, plan an interactive rebase (pick, squash into previous, edit, reorder), or run a bisect. During a bisect, mark each revision **Works (good)**, **Broken (bad)** or **Can’t test (skip)**.

**Commit graph**
- Branch and tag chips on the graph, with ahead/behind counts for every local branch.
- Use **Search by** to choose **Message**, **Author**, **Path** or **Code**. **History scope** switches both the graph and the search between **All branches** and **Current branch**.
- When the branch list is folded, choose **Show Branches** to open it.
- Right-click a commit, branch, tag or stash for actions: check out, create a branch or tag here, cherry-pick, revert, merge into, rebase onto, pull, delete local or remote, push or delete a tag, apply or drop a stash, copy SHA or message, start a GitFlow feature, release or hotfix branch, update submodules, and create a pull request.
- Set a branch as the cleanup base to mark merged branches as safe to delete.
- Linked worktrees are shown in their own **Worktrees** section. Opening one opens it as its own tab, instead of checking out the branch.
- **History** and **Blame** for any file, from the ⋯ above a diff. History follows renames.

**Changes**
- Check a file to include it. Point at its row for **Discard**, or right-click it (touch and hold on a phone) for every action.
- **Commit options** also has **Include all**, **Leave all out**, **Group by folder** and the actions that discard many files at once.
- Above the diff, choose **Unified** or **Side by side**. **Find in diff** (⌘F), wrapping, whitespace, History, Blame and **Pick hunks** are in its ⋯.
- Each part of a diff names its lines. Choose **Leave this part out** to keep it out of the commit or **Include this part** to add it. **Discard this part** removes the edit. Select lines in the gutter (shift-click for a range) to stage only those lines.
- Every discard asks first. Discarding a hunk keeps a backup in Recovery for 30 days.
- **Commit options** includes **Amend the last commit** and **Sign this commit**. **Draft with agent** streams the message into the editor. Each branch keeps its own draft.
- Choose **Commit options → Review files first** to review one diff at a time. Choose **Done** to return to the commit editor.
- If leaving a part out fails, Otto puts the staging back as it was and shows the error.
- After you choose **Commit and push**, the button reads, for example, **Commit 2 files and push**. Choose **Commit only** from its arrow to stop pushing.
- The shortcut hint shows whether ⌘ Enter or Ctrl Enter will also push. If the reviewed commit or destination changed, review the updated target before retrying.
- If a commit fails, choose **View report** beside **Commit failed** for the full output. **Back to draft** returns to your message. If you already switched away, look for a notification and return to the original branch.
- The row under the repositories has a button for each action: **Fetch**, **Pull** with the number of incoming commits, **Push** with the number of outgoing ones (**Publish** for a branch with no upstream), **New branch**, **Stash** and **Pop**. Check the destination before sending your commits.
- Use the arrow beside **Pull** to pull once with fast-forward only, merge or rebase. The arrow after **Pop** lists every stash. **More actions → Customize view** chooses which buttons stay on the row; the others are in **More actions**.
- When a dirty working tree blocks a pull or a branch switch, Otto offers to stash, retry and restore your changes.

**Conflicts**
- Merge, rebase, cherry-pick, revert and stash-pop conflicts all open the same resolver.
- Pick hunks, take a whole side (ours or theirs), keep your edited file, or delete the path. Binary files and delete-versus-modify conflicts are supported.
- **Complete** finishes the operation once every file is resolved. **Abort** cancels it and never falls back to a hard reset.
- Merge preview checks whether a merge would conflict without changing anything.

**Pull requests**
- Pull requests open as a table with each one's checks, review state and next step: **Review**, **See failure** or **Merge…**. Select a row to open it, and **All pull requests** to go back.
- Filter the list by open, merged, declined or all.
- Creating a pull request pushes the branch first. In **New pull request**, you can choose **Draft message with agent**, **Open as draft** (remembered per repository) and reviewers from the provider's members.
- The PR page opens with **Conversation**, **Commits** and **Files**. The **AI review** tab appears when you open it from the details pane. You can comment, approve, request changes, decline, edit the title and description, and see CI checks.
- On an open PR, choose **Details → Edit reviewers** beside **Reviewers**. Add or remove people, then choose the save button for your provider, such as **Save to GitHub**. Check who will be notified before confirming.
- **Merge** first shows a readiness check: CI checks, approvals, mergeability, open blocker findings and unpushed commits. Choose merge, squash or rebase, and whether to delete the source branch.
- Use the repository link in the PR header to open the pull request on its hosting service. The menu names that service, for example **Open on GitHub**.
- The agent drafts for commit messages and PRs use the fast draft model set in **Settings → Providers**. When the `commit-message` and `pull-request` skills are installed, drafts follow them.

**AI code review**
- On a pull request, **Details → Send to review agents** opens **AI review**. You can attach a Jira story and describe what to focus on. Choose **Send to review agents** in that tab to start the review.
- **Local review**: on the repository's **Review** tab, pick a base in **Compare to** and choose **Review changes** to review your uncommitted work.
- Each lens runs as a real agent session on each provider you choose (claude, codex, agy). **Open** shows its terminal; **Stop** and **Retry** act on one agent. A summarizer merges and ranks the findings.
- **Configure** edits the review agents: add a lens from your installed review skills or a preset, choose providers and a model, edit the instructions, and save your own presets. The same agents run local reviews.
- PR mode: **Approve** posts a finding as a PR comment; **Decline** discards it. A merge-readiness banner counts the blockers.
- Local mode: each finding is listed once. Select some and choose **Send to agent** to start one fix session for them. With none selected, every open finding is sent.
- The findings board tracks each finding across runs. **Dismiss** records why it is not a problem, and **Fix with agent** starts a fix. **Verify resolved**, **Convert to issue**, **Require human approval**, **Add to repo rules**, **Add regression test**, **Accept** and **Waive** are in the ⋯ menu.
- A finished local review says which branch it was compared against. Earlier runs stay under **Past reviews**.

**Focus**
- **Focus** shows your pull requests across all repositories (all open, or opened by you) and your Jira work, with a quick view of each issue.

## Keyboard shortcuts

| Keys | Action |
|---|---|
| `⌘F` | Search commits in History. Use Ctrl+F on Windows or Linux outside a terminal. |
| `↑` / `↓` | Highlight a commit search result |
| `Enter` | Reveal the highlighted commit or the first match if none is highlighted |
| `Esc` | Close the search results, then clear the search |
| `]` or `n` | Next file in a diff |
| `[` or `⇧N` | Previous file in a diff |
| `⌥S` | Stage (in the Staged view: unstage) the hunk at the top of a working-tree diff |
| `w` / `i` | Wrap long lines / hide whitespace changes in a diff (hunk staging is off while whitespace is hidden) |
| `Esc` | Cancel the new-branch box |
| `⌘⇧F` / `⌘⇧L` / `⌘⇧P` | Fetch / pull / push the open repository |
| `⌥⌘S` | Stash the working changes (⋯ → **Stash with message…** names it) |
| `⌘⇧O` | Switch branch: type to filter, `Enter` to switch |
| `⌘K` | Every Git verb of the open repository; one that can't run now says why |

## Tips and limits

- Supported providers are GitHub (including Enterprise), Bitbucket Cloud and GitLab (including self-hosted). Bitbucket Server and Data Center have no pull request support; the tab says so.
- Local work (status, diff, stage, commit, branch, local merge) needs no account. Push, pull over HTTPS and pull requests need an account bound to the repository. SSH remotes use your SSH agent instead of a token.
- Tokens are stored in the macOS Keychain and are never shown again after you save them. Only the account owner (or root) can use a repository's token.
- Access needs the **Git** feature. Reading needs the workspace Viewer role; any change needs Editor.
- On GitLab, pending reviewers may be missing from **Details**. You can only remove reviewers listed there.
- Review agents are read-only. The summarizer runs on claude, so a signed-in claude CLI is needed for the merged result.
- Review configuration is global and only root can save it.
- A PR diff sent to reviewers is capped at 200 KB.
- Git commands time out after 30 seconds (local) or 180 seconds (remote). If a local write fails, check for a leftover `.git/index.lock`.

## Related

- [Product](#/walkthroughs/product)
- [Agents](#/walkthroughs/agents)
- [Workflows](#/walkthroughs/workflows)
- [Skills Lab](#/walkthroughs/skills-eval)
