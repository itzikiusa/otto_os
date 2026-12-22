// Usage & metrics API and the reactive store the Usage dashboard reads.
// Root sees every session; a non-root caller
// holding Usage:View sees only the sessions they created (`scope: 'own'`).

import { api } from './client';
import { pollWhileVisible, type Poller } from '../poll';
import { toasts } from '../toast.svelte';
import { loadErrorText } from '../loadError';
import { exportCsv, downloadJson } from '../components/exporters';
import type { MetricPoint, UsageSummary, UsageReport, SessionUsage, CcusageCheck, UsageStatus, UsageConfigReq, UsageBudgetConfig, UsageBudgetStatus } from './types/usage';
export type * from './types/usage';
import { announceModule } from '../lazyModule';

/** Locally mark rows from the separate unmetered list. A measured zero remains zero. */
export type UsageHistoryRow = SessionUsage & { unmetered?: true };

/** Sessions the report page loads first (one past the 100 it shows, so it
 *  knows whether "Show more" has anything to fetch) vs the full export. */
const REPORT_PAGE_SESSIONS = 101;
const REPORT_FULL_SESSIONS = 1000;

/** Maximum time between background metrics refreshes driven by `applyMetricsTick`
 *  (capped poll fallback). Even if WS events come faster, we only re-fetch once
 *  per this window. */
const METRICS_REFRESH_THROTTLE_MS = 10_000;

class UsageStore {
  status: UsageStatus | null = $state(null);
  /** Replaced wholesale on every load — `$state.raw`: no deep proxy over
   *  thousands of model rows (it cost the Model view a 1.5 s frame). */
  summary: UsageSummary | null = $state.raw(null);
  /** Server payload, replaced wholesale on every fetch — `$state.raw`, no
   *  deep proxy over 180 points (X2). */
  metrics: MetricPoint[] = $state.raw([]);
  metricsError = $state<string | null>(null);
  /** Selected look-back window for usage rollups, in days. */
  days = $state(30);
  /** When true, show only sessions that ran inside Otto (exclude the user's own
   *  Claude/codex runs, recorded as "external"). */
  ottoOnly = $state(true);
  loading = $state(false);
  installing = $state(false);
  saving = $state(false);
  /** Usage budgets (caps + live spend status). Null until loaded. */
  budgets: UsageBudgetStatus | null = $state.raw(null);
  savingBudgets = $state(false);
  budgetsAt = $state<number | null>(null);
  budgetHistory = $state.raw<UsageSummary['daily_models']>();
  private historySeq = 0;

  // Load failures render INLINE with Retry (never a toast, never mistaken for
  // "ClickHouse isn't installed" / "no usage" / "no budgets").
  /** `/usage/status` failed — we don't know whether the engine is installed. */
  statusError = $state<string | null>(null);
  /** Summary/metrics failed while the engine IS available. */
  summaryError = $state<string | null>(null);
  budgetsError = $state<string | null>(null);

  /** Whether the caller is root. Non-root `Usage:View` holders get their own
   *  sessions (`summary.scope === 'own'`); the root-only metrics endpoint is
   *  never requested for them. Set by the page from `auth.isRoot`. */
  admin = $state(true);

  // --- Usage report (GET /usage/report) ------------------------------------
  report: UsageReport | null = $state.raw(null);
  /** `report` is the FULL shape (up to 1000 sessions + `daily_models`) —
   *  the page first loads a slim one (101 sessions, no day×model table) and
   *  upgrades on "Show more" / Download. */
  reportFull = $state(false);
  reportLoading = $state(false);
  reportError = $state<string | null>(null);
  private reportSeq = 0;

  // --- ccusage cross-check (POST /usage/ccusage-check, root) ----------------
  ccusage: CcusageCheck | null = $state.raw(null);
  ccusageRunning = $state(false);
  ccusageError = $state<string | null>(null);

  // --- Auto-refresh (visible Usage page only) -----------------------------------------------
  /** Whether the dashboard should auto-refresh the full summary on a timer. */
  autoRefresh = $state(true);
  private readers = 0;
  private reportReaders = 0;
  private statusSeq = 0;
  private loadSeq = 0;
  summaryAt = $state<number | null>(null);
  summaryOttoOnly = $state(true);
  summaryRevision = $state(0);
  private autoRefreshPoll: Poller | null = null;
  /** Default auto-refresh cadence in ms (mirrors the Brokers panel pattern). */
  static readonly AUTO_REFRESH_MS = 60_000;
  /** Warm-return SWR TTL for normal page opens (clear only on explicit Refresh). */
  static readonly SUMMARY_SWR_MS = 30_000;

  /** Request token for summary fetches: clicking 90d then 7d must never let
   *  the slower 90-day response land last under the "7d" label (or into a
   *  `-7d` CSV export). Every summary load bumps it; only the newest writes. */
  private summarySeq = 0;
  /** Summaries already loaded, by window + scope: a range click back to one
   *  shows it at once with no request. Emptied by `loadAll` (open, Refresh,
   *  auto-refresh), which reloads the current one. */
  private summaries = new Map<string, { value: UsageSummary; at: number }>();

  /** All ranges, reports and provider labels belong to one signed-in user.
   *  Dropping the displayed rows alone lets an old response refill the cache. */
  private authEpoch = 0;
  resetAuthContext(): void {
    ++this.authEpoch;
    ++this.summarySeq;
    ++this.statusSeq;
    ++this.reportSeq;
    ++this.loadSeq;
    ++this.budgetsSeq;
    ++this.historySeq;
    this.budgetsAt = null;
    this.budgetHistory = undefined;
    this.summaries.clear();
    this.status = this.summary = this.report = this.budgets = this.ccusage = null;
    this.statusError = this.summaryError = this.reportError = this.budgetsError = this.ccusageError = null;
    this.summaryAt = null;
    this.loading = this.reportLoading = this.ccusageRunning = this.reportFull = false;
    this.savingBudgets = this.installing = this.saving = this.owed = false;
    this.ottoOnly = true;
    this.metrics = [];
    this.metricsError = null;
    this.metricsFetching = false;
    this.lastMetricsFetch = 0;
  }

  /** Settings or budgets were saved in another window while one is saved here. */
  private owed = false;
  /** …otherwise read them now, with no loading state. The numbers on screen
   *  stay, unless the change took them away (titles switched off) or brought
   *  them (the engine was installed). */
  async follow(): Promise<void> {
    this.owed = this.saving || this.installing || this.savingBudgets;
    if (this.owed) return;
    const epoch = this.authEpoch;
    const was = this.status?.available;
    const report = this.report;
    await Promise.all([this.loadStatus(true), this.admin ? this.loadBudgets(true, true) : undefined]);
    if (epoch !== this.authEpoch || !this.readers || !this.status) return;
    const engine = this.status.available !== was;
    if (this.reportReaders) {
      if (this.status.available && (engine || (report && !this.report))) await this.loadReport();
    } else if (engine || (this.status.available && !this.summary && !this.loading)) await this.loadAll();
  }
  private settleOwed(): void {
    if (this.owed) void this.follow();
  }

  // --- Metrics-tick throttle -----------------------------------------------
  private lastMetricsFetch = 0;
  metricsFetching = $state(false);
  /** Mounted readers of `metrics` (the Usage page). The `usage_metrics_tick`
   *  refetch runs only while one is mounted — it used to refetch 180 minutes of
   *  points every minute for the app's lifetime after one visit (SF-10). */
  private metricsSubscribers = 0;

  /** Register a mounted reader of `metrics`; call the returned fn on unmount. */
  watchMetrics(): () => void {
    this.metricsSubscribers += 1;
    let released = false;
    return () => {
      if (released) return;
      released = true;
      this.metricsSubscribers = Math.max(0, this.metricsSubscribers - 1);
    };
  }

  /** Query string shared by every summary fetch (window + scope). */
  private summaryQuery(): string {
    return `days=${this.days}&otto_only=${this.ottoOnly}`;
  }

  private acceptStatus(status: UsageStatus): void {
    if (status.retain_session_titles === false && this.status?.retain_session_titles !== false) {
      // Do not keep a previously visible title in cached tables or downloads
      // when the first refresh after opting out fails.
      this.summaries.clear();
      this.summary = this.report = null;
      this.summaryAt = null;
      ++this.reportSeq;
      this.reportFull = this.reportLoading = false;
    }
    this.status = status;
  }

  // After opting out, even a different range can still have a GET in flight
  // from before the save. Never join such a read for display or export.
  private get requireFreshRead(): boolean {
    return this.saving || this.installing || this.status?.retain_session_titles === false;
  }

  async loadStatus(fresh = false): Promise<void> {
    const mine = ++this.statusSeq;
    try {
      const status = await api.get<UsageStatus>('/usage/status', undefined, { noDedupe: fresh || this.requireFreshRead });
      if (mine !== this.statusSeq) return;
      this.acceptStatus(status);
      this.statusError = null;
    } catch (e) {
      if (mine === this.statusSeq) this.statusError = loadErrorText(e);
    }
  }

  /** Load status + (when available) the summary for the current window. The
   *  root-only system metrics load when the page shows System load
   *  (`loadMetrics`), never on open. Pass `{ force: false }` on normal mounts
   *  to serve a fresh (<30 s) cached summary without wiping or waking ClickHouse. */
  async loadAll(opts: { force?: boolean } = {}): Promise<void> {
    const force = opts.force ?? true;
    const key = this.summaryQuery();
    if (!force) {
      const cached = this.summaries.get(key);
      const summaryFresh = !!cached && Date.now() - cached.at < UsageStore.SUMMARY_SWR_MS;
      const budgetsFresh = !this.admin || (this.budgetsAt !== null && Date.now() - this.budgetsAt < UsageStore.SUMMARY_SWR_MS);
      if (this.status?.available && summaryFresh && budgetsFresh) {
        ++this.summarySeq; // retire a range read started before returning to this cached view
        if (this.summary !== cached.value || this.summaryError) this.acceptSummary(key, cached.value, cached.at);
        this.loading = false;
        return;
      }
    }
    const load = ++this.loadSeq;
    const mine = ++this.summarySeq;
    if (force) this.summaries.clear();
    this.loading = true;
    const budgets = this.admin ? this.loadBudgets(false) : Promise.resolve();
    // Keep status + summary concurrent. An early scope click while status
    // is unknown cannot issue its own read, so re-check the query afterwards.
    const pending = this.status?.available !== false
      ? api.get<UsageSummary>(`/usage/summary?${key}`, undefined, { noDedupe: force || this.requireFreshRead })
          .then((value) => ({ ok: true as const, value }), (err: unknown) => ({ ok: false as const, err }))
      : null;
    try {
      await this.loadStatus();
      if (load !== this.loadSeq) return;
      if (this.status?.available) {
        if (this.metricsSubscribers > 0) void this.loadMetrics();
        if (mine !== this.summarySeq) return;
        if (!pending || this.summaryQuery() !== key) {
          await this.refreshSummary();
          return;
        }
        const result = await pending;
        if (mine !== this.summarySeq) return;
        if (!result.ok) throw result.err;
        this.acceptSummary(key, result.value);
      } else if (this.status?.enabled && this.status.outage_since) {
        // A recovering database is still configured. Keep only this login's
        // last confirmed snapshot with its original capture time and scope.
        if (mine === this.summarySeq) this.summaryError = 'Usage database unavailable. Otto is retrying.';
      } else if (this.status) {
        ++this.summarySeq;
        this.summary = null;
        this.summaryAt = null;
        this.metrics = [];
        this.loading = false;
      }
    } catch (e) {
      if (mine === this.summarySeq) this.summaryError = loadErrorText(e);
    } finally {
      if (mine === this.summarySeq) this.loading = false;
      await budgets;
      if (load === this.loadSeq && this.admin && !this.budgetsError) void this.refreshBudgetHistory();
    }
  }

  private acceptSummary(key: string, value: UsageSummary, at = Date.now()): void {
    this.summaries.set(key, { value, at });
    this.summaryAt = at;
    this.summaryOttoOnly = this.admin ? key.endsWith('&otto_only=true') : true;
    this.summary = value;
    ++this.summaryRevision;
    this.summaryError = null;
  }

  /** System CPU/RAM samples (root-only) — loaded by the System load view. */
  async loadMetrics(background = false): Promise<void> {
    if (!this.admin || this.metricsFetching) return;
    const epoch = this.authEpoch;
    this.metricsFetching = true;
    this.lastMetricsFetch = Date.now();
    try {
      const points = await (background ? api.bg : api).get<MetricPoint[]>('/usage/metrics?minutes=180');
      if (epoch !== this.authEpoch) return;
      this.metrics = points;
      this.metricsError = null;
    } catch (e) {
      if (epoch === this.authEpoch) this.metricsError = loadErrorText(e);
    } finally {
      if (epoch === this.authEpoch) this.metricsFetching = false;
    }
  }

  /** Load the budget config + live spend status (root-only). */
  private budgetsSeq = 0;

  /** A provider cap always counts Otto spend in its own rolling window.
   *  Reuse a matching dashboard read, otherwise fetch only for configured caps. */
  private async refreshBudgetHistory(): Promise<void> {
    const mine = ++this.historySeq;
    const budget = this.budgets;
    this.budgetHistory = undefined;
    if (!budget?.rows?.some(row => row.scope === 'provider') || budget.spend_unavailable || !this.status?.available) return;
    const days = budget.config.window_days;
    const fresh = this.summaryAt !== null && Date.now() - this.summaryAt < UsageStore.AUTO_REFRESH_MS;
    if (fresh && this.summary && this.summaryOttoOnly && !this.summaryError && this.summary.days >= days) {
      this.budgetHistory = this.summary.daily_models;
      return;
    }
    try {
      const history = await api.get<UsageSummary>(`/usage/summary?days=${days}&otto_only=true`);
      if (mine === this.historySeq) this.budgetHistory = history.daily_models;
    } catch {
      // An unavailable projection must never replace the measured balance.
      if (mine === this.historySeq) this.budgetHistory = undefined;
    }
  }

  async loadBudgets(withHistory = true, fresh = false): Promise<void> {
    const mine = ++this.budgetsSeq;
    try {
      const next = await api.get<UsageBudgetStatus>('/usage/budgets', undefined, { noDedupe: fresh });
      if (mine !== this.budgetsSeq || this.savingBudgets) return;
      this.budgets = next;
      this.budgetsAt = Date.now();
      this.budgetsError = null;
      if (withHistory) void this.refreshBudgetHistory();
    } catch (e) {
      if (mine !== this.budgetsSeq || this.savingBudgets) return;
      // Non-fatal: the dashboard still renders; the Budgets panel shows why.
      this.budgetsError = loadErrorText(e);
    }
  }

  /** Persist the budget config and refresh the status. */
  async saveBudgets(cfg: UsageBudgetConfig): Promise<boolean> {
    const epoch = this.authEpoch;
    this.savingBudgets = true;
    ++this.budgetsSeq;
    try {
      const next = await api.put<UsageBudgetStatus>('/usage/budgets', cfg);
      if (epoch !== this.authEpoch) return false;
      this.budgets = next;
      this.budgetsAt = Date.now();
      this.budgetsError = null;
      void this.refreshBudgetHistory();
      toasts.success('Budgets saved');
      return true;
    } catch (e) {
      toasts.error('Couldn’t save budgets', loadErrorText(e));
      return false;
    } finally {
      if (epoch === this.authEpoch) {
        // Ignore refreshes begun before or during this mutation.
        ++this.budgetsSeq;
        this.savingBudgets = false;
        this.settleOwed();
      }
    }
  }

  async setDays(days: number): Promise<void> {
    this.days = days;
    await (this.reportReaders > 0 ? this.loadReport() : this.refreshSummary());
  }

  /** Toggle the Otto-only vs all-sessions view and reload. */
  async setOttoOnly(ottoOnly: boolean): Promise<void> {
    this.ottoOnly = ottoOnly;
    await (this.reportReaders > 0 ? this.loadReport() : this.refreshSummary());
  }

  /** Load the ccusage-style report for the current window + scope. Slim by
   *  default (the page renders ≤100 sessions and never the day×model table);
   *  `full` (export / "Show more", via `fullReport`) asks for the export's shape. */
  async loadReport(full = false): Promise<void> {
    const mine = ++this.reportSeq;
    this.reportLoading = true;
    const shape = full ? `sessions_limit=${REPORT_FULL_SESSIONS}&include=daily_models` : `sessions_limit=${REPORT_PAGE_SESSIONS}`;
    try {
      const r = await api.get<UsageReport>(`/usage/report?${this.summaryQuery()}&${shape}`, undefined, { noDedupe: this.requireFreshRead });
      if (mine !== this.reportSeq) return;
      this.report = r;
      this.reportFull = full;
      this.reportError = null;
    } catch (e) {
      if (mine === this.reportSeq) this.reportError = loadErrorText(e);
    } finally {
      if (mine === this.reportSeq) this.reportLoading = false;
    }
  }

  /** The full report (export / "Show more"), loading it once if the current
   *  one is the slim page shape. `null` when the load failed. */
  async fullReport(): Promise<UsageReport | null> {
    const days = this.days;
    const ottoOnly = this.ottoOnly;
    const matches = () => this.report?.days === days && this.report.otto_only === ottoOnly;
    if (!this.reportFull || !matches() || this.reportError || this.reportLoading) await this.loadReport(true);
    return this.days === days && this.ottoOnly === ottoOnly && this.reportFull && matches()
      && !this.reportError && !this.reportLoading ? this.report : null;
  }

  /** Opt-in: run `npx ccusage` through the daemon and compare (root only).
   *  A run that executes but fails comes back as `ran=false` + `error`; a
   *  request failure (timeout, 403…) lands in `ccusageError`. */
  async runCcusage(days: number): Promise<void> {
    if (this.ccusageRunning) return;
    const epoch = this.authEpoch;
    this.ccusageRunning = true;
    this.ccusageError = null;
    try {
      const check = await api.post<CcusageCheck>('/usage/ccusage-check', { days });
      if (epoch === this.authEpoch) this.ccusage = check;
    } catch (e) {
      if (epoch === this.authEpoch) this.ccusageError = loadErrorText(e);
    } finally {
      if (epoch === this.authEpoch) this.ccusageRunning = false;
    }
  }

  /** Group, scope and date always describe the accepted snapshot. */
  exportName(group: string, extension = 'csv'): string {
    const scope = this.summary?.scope === 'own' ? 'own' : this.summaryOttoOnly ? 'otto' : 'all';
    const dt = this.summaryAt === null ? null : new Date(this.summaryAt);
    const date = dt && !Number.isNaN(dt.getTime()) ? dt.toISOString().slice(0, 10) : 'undated';
    return `otto-${group}-${this.summary?.days}d-${scope}-${date}.${extension}`;
  }

  /** Export the model rollup as CSV. */
  async exportModelsCsv(): Promise<boolean> {
    const models = this.summary?.models ?? [];
    if (models.length === 0) return false;
    return exportCsv(
      models.map((m) => ({
        provider: m.provider,
        model: m.model,
        events: m.events,
        input_tokens: m.input_tokens,
        output_tokens: m.output_tokens,
        cache_read_tokens: m.cache_read_tokens,
        cache_write_tokens: m.cache_write_tokens,
        total_tokens: m.total_tokens,
        cost_usd: m.cost_usd,
      })),
      this.exportName('usage-models'),
    );
  }

  // --- Auto-refresh toggle (mirrors Brokers pattern) -----------------------

  /** A background dashboard may be unmounted without losing the person's
   *  refresh choice. Never pull a whole report after its table is closed. */
  watchPage(): () => void {
    this.readers++;
    this.setAutoRefresh(this.autoRefresh);
    return () => {
      if (--this.readers === 0) {
        this.autoRefreshPoll?.stop();
        this.autoRefreshPoll = null;
      }
    };
  }

  watchReport(): () => void {
    this.reportReaders++;
    void this.loadReport();
    return () => { this.reportReaders--; };
  }

  /** Fire only while a reader is on screen. */
  setAutoRefresh(on: boolean): void {
    this.autoRefresh = on;
    if (on && this.readers) {
      // Shared poll chain: no overlapping loadAll, paused while hidden.
      this.autoRefreshPoll ??= pollWhileVisible(() => {
        if (this.reportReaders) return this.reportLoading ? undefined : this.loadReport(this.reportFull);
        return this.loading ? undefined : this.loadAll();
      }, {
        ms: UsageStore.AUTO_REFRESH_MS,
        immediate: false,
      });
    } else {
      this.autoRefreshPoll?.stop();
      this.autoRefreshPoll = null;
    }
  }

  // --- WS event handler (usage_metrics_tick) --------------------------------

  /** Called by the events client when a `usage_metrics_tick` WS event arrives.
   *  Refreshes the metrics sparkline in near-real-time; throttled so a burst of
   *  ticks doesn't hammer the API. Kept as a capped fallback even if ticks stop. */
  applyMetricsTick(): void {
    if (!this.status?.available || !this.admin) return;
    if (this.metricsSubscribers === 0) return;
    if (typeof document !== 'undefined' && document.visibilityState === 'hidden') return;
    const now = Date.now();
    if (now - this.lastMetricsFetch < METRICS_REFRESH_THROTTLE_MS) return;
    void this.loadMetrics(true);
  }

  private async refreshSummary(): Promise<void> {
    if (!this.status?.available && this.status?.enabled && this.status.outage_since) return this.loadAll();
    if (!this.status?.available) return;
    const mine = ++this.summarySeq;
    const key = this.summaryQuery();
    const known = this.summaries.get(key);
    if (known && Date.now() - known.at < UsageStore.AUTO_REFRESH_MS) {
      this.acceptSummary(key, known.value, known.at);
      this.loading = false;
      return;
    }
    this.loading = true;
    try {
      const summary = await api.get<UsageSummary>(`/usage/summary?${key}`, undefined, { noDedupe: this.requireFreshRead });
      if (mine === this.summarySeq) this.acceptSummary(key, summary);
    } catch (e) {
      if (mine === this.summarySeq) this.summaryError = loadErrorText(e);
    } finally {
      if (mine === this.summarySeq) this.loading = false;
    }
  }

  // --- Export helpers -------------------------------------------------------

  /** Export the provider rollup as CSV. */
  async exportProvidersCsv(): Promise<boolean> {
    if (!this.summary) return false;
    return exportCsv(
      this.summary.providers.map((p) => ({
        provider: p.provider,
        events: p.events,
        input_tokens: p.input_tokens,
        output_tokens: p.output_tokens,
        cache_read_tokens: p.cache_read_tokens,
        cache_write_tokens: p.cache_write_tokens,
        total_tokens: p.total_tokens,
        cost_usd: p.cost_usd,
      })),
      this.exportName('usage-providers'),
    );
  }

  /** Export the daily rollup as CSV. */
  async exportDailyCsv(): Promise<boolean> {
    if (!this.summary) return false;
    return exportCsv(
      this.summary.daily.map((d) => ({
        day: d.day,
        events: d.events,
        input_tokens: d.input_tokens,
        output_tokens: d.output_tokens,
        cache_read_tokens: d.cache_read_tokens,
        cache_write_tokens: d.cache_write_tokens,
        total_tokens: d.total_tokens,
        cost_usd: d.cost_usd,
      })),
      this.exportName('usage-daily'),
    );
  }

  /** Export the top-sessions table as CSV. */
  async exportSessionsCsv(sessions: UsageHistoryRow[] | undefined = this.summary?.sessions, file = this.exportName('usage-sessions')): Promise<boolean> {
    if (!sessions?.length) return false;
    return exportCsv(
      sessions.map((s) => ({
        session_id: s.session_id,
        title: s.title ?? '',
        kind: s.kind ?? '',
        workspace: s.workspace_name ?? '',
        provider: s.provider_slug || s.provider,
        provider_family: s.provider,
        account: s.account_label ?? '',
        model: s.model,
        measurement: s.unmetered ? 'unmetered' : 'measured',
        events: s.unmetered ? '' : s.events,
        input_tokens: s.unmetered ? '' : s.input_tokens,
        output_tokens: s.unmetered ? '' : s.output_tokens,
        cache_read_tokens: s.unmetered ? '' : s.cache_read_tokens,
        cache_write_tokens: s.unmetered ? '' : s.cache_write_tokens,
        total_tokens: s.unmetered ? '' : s.total_tokens,
        cost_usd: s.unmetered ? '' : s.cost_usd,
        fallback_priced: s.unmetered ? '' : s.fallback_priced ? 'yes' : 'no',
        first_active: s.first_active ?? '',
        last_active: s.last_active,
        historical: s.historical ? 'yes' : 'no',
      })),
      file,
    );
  }

  /** Export the by-kind (feature) rollup as CSV. */
  async exportFeaturesCsv(): Promise<boolean> {
    if (!this.summary) return false;
    return exportCsv(
      this.summary.by_kind.map((f) => ({
        feature: f.feature,
        sessions: f.sessions,
        events: f.events,
        input_tokens: f.input_tokens,
        output_tokens: f.output_tokens,
        cache_read_tokens: f.cache_read_tokens,
        cache_write_tokens: f.cache_write_tokens,
        total_tokens: f.total_tokens,
        cost_usd: f.cost_usd,
      })),
      this.exportName('usage-features'),
    );
  }

  /** Export the full summary payload as JSON (for programmatic consumption). */
  async exportSummaryJson(): Promise<boolean> {
    if (!this.summary) return false;
    return downloadJson(this.summary, this.exportName('usage-summary', 'json'));
  }

  /** Install/update ClickHouse via the official installer (large download). */
  async install(): Promise<void> {
    if (this.installing) return;
    const epoch = this.authEpoch;
    this.installing = true;
    toasts.info('Installing ClickHouse…', 'Downloading the engine — this can take a few minutes.');
    try {
      const next = await api.post<UsageStatus>('/usage/install', {});
      if (epoch !== this.authEpoch) return;
      this.acceptStatus(next);
      if (next.available) {
        toasts.success('ClickHouse ready', next.version ?? 'installed');
        await this.loadAll();
      } else {
        toasts.error('Install finished but engine is not available', 'Check daemon logs.');
      }
    } catch (e) {
      toasts.error('Couldn’t install', loadErrorText(e));
    } finally {
      if (epoch === this.authEpoch) {
        this.installing = false;
        this.settleOwed();
      }
    }
  }

  /** False when the daemon refused (the sheet stays open with the edits). */
  async saveConfig(req: UsageConfigReq): Promise<boolean> {
    const epoch = this.authEpoch;
    this.saving = true;
    try {
      const next = await api.put<UsageStatus>('/usage/config', req);
      if (epoch !== this.authEpoch) return false;
      this.acceptStatus(next);
      toasts.success('Usage settings saved');
      // Opting out clears both views. A mounted Report does not remount
      // to request its replacement, and automatic refresh can be off.
      await Promise.all([this.loadAll(), this.reportReaders && next.available ? this.loadReport() : undefined]);
      return true;
    } catch (e) {
      toasts.error('Couldn’t save', loadErrorText(e));
      return false;
    } finally {
      if (epoch === this.authEpoch) {
        this.saving = false;
        this.settleOwed();
      }
    }
  }
}

export const usage = new UsageStore();
if (typeof window !== 'undefined') window.addEventListener('otto:auth-changed', () => usage.resetAuthContext());
// Routed by `peek()` in lib/events.svelte.ts (perf G2): let it see this store
// however it was first imported.
announceModule('usage', usage);
