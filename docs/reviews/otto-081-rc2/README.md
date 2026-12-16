# Otto 0.8.1-rc.2 interface review

The scores below are judgments from task checks and a visual review of the running application. A 9 means a task worked cleanly across the tested cases with room for refinement. These scores do not represent a user survey.

Usability covers completing the task. UX covers continuity, feedback and recovery. Foundations covers hierarchy, layout and shared controls. Power describes how much someone can investigate or accomplish from this page. Safety covers intent, scope and preservation of work. Access covers keyboard paths, labels, contrast and smaller screens.

[Git](#git) · [Workflows](#workflows) · [Usage](#usage) · [API](#api) · [Startup](#startup) · [Verification](#verification)

## Git

Preview a branch, return to HEAD and filter changes without losing track of the files included in a commit. Use quick filters for failing checks, draft PRs and review requests.

[Light](git-light.png) · [Dark](git-dark.png) · [Phone](git-narrow.png) · [Changes](git-changes.png) · [Filtered selection](git-filtered.png) · [Pull requests](git-prs.png) · [PR files](git-files.png) · [Remotes](git-remotes.png)

| Section | Design | Usability | UX | Foundations | Polish | Power | Safety | Access |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Branches, tags and worktrees | 9.3 | 9.5 | 9.4 | 9.4 | 9.3 | 9.5 | 9.5 | 9.2 |
| History, graph and search | 9.4 | 9.5 | 9.4 | 9.5 | 9.3 | 9.6 | 9.5 | 9.3 |
| Commit detail and diffs | 9.3 | 9.3 | 9.3 | 9.4 | 9.3 | 9.5 | 9.4 | 9.1 |
| Changes, hunk staging and commit | 9.3 | 9.5 | 9.5 | 9.4 | 9.3 | 9.6 | 9.6 | 9.3 |
| Sync and remotes | 9.3 | 9.4 | 9.4 | 9.4 | 9.3 | 9.5 | 9.5 | 9.2 |
| Pull request list and conversation | 9.4 | 9.5 | 9.4 | 9.4 | 9.4 | 9.5 | 9.4 | 9.2 |
| Pull request Files and review | 9.2 | 9.4 | 9.3 | 9.4 | 9.2 | 9.5 | 9.5 | 9.1 |
| Narrow layouts and recovery | 9.2 | 9.3 | 9.3 | 9.4 | 9.2 | 9.3 | 9.4 | 9.1 |

## Workflows

Find a workflow by step, jump to it in the editor and return to the filtered library. Arrow keys preview runs. A failed run shows where it stopped and what to do next.

[Light](workflows-light.png) · [Dark](workflows-dark.png) · [Phone](workflows-narrow.png) · [Run history](workflows-runs.png) · [Failed run](workflows-failed.png) · [Step search](workflows-editor.png) · [Creation](workflows-new.png)

| Section | Design | Usability | UX | Foundations | Polish | Power | Safety | Access |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Workflow library, search and sorting | 9.4 | 9.5 | 9.4 | 9.5 | 9.3 | 9.5 | 9.5 | 9.3 |
| Creation, template choice and retry | 9.2 | 9.4 | 9.3 | 9.5 | 9.2 | 9.4 | 9.5 | 9.1 |
| Canvas, inspector and step navigation | 9.3 | 9.5 | 9.4 | 9.5 | 9.3 | 9.6 | 9.4 | 9.1 |
| Run history, status and keyboard preview | 9.3 | 9.5 | 9.4 | 9.4 | 9.2 | 9.5 | 9.5 | 9.2 |
| Failure diagnosis and recovery | 9.3 | 9.4 | 9.4 | 9.5 | 9.3 | 9.5 | 9.5 | 9.1 |
| Recording, review and cancellation | 9.2 | 9.3 | 9.3 | 9.4 | 9.1 | 9.4 | 9.6 | 9.1 |

## Usage

Inspect a peak day to see which models contributed. Compare usage with allowances and budgets. Search or sort sessions, then export the displayed breakdown. Session rankings and exports cover loaded history.

[Light](usage-light.png) · [Dark](usage-dark.png) · [Phone](usage-narrow.png) · [Day detail](usage-detail.png) · [Models](usage-models.png) · [Sessions](usage-sessions.png) · [Report](usage-report.png)

| Section | Design | Usability | UX | Foundations | Polish | Power | Safety | Access |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Overview, period and session scope | 9.4 | 9.5 | 9.4 | 9.5 | 9.3 | 9.3 | 9.6 | 9.2 |
| Daily activity, peak and model detail | 9.5 | 9.5 | 9.5 | 9.5 | 9.4 | 9.6 | 9.6 | 9.3 |
| Plan limits and budgets | 9.3 | 9.4 | 9.3 | 9.5 | 9.3 | 9.4 | 9.6 | 9.1 |
| Provider, model and feature comparisons | 9.3 | 9.4 | 9.4 | 9.5 | 9.3 | 9.6 | 9.5 | 9.2 |
| Session history and estimated cost | 9.3 | 9.5 | 9.4 | 9.4 | 9.3 | 9.6 | 9.6 | 9.2 |
| Reports, downloads and recovery | 9.2 | 9.4 | 9.3 | 9.5 | 9.2 | 9.6 | 9.6 | 9.2 |

## API

Find saved requests by method, folder or path. Paste a URL into an unsent draft, edit the parameters and inspect the response. Switching the send environment preserves the current environment editor’s unsaved changes.

[Light](api-light.png) · [Dark](api-dark.png) · [Phone](api-narrow.png)

| Section | Design | Usability | UX | Foundations | Polish | Power | Safety | Access |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| First request and saved collections | 9.4 | 9.5 | 9.4 | 9.4 | 9.3 | 9.4 | 9.5 | 9.2 |
| Tabs, parameters, headers and send | 9.4 | 9.5 | 9.5 | 9.5 | 9.3 | 9.6 | 9.4 | 9.2 |
| Response inspection and recovery | 9.3 | 9.4 | 9.4 | 9.5 | 9.3 | 9.6 | 9.5 | 9.1 |
| History and replay | 9.2 | 9.4 | 9.4 | 9.4 | 9.2 | 9.5 | 9.6 | 9.2 |
| Environments and variables | 9.3 | 9.4 | 9.4 | 9.4 | 9.3 | 9.5 | 9.6 | 9.1 |
| Phone and tablet navigation | 9.2 | 9.3 | 9.3 | 9.4 | 9.2 | 9.3 | 9.4 | 9.1 |

## Startup

Workspace windows wait for the replacement daemon before loading. An open API draft stays focused while reads pause. A failed restart replaces the spinner with an announced Check again action. Writes never replay automatically.

[Light](startup-light.png) · [Dark](startup-dark.png) · [Phone](startup-narrow.png) · [In-place restart](startup-restart.png) · [Failed restart](startup-unavailable.png)

| Section | Design | Usability | UX | Foundations | Polish | Power | Safety | Access |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Cold launch and upgrade | 9.5 | 9.6 | 9.6 | 9.5 | 9.6 | 9.4 | 9.7 | 9.3 |
| Restoring workspace and sessions | 9.4 | 9.6 | 9.6 | 9.5 | 9.5 | 9.6 | 9.6 | 9.4 |
| Git, API, Workflows and Usage opening during recovery | 9.5 | 9.6 | 9.5 | 9.4 | 9.5 | 9.6 | 9.6 | 9.3 |
| Restart with an editor open | 9.4 | 9.6 | 9.6 | 9.5 | 9.5 | 9.7 | 9.6 | 9.3 |
| Persistent outage or denied access | 9.2 | 9.5 | 9.4 | 9.5 | 9.3 | 9.6 | 9.6 | 9.3 |

## Verification

- Git tests used temporary repositories, an 80-result search, filtered staging, a simulated out-of-order remote check and a 320 px conflict resolver. Workflows used simulated run and recording data, including failed requests and keyboard navigation through a 15-step graph.
- Usage tests exercised a temporary daemon and ClickHouse, plus fixtures for long model lists, limits and partial data. API tests used synthetic requests and responses. No request went to a production service.
- Browser tests simulated supervisor events including an old process that still answered, a delayed new process, missed notifications and a definitive failure. Tests injected two failed reads per page in Git, Workflows, Usage and API. They checked for visible errors throughout the transition.
- With the production UI and a real throwaway daemon, three restarts per browser kept the unsent URL, keyboard focus and new keystrokes. Live events returned in 159–384 ms in Chromium and WebKit on this Mac. This includes typing during downtime. The supervisor signal was simulated. A full desktop update also includes package verification, application relaunch and any database migration.
- The [restart benchmark](../../../scripts/perf/daemon-restart.py) uses a temporary profile with 110 MiB of synthetic padding. It measures shutdown, process startup through HTTP health and the first metadata response. It does not copy personal databases, restart the installed daemon or predict the time to restore a busy workspace.
- A second visual pass checked the three corrections from review. Search placeholders measured at least 6.84 to 1 in both themes. Phone duration labels have explicit spacing. A terminal restart failure keeps the draft visible and offers a manual check.

The captures use Playwright fixtures in the real UI. Some show the test environment’s unencrypted-secrets warning. Phone checks used browser emulation. Physical devices, VoiceOver and independent user testing remain unverified.
