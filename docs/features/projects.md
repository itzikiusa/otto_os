# Workspaces as shared projects

A workspace is Otto's shared project boundary. Every session already belongs to
its workspace, so no additional project selection or membership is needed.

Right-click a workspace and choose **Workspace context**, or open Settings →
Workspace context. The editor shows the selected workspace and its folder.
Save its goal, shared instructions, curated memory, decisions, document/Vault
references and artifact links alongside the existing skill and soul choices.
References are supplied as text; listing a path does not read its contents.

Saved context applies across agent providers when a session starts or restarts,
including review sessions. Running conversations retain the context with which
they were launched. Shell and connection sessions remain workspace members but
do not receive agent instructions. Preview and Materialize now use the same
workspace context as agent launch. Materializing files does not send a new turn
to an already running conversation.

Workspace Viewers can read and preview; Admins can edit. Editor/Admin roles may
materialize saved context. Saves use a context version: a stale save returns a
conflict while preserving the draft, and **Reload saved context** explicitly
replaces it with the current saved version. Switching workspaces ignores late
load/save responses from the previous workspace.

The standalone Projects navigation and New Session project picker have been
removed. Old Projects bookmarks lead to the existing workspace context editor.
Swarm projects remain execution/task groupings inside a workspace. Existing
Swarm/common-project records and explicit session memberships are preserved;
their content is not automatically copied into workspace-wide instructions.
Existing scoped project context continues as an additional session-specific
section. Compatibility project endpoints remain available for existing clients.

Context uses the existing workspace settings record, with additive JSON fields
and no new database migration. Ordinary settings edits preserve context;
machine-generated review rules update their own field without overwriting user
knowledge. Default provider homes stay stable, and named subscription accounts
retain their isolated homes.

See [Workspace context contracts](../contracts/api.md) for request schemas,
field limits and optimistic concurrency behavior.

## Workspace tasks

In the main window, open an item, press `⌘K` and choose **Workspace tasks…**.
Create or select a task and choose **Add to task**. Repeat on another page to
link the items. Search by task name or a linked Jira key to reopen one of its
destinations. Tasks are optional personal bookmarks. Creating one has no effect
on shared workspace context, session membership or agent instructions.

| Destination | What Otto uses when you return |
| --- | --- |
| Agent session or thread | Existing session ID and surface. Related agent tabs can reopen in the background without restarting sessions. |
| Local IDE file | Project ID when available, root, path, line and column. Back, Forward and reload resolve a local link ID. Other files in that project can reopen in the background. |
| Git view | Registered repository ID and path, including a separately registered worktree. Branch history, PR number, PR list or review opens in that repository. Opening a link leaves the checked-out branch alone. |
| Product story | Workspace story ID. A linked Jira key helps find other items in the task. |
| Saved API request | Request ID. Sending remains explicit. |
| Jenkins build | Controller ID, job path and build number. Opening a build does not start another run. |
| Saved database query | Query ID, selected connection ID and environment. Select the original database connection in this window first. Existing editor changes are preserved and execution remains explicit. |

Each account and workspace has a separate local list on this device. A task
contains names, labels and the references above. It excludes document text,
query statements, request bodies, credentials and results. It does not back up
drafts. Remote and shared IDE targets are excluded.

**Rename…** changes the task name. **Update link** refreshes a saved label
or position. Names alone never select a destination. If a repository moves,
remove the old link with **Unlink** and add the new location. If an item
disappears or access changes, other links stay available. Use **Reload** if
another window edited the task. **Remove…** removes the local task and its
links without deleting the underlying items.
