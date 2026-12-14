# Existing profiles and optional behavior

This BASE4 review covers the working copy against v0.7.25 on 14 December 2026.
It distinguishes a visible change to a page from a new persistent setting or
an action involving another system. The [backlog](../reports/2026-12-14-otto-product-and-security-backlog.md#task-base4)
describes requested capabilities. It does not establish consent for every
storage policy or default.

## Behavior that deserves review

| Area | What happens now | Existing route and limits |
| --- | --- | --- |
| Home Recent | Home already showed recent designs. B10 asks to retain design entries, extend recent work and support clearing it. Opening eligible IDE files, saved queries, connections, PRs and tasks can now record navigation metadata automatically. The history contains up to 50 deduplicated visits per account and workspace on this device. Labels, paths, target IDs and positions can be meaningful even without request or file contents. | Manage recent history removes selected history or clears this workspace or all workspaces for this account on this device. Original artifacts stay intact. Later visits can reappear. **There is no pause switch.** B10 did not specify whether recording should start automatically. |
| Existing actions with receipts | Jira comments, workflow starts, Jenkins builds and PR decisions can create local IndexedDB receipts. The journal keeps unresolved entries and up to 50 settled entries per key. Unavailable durable storage can prompt for a temporary receipt. | The existing action remains explicit. A receipt can be checked when the result is uncertain. It cannot undo an external action. Automatic receipt retention accompanies the action and has no global off switch. |
| Saved reports | New summaries, evidence labels and review controls appear on existing records. On plain entry the header receives idle focus. Compact single-location views put supporting guidance below the available actions. | Existing report navigation and the agent draft remain. A focused control, hidden header, deep link or pending return bookmark prevents initial focus transfer. See [daily measurements](daily-journeys-2026-12-14.md). |
| First use | Connections and Database explain workspace setup. Connections no longer offers a toolbar action that needs a missing workspace. API offers setup on a workspace conflict. | New connection remains available to administrators from an empty workspace, then from the toolbar. No automatic setup or request occurs. |
| Database and IDE | Double-clicking a schema now chooses the existing query scope. Picker navigation supports unverified folders, explicit scanning and project language detection. | Single-click expansion and the scope menu remain. Select the prior database or schema to switch back. Choosing a folder never authorizes a query or scheduled scan. |
| Lists and selectors | Duplicate names show distinguishing details. Deleted selections can require reselection. The optional selection inspector is available in supported modules. | Existing list, context, keyboard and side panel routes remain. Closing the inspector does not alter the selected record. |

## Activation, storage and return path

The following names identify the setting or storage family. Scope suffixes
separate users, workspaces, projects or tasks where specified.

| Feature | Starts or changes when | What persists and how to return |
| --- | --- | --- |
| Density and layout | Select Compact or Comfortable, or choose a task layout and press Apply layout. Preview alone leaves the layout alone. | Default restores original row spacing. List density uses `otto.density.inbox`. Existing per-module densities stay separate. Task layout selection uses window storage `otto_task_layout`. Task-specific panel tabs, folders, widths, rail and look have separate suffixed keys. Select My layout and Apply layout or use Undo. No automatic task is selected. |
| Workspace tasks | Save or change a task or its links. | `otto.tasks.v1` stores navigation references per account and workspace. Remove a link or task without deleting its source. Selecting a saved query opens it without running it. |
| Session presets | Save or replace a named preset and choose when to apply it. | `otto.launch.presets.v1` separates user, workspace and terminal or chat mode. Remove a preset from its editor. Existing session preferences retain their own key. |
| Home preferences and attention | Open briefing, choose quiet hours, dismiss or snooze. | `otto.briefing.v1` stores user and workspace choices and last-opened time. Quiet hours start off. `otto.snoozed.v1` stores per-user deferred attention. Restore the item or wait until the chosen time. Snoozing leaves the decision pending. |
| Saved report controls | Choose hidden severities or save a review rule. Record a decision, assign a task or set a reminder explicitly. | `otto.security.hiddenSeverities` and `otto.security.reviewRules.v1` are per project on the device. Restore levels or remove the rule. These settings adjust the view. Review events, outcomes and assignments are separate daemon records. Clearing an assignment does not erase prior decisions. |
| Skills Lab | Choose to retain an unsaved draft in this tab. | `otto.skillTabDrafts.v1` uses tab storage. Discard the draft or close the tab. Signing out clears retained drafts. Restoration does not save a skill. |
| Product and workflows | Correct a story link, save an investigation or start recording. | `otto.storyLinks.v1` stores user and story corrections. `otto.investigations.v1` and `otto.workflowRecording.v1` separate accounts and workspaces. Restore a correction or discard a draft. Recording and a workflow run are separate actions. |
| Remote computers | Choose a saved computer in Sessions or Threads. Remembering a profile requires explicit selection. | Existing private choices stay private. Saved computer metadata is scoped by daemon and account. Return with Local. A private opening leaves a remembered profile intact. Forget the profile separately on that Mac. |
| Scheduled shell jobs | Enable keeping background jobs in the shell task form. | `keep_background_jobs` defaults to false, including older rows. Turn it off for subsequent runs. The foreground result does not establish that a detached job succeeded. |
| Drafts, handoffs and restores | Choose an agent, ticket or PR draft, or inspect an edit and choose a restore. | Previewing is separate from sending, publishing or writing a file. Cancel before applying. A published action or completed restore needs its own recovery path. Turning off a view does not reverse it. |

## Keyboard review

- The global keyboard map gained a conditional handoff for Find when a
  searchable side list already has focus. The list handles the same chord.
  Page Find, editor overrides and terminal handling retain their own paths.
- Settings search and list navigation handle arrows and Escape locally.
  Density radio buttons and workspace previews leave modified and composing
  keys alone. The project path field uses Enter to load the entered folder.
- Skills Lab skips Save during composition. Threads suppresses its local F2
  handler while viewing a remote computer. Local navigation remains available
  when the user returns. No global chord was added for report drafting.

## What was checked

The paired profile check loaded the tag, then the candidate in the same
browser context with 15 synthetic values, an existing Horizon layout and
module-specific density choices. Chromium and WebKit preserved those values
through startup, applying Plan, restoring the original layout, choosing both
density variants, resetting to Default and reloading. Command-K opened the
command bar and Escape closed it in both builds. The test intercepted every
request and used only local production assets in mock mode. It made no
external or API calls.

The focused unit set passed 64 checks across keyboard handling, presets,
history, task links, layout, density, tab drafts and workflow recording.
The [visual inventory](visual-inventory-2026-12-14.md) compares 252 route
pairs. These are sampled checks. They do not establish parity for every
native shortcut, original profile, provider, data migration or live action.

### Fresh setup and return to the original layout

A follow-up check in Chromium and WebKit loaded the local v0.7.25 assets
and then the candidate at the same browser origin. All 22 synthetic values
survived the change, including the selected IDE project, two open files, a
draft, two session tabs and the IDE keymap. In each build, Command-K found
both simulated sessions by name and Escape closed the bar. Starting with
empty preferences selected Atlas. After applying Plan and switching back
to My layout, a fresh profile returned to Atlas and an existing Horizon
profile returned to Horizon. Both kept Default density after resetting it
and reloading.

The automated case in `ui/e2e/desktop-appearance-continuity.spec.ts`
checks the editor against a disposable local daemon. It edits a file with
auto-save off, applies Plan and Compact, returns to My layout and Default,
and reloads. It verifies the project, selected file, unsaved text, neighboring
pinned tab and keymap. Both files on disk remain unchanged. Session lookup
uses local fixtures and does not verify a live agent process across upgrades.
The new Recent metadata and receipt retention need explicit review before
claiming that persistence is unchanged.
