# Insights — scheduled, multi-provider "catch-up" usage reports

Insights turn your recent Otto activity into **action-first**, self-contained
HTML reports — generated on a cadence (daily / weekly / monthly), or on demand,
and cached on disk. Each run spawns a real, headless agent session that executes
the bundled `insights` skill for one **closed** period (the previous day, ISO
week, or calendar month), classifies and compares the activity, and writes a
report HTML + a markdown summary + a metrics JSON. Reports are listed and opened
inside the app; a finished scheduled run also fires an `insight_ready` WebSocket
event that can be relayed to Slack / Telegram.

> Insights are **global** (not per-workspace) and **opt-in** — all three cadences
> default OFF. Runs are **catch-up**: a scheduled report missed while the app was
> closed is generated the next time the app is open, so a scheduled period is
> never silently skipped.

---

## 1. Overview

The daemon (`ottod`) owns an hourly-gated background **supervisor**. For each
*enabled* cadence whose currently-due period has **no report yet**, it spawns a
disposable agent session that runs the `insights` skill end-to-end. The session
writes its three artifacts to `<data_dir>/insights/<kind>/`; idempotency is keyed
off those files (the scheduler never re-runs a period that is already covered).
The UI lists what's on disk, opens a report's HTML in an in-app iframe, and lets
you trigger an ad-hoc run for any period/offset.

This is Otto's **product** insights (reports about your Otto/agent activity). It
is distinct from Claude Code's own `/insights` and `weekly-insights` commands,
even though the on-disk HTML uses the same report style (see §7).

### Where it lives

| Concern | Location |
|---|---|
| Insights view (Reports + Health tabs) | `ui/src/modules/insights/InsightsPage.svelte` |
| Health sub-tab (Capability & Health Registry) | `ui/src/modules/insights/CapabilitiesPage.svelte` (`#/insights/health`) |
| Scheduler enable/disable (Settings → Insights) | `ui/src/modules/settings/InsightsSettings.svelte` |
| UI API client | `ui/src/lib/api/insights.ts` |
| TypeScript DTOs | `ui/src/lib/api/types.ts` (`InsightsConfig`, `InsightReport`, `InsightKind`, `RunInsightsReq`, `RunInsightsResp`) |
| Backend (scheduler + generator + HTTP API) | `crates/otto-insights/src/lib.rs` (host glue: `InsightsCtx` impl in `crates/otto-server/src/modules/ctx_impls.rs`) |
| Scheduler start-up wiring | `crates/otto-server/src/boot/tasks.rs` (`start_insights_scheduler`) |
| Route mount | `crates/otto-server/src/modules.rs` (`module_routers` merges `otto_insights::routes()`) |
| RBAC policy | `crates/otto-server/src/policy.rs` (the `Insights` feature) |
| WS event source | `crates/otto-insights/src/lib.rs` → `Event::InsightReady` |
| Channel notifier | `crates/otto-channels/src/improve_notify.rs` (`channels.notify_insight_ready`) |
| Contract (authoritative) | `docs/contracts/api.md` (§ Insights) · `docs/contracts/ws.md` (`insight_ready`) |
| On-disk artifacts | `<data_dir>/insights/` (see §5) |
| Operator skill | `otto-insights` (drives the API over HTTP) |

Navigation: the **Insights** entry (gauge icon) appears in the left rail, the
navigator, and the mobile bottom nav whenever you hold at least **View** on the
`insights` feature; there is also a command-palette action *"Go to Insights"*.

---

## 2. What's in a report

A report is **action-first**: it leads with what to do, not with raw numbers.
The `insights` skill collects recent activity, classifies facet-less sessions,
compares the period against the prior comparable period, and renders a single,
self-contained HTML page (inline CSS, no external assets). The report opens with
an **"At a Glance"** block — *What's working · What's hindering · Quick wins ·
Ambitious workflows* — followed by stats and charts that explain the period:

- **Headline stats** — messages, lines added/removed, files touched, active
  days, messages/day.
- **What you work on** — project-area cards inferred from session summaries.
- **What you wanted / top tools used** — goal categories and tool counts.
- **Languages · session types · response-time distribution** (median/average).
- **Multi-Clauding** — concurrent-session overlap, when present.
- **Time of day · tool errors**, plus **"Impressive things you did"** (big-win
  cards) and **"Where things go wrong"** (friction cards with examples).
- **What helped most · outcomes · primary friction types · inferred
  satisfaction**, and a light "fun ending" closer.

Each generated period produces a **triple** of artifacts (HTML report + markdown
summary + metrics JSON) plus a rolling `index.json` ledger (§5). The UI parses
the markdown summary into a headline, KPI tiles and an Action Plan checklist and
renders the rest, so you can act on a report without opening the HTML (§6).

---

## 3. Scheduling (cadence, enable/disable, Settings)

### Cadences

There are exactly three cadences. The wire / skill token is `day | week | month`;
the on-disk subdirectory and file prefixes use `daily | weekly | monthly`.

| Cadence | Wire token | On-disk word | Period it covers (`offset 1`) |
|---|---|---|---|
| Daily | `day` | `daily` | the **previous calendar day** (yesterday) |
| Weekly | `week` | `weekly` | the **previous ISO week** (Monday … Sunday) |
| Monthly | `month` | `monthly` | the **previous calendar month** (1st … last day) |

All dates are computed on the **daemon host's local calendar** — the same day
the collector builds its windows from (local midnight to 23:59:59), and the same
one a manual Run uses, so a scheduled and a manual report for one period share a
key. (Before 0.2.2 the scheduler used the UTC date: west of UTC its 00:00 UTC
check fired the previous local evening and asked for a "yesterday" that was not
over yet.) The due period is always the most recent
**complete** period — i.e. `--offset 1`. Examples (from the unit tests): on
Thu 2026-06-18, the due daily period is 2026-06-17; the due weekly period is
Mon 2026-06-08 … Sun 2026-06-14; the due monthly period is 2026-05-01 …
2026-05-31. January rolls a month report back to the previous December.

Settings shows the next eligible report in your device's time zone. The date
range stays on the host calendar, including when you connect from another
time zone. A report becomes eligible at the start of a new day, Monday or
month on the host. Its actual start depends on the next scheduler check and
whether another report is running.

### The supervisor (how scheduling actually fires)

- The scheduler is started once at daemon boot (`InsightsScheduler::start()`).
- It checks **immediately on startup**, then hourly while idle. With work
  pending it checks every five minutes and wakes when a run finishes.
- On each due-check, if **no** scheduled run is in flight: take the first
  *enabled* cadence (daily → weekly → monthly) whose currently-due period is
  **not** already done (§5 idempotency) and may still be retried, and **spawn
  one run** at `offset 1`.
- **One scheduled run at a time overall.** A run holds the slot until its
  session is archived (report landed, session exited or idle, or the 2 h cap).
  When daily, weekly and monthly are all due — the boot catch-up, or a Monday
  that is the 1st — they run one after another on later hourly checks instead
  of three agents at once. A check that finds the slot busy uses up no retry.
- **Bounded catch-up.** Only the *most recent* missed period per cadence is
  generated — Otto does not backfill a long gap of older periods automatically.
  Use a manual run with a larger `offset` to reach further back (§5).
- **Bounded retries.** A period whose run never completes (the agent failed,
  the provider isn't signed in) is re-tried by the scheduler at most 3 times —
  the count lives in the period's completion manifest, so it survives restarts.
  **Stop** on a running report means "don't auto-retry this period"; a manual
  Run of the period starts over.

### Enable / disable in Settings → Insights

Open **Settings → Insights** (`#/settings/insights`). Each cadence is an
independent toggle. All three are **off by default**. Toggling a row issues a
`PUT /insights/config` immediately (optimistic, reverting on failure) and the UI
confirms "Saved". The config persists to
`<data_dir>/insights/config.json` as a flat object:

```json
{ "daily": false, "weekly": true, "monthly": false }
```

**Due on reopen** lists eligible reports for the latest closed periods.
Running and paused reports appear separately. Completed and no-activity
periods stay out of that list. Viewing it never requests a run. Older
daemons without a preview show **Schedule unconfirmed**. **View report
history** remains available even if the schedule cannot load.

---

## 4. Multi-provider generation

Insights are **multi-provider** in two senses:

1. **What they report on.** The activity they summarize spans *all* providers /
   agent CLIs you run in Otto (Claude Code, Codex, …) — insights are global and
   not tied to one provider's sessions.
2. **How they are generated.** Each run is a real headless agent session created
   on the **global default provider** (`default_provider` setting, resolved via
   `otto_core::provider::resolve_provider`). The run executes in a **neutral
   cwd** (`<data_dir>/insights`, created on the first run and permitted by the
   agent sandbox), and is auto-trusted for that path. Otto's data root remains
   protected and is never used as the agent's working directory. The session title is
   `Insights: <kind>` with `meta.source = "insights"`. It runs headlessly — Otto
   injects the run prompt once the session TUI is ready, then lets it complete on
   its own; the disposable session is archived after the run window so it does
   not linger in the Agents list.

---

## 5. Manual run + caching

### Run on demand

From the **Insights** view header (Reports tab), a period picker (`Yesterday`,
`2 days ago`, `Last week`, `2 weeks ago`, `Last month`, `2 months ago` — a
`period` + `offset`) and the *Run now* primary issue `POST /insights/run`. With
no reports yet, the empty page offers *Run yesterday's report* instead. Over the
API:

```bash
otto POST /insights/run '{"period":"week","offset":1}'
# → { "started": true, "run_id": "<session_id>" }
```

- `period` is `day | week | month` (also accepts the `daily|weekly|monthly`
  spellings); anything else is a `400 Invalid`.
- `offset` defaults to **1** (the most-recent *complete* period) and is clamped
  to `>= 0`. `offset 0` = the *current, in-progress* period; `offset 2` = the one
  before the previous, etc. This mirrors the skill's `--offset`.
- On success the response is `{ started: true, run_id }` where `run_id` is the
  spawned session id — you can watch it with the `otto-sessions` skill
  (`GET /sessions/{run_id}`, or attach to its terminal).
- If a run cannot start, the response is `{ started: false, reason }`. The two
  reasons are: the **`insights` skill is not installed** in the Library (it is a
  manual-install skill), or **no non-archived workspace exists** to host the run
  (a session row needs a valid workspace + creator). The UI surfaces this as an
  *"Insights skill not available"* card linking to **Skills Lab → Skills**.

After a successful start, the UI **polls** `GET /insights/reports` every 3 s (up
to 20 attempts ≈ 1 minute) and toasts "Insights report ready" when a new report
appears. A scheduled run instead fires the `insight_ready` WS event (§8) when its
period lands.

An open Insights page follows everything else by itself: a run started by the
schedule or in another window shows as running, and its report joins the list
when it is published. It never changes the report you are reading or your
filter. The page and **Settings → Insights** also follow the schedule when it is
changed elsewhere; a provider or model edit that is still being saved is left
alone. One that couldn’t be saved stays for **Retry**, which keeps the schedule
as it is saved now; if another report agent was saved meanwhile, a line under
the error says so.

### Caching & idempotency

There is no separate cache layer — **the on-disk artifacts are the cache.** A
period is treated as **done** (and therefore skipped) when *any* of its expected
artifacts is present:

- the rolling `index.json` `series` array has a row whose `period_key` matches
  `<word>:<startYMD>_<endYMD>` (e.g. `weekly:20260610_20260616`), **or**
- the period's `report-*.html` exists, **or**
- the period's `metrics-*.json` exists.

This makes de-dup maximally permissive so the scheduler never re-generates a
period the skill already covered. The run prompt itself also tells the skill to
stop early if it finds the period already generated.

On-disk layout under `<data_dir>/insights/` (where `<data_dir>` is the parent of
the context-library root, `<data_dir>/library`):

```text
<data_dir>/insights/
  config.json                                  ← scheduler opt-in (this module)
  schedule-state.json                          ← last failed scheduled run per cadence (served as `schedule_status`)
  index.json                                   ← rolling series + action ledger
  <kind>/                                       (daily | weekly | monthly)
    metrics-<kind>-<start>_<end>.json
    summary-<kind>-<start>_<end>.md
    report-<kind>-<start>_<end>.html
```

`<start>`/`<end>` are `YYYYMMDD`. To regenerate a period, you would remove its
artifacts (and its `index.json` row) so the de-dup no longer marks it done — Otto
itself never deletes report files.

---

## 6. Viewing reports (list & open the HTML)

**Insights → Reports** is a list/detail page. It opens on the last report you
viewed (else the newest) — never on an empty pane.

**Left: the report timeline**, newest first (by period end, then start), with
period chips (`All / Daily / Weekly / Monthly / Ad-hoc`, only the kinds that
exist, each with a count). Each row shows the cadence, the period, when it was
generated, the summary's **one-line headline**, up to three KPI deltas vs the
previous report of the same cadence (sessions, tool errors, achievement — green
when better, amber when worse), and the Action Plan's status mix ("2 regressed ·
1 improved · 1 new").

**Right: the report, rendered**, with a **Preview / Markdown / HTML** switch:

- **Preview** — *key findings* parsed from the summary markdown, then the rest
  of the summary rendered (GFM, through the allowlist sanitizer):
  - **KPI tiles** — sessions, turns, tool errors, spend, achievement %, each
    with its delta and a sparkline over the last 12 reports of that cadence.
    Values come from the summary prose first (it's what the agent reported —
    the collector under-counts errors) and fall back to the `index.json`
    `series` row.
  - **Action plan** — the `## Action Plan` items as a checklist: title, the
    targeted metric with `current → target`, `Effort S/M/L`, status chips
    (Regressed = warning, Improved/Closed = success, New = info, Carried over =
    neutral) and the `act-YYYYMMDD-NN` ids. **Ledger** expands each id's
    `index.json` `action_ledger` entry (opened, latest, target, status).
  - Parsing is best-effort (`ui/src/modules/insights/insightsParse.ts`, unit
    tested): when a summary doesn't have the expected shape, the key-findings
    block is simply omitted and the markdown shows as-is.
- **Markdown** — the summary source, verbatim.
- **HTML** — the full agent-written report in a **sandboxed iframe**
  (`srcdoc`, `allow-scripts` but never `allow-same-origin`, so its charts run
  while the app's storage and token stay out of reach). Disabled, with a
  reason, for a period whose HTML isn't written yet.

Tools: **Export .md** (the summary), **Download HTML report**, and **Open in new
window** — a native pop-out window of `#/insights/r/<kind>/<start>/<end>` in the
desktop app, or (in a browser) a new tab whose only content is the report in the
same sandboxed iframe. The same route deep-links to one report in the main
window.

The UI reads the full `summary-*.md` and `index.json` through the same
path-gated `GET /insights/report?path=` endpoint (siblings of `html_path` inside
the insights dir); the list payload's 80-line `summary` is the fallback.

### Days-back filtering (the `weekly-insights` skill)

Outside the scheduled-report machinery, Otto also bundles a user-invocable
`weekly-insights` skill (`/weekly-insights <days_back>`) that renders a report
for the **last N days** in the same `/insights` style — e.g. `/weekly-insights 7`
for the last week. This is a free-form, days-back report you generate from the
agent prompt; it is **not** stored under `<data_dir>/insights/` and does not feed
the scheduler. Use the scheduled cadences for calendar-aligned, deduped,
catch-up reports; use `weekly-insights` for an ad-hoc rolling window.

---

## 7. Multi-provider report style

The rendered HTML follows the built-in `/insights` template (Inter font, a
golden "At a Glance" box, a TOC nav bar, stat rows, and a sequence of chart rows
covering goals, tools, languages, session types, response times, time-of-day,
errors, friction, outcomes, and satisfaction). It is intentionally identical in
look to Claude Code's own insights so the two read the same — but Otto's report
is generated by the daemon's scheduler/run path and stored on disk, whereas
`/insights` and `weekly-insights` are agent-prompt commands.

---

## 8. API & contract reference

`docs/contracts/api.md` and `docs/contracts/ws.md` are **authoritative**; the
TypeScript DTOs in `ui/src/lib/api/types.ts` mirror them.

### REST (mounted under `/api/v1`)

| Method & path | Effective auth (RBAC) | Request | Response |
|---|---|---|---|
| `GET /insights/config` | `Insights` · **View** + handler **root** | — | Config with `schedule_status` and `schedule_preview` |
| `PUT /insights/config` | `Insights` · **Admin** + handler **root** | `InsightsConfig` | Persisted config with refreshed status and preview |
| `GET /insights/reports` | `Insights` · **View** | — | `ReportView[]` (newest first) |
| `GET /insights/report` | `Insights` · **View** | query `?path=<absolute html_path>` (or its `summary-*.md` / `metrics-*.json` sibling, or `index.json`) | the artifact's text |
| `POST /insights/run` | `Insights` · **Edit** + handler **root** | `{ period, offset? }` | `{ started, run_id?, reason? }` |

DTOs:

```ts
interface InsightsConfig { daily: boolean; weekly: boolean; monthly: boolean }

type InsightKind = 'daily' | 'weekly' | 'monthly' | 'adhoc';
interface InsightReport {
  kind: InsightKind; period_start: string; period_end: string;
  html_path: string; summary: string; created_at: string;
}

type InsightRunPeriod = 'day' | 'week' | 'month';
interface RunInsightsReq  { period: InsightRunPeriod; offset?: number }
interface RunInsightsResp { started: boolean; run_id?: string | null; reason?: string | null }
```

> **Contract note.** `docs/contracts/api.md` labels every Insights endpoint
> `root`. In the running code the **RBAC policy layer** maps them to the
> `Insights` feature at View/Edit/Admin tiers (reads = View, run = Edit, config =
> Admin), and the `PUT /insights/config` and `POST /insights/run` **handlers also
> hard-require root** as a belt-and-suspenders. A global **root** user satisfies
> both gates everywhere; a non-root user granted `Insights` can *read* reports
> and config (View), but **config + run remain root-only** because of the
> in-handler `require_root` check. See §10.

### WebSocket — `insight_ready`

Emitted by `crates/otto-insights/src/lib.rs` after a **scheduled** run
completes (conditioned on the period's report actually landing,
`period_done() == true`). Scope is **Everyone** — all connected clients receive
it.

```json
{
  "type": "insight_ready",
  "period": "daily 2026-06-20",
  "session_id": "<session_id | null>"
}
```

- `period` — a human-readable label = `<word> <YYYY-MM-DD>` (cadence word + the
  run's start date), e.g. `weekly 2026-06-08`.
- `session_id` — the originating session id, or `null` for a background run with
  no session id.
- TypeScript: `{ type: 'insight_ready'; period: string; session_id?: Id | null }`.

When the `channels.notify_insight_ready` setting is **on** (default off), this
event is relayed to enabled Slack / Telegram integrations as
`Insights report ready: <period>` via `otto-channels/improve_notify.rs`. Because
insights are global, the notification has **no workspace scope** and is delivered
to all enabled integrations.

### WebSocket — `resource_changed`

Open pages refresh on two id-less cues, sent to every client: `insight_report`
(any run, manual or scheduled, started or ended, or was cancelled) and
`insights_config` (the schedule or the report agent was saved). They carry no
period and are never relayed to Slack / Telegram.

---

## 9. Capabilities & limitations

**Capabilities**

- Three calendar-aligned cadences (daily / weekly / monthly), each independently
  opt-in.
- Catch-up generation: a period missed while the app was closed is produced on
  the next run after start-up — nothing is silently dropped.
- On-demand runs for any `period` + `offset` (reach back beyond the previous
  period).
- Self-contained HTML reports, listed newest-first, openable in-app, in a new
  tab, or downloadable.
- Token totals match the Usage page's corrected counting: for Claude sessions
  without `session-meta`, the collector (skill v4) sums each API response
  (`message.id:requestId`) ONCE with its **final** usage — the per-bucket max
  over its streamed lines, not the first line's partial `output_tokens` — the
  same rule as the usage tailer ([usage-and-cost.md §3.4](./usage-and-cost.md)).
- Every window metric is measured from the period itself (skill v5): failed
  tool results per tool, response time (end of an agent turn to your next real
  message, 2 s – 1 h), and Bash `git commit` / `git push` invocations matched
  as whole commands. What no session in the period could measure — e.g. lines
  added/removed and files touched, which only Claude's whole-session metadata
  holds, or commits and tool errors for Codex — is `null` in the metrics and
  shown as **not available**, never as 0 (`unavailable_window_metrics`;
  `partial_window_metrics` counts the sessions behind a partial figure).
- A plain-text summary per report (no HTML needed to skim).
- Cross-client push via the `insight_ready` WS event and optional Slack/Telegram
  relay.

**Limitations**

- **Requires the `insights` skill** to be installed in the Library (manual
  install). Without it, both scheduled and manual runs are skipped/return
  `started:false`.
- **Requires a non-archived workspace** to host the headless run (session FK).
- **Bounded catch-up**: the scheduler backfills only the *single most recent*
  missed period per cadence; older gaps need manual runs.
- **Host-local periods** (the daemon machine's timezone, not the browser's);
  there is no per-cadence custom clock time — the hourly gate
  decides when within the day a due period actually runs.
- The `adhoc` kind exists in the UI filter but the generator currently writes
  only `daily`/`weekly`/`monthly` artifacts.
- Otto never deletes report files; regeneration means removing artifacts +
  the `index.json` row yourself.

---

## 10. Security & permissions

- **RBAC feature: `Insights`.** Reads (`/insights/config`, `/insights/reports`,
  `/insights/report`) require **View**; running (`/insights/run`) requires
  **Edit**; configuring the scheduler (`PUT /insights/config`) requires
  **Admin** (`crates/otto-server/src/policy.rs`).
- **Handler-level root.** `PUT /insights/config` and `POST /insights/run` *also*
  call `require_root` in the handler — so changing the schedule and triggering
  runs are **root-only** today, regardless of feature grants. A global root user
  bypasses all feature checks. Reads are governed by the `Insights` View grant.
- **Report serving is path-gated.** `GET /insights/report?path=` canonicalizes
  the requested path and rejects (`403 Forbidden`) anything that does not resolve
  **inside** the insights directory, and anything there but `index.json` and a
  period's `report-*.html` / `summary-*.md` / `metrics-*.json` (never
  `config.json`, `.mcp.json`, collectors or index backups) — an authed caller can
  never read arbitrary files off disk through this endpoint. A missing/unreadable
  file returns `404 Not Found`.
- **Auth token.** The webview loads the report HTML with the bearer token
  (`authedBlobUrl`); the daemon listens on **loopback only** by default.
- **No secrets in reports.** Reports are activity summaries written to the data
  dir; they contain no tokens/passwords (secrets live in the macOS Keychain, not
  in Otto state or reports).

---

## 11. Troubleshooting

| Symptom | Cause / fix |
|---|---|
| *Run now* returns `started:false` with "the 'insights' skill is not installed, or no workspace is available to host the run" | One of two causes, reported together. (1) The `insights` skill isn't installed: install it from **Skills Lab → Skills** (Bundled filter) — the scheduler and runs depend on it. (2) Every workspace is archived: the headless run needs a non-archived workspace + member to attribute the session to — create or unarchive one. |
| `403` on `PUT /insights/config` or `POST /insights/run` | Needs a **root** token (handler `require_root`). Mint one per the `otto-api` skill. |
| `403` on `GET /insights/report?path=` | The path resolved outside the insights directory — only paths under `<data_dir>/insights/` are served. Use the exact `html_path` from `GET /insights/reports`. |
| Report card shows but won't open / `404` | `html_path` is `null` or the file isn't written yet (a run still in progress). Re-list after a moment. |
| Scheduled report never appears | Cadence is off (check **Settings → Insights**); the period isn't closed yet (only `offset 1`, i.e. *completed*, periods run); the app wasn't open after the period closed (catch-up runs on next start-up); or the `insights` skill is missing. |
| Older periods never backfilled | Catch-up is bounded to the most recent missed period per cadence. Run them manually with a larger `offset`. |
| No Slack/Telegram on `insight_ready` | `channels.notify_insight_ready` is off by default — enable it, and ensure an integration is connected. |
| Manual run "Running…" spins past ~1 minute | The UI polls 20× at 3 s. The run may still be working (its window is up to 15 minutes); the report will appear on the next list refresh and a scheduled run will fire `insight_ready`. |

For deeper inspection, watch the spawned run with the `otto-sessions` skill
(`GET /sessions/{run_id}`), or inspect `<data_dir>/insights/` directly.

---

## 12. Related docs

- [Usage tracking & cost](./usage-and-cost.md) — the embedded-ClickHouse
  token/cost/metrics engine. Insights are the *narrative, action-first* counterpart
  to Usage's *quantitative* token & spend breakdowns; both surface under the
  Usage/Insights cluster.
- [Daemon HTTP API](./daemon-http-api.md) — how to authenticate against `ottod`
  and call the REST/WS surface used here (and the `otto-api`/`otto-insights`
  operator skills).
- `docs/contracts/api.md` (§ Insights) and `docs/contracts/ws.md`
  (`insight_ready`) — the authoritative API & event contracts.
- `docs/MULTI-USER-RBAC.md` — the role/grant model behind the `Insights` feature
  tiers in §10.
