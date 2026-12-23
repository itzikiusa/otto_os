---
id: usage
title: Usage
group: Insight
route: usage
summary: Check plan limits, trace tokens to features and sessions, and investigate slow operations or high CPU and memory use.
---

## What it's for

**What’s left** shows how much of each subscription and budget you can still
use, the one closest to running out first. **Token usage** shows activity over
the selected period.
**Estimated cost** applies model rates to the tokens Otto recorded. A plan
can have capacity left even when the estimated cost is high. Your provider’s
bill reflects your subscription and discounts.

## Getting started

1. Open **Usage**. People with permission to view Usage see their own
   sessions and subscription profiles. The root account can also see machine
   logins, other sessions, system load, budgets and diagnostics.
2. If **Set up usage tracking** appears, the root account can choose
   **Install ClickHouse** or supply an existing binary and choose **Use**.
   Plan limits work independently of the usage database.
3. Choose **7d**, **30d**, **90d** or **180d**. The range includes today.
   The root account can switch **Otto sessions only** to **All sessions on
   this Mac** to include unattributed provider activity, including CLI runs
   outside Otto.
4. Check **Updated** in the toolbar. **Refresh** requests a new
   summary and remaining limits. **⋯ → Refresh every minute** controls
   automatic summary updates while the page is visible.

## Everything it can do

**Read plan limits**

Each bar shows the percentage left in that login’s window. Check the reset
time and **Read … ago** next to it. A faded bar with its age in amber is an
older reading. If a reset has passed, wait for a new reading before relying on
the percentage. **No reading yet** means Otto has no usable reading for that
login; select the reason to read all of it.

- **⋯ → Refresh limits only** checks the logins again. Usage and Threads
  share these readings. The selected cost range does not affect plan limits.
- Codex can report allowances directly. Otto can also show a saved reading
  from the login’s recent activity. A model-specific limit may affect only
  some models.
- Claude Code can report limits during a structured session. To request them
  directly, choose **Check with Anthropic…** for that login and confirm.
  Otto uses that login’s Claude CLI. Automatic checks run at most once
  every five minutes while the page is visible. **Check now** requests one.
- Missing a login? Check **Settings → Providers**. Available readings depend
  on the installed CLI, enabled providers and your account permissions.

**Find what changed**

- The bars are stacked by provider, in the colours of the table below. Point
  at a day for its providers and token types. Click a day, or select
  **Peak**, and the table shows only that day. Use the arrows to move one day
  at a time and **Show all … days** to go back.
- Expand **Token breakdown** for the period’s input, output, cache reads and
  cache writes. Turn off **Include cache reads** to leave them out of the
  total, the bars and the table. Select **Est. cost** for API price estimates.
- In **Where it went**, choose **Provider**, **Model**, **Feature** or
  **Session**. Filter models by provider, and open **Models per day** for
  their chart. Session rows show the login when
  known. Select a feature to see its sessions. Search by name or date
  (for example, `2026-12-03`). **Show more history** loads up to 1,000
  sessions ranked by token count. Rows marked **History** have activity
  dates but no conversation to reopen.
- The root account can select **Work item** and group tagged usage by
  origin, repository, branch, pull request, story, workflow, channel or
  code review. Rows without that tag are absent. Copy a row as JSON or
  export the selected breakdown.
- The root account can also see an estimate for the next agent run under
  **Feature** when enough history is available.

**Save a report**

- The export button on the **Where it went** table saves what it shows as CSV.
  The **⋯** menu offers the same, plus daily totals as CSV and the summary as JSON.
- **⋯ → Report…** opens daily, monthly, model and session tables.
  **Download HTML** saves a standalone report. The session list is capped
  at 1,000 rows. Totals include all recorded sessions in the selected scope.
  Check session titles, account labels and workspace names before sharing.

**Investigate performance as root**

For a slow interaction, open **Usage → Diagnostics → Recent performance**.
Choose **Start recording**, repeat the action in the same window, then return
and pause recording. **Frame stalls only** shows frame delays over 50 ms.
Queued time is the wait before input handling. CPU and memory measurements
cover the daemon and may come from a different instant.

The window keeps the latest 200 events in memory. **Clear history** stops
recording and removes those events. They also disappear 15 minutes after
starting, on reload or when switching accounts. Pausing keeps the original
deadline. This option works without enabling the collector below. When
collection is already on, the preview also includes navigation, slow
requests and request queue delays. Clearing the preview leaves the
collector's separate data unchanged.

1. Choose **⋯ → System load…** in Usage or expand **System and Otto daemon CPU
   and memory** in **Diagnostics**. Check the latest sample’s host time,
   machine CPU and memory, the daemon’s own CPU and RAM, and active sessions.
   The system charts cover the last three hours. They need two samples.
2. For traces, open **Diagnostics** and opt in to **Collect application
   telemetry on this Mac**. Enabling collection downloads the collector
   from GitHub. Measurements stay in local ClickHouse. Otto excludes
   prompts, file contents, request bodies and credentials from spans.
3. Under **Application health**, choose the last hour, six hours, day or week.
   Process charts show peaks per interval. A process using several cores
   can exceed 100% CPU.
4. Under **Measured operations**, choose a **Module** such as **threads**.
   Check the p95 filter to see operations whose 95th percentile meets the
   saved slow threshold. Choose **Trace** for the slowest recorded call.
   The detail shows when each span started and how long it took, including
   time spent waiting.
5. **Analyze now** generates suggestions using the saved analysis window
   and minimum call count. Change those under **Retention, analysis and
   profiling**. Optional native profiling samples only the daemon and may
   briefly increase CPU use.

**Set budgets and storage as root**

- Choose **Edit** on a budget or **⋯ → Budgets…**. Add a USD cap per workspace or
  provider, choose the comparison period and select **Save budgets**.
  Incomplete rows and caps of zero are dropped. Warnings start at 80%.
- **Enforce budgets** enables prominent warnings. To stop new work in an
  over-budget scope, also turn on **Block new work**. With both options
  enabled, a budget check can block work if it cannot read the spend.
- **⋯ → Unattended work…** protects a reserve of a subscription window from
  scheduled starts.
- Open **⋯ → Storage and retention…** to set raw history retention
  (1–3,650 days), sample interval (5–3,600 seconds), or ClickHouse binary.
  Daily totals are kept for at least 180 days. Shortening retention takes
  effect as ClickHouse merges data.
- **Keep titles in Usage after deleting sessions** is on by default.
  A title can contain part of the first message. Turn this off to hide
  previously saved titles and stop saving titles on deletion. Usage keeps
  timestamps and counts without retaining the transcript.

## Keyboard shortcuts

Use **⌘K** to refresh Usage, switch periods or open a report. On the daily
chart, move between days with the arrow keys or jump with Home and End. Return
or Space picks a day for the table and Esc brings the whole period back.
Press Return or Space on a focused session link to open it.

## Tips and limits

- Claude Code, Codex, Grok, Antigravity and Muse can supply usage through
  their session records. OpenCode and Pi report usage in structured
  Threads when available. Otto cannot measure their terminal sessions.
- A missing provider row can mean usage was unavailable. Check the selected
  window and session scope before assuming no tokens were used.
- **Est.** on a session flags an unknown model priced at the fallback rate.
  The report includes the date of the rates.
- **Couldn’t refresh** means the displayed data may be old. Check the
  timestamp and select **Retry**.

## Related

- [Insights](#/walkthroughs/insights)
- [Settings](#/walkthroughs/settings)
- [Channels](#/walkthroughs/channels)
- [Agents](#/walkthroughs/agents)
- [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts)
