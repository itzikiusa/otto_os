# Usage & Cost Tracking

Otto shows **tokens, plan limits and session history**. A background reader
imports Claude Code, Codex, Antigravity, Grok and Muse records. Gemini, OpenCode
and Pi send counters through Threads. Sessions without counters still appear
in history. Estimated cost is optional and can differ from subscription billing.
The embedded **ClickHouse** engine (managed locally on loopback) stores reported
**input, output, cache-read and cache-write** counts. It also samples **system CPU / memory** telemetry,
exposes per-provider / per-day / per-session / per-feature rollups, and feeds
**opt-in spend budgets** with a live `budget_exceeded` WebSocket alert.

This is the definitive end-user + operator guide. It documents what the code in
`crates/otto-usage/`, `crates/otto-usage/src/tailer/driver.rs`, `crates/otto-server/src/routes/usage.rs`,
`crates/otto-server/src/budget/`, `crates/otto-server/src/monitor.rs`, and `ui/src/modules/usage/`
actually does —
exact endpoints, columns, setting keys, on-disk paths, and UI labels.

> Related docs: **[Insights](./insights.md)** (scheduled HTML usage reports built
> on top of this data) and the **[daemon HTTP API](./daemon-http-api.md)** (auth,
> tokens, and how to call `/usage/*` yourself). Cost estimates are produced by the
> bundled rate table in `crates/otto-usage/src/pricing.rs` and are surfaced as
> **estimates**, never as authoritative billing.

---

## 1. Summary

| | |
|---|---|
| **What it is** | A local usage/cost meter + system-metrics store for the agent CLIs Otto runs. |
| **How usage is captured** | A background **tailer** imports local Claude Code, Codex, Grok, Antigravity and Muse history. Threads also records usage reported by Gemini, OpenCode and Pi. Session history includes Otto activity on any provider, even without token counts. |
| **What is recorded** | One row per agent turn: `input / output / cache-read / cache-write` tokens, model, provider, an estimated `cost_usd`, and work-graph attribution. |
| **Storage engine** | Otto manages one local **ClickHouse** server on a loopback HTTP port. Degrades to a no-op if the binary is missing. |
| **On disk** | `~/Library/Application Support/Otto/clickhouse/` (data) · `~/Library/Application Support/Otto/bin/clickhouse` (Otto-installed binary). |
| **Retention** | A `MergeTree` `TTL`, default **180 days**, changeable live (no restart). |
| **System metrics** | CPU %, memory, 1-min load, the `ottod` process's own RSS/CPU, and the live-session count — sampled every **60 s** by default. |
| **Budgets** | Per-workspace / per-provider USD spend caps. **Opt-in** (`enforce` defaults off) — informational until you turn them on. |
| **Where it lives** | The **Usage** page shows token activity, remaining plan limits, optional API price estimates, a **Report** view with a downloadable self-contained HTML report, and (root) an opt-in **ccusage cross-check**. Needs `Usage:View`; root sees every session, everyone else their own. |
| **Daemon** | `ottod` on `127.0.0.1:7700`; routes under `/api/v1/usage/*` (reads `Usage:View`, scoped; config/install/budget writes/metrics/ccusage root) plus the per-session `/api/v1/ingest/usage`. |
| **WS events** | `usage_metrics_tick` (after each metrics sample) and `budget_exceeded` (on a cap crossing). |

---

## 2. Overview & where it lives

The **Usage & Metrics** page needs **`Usage:View`**. Root sees every session
(`scope: "all"`, with the *Otto only* filter); any other user holding the grant
sees **only the sessions they created** (`scope: "own"`, external sessions never
included) and none of the admin surfaces — engine config/install, budgets
editor, system CPU/RAM metrics and the ccusage cross-check stay root-only, and
`/usage/status` redacts paths, version, sizes and row counts for non-root.
(The per-session ingest route is separate; see §9.)

If a ClickHouse read fails, the summary/report endpoints return an **error**
(the page shows it inline with Retry) — never a 200 with all-zero totals.

Two storage layers cooperate:

| Layer | Crate / file | Responsibility |
|---|---|---|
| **Capture** | `crates/otto-usage/src/tailer/driver.rs` | Tails Claude/Codex transcripts as they change (FSEvents; 10-min reconcile), parses per-turn tokens, attributes them to an Otto session (or `external`), and records a [`UsageEvent`]. |
| **Engine façade** | `crates/otto-usage/src/engine.rs` (`UsageEngine`) | Owns the ClickHouse handle + a batched event writer; runs all the rollup queries; manages install / retention / status. |
| **ClickHouse wrapper** | `crates/otto-usage/src/clickhouse.rs` | A managed local server and async HTTP client. |
| **Schema / DDL** | `crates/otto-usage/src/schema.rs` | `CREATE TABLE` for `usage_events` + `system_metrics`, TTL, and additive column migrations. |
| **Pricing** | `crates/otto-usage/src/pricing.rs` | Per-model USD rate table → `estimate_cost(...)`. |
| **Metrics sampler** | `crates/otto-usage/src/metrics.rs` + `crates/otto-server/src/monitor.rs` | Host/process telemetry via `sysinfo`, sampled on a loop. |
| **Budgets** | `crates/otto-server/src/budget/` (`BudgetGate`) + `crates/otto-usage/src/budget_dedup.rs` | Spend caps, status rows, the admission check, and de-duplicated crossing events. The `/usage/budgets` routes in `routes/usage.rs` are its HTTP faces. |
| **HTTP routes** | `crates/otto-server/src/routes/usage.rs` | All `/usage/*` endpoints + `/ingest/usage`. |
| **UI** | `ui/src/modules/usage/` (`UsagePage.svelte` frame, `UsageOverview.svelte`, `DailyChart.svelte`, `WhereItWent.svelte`, `UsageDetails.svelte`, `AttributionDrilldown.svelte`, `CostForecastChip.svelte`) | The dashboard shows tokens, daily peaks, remaining allowance per login, and a breakdown by provider, model, feature, session or work item. Select **Est. cost** to see API price estimates. Opening requests status, summary, limits and, for root, budgets. Provider caps can require a separate Otto-only history read. Attribution and system metrics load when opened. Open Report and Diagnostics from ⋯. On wider screens, use the Report button next to Est. cost. |

The engine is started once at daemon boot
(`UsageEngine::start(usage_config, data_dir)` in `crates/otto-server/src/boot/build.rs`) and
the tailer right after it (`UsageTailer::new(usage, pool, data_dir, home).start()`).

---

## 3. How usage is captured (transcript tailing)

Otto does **not** instrument the PTY or intercept the API. The agent CLIs already
write exact, per-turn token counts and the model id to JSONL transcript files; the
**tailer** is the single source of truth, and it survives session resumes, channel
sessions, and daemon restarts.

### 3.1 Which files are tailed

| Provider | Transcript glob | Per-turn signal |
|---|---|---|
| **Claude Code and custom Claude providers** | `~/.claude/projects/<enc_cwd>/<session-uuid>.jsonl`, `~/.claude-*/projects/` (including `claude-work`), `~/.config/claude/projects/`, and Otto subscription-account `projects/` directories, plus subagent transcripts `<session-uuid>/subagents/*.jsonl` (billed to the parent session) | `type=="assistant"` lines carry `message.usage.*`; model at `message.model`. Each API response is counted once by its `message.id:requestId` key, so a subagent response that also appears in the parent file is not double counted. |
| **Codex** | `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<ts>-<uuid>.jsonl` (else `~/.codex/sessions/…`), plus every Otto subscription-account `sessions/` directory | `type=="event_msg"` + `payload.type=="token_count"` lines; counts from `payload.info.total_token_usage`, differenced against a persisted per-session baseline. Model from `session_meta` and `turn_context` (else `"codex"`). |
| **Grok** | `~/.grok/sessions/**/updates.jsonl` | Completed-turn model usage; cache is split out of input and reasoning is already included in output. Reported `costUsdTicks` is used when available; otherwise cost is estimated. |
| **Muse** | `~/.local/share/muse/sessions/YYYY/MM/DD/<session-id>/session.jsonl` and subagent logs | One `model_completed` record per model call. Subagents count toward the parent. Muse reports tokens without a price. |
| **Antigravity (`agy`)** | `~/.gemini/{antigravity-cli,antigravity,antigravity-ide}/conversations/*.db` | Read-only per-step SQLite metadata supplies historical dates, models, and disjoint input/output/cache counts. JSONL mirrors are not summed again. |

Usage starts with the Claude and Codex directories indexed by History.
It also checks configured providers, account-specific homes and Otto's Codex
workspace directories. Multiple links to one directory count once.
For a registered alias such as `claudeoffice`, the conventional lookup checks
`~/.claude-office` before `~/.claudeoffice`. Use `CLAUDE_CONFIG_DIR` or
`CODEX_HOME` in the provider settings to select a different location.
Set the model family explicitly when a wrapper name gives no clue about its CLI.
An `OTTO_TRANSCRIPT_ROOTS=<claude>:<codex>` override replaces normal discovery.
An isolated E2E daemon (`OTTO_E2E=1|true`) reads only `<data dir>/e2e-transcripts/`.
`GROK_HOME` and `ANTIGRAVITY_DATA_DIR` override/add provider roots for the
normal daemon. Isolated E2E daemons ignore those environment overrides. Additional
Antigravity backup/ACP and `~/.config/antigravity` roots are discovered as well.

### 3.2 Token field mapping (verified against the parsers)

Parsers live in `crates/otto-transcript/src/{usage,grok_usage,agy}.rs`;
`otto-usage/src/tailer.rs` re-exports the legacy usage parsers. Missing fields default to `0`;
non-matching lines, lines without usage, and parse failures are silently skipped.

**Claude** (`parse_claude_line`):

| Normalized field | Transcript source (`message.usage.*`) |
|---|---|
| `input` | `input_tokens` |
| `output` | `output_tokens` |
| `cache_read` | `cache_read_input_tokens` |
| `cache_write` | `cache_creation_input_tokens` |

**Codex** (`parse_codex_line`) reads cumulative `total_token_usage`. The tailer
records only the increase from the last committed session total. Input excludes
`cached_input_tokens`; output uses `output_tokens` (reasoning is already included).
Cache-read uses `cached_input_tokens`, and cache-write is zero.

**Muse Code** (`otto_transcript::muse_usage`) reads its append-only session logs,
`~/.local/share/muse/sessions/YYYY/MM/DD/<session-id>/session.jsonl` (a subagent's
under `<session-id>/subagent/<child>/`, billed to the parent). Each model call is
one `payload.event.kind = "model_completed"` record with OpenAI-style usage: input
excludes `cache_read_tokens` (Muse's `input_tokens` includes them), output is
`output_tokens`. The `goal_usage_attribution` record that repeats the numbers is
ignored. Muse reports no cost and its model catalog no price, so Muse rows are
**tokens-only** (`cost_usd` 0, never flagged "est."). New logs backfill from the
start with the calls' own `recorded_at` times; the cursor counts each line once.

### 3.3 Attribution (which session a turn belongs to)

The tailer keeps an attribution index built from the SQLite `sessions` table
(by `provider_session_id`) and the Threads `agent_runtime_sessions` table (by
`native_thread_id`, the provider's own session id — closed threads included).
It is built on the first pass that actually reads new lines and **reused across
passes** (event-driven passes run every ~2 s while an agent streams): it is
re-read only when it is older than 60 s, or when a lookup misses **and** a
session was created / deleted / given its provider-session id since the index
was built (a write generation bumped by `SessionsRepo`). A transcript that is
simply not Otto's (external) never re-queries. Indexes:

- **Claude** — by transcript filename stem (= the CLI session UUID =
  `provider_session_id` on the Otto session row).
- **Codex** — by the exact `session_meta` provider session ID.
- **Grok** — by the exact `params.sessionId` (or session-directory fallback).
- **Antigravity** — by conversation UUID, then recorded parent/root conversation.
  Otto watches the default and account-specific conversation databases, even
  before the first transcript appears. Live writes can appear in the SQLite
  write-ahead log before the main database changes.
- **Muse** — by the session directory name. A Threads session's ACP `sessionId`
  is that name; a terminal session learns it from the `.session.lock` naming its
  PTY child's pid (`otto-sessions` `muse.rs`, every spawn/restart/re-adoption).

Shared working directories do not establish ownership.

**Threads (structured runtime).** A thread's CLI still writes its usual
transcript / store under its own id, the thread's `native_thread_id`
(`agent_runtime_sessions`). The index also holds those ids, so a Claude, Codex,
Grok, Antigravity or Muse thread's turns bill to the thread and its workspace instead
of `external`. A terminal session that holds the same id keeps it.

For providers with local history, Otto matches the CLI family and exact native
ID, then keeps the provider name stored on the session, such as `claude-work`.
Unmatched transcripts in `~/.claude-work/projects` use the
`claude-work` label and are visible in the **All** view.

A turn that maps to an Otto session inherits that session's `workspace_id` and id.
A turn that maps to nothing is recorded under the special workspace id
**`external`** (constant `EXTERNAL_WORKSPACE`) with the transcript UUID as the
session id. The dashboard calls this activity **Unattributed**. It can include a CLI
run outside Otto or activity Otto could not link to a session. Root can include
it by selecting **All sessions on this Mac** above the overview total or by
turning off **⋯ → Otto sessions only**. This changes which activity is visible.
It does not assign unmatched conversations to a workspace.

**Codex / Antigravity owner grace.** Their provider session id is learnt only
after the CLI starts (the session manager finds the conversation it spawned), so
a **new** Codex or Antigravity transcript whose owner lookup misses is **not**
recorded as external at once: the tailer leaves it unconsumed and retries for up
to **180 seconds** from the file's birth (`OWNER_GRACE`,
`tailer/driver/owner.rs`). Its first turns are then attributed to the Otto
session that started it (and to the `review` bucket for review agents) instead of
landing in `external`. A transcript nobody claims within that window is external
as before; nothing is read twice.

### 3.3.1 Threads on providers without a readable record (gemini, opencode, pi)

Nothing on disk is tailed for these CLIs. Their **Threads** turns are recorded
from the runtime instead: when a turn settles, its `turn_token_usage` (the
agent's own counts — an ACP prompt response's `usage`, pi's summed
`message_end`s, an ACP `usage_update` cost) becomes one row
(`crates/otto-usage/src/engine/runtime_turns.rs`, called from
`crates/otto-agent-protocol/src/runtime/usage_hook.rs`):

| Column | Value |
|---|---|
| `session_id` / `workspace_id` | the thread's id and workspace |
| `provider` / `model` | the thread's provider; the model the turn ran on (else the thread's) |
| `input_tokens` / `cache_read_tokens` / `cache_write_tokens` | fresh input, cache reads and cache writes. Otto subtracts the cache amounts from the reported input so each token counts once. |
| `output_tokens` | output **plus** reported thinking tokens (billed as output; the agents report them apart) |
| `cost_usd` | the agent's reported cost, including an explicit zero, or the rate card for a priced model; else 0 (no Opus-tier fallback for a model Otto cannot price) |
| `origin` | `thread` |
| `ts` | the turn's settle time |

The row goes through the durable outbox under the id
`runtime-turn:<thread>:<turn>`: a repeated hand-over is ignored while the row
is queued, and one after delivery lands on the same `usage_events_durable` key,
which the FINAL read counts once. Turns of Claude, Codex, Grok, Antigravity and Muse
threads are never recorded this way — their transcripts are (§3.3); both would
count the turn twice. A turn that reports no tokens and no cost (an agent that
sends neither) records nothing. A turn cut off by a daemon restart is not
recorded.

Gemini, OpenCode and Pi terminal sessions appear in **Session history**.
The terminal integrations supply no readable usage records. Look for
**No token data** on these rows. Only their structured Threads turns
that report usage contribute to the charts.

### 3.4 No double-counting, true-time stamping

Source offsets, response deduplication, held streaming responses, and Codex
cumulative baselines commit atomically with owed usage events to
`usage-ingestion.sqlite3`. Delivery to ClickHouse reuses each journal event ID;
replay after a crash does not add the event twice. A failed journal commit stops
source advancement until the same batch commits successfully. Legacy cursor
files are imported once and are no longer advanced independently.

- **Byte offsets:** only complete JSONL lines are consumed. Reads are capped at
  8 MiB per step. An unchanged file is not parsed again.
- **Claude response identity:** repeated content blocks and resume copies share
  `message.id:requestId`. The tailer folds streaming counts, releases final usage,
  and records only positive corrections for late updates. Held responses and
  their provider labels survive restart in the checkpoint.
- **Original timestamps:** Claude and Codex events retain their source event
  times, so catch-up is attributed to the day the work happened.
- **Account history:** newly discovered custom Claude account directories are
  read from the beginning. Existing default-Claude/Codex checkpoints and their
  startup baseline policy are preserved; upgrading does not delete or rebuild
  already recorded usage. Historical records remain subject to retention.
- **Cadence:** Claude/Codex JSONL changes wake the tailer through FSEvents with
  a two-second debounce. Full discovery runs at boot and every ten minutes,
  also recovering dropped watcher events. Without a watcher it polls every
  twenty seconds. Streaming Claude responses release after fifteen seconds of
  quiet.

#### One-time repartition (schema drift)

Tables created before the DDL had `PARTITION BY toYYYYMM(...)` stay
unpartitioned under `CREATE TABLE IF NOT EXISTS`, so every TTL expiry and the
rebuild purge rewrote the whole table. At engine init — before the writer
starts and before the engine reports ready, so nothing inserts mid-copy and
the purge above only touches affected months — a table whose
`system.tables.partition_key` is empty is copied into `<table>_repart` with
the current partitioning, row counts are compared, and the copy is swapped in
with `EXCHANGE TABLES`; the old data is then dropped. Any failure leaves the
original untouched and retries next start. Both tables use
`ttl_only_drop_parts = 1`.

---

## 4. The embedded ClickHouse engine

### 4.1 How it runs

Otto runs one persistent **`clickhouse server`**
child bound to a random loopback HTTP port over the data dir
(`crates/otto-usage/src/clickhouse.rs`). Writes are batched (usage events every
90 s while any are buffered, or sooner when a dashboard reads; system metrics every
5 min).

**Idle-stop.** The server costs ~56 threads / ~100+ MB RSS even with nothing to
do, so after **15 min** with no query, insert or DDL (and none in flight) it is
stopped cleanly (SIGTERM) and the next request restarts it on demand — measured
~0.5–0.7 s to the first answer on a small data dir; the usage writer and the
metrics batch keep buffering in memory meanwhile. An idle-stopped server counts
as alive for the self-heal check (it did not crash); a restart that fails trips
the normal self-heal. Merge pools are sized for a few MB of data
(`background_pool_size` 4, paired with MergeTree's free-entry thresholds).

### 4.2 On-disk layout

With the default data dir (`$OTTO_DATA_DIR`, else `~/Library/Application Support/Otto`):

| Path | Contents |
|---|---|
| `…/Otto/clickhouse/` | The ClickHouse data directory (`usage_events`, `system_metrics`, merges, TTL). |
| `…/Otto/bin/clickhouse-<id>/clickhouse` | Verified installation in a private directory. Updates preserve earlier binaries and leave `PATH` unchanged. |
| `…/Otto/usage_tailer.json` | The tailer's per-file byte-offset cursors (see §3.4). |

### 4.3 Binary discovery

`ClickHouse::locate` resolves the binary in priority order, returning an absolute
path: (1) the configured `clickhouse_path` if it's a file; (2) `which clickhouse`;
(3) well-known locations — `/usr/local/bin/clickhouse`, `/opt/homebrew/bin/clickhouse`,
`~/clickhouse`, `~/.local/bin/clickhouse`, and `~/Library/Application Support/Otto/bin/clickhouse`.

### 4.4 Install / enable (`POST /usage/install`)

Choose **Install ClickHouse** on the setup card or **Update ClickHouse** in
storage settings. Confirm the download from GitHub. Usage data stays local.

1. Otto reads the latest published release metadata over HTTPS from
   `api.github.com/repos/ClickHouse/ClickHouse/releases/latest`. It requires
   a macOS binary for this architecture with a size and SHA-256. GitHub's
   release metadata is the trust source. A missing digest stops installation.
2. Otto downloads only the selected GitHub asset, following at most one
   redirect to `release-assets.githubusercontent.com` or
   `objects.githubusercontent.com`. The file can be hundreds of MB.
   Otto limits the download to 1 GiB, checks its length and SHA-256, and
   grants execute permission only after verification.
3. **Cancel download** interrupts the request. An interrupted or invalid
   download leaves the previous binary in place. Once verification finishes,
   Otto completes activation even if the page closes. It saves the path
   after a successful startup and attempts to restore the previous engine
   if startup or settings persistence fails.

To use a binary you already trust, enter its path and choose **Use binary**.
This manual option uses `PUT /usage/config` with `{enabled: true, clickhouse_path}`
and skips release verification.

### 4.5 Graceful degradation

The engine **never fails to start.** If the binary can't be located or the schema
can't be created, `UsageEngine` becomes a no-op recorder: `record()` drops events,
queries return empty, and `status()` reports `available: false` while still
surfacing the resolved binary, data dir, retention, and `priced_as_of`. The rest of
the daemon is unaffected. `available()` (binary found **and** schema live) gates the
metrics sampler.

### 4.6 Schema (two MergeTree tables)

`usage_events` — one row per turn/tool-call/session action:

```
ts                 DateTime64(3) DEFAULT now64(3)
event_date         Date DEFAULT toDate(ts)            -- partition / TTL column
workspace_id       String                             -- 'external' for non-Otto
session_id         String
provider           LowCardinality(String)             -- 'claude' | 'codex' | …
model              LowCardinality(String)
kind               LowCardinality(String)             -- 'completion' | 'prompt' | 'tool' | …
input_tokens       UInt64
output_tokens      UInt64
cache_read_tokens  UInt64
cache_write_tokens UInt64
cost_usd           Float64
duration_ms        UInt64
-- work-graph attribution (added additively; DEFAULT '' = "not set")
repo_id, branch, pr_number, story_id, swarm_task_id,
workflow_id, channel, review_id, origin   LowCardinality(String) DEFAULT ''
ENGINE = MergeTree ORDER BY (event_date, provider, session_id, ts)
TTL event_date + INTERVAL <retention_days> DAY
```

`system_metrics` — one row per host/process sample:

```
ts, metric_date, host, cpu_pct, mem_used_mb, mem_total_mb, mem_pct,
load_avg_1, process_rss_mb, process_cpu_pct, active_sessions
ENGINE = MergeTree ORDER BY (metric_date, ts)
TTL metric_date + INTERVAL <retention_days> DAY
```

The nine work-attribution columns are added to pre-existing tables at startup via
idempotent `ALTER TABLE … ADD COLUMN IF NOT EXISTS` (warnings, never fatal).

### 4.7 Retention (TTL)

Retention is a per-table `MergeTree` `TTL` on the partition date column; old data is
dropped automatically during background merges. The window is **configurable, default
180 days** (`UsageConfig.retention_days`, clamped 1..=3650 at the route). Changing it
runs `ALTER TABLE … MODIFY TTL` **live** (`set_retention`) — no recreate, no restart.
The alter is skipped when the table's TTL (read from `system.tables.engine_full`)
already matches, and carries `materialize_ttl_after_modify = 0`, so neither boot nor a
self-heal queues a part-rewriting mutation; background TTL merges apply the window.

**Write path.** Each event is stamped with the time it was recorded (not the
time it is inserted), so a deferred row still lands in the right day, budget window
and swarm turn. The writer flushes buffered events every **90 s** (or at 2,000 events,
before any usage read — the read waits up to 2 s for that flush, so it sees every
row recorded before it — and on shutdown, which waits for that final flush), as synchronous inserts (`async_insert=0`: with one writer per table the server's async buffer merged nothing and made every insert, and so every read, wait ≥ 50 ms), and both
tables use `old_parts_lifetime = 60`. Each flush is one part that is later merged into
the month's partition, so the coarse cadence keeps merge I/O low (at 15 s a month's
partition was rewritten ~1,300 times in three days). Usage flushes are **background**
writes: they never wake an idle-stopped server or reset its idle clock. While it is
parked, events stay in memory until the next foreground request wakes it, or until
the oldest has waited 30 min (or 20,000 are buffered), when the writer wakes it once
without resetting the idle clock. A held buffer (parked, or a failed insert) is
retried on the timer, a read or the wake — not once per new event — and the parked
check runs before the batch is serialized.

**Background reads.** The budget sampler, budget gates (swarm turns, workflow steps,
goal loops) and a swarm turn's cost read spend WITHOUT resetting the idle clock, so
an always-on agent no longer keeps the server up through the budget path. While the
server is parked, budget checks reuse the last spend they saw (nothing new can be
written while it is parked); a swarm turn's cost may restart it briefly for an exact
total, still without resetting the idle clock.

---

## 5. Token breakdown & cost

### 5.1 The four token classes

Every turn splits tokens into four independently-priced classes, used identically by
the headline, provider bars, daily chart, by-feature rollup, and session rows. The
UI colors them (`TOKEN_CATS` in `UsagePage.svelte`):

| Class | Meaning | UI color |
|---|---|---|
| **Input** | Uncached prompt tokens. | accent (blue) |
| **Cache write** | Tokens written to the prompt cache. | `#f59e0b` (amber) |
| **Cache read** | Tokens served from the prompt cache ("cached" hits). | `#10b981` (green) |
| **Output** | Generated tokens (incl. Codex reasoning). | `#8b5cf6` (purple) |

`total_tokens` = `input + output + cache_read + cache_write`.

### 5.2 Cost estimation (`pricing.rs`)

When a recorder doesn't supply an explicit `cost_usd`, the engine estimates it from
the model id and token counts. Rates are **per 1M tokens** and track published list
prices as of **`PRICED_AS_OF` = `2026-09-25`** (surfaced in the UI as
*"Priced as of …"*). The four classes are priced independently:

- **input** — model base input rate.
- **output** — model output rate.
- **cache read** — `0.1 ×` the base input rate, except where the model lists its
  own: Opus 5.5 **$0.20** (0.05×), Fable/Mythos 5.1 **$0.25** (0.025×).
- **cache write** — `1.25 ×` the base input rate for the 5-minute TTL and `2 ×` for
  the 1-hour TTL. Claude Code reports the split
  (`usage.cache_creation.ephemeral_1h_input_tokens`) and writes most of its cache at
  1 h; a write with no split is priced at the 5-minute rate. The cost is fixed when a
  turn is recorded, and stored rows keep no split, so turns recorded before this
  priced every write at 1.25× (under by about 37 % on 1-hour writes).

Rate card (per 1M, input / output), matched **case-insensitively, most-specific-first**:

| Model family (substring) | Input | Output |
|---|---|---|
| `fable-5-1` / `mythos-5-1` | $10 | $50 (cache read $0.25) |
| `fable` / `mythos` | $10 | $50 |
| `3-5-haiku` | $0.80 | $4 |
| `3-haiku` | $0.25 | $1.25 |
| `haiku` (4.5) | $1 | $5 |
| `opus-5-5` | $4 | $20 (cache read $0.20) |
| legacy Opus (`opus-4`, `opus-4-0`, `opus-4-1`, `3-opus`) | $15 | $75 |
| `opus` (5, 4.5–4.8) | $5 | $25 |
| `sonnet-5` (5, 5.5) | $2 | $10 |
| `sonnet` (4.x) | $3 | $15 |
| `gpt-4o-mini` / `o4-mini` / `-mini` | $0.15 | $0.60 |
| `gpt` / `codex` / `o3` / `o1` | $2.5 | $10 |

**Unknown models** fall back to a conservative non-zero tier (the Opus rate,
`$5/$25`) so a brand-new model id is **over-estimated rather than billed at $0**.
Such turns are flagged: `is_priced(model)` returns false, the session row carries
`fallback_priced: true`, and the UI renders the cost with an **"est."** tag and the
tooltip *"Estimated — model not in the rate table; priced at the Opus tier."*

> Cost is always an **estimate** — there is no live billing integration. Treat
> figures as directional. The UI never claims otherwise (it says "Est. cost" and
> "priced as of <date>").

---

### 5.3 Usage Report and the ccusage cross-check

- **Report** (`GET /usage/report`): daily, monthly, per-model and per-session
  tables over the window, tokens first and cost secondary, scoped like the
  summary — two ClickHouse scans (one grouped day×provider×model scan the other
  tables are re-aggregated from, plus the session leaderboard). The page loads
  the slim shape (100 sessions, no day×model table); **Show more sessions** and
  **Download HTML** fetch the full one once (`sessions_limit=1000&include=daily_models`)
  and write every table to one self-contained file (inline CSS, light/dark).
  The report includes up to 1,000 measured sessions. Its totals cover the full
  window. Jump to **Daily**, **Monthly**, **By model** or **By session**
  with the section buttons. Column headings and row labels stay in place
  when scrolling long tables. For a longer list, use **Session** in the
  overview and load more history.
- **Compare with ccusage** (root only, opt-in) requires Node.js and global
  ccusage 20.0.26 under the same prefix, `/opt/homebrew` or `/usr/local`.
  Otto downloads nothing for the comparison. The macOS sandbox blocks
  networking and file writes. Otto checks `--version` with an empty home
  before allowing the comparison to read Claude project and subagent
  JSONL transcripts and Codex `sessions/YYYY/MM/DD/rollout-*.jsonl` under
  the default home. It can read these transcripts in full. The date range
  filters totals only.
- The comparison includes external sessions on Otto’s side. Other providers
  and custom homes can appear only on Otto’s side. The panel shows the
  pinned version and arguments, including on failure. If the tool or sandbox
  is unavailable, the version differs, or the command times out after
  120 seconds, the ordinary report and export remain available.

---

## 6. Rollups (provider / day / session / feature)

`GET /usage/summary?days=N&otto_only=B` returns the full dashboard payload
(`UsageSummary`). `days` defaults to **30** (clamped 1..=3650); `otto_only` defaults
to **true** (the **Otto / All** toggle — `false` includes the `external` workspace).
The window is "last N days inclusive of today" (`event_date >= today() - (N-1)`).

The visible dashboard refreshes every minute by default. Use **More actions**
to pause automatic refresh or switch between **Otto only** and **All sessions**
as root. The overview timestamps the last successful read. Until a requested
window loads, the selected range, chart and export describe the last successful
window. If a refresh fails, use **Retry** beside that reading. A range cached
for less than a minute opens immediately. A manual refresh clears cached
ranges. Signing out or changing accounts clears cached totals and limits.

**Read the chart.** The overview starts with tokens. Tap **Peak** for the
busiest date. Use the date picker or arrows to compare a day with the previous
one. Expand **Models on …** to see the day's contributors, ordered by the active
metric. The list shows up to 50 matches. Search by model or provider on busy
days. These figures use the recorded activity for that date. A session can
span several dates, so its full total can be higher.
**Est. cost** shows the API equivalent. A subscription can have different terms.

**Find past work.** Select the session count for the full window, or a
provider or feature under **Where it went** for its session history. Combine
words from a title, model, workspace, provider, account or date, for example
`Harbor Codex 2026-12-03`. Provider charts group aliases by family.
The session provider filter also lists configured aliases when available.
Choose **Codex** and filter by a named account to separate two logins.
Only the owner sees that account label. In **Model**, choose a provider and
search across all model names to filter both the chart and the table. **Export**
saves every matching model, including those below the first 50 rows.

**Sessions without token data.** Click this count to see Otto agents and
Threads active during the window without recorded tokens or spend. This works
for custom providers too. A missing reading can mean a provider supplied no
usage, an import is pending or a session had no billable turns. Otto lists
these sessions separately from measured activity and leaves their CSV token
and cost fields blank. Charts and totals include measured activity only.
When all sessions lack readings, Usage opens the history directly.

**How much history is loaded?** The overview starts with the 50 largest
measured sessions. A filter, **Show more history** or opening **Session**
when there are sessions without readings requests up to 1,000 measured
sessions by token volume and up to 1,000 other sessions by recent activity.
The table starts with latest activity. Choose **Most tokens** or, under
**Est. cost**, **Highest cost** to rank the loaded sessions. **Fallback rate**
marks estimates that use a substitute price. Choose **Load more history** for
the next page. Filters and the session CSV apply to the
loaded rows. The summary JSON includes only the top 50 measured sessions.
The headline always covers the entire window.

Dates follow the time zone of the Mac running Otto, including over a remote
connection. The start time (`first_active`) is the session creation time.
The end (`last_active`) is its latest measurement in the window or, for a
session without readings, its last recorded activity. The CSV preserves both
times in `YYYY-MM-DD HH:mm:ss.SSS` format.

A row marked **History** keeps its activity dates and can no longer open a
conversation. The Usage record contains no transcript. A title can contain
words from the first message. Root can turn off **⋯ → Storage and retention →
Keep titles in Usage after deleting sessions** to hide past titles and stop
saving new titles on deletion. Turning this off does not erase existing titles.

The three core rollups use the same date window.

| Rollup | Shape (`crates/otto-usage/src/types.rs`) | Grouping |
|---|---|---|
| **Per provider** | `ProviderUsage` | `GROUP BY provider`, ordered by total tokens. |
| **Per day** | `DailyUsage` (`day` = `YYYY-MM-DD`) | `GROUP BY event_date`, ordered by date. |
| **Per session** | `SessionUsage` (top **50** by tokens) | `GROUP BY session_id`; `last_active = max(ts)`. |

Each rollup carries the four token classes, `total_tokens`, `events`, and a
6-dp-rounded `cost_usd`. The summary's `total_*` headline numbers are the sums across
providers.

**Server-side enrichment** uses a shared session projection and one indexed lookup for the visible session rows.

- **Top-session rows** are enriched with the Otto session `title` (pane name), a
  `kind` badge, `workspace_name`, and `fallback_priced`. A named profile's
  `account_label` appears in the session table and exports when the viewer
  owns that profile and the session and their providers match. External / unknown sessions
  stay un-enriched (and aren't click-through navigable in the UI).
- **By feature (`by_kind`)** — `GET /usage/by-kind` (and embedded in the summary) —
  folds every session's raw sums into per-feature buckets using a classifier over the
  session's SQLite metadata. The feature list includes Threads, Agents,
  Workflows, IDE, Personal agents, commit messages, pull requests, reviews
  and channels when their activity can be linked. A deleted session with
  retained metadata stays under its original feature. The legacy `deleted`
  key means **Unmatched sessions** where Otto has a workspace but no matching
  session record. The `external` key means **Unattributed** in the All view.

### 6.1 Work-graph attribution & forecast (the drilldown)

`GET /usage/attribution?by=<dim>&days=N&otto_only=B` follows the dashboard scope and groups activity by
one work-graph dimension over the window, returning cost / tokens / distinct
sessions per group. The dimensions are `repo`, `branch`, `pr`, `story`, `swarm_task`,
`workflow`, `channel`, `review` and `origin` (default). Transcript and runtime
events capture work and login identity at ingestion. A late ownership match
can relabel an external event without creating another charge. Earlier events
without the selected tag remain in **Unassigned**. Select any group to inspect
its retained records and verified workflow retry links. Raw records expire
on the configured retention schedule.

**Check closed sessions and imports** compares the latest structured turn with measured
usage for the selected login and period. An explicit final zero and an
incomplete turn are separate states. Terminals lack a reliable final-turn
boundary, so Otto flags sessions with no recorded counts in this window.
The check includes usage recorded before Otto linked the transcript to its
workspace. When the session has no saved login, the filter uses the login on
each measured record. If several logins contributed, only **All accounts**
shows a final count that cannot be tied to one of them.
The check covers the newest 2,000 closed Otto sessions before login filtering.
The transcript status above the dashboard covers the entire machine.

When two Codex profiles contain overlapping history, Otto counts increases
in the same thread's cumulative tokens once. If a counter rises from 50 to
100 and the latest turn accounts for 30, the imported history check shows
20 tokens without individual turn details, at positions 51–70. Those 20
are already in the 100 measured tokens. The displayed login supplied the
counter and may differ from the login used by an earlier turn. Importing
the missing snapshots narrows or clears the gap without adding usage.
This requires both cumulative and individual counts. Use the all-sessions
scope to include external transcripts. Otto retains up to 256 unresolved
intervals and indicates when earlier evidence may have been omitted.

`POST /usage/forecast` (`{feature, provider, est_tokens?}`) estimates the cost of a
future run, returning `{projected_cost_usd, basis}` (always `Ok`, with a "no data"
basis when there's no history):

- With `est_tokens` — priced directly, split evenly input/output (conservative).
- Without — derived from the average per-session cost for that `origin` (feature) +
  provider pair over the last **30 days**.

The dashboard surfaces this as the **CostForecastChip** next to the headline cost
(forecasting the next "agent" run with the most-used provider) and the
**AttributionDrilldown** panel.

---

### 6.2 Remaining plan limits (the "Remaining" section)

The top of the Usage overview shows, per provider login, how much of each
subscription window is **left** and when it resets — one row per login, one bar
per window, plan and credits when the CLI reports them. It works without
ClickHouse. The sources are CLI usage responses and existing transcripts
(`GET /usage/limits`, `crates/otto-usage/src/limits.rs` and
`crates/otto-transcript/src/limits.rs`). The bar and its label both measure
what is left. In Threads the compact meter explicitly says how much was used.

Otto stores one normalized reading per user and login in the SQLite
`usage_plan_snapshots` table. Only active logins may use these readings.
A restored reading after a restart, failed probe or older result always
shows **Stale**, with the original time. Expired windows lose their numbers.
The stored data consists of plan and window details, credits, timestamps
and login identifiers. Credentials, prompts, raw provider responses and the
optional Claude checks are excluded. Isolated or overridden transcript
roots bypass this store.

| Login | Source | What Otto shows |
|---|---|---|
| Codex (default `~/.codex` / `$CODEX_HOME`, and each Codex subscription profile) | Live first: the login's own `codex app-server` answers `account/rateLimits/read` (no turn, no tokens; cached 5 min per `CODEX_HOME`). A subscription profile keeps its login in the Keychain, so it is asked with the same `-c forced_login_method="chatgpt" -c cli_auth_credentials_store="keyring"` its sessions run with (without them Codex answers "authentication required"). When that fails, or a turn is newer, the `rate_limits` object on the newest `token_count` line of the newest rollouts (`primary` / `secondary` windows with `used_percent`, `window_minutes`, `resets_at`; `credits`; `plan_type`). Both rollout layouts; older `resets_in_seconds` and RFC 3339 `resets_at` are read too. | Each window: `% left · resets in 3 d 4 h`, plan, credits. Model-specific buckets (`limit_id` other than `codex`) appear as extra windows named after the bucket. A used-up main window on a login with credits reads "Weekly limit reached — now using credits · Credits: 62,166.99 (read 2 min ago)" (a warning, not "new turns wait"). |
| Codex with an API key | `rate_limits: null` | `Unknown` — "This login reports no plan limits". |
| Claude Code (default, every `~/.claude-*`, each Claude profile) | Claude Code writes no plan limits to disk. Otto keeps the newest reading per window in memory, keyed by the login's config dir, from (1) `rate_limit_event` frames a structured (stream-json) Claude session prints, and (2) only when the owner turns on **Check with Anthropic** for that login, the login's own `claude` CLI answering the `get_usage` control request. | `5-hour`, `Weekly`, `Weekly · Opus/Sonnet/<model>` windows (newer CLIs list them in `rate_limits.limits[]`; a limit listed but not in effect, `is_active: false`, is shown dimmed with "not in effect now"; a null window is left out), plan; `Unknown` with the reason when nothing was seen or a check failed. |
| Antigravity (root, default login) | Nothing on disk. Otto asks the installed CLI: `agy -p /usage --output-format json` answers without a turn or quota spend. | One window per quota bucket: `Gemini Models · 5-hour`, `Claude and GPT models · Weekly`, …; `Unknown` with agy's error when it fails. |
| Grok (root, when a `grok` provider is set up) | Nothing on disk. Otto starts `grok agent stdio` and asks the ACP `_x.ai/billing` extension after `initialize` — no session, no prompt. | One `Weekly`/`Monthly` window from the current billing period's credit use, plan = subscription tier; `Unknown` for an API-key login. |
| Muse Code (root, when `muse` is installed and enabled) | Nothing Otto reads on disk. Otto runs `muse usage --json` (no model turn). | A `Session` window (its own length) and a `Weekly` window from `usedPercent` / `resetsAtMs`, plan = tier; `Unknown` with Muse's reason ("not logged in: run `muse login` first", or no usage in the window yet). |

Signed out, agy and grok open a browser sign-in from a run like these, so Otto
asks them only once they have signed in under the daemon's HOME: agy once
`~/.gemini/antigravity-cli/cache/last_conversations.json` exists (agy keeps its
token in the Keychain; that file appears after its first signed-in turn), grok
once `~/.grok/auth.json` exists. The same rule holds for their model lists, so
after signing in to agy the model picker keeps agy's built-in list until the
first agy turn has run.

Root also sees the machine's default CLI homes; everyone sees their own
subscription profiles (Settings ▸ Providers). **Freshness:** a reading older
than 30 min is marked **Stale**, every percent on it is in the past tense with its
age ("was 8% left 5 h ago"), its credits carry their age, and a stale Codex row
says why (the live check's failure, or that Codex has not reported yet) and that
the numbers are from the login's last turn Otto saw — use since then, in a
terminal or on another device, is not counted; a window whose reset time passed
after the reading shows no percent at all ("Reset since the last reading"). The page re-reads once a minute while
visible and focused. A visible window without focus can wait five minutes
between provider reads. Reset labels still advance every minute. **Refresh**
or a pull from the top of the overview waits for both the summary and the
plan readings. A provider failure marks retained numbers stale. If saving
fails, Otto warns that the new reading is unsaved and retries on the next
read for that login. The daemon normally caches a limits response for 15 seconds. The Codex
rollout scan compares reading times across recently changed files and
checks the file and directory metadata before reusing its 90-second cache.
Live Codex, agy, grok and muse answers have a five-minute cache.

**Check with Anthropic (Claude, opt-in per login, off by default).** The switch
on a Claude row asks first, naming what runs and where it goes. When on, Otto
runs that login's own `claude` CLI (its `CLAUDE_CONFIG_DIR`, no tools, no
settings or hooks, no MCP servers, no transcript, no prompt) and sends it the
Agent SDK's `initialize` and `get_usage` control requests over stream-json; the
CLI asks Anthropic with its own sign-in — **Otto never reads the login**. One
exchange has a 10 s hard timeout (the CLI is killed), answers are cached for
5 minutes, and only one check per login runs at a time. While the Usage page is
open and visible, it runs a check whenever the last one is older than that —
asked again on every minute's re-read, so an opted-in row does not go Stale on an
open page — and never more than once per 5 minutes (also after a run that
failed); a hidden tab runs none. **Check now** runs one on demand. A failed
check shows as `Unknown` with the reason, never as 0 %. Turning the switch
**off** also drops the numbers the check left behind (and its plan), so the row
falls back to what passive session events alone support. Only a person's own
credential may flip the switch or start a check: an agent session's token is
refused with 403 even when it acts as root, because the check runs that
person's CLI against their Anthropic account. The switch is stored in the
`settings` table (`usage_limits_claude_check`). The
`get_usage` request is marked experimental in the Agent SDK, so a CLI update
can change its answer; Otto then reports "answered in a shape Otto doesn’t know".

## 7. System metrics

Root can use **Usage → Diagnostics → Recent performance** to investigate
an interaction in the current window. Select **Start recording**, try the
action and return to pause and inspect the latest 200 events. **Frame stalls
only** isolates waits longer than 50 ms. An interaction measures input handling
to the next frame, plus a separate estimate of time queued before handling.
A stall reports the longer of two successive frame waits. Repeated clicks,
keystrokes and wheel events share one pending probe while the window is focused.
There is no continuous frame loop.

The preview samples the daemon's latest CPU and resident memory measurements
through the existing metrics endpoint about every 30 seconds while visible.
These samples have their own timestamps. They cannot establish that the
daemon caused a specific delay. If application telemetry is already enabled,
navigation, request queue and slow request timings also appear.

The recording keeps fixed module and event labels, numeric measurements
and times in memory. It never enables the collector or stores keystrokes,
paths, request contents, trace identifiers or session names. **Clear history**
stops recording and removes the preview. Account changes, closing or reloading
the window, and the 15-minute deadline from the first start do the same.
Pausing keeps the original deadline. The daemon's separate metrics store and
any independently enabled telemetry keep their own retention periods.

`crates/otto-usage/src/metrics.rs` samples host + process telemetry via `sysinfo`;
`spawn_metrics_sampler` (`monitor.rs`) drives it on a loop. CPU % needs two refreshes
a short window apart, so the sample sleeps ~200 ms and runs on a blocking thread. A
quick first sample is taken ~3 s after boot, then on the configured cadence (re-read
each loop, so a settings change takes effect within one interval). Sampling runs only
while `usage.available()` **and something needs it**: a live session, a
`/usage/metrics` read in the last 10 min, or usage recorded in the last 10 min — an
idle daemon nobody watches takes no samples and broadcasts no ticks (budgets have
nothing new to check then). One sampler lives across ticks, so the `ottod` CPU % is
measured over the interval. Samples are buffered in memory and inserted as one batch
every **5 min** (and on shutdown); `/usage/metrics` serves the unflushed tail from
memory, so the sparklines stay live.

Each sample → one `system_metrics` row:

| Column | Meaning |
|---|---|
| `host` | Hostname (for multi-host dashboards). |
| `cpu_pct` | Global CPU usage %. |
| `mem_used_mb` / `mem_total_mb` / `mem_pct` | System memory. |
| `load_avg_1` | 1-minute load average. |
| `process_rss_mb` / `process_cpu_pct` | The `ottod` process's own RSS / CPU %. |
| `active_sessions` | Live session count at sample time (`manager.live_count()`). |

`GET /usage/metrics?minutes=N` returns the time series (`MetricPoint[]`) for the last
`minutes` (default **60**, clamped 1..=43200). The dashboard renders CPU% and Memory%
sparklines plus a live readout (CPU / Mem / ottod RSS / active sessions). Interval is
`metrics_interval_secs`, default **60 s**, clamped 5..=3600.

---

## 8. Budgets & `budget_exceeded`

Per-workspace and per-provider USD **spend caps** over a window. Enforcement is
**opt-in**: `UsageBudgetConfig.enforce` defaults to `false`, so caps are purely
informational (and the daemon's budget check is a no-op) until a root user turns
them on. Persisted under the `usage_budgets` settings key.

`UsageBudgetConfig` fields: `enforce` (master opt-in), `block_on_exceed` (when on +
`enforce`, an exceeded cap is a hard block; otherwise warn-only), `window_days`
(default 30, clamped 1..=3650), `workspaces[]` (`{workspace_id, monthly_usd}`),
`providers[]` (`{provider, monthly_usd}`). A `monthly_usd <= 0` row is ignored.

`GET /usage/budgets` returns the config plus **live status rows** (`BudgetStatusRow`:
`scope`, `key`, `label`, `limit_usd`, `spent_usd`, `used_fraction`, `warning`,
`exceeded`) — computed even when enforcement is off, so the UI can preview caps. The
**warning** line is **80 %** of a cap; **exceeded** is ≥ 100 %. Spend is one pass over
per-session totals folded into per-workspace and per-provider buckets. When the usage
engine can't report spend, the status carries `spend_unavailable: true` and the page
shows **Spend unavailable** instead of a $0 reading.

Usage counts distinct dates with an observed cost when projecting the month or a cap.
A recorded zero is a valid cost. Missing dates and unpriced activity pause the forecast until the next refresh
with complete data. A workspace uses only its own Otto activity over its rolling
window. When this history is incomplete, Usage labels the window average and
withholds the predicted date. Each cap shows whether Otto tracks, warns or blocks.

A stored config that can't be read or no longer parses is an **error**, not "no
budgets": `GET /usage/budgets` fails (the card shows it with **Retry** and offers no
editor, so an empty form can't be saved over the real caps), and the admission check
refuses gated work with "Budget settings unavailable…" — the same fail-closed rule as
unavailable spend.

`PUT /usage/budgets` replaces + persists the config and returns refreshed status. The
UI editor (gated behind **Configure**) lets you toggle enforce / block, set the window,
and add per-workspace / per-provider caps; blank rows are dropped on save.

### Unattended work

In **Usage → Budgets → Unattended work**, a signed-in administrator can
choose a Codex or Claude subscription window to protect across all workspaces.
The feature starts off. Select a window, enter a reserve, choose a stop date
and time in an IANA time zone, then confirm **Enable budget**. Dollar caps,
token counts and credit balances stay separate. Only local readings count.
Opening the budget or checking permission to start work never requests new
numbers from a provider.

For example, with a 40% reserve and a 30 minute interval, 41% permits a
new start. A reading of 40%, a missing reading or one at least 30 minutes
old blocks it. At 02:00 work stops unless you enabled renewal and set a
later final stop. A start at 02:01 then needs a reading from 02:00 or later,
and at 02:30 it needs another reading. Sleep or a restart never extends a
deadline. Both 15 and 30 minute intervals are supported. Refresh in this
dialog to see the current decision and the last available reading.

The daemon checks scheduled agent starts and retries, workflow agent
prompts, and existing budget gates for goals, reviews and product runs.
A refusal can fail that run. It never kills an existing turn, wakes a sleeping
computer, queues refused work, or blocks ordinary interactive sessions or
scheduled shell commands. Concurrent work can consume more allowance between
readings. The reserve cannot guarantee a specific final balance.

### 8.1 The `budget_exceeded` event

`spawn_budget_sampler` (`monitor.rs`) subscribes to the metrics tick and, on each
tick, re-checks budgets. When `enforce` is off it clears its de-dup state and does
nothing. When on, it compares each row's `exceeded` flag through `BudgetDedup`
(`crates/otto-usage/src/budget_dedup.rs`), which emits **exactly one** signal per
crossing:

- `Exceeded` — first tick a `(scope, key)` is above its cap.
- `Recovered` — it has dropped back below the cap.
- `NoChange` — no transition (no event).

Each non-`NoChange` signal broadcasts a `budget_exceeded` WS event:

```json
{ "type": "budget_exceeded", "workspace_id": "<id|''>", "provider": "<name|''>",
  "spend_usd": 42.5, "cap_usd": 40.0, "direction": "exceeded" }
```

- `direction` is `"exceeded"` or `"recovered"`.
- For a workspace cap, `provider` is empty; for a provider cap, `workspace_id` is empty.
- **Scope: `Everyone`** — all connected clients receive it (every admin should see it),
  not filtered per workspace.
- The daemon saves each crossing before broadcasting. Dismissal survives reopening Usage
  or restarting Otto. The standing status remains visible until spend drops below the cap.
- If the previous sample plus newly observed spend for today falls short of the cap,
  earlier activity explains the crossing. Usage labels that correction and keeps the
  alert quiet. A subsequent recovery lets a fresh crossing trigger a new alert.
- The `channels.notify_budget_exceeded` setting (default **off**) also routes it to
  Slack / Telegram via `otto-channels/improve_notify.rs`.

A dismissible banner at the top of Usage identifies the affected workspace or
provider. A `recovered` event replaces the alert with the new balance. The daemon-consultable `check_budget(ctx, workspace, provider)`
(`crate::budget`, also `BudgetGate::check`) returns a `BudgetVerdict` (`blocked` /
`exceeded` / `reason`) that callers can use to gate or warn on work; it is a no-op when
enforcement is off.

---

## 9. API / contract reference

The `status`, `summary`, `report`, `by-kind` and `limits` routes require Usage:View and respect the caller's scope. Claude checks also require the person's own credential and a visible login. Attribution, forecasting, metrics and configuration require root. Paths are under `/api/v1`. Authoritative
contract: `docs/contracts/api.md` (§ "Usage tracking & system metrics") and
`docs/contracts/ws.md` (Usage metrics tick A9 + `budget_exceeded`).

| Method & path | Request | Response |
|---|---|---|
| `GET /usage/status` | — | `UsageStatus` (available, enabled, binary, version, data_dir, retention_days, metrics_interval_secs, usage_rows, metric_rows, disk_bytes, priced_as_of). |
| `GET /usage/summary` | `days?` (def 30), `otto_only?` (def true) | `UsageSummary` (totals, providers, daily activity, sessions, by_kind and separate measured and unmetered session counts). |
| `GET /usage/report` | `days?`, `otto_only?`, `sessions_limit?`, `sessions_offset?`, `include?` | `UsageReport`. Use `include=unmetered_sessions` for session history. Limit and offset apply independently to each session list. |
| `GET /usage/by-kind` | `days?`, `otto_only?` | `FeatureUsage[]` (per-feature rollup). |
| `GET /usage/metrics` | `minutes?` (def 60) | `MetricPoint[]` (system metrics series). |
| `GET /usage/limits` | — | `LimitsResp` (remaining plan allowance per provider login; Usage:View, non-root sees only their own subscription profiles). See §6.2. |
| `PUT /usage/limits/claude-check` | `{key, enabled}` | `LimitsResp` (the opt-in switch for one Claude login; off by default). |
| `POST /usage/limits/claude-check/run` | `{key}` | `LimitsResp` (runs that login's own `claude` CLI `get_usage`; 400 while off). |
| `GET /usage/attribution` | `by?` (def `origin`), `days?` | `AttributionRow[]` (cost/tokens/sessions per work-graph dimension). |
| `POST /usage/forecast` | `ForecastReq {feature, provider, est_tokens?}` | `ForecastResp {projected_cost_usd, basis}`. |
| `PUT /usage/config` | partial `{enabled?, retention_days?, metrics_interval_secs?, clickhouse_path?}` | `UsageStatus` (applied live). |
| `POST /usage/install` | — | `UsageStatus` (installs ClickHouse, then activates; slow). |
| `GET /usage/budgets` | — | `UsageBudgetStatus` (config + live status rows). |
| `PUT /usage/budgets` | `UsageBudgetConfig` | `UsageBudgetStatus` (replace + persist). |
| `POST /ingest/usage` | `IngestUsageReq` + headers `X-Otto-Session` / `X-Otto-Token` | `204` always. |

**`POST /ingest/usage`** uses a dedicated ingestion token. It is *unauthenticated*
in the RBAC policy (Exempt) but gated by the **per-session ingest token** Otto sets on
the agent PTY (`X-Otto-Session` + `X-Otto-Token`, verified via
`manager.verify_ingest_token`). It lets injected provider hooks report a turn's tokens
without a user bearer token; the event is attributed to the named session, cost is
estimated when not supplied, and work-graph dims are flattened from the session's
`meta_json["work"]`. Any verification miss returns `204` (silent no-op).

**Config persistence keys** (SQLite `settings` table): `usage` (`UsageConfig`) and
`usage_budgets` (`UsageBudgetConfig`).

### 9.1 WebSocket ticks

| Event | When | Payload |
|---|---|---|
| `usage_metrics_tick` | After each `system_metrics` sample (only while sampling is wanted — see §7). | `{"type":"usage_metrics_tick","ts":"<UTC ISO-8601>"}` |
| `budget_exceeded` | On a budget crossing (enforcement on). | see §8.1 |

The UI subscribes to `usage_metrics_tick` and calls `usage.applyMetricsTick()`, which
triggers a **throttled** `/usage/metrics` refresh (ignores ticks within 10 s of the
last fetch) so sparklines update in near-real-time without blind polling.

---

## 10. Capabilities & limitations

**Capabilities**

- Real per-turn token capture for Claude Code, custom Claude accounts, Codex, Grok, Antigravity and Muse with **zero manual
  instrumentation** — survives resumes, channel sessions, and restarts — and for
  Threads on gemini, opencode and pi from the turn usage the agent reports.
- Four-class token breakdown + per-model USD cost estimate; attribution by provider,
  day, session, feature, and nine work-graph dimensions; pre-launch cost forecast.
- Live retention changes, live system-metrics sparklines, and opt-in spend budgets
  with a real-time crossing alert.
- Machine-wide picture (Otto + external usage), togglable.
- CSV / JSON exports for providers, daily, sessions, summary, and attribution.

**Limitations**

- **Cost estimates** can differ from a subscription bill. They use reported
  costs or a snapshot of model rates (`PRICED_AS_OF`). Some imports use the
  Opus rate for unknown models. Muse and some structured providers have
  token counts without prices.
- **Backfill depends on readable transcript history.** Runtime-only providers
  have no local transcript for Otto to import.
- Legacy Antigravity `.pb` archives are not imported; SQLite conversation histories are supported.
- **gemini / opencode / pi terminal sessions are not measured** (only their
  Threads are, §3.3.1). Structured threads with known owners participate in
  the per-person scope and carry the **Threads** feature label.
- **Codex attribution** depends on the native provider session ID. See §3.3
  for ownership grace and external attribution.
- Budgets approximate a calendar month with a rolling `window_days`; enforcement state
  is in-memory and resets on restart.

---

## 11. Security & permissions

- **Scoped dashboard.** Root sees all sessions. Other people with Usage:View
  see only their sessions and subscription profiles.
- **Per-session ingest only.** `/ingest/usage` is the sole exception — unauthenticated
  in policy but gated by the per-session ingest token; a bad token is a silent `204`.
- **Loopback by default.** Like the rest of `ottod`, served on `127.0.0.1:7700` unless
  a network listener is explicitly enabled.
- **No secrets stored.** Usage rows contain token *counts*, model ids, and cost — no
  prompt or completion text, no credentials. Transcript content is never copied into
  ClickHouse; only the parsed counts are.
- **Local data.** The ClickHouse data dir and cursor file live under the user's
  Application Support directory. Provider checks can contact the provider
  through its CLI. The ClickHouse installer downloads software. The optional ccusage comparison runs offline.
- **Budget gating** is advisory by default (`block_on_exceed` off) and never blocks
  work unless a root user opts into both `enforce` and `block_on_exceed`.

---

## 12. Troubleshooting

**Dashboard shows the "Set up usage tracking" card (ClickHouse not installed).**
`status.available` is false — the binary wasn't located. Click **Install ClickHouse**
(runs the official installer into `…/Otto/bin`, symlinks to `~/.local/bin`), or point
**"…or point at an existing binary"** at a `clickhouse` you already have and press
**Use** (issues `PUT /usage/config {enabled, clickhouse_path}`). After either, status
should flip to `available: true` with a version string. The engine never crashes when
the binary is missing — it just records nothing.

**Install seems to hang.** The download is hundreds of MB; `POST /usage/install` is
intentionally slow. Watch daemon logs (`/logs/daemon`) for
`usage: clickhouse installed at …`.

**Engine available but no usage appears.** Newly supported Grok, Antigravity,
and custom Claude roots backfill available history using its original dates.
Default Claude/Codex legacy baselines remain intact to avoid importing previously
counted turns twice. Check the date range and switch to **All** to include CLI
sessions not linked to Otto. Allow a scan interval (up to 20 seconds) for new turns.

**Usage appears under “Unattributed”.** Attribution requires the
exact provider session ID recorded by Otto. A shared working directory does not
establish ownership. Antigravity subagents can inherit their recorded parent/root
conversation's Otto attribution. Unmatched history remains visible in **All**.

**A session's cost shows "est."** The model id isn't in the rate table, so it was
priced at the conservative Opus fallback (`fallback_priced: true`). The number is an
estimate, not a provider invoice. Bump the rate table in `pricing.rs` for new models.

**Metrics sparklines are empty / "Collecting metrics…".** The sampler runs only while
`available()`; it needs ≥ 2 samples to draw a line. Wait one or two
`metrics_interval_secs` (default 60 s; first sample ~3 s after boot).

**Retention change didn't shrink storage immediately.** `MODIFY TTL` applies on the
next background merge; ClickHouse drops expired partitions lazily. `status.disk_bytes`
will fall once merges run.

**`budget_exceeded` never fires.** Enforcement must be on — set `enforce: true` (and
configure a non-zero cap). With enforcement off the sampler is a no-op. The event is
de-duped per crossing, so it fires once on the way over and once on recovery.

**Usage stopped updating; `GET /usage/status` shows `tailer.state: "stopped"`.**
The transcript tailer could not restore its checkpoint (`usage_tailer.json` is
corrupt), so it halted rather than re-reading history and double-counting; `cause`
says why. Move the file aside and restart the daemon: the next start re-seeds
existing files at their current size. `retrying` means a transient failure the
tailer is backing off from — it resumes by itself. (`tailer` is absent on a daemon
that does not report it.)

**Numbers look doubled after a crash.** Shouldn't happen — the byte-offset cursor
(`usage_tailer.json`) is the guard and is written atomically. If the cursor file is
deleted, the next startup re-seeds existing files to their current size (skipping
history), so you lose forward attribution for those files, not duplicate it.

---

## 13. Related docs

- **[Insights](./insights.md)** — the scheduled (daily / weekly / monthly) HTML usage
  reports are generated from this same `/usage/*` data; the `insight_ready` WS event
  and `/insights/*` routes sit alongside `/usage/*`.
- **[Daemon HTTP API](./daemon-http-api.md)** — auth, API tokens, and how to call
  `/usage/*` and subscribe to the WS ticks yourself.
- **Contracts (authoritative):** `docs/contracts/api.md` (§ Usage tracking & system
  metrics, § Insights) and `docs/contracts/ws.md` (Usage metrics tick A9,
  `budget_exceeded`).
- **Source:** `crates/otto-usage/`, `crates/otto-usage/src/tailer/driver.rs`,
  `crates/otto-server/src/routes/usage.rs`, `crates/otto-server/src/budget/`,
  `crates/otto-server/src/monitor.rs`,
  `ui/src/modules/usage/`.

## Per-session tokens on the Agents page

Each agent session's usage is visible where you work with it (review A5):

- **Pane details chip** — a *Usage* row, tokens first and cost second:
  *"2.1M tokens · $1.24"* (`GET /sessions/{id}/usage`, the session's whole
  recorded history; `null` = nothing recorded, so the row is simply absent).
  Loaded while the pane is focused, at most once a minute, and when the chip
  opens.
- **Sidebar** — *Sort: Tokens (most first, 30 days)* in the Agents sort menu,
  and a tokens/cost line in each row's tooltip
  (`GET /workspaces/{wid}/sessions/usage?days=30`; the daemon caches its
  rollup for 60 s). Sessions without usage keep their recent order after the
  rest.

Both need `Usage:View`; the per-session route also requires seeing the session
(owner or workspace admin), the workspace one returns only the sessions you
may see. With usage tracking unavailable the sort option is hidden.
