import { getCollator, getDateTimeFormat } from '../../lib/intlCache.ts';
import { SvelteMap } from 'svelte/reactivity';
import { insightsApi } from '../../lib/api/insights';
import type { InsightKind, InsightReport, InsightRunPeriod, InsightsConfig } from '../../lib/api/types';
import { confirmer } from '../../lib/confirm.svelte';
import { insightsReadError } from '../../lib/insightsReadError';
import { loadErrorText } from '../../lib/loadError';
import { safeJsonParseResult } from '../../lib/safeJson.ts';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';
import { capabilitiesApi, type ModuleCapability } from './capabilities';
import { indexPathFrom, parseIndex, periodKey, siblingPath, type InsightsIndex } from './insightsParse';
import { runPollDelay } from './runPoll';

export type InsightsFilter = 'all' | InsightKind;
export const INSIGHTS_LIST_PAGE = 200;

function localReportKey(period: InsightRunPeriod, offset: number): string {
  const start = new Date();
  start.setHours(0, 0, 0, 0);
  if (period === 'day') start.setDate(start.getDate() - offset);
  else if (period === 'week') start.setDate(start.getDate() - ((start.getDay() + 6) % 7) - offset * 7);
  else {
    start.setDate(1);
    start.setMonth(start.getMonth() - offset);
  }
  const end = new Date(start);
  if (period === 'week') end.setDate(end.getDate() + 6);
  else if (period === 'month') {
    end.setMonth(end.getMonth() + 1);
    end.setDate(0);
  }
  const ymd = (d: Date) =>
    `${d.getFullYear()}${String(d.getMonth() + 1).padStart(2, '0')}${String(d.getDate()).padStart(2, '0')}`;
  return `${period === 'day' ? 'daily' : period === 'week' ? 'weekly' : 'monthly'}:${ymd(start)}_${ymd(end)}`;
}

const INSIGHTS_SHORT_DATE_FMT = getDateTimeFormat(undefined, { weekday: 'short', day: 'numeric', month: 'short' });
const INSIGHTS_COLLATOR = getCollator();

function shortDate(iso: string): string {
  const d = new Date(`${iso}T00:00:00`);
  return Number.isNaN(d.getTime()) ? iso : INSIGHTS_SHORT_DATE_FMT.format(d);
}

function periodShort(r: InsightReport): string {
  return r.period_start === r.period_end
    ? shortDate(r.period_start)
    : `${shortDate(r.period_start)} – ${shortDate(r.period_end)}`;
}

/** Merge reports deduplicated by `periodKey`, keeping strict newest-first
 *  chronological order so deep-linking an older report never distorts period
 *  comparisons when intervening pages load later (UX #119). */
export function mergeReportsSorted(existing: InsightReport[], incoming: InsightReport[]): InsightReport[] {
  const byKey = new Map<string, InsightReport>();
  for (const r of existing) byKey.set(periodKey(r), r);
  for (const r of incoming) byKey.set(periodKey(r), r);
  return [...byKey.values()].sort(
    (a, b) =>
      INSIGHTS_COLLATOR.compare(b.period_end, a.period_end) ||
      INSIGHTS_COLLATOR.compare(b.period_start, a.period_start) ||
      INSIGHTS_COLLATOR.compare(b.kind, a.kind),
  );
}

class CapabilitiesStore {
  private request = 0;
  caps: ModuleCapability[] = $state.raw([]);
  loading = $state(true);
  loadedOnce = $state(false);
  loadErr = $state('');
  expanded = $state<Set<string>>(new Set());

  async load(force = false): Promise<void> {
    const request = ++this.request;
    const background = !force && this.loadedOnce;
    if (!background) {
      this.loading = true;
      this.loadErr = '';
    }
    try {
      const caps = await capabilitiesApi.list();
      if (request !== this.request) return;
      this.caps = caps;
      this.loadErr = '';
      this.loadedOnce = true;
    } catch (e) {
      if (request === this.request) this.loadErr = insightsReadError('health', e);
    } finally {
      if (request === this.request) this.loading = false;
    }
  }

  toggle(feature: string): void {
    const next = new Set(this.expanded);
    if (next.has(feature)) next.delete(feature);
    else next.add(feature);
    this.expanded = next;
  }

  resetForTests(): void {
    this.request++;
    this.caps = [];
    this.loading = true;
    this.loadedOnce = false;
    this.loadErr = '';
    this.expanded = new Set();
  }
}

class InsightsStore {
  reports: InsightReport[] = $state.raw([]);
  loading = $state(true);
  loadedOnce = $state(false);
  loadError: string | null = $state(null);
  hasMoreReports = $state(false);
  archiveOffset = 0;
  loadingMore = $state(false);
  olderError: string | null = $state(null);
  index: InsightsIndex = $state({ series: [], ledger: new Map() });
  /** Fine-grained O(1) reactive summary store (zero full-object spreads). */
  readonly fullMdMap = new SvelteMap<string, string>();
  /** Plain record mirror kept in sync in-place for index-style readers. */
  fullMd: Record<string, string> = {};
  /** Why a report's summary file could not be read, by report key: the reader
   *  says so with Retry instead of showing a blank preview. */
  summaryError: Record<string, string> = $state.raw({});
  /** Summary reads in flight, by report key: one read per key at a time, a
   *  read superseded (Retry, a new report) never lands, and Retry says it runs. */
  readonly summaryReads = new SvelteMap<string, Promise<string>>();
  schedule = $state<InsightsConfig | null>(null);
  /** Deep-linked older routeKey lookup currently in flight (outside loaded archive). */
  routeLoadingKey: string | null = $state(null);
  routeError: Record<string, string> = $state.raw({});
  private summaryRevision = new Map<string, string>();

  filter: InsightsFilter = $state('all');
  selectedKey: string | null = $state(null);
  listShown = $state(INSIGHTS_LIST_PAGE);

  runChoice = $state('day:1');
  running = $state(false);
  runFailKind = $state<'start' | 'ended' | null>(null);
  runFailReason: string | null = $state(null);
  endedRunId: string | null = $state(null);
  pollRunId: string | null = $state(null);
  pollCount = $state(0);
  pollStartedAt = $state(Date.now());
  /** Last status-verification error during an active run poll (null when healthy). */
  pollError: string | null = $state(null);
  stoppingRun = $state(false);

  private pollReportKey: string | null = null;
  private reportBeforeRun: string | null | undefined;
  private pollTimer: ReturnType<typeof setTimeout> | null = null;
  private pollVisHandler: (() => void) | null = null;
  private fallbackLoadTimer: ReturnType<typeof setTimeout> | null = null;
  private pollGoneTicks = 0;
  private reportsRequest = 0;
  private archiveRevision = 0;
  private archiveHead: string[] = [];
  /** An older page on its way: a refresh behind the page lets it land first. */
  private olderRead: Promise<void> | null = null;
  private restoreRequest = 0;
  private scheduleRequest = 0;
  private indexRequest = 0;
  private routeLookupSeq = 0;
  private routeChecked = new Set<string>();

  setFilter(next: InsightsFilter): void {
    if (this.filter === next) return;
    this.filter = next;
    this.listShown = INSIGHTS_LIST_PAGE;
  }

  revealReport(index: number): void {
    if (index < 0) return;
    if (index >= this.listShown || index < Math.min(this.reports.length, this.listShown) - INSIGHTS_LIST_PAGE) {
      this.listShown = (Math.floor(index / INSIGHTS_LIST_PAGE) + 1) * INSIGHTS_LIST_PAGE;
    }
  }

  private reportRevisionKey(r: InsightReport): string {
    return `${r.created_at ?? ''}|${r.html_path ?? ''}|${r.summary ?? ''}`;
  }

  /** A report that reads the same stays the same object, so a refresh behind
   *  the page never resets what is open in it. */
  private keepUnchanged(incoming: InsightReport[]): InsightReport[] {
    const shown = new Map(this.reports.map((r) => [periodKey(r), r]));
    return incoming.map((r) => {
      const was = shown.get(periodKey(r));
      return was && this.reportRevisionKey(was) === this.reportRevisionKey(r) ? was : r;
    });
  }

  private invalidateChangedSummaries(reports: InsightReport[]): void {
    let nextErrors: Record<string, string> | null = null;
    for (const r of reports) {
      const k = periodKey(r);
      const rev = this.reportRevisionKey(r);
      const prevRev = this.summaryRevision.get(k);
      if (prevRev !== undefined && prevRev !== rev) {
        this.fullMdMap.delete(k);
        delete this.fullMd[k];
        this.summaryReads.delete(k);
        this.summaryRevision.delete(k);
        if (k in this.summaryError) {
          nextErrors ??= { ...this.summaryError };
          delete nextErrors[k];
        }
      }
    }
    if (nextErrors) this.summaryError = nextErrors;
  }

  /** Resolves false when the reports couldn't be read. */
  async load(routeKey: string | null = null, forceSpinner = false, refreshSchedule = true): Promise<boolean> {
    const request = ++this.reportsRequest;
    const background = !forceSpinner && this.loadedOnce;
    if (!background) {
      this.loading = true;
      this.loadError = null;
    }
    if (refreshSchedule) {
      const schedule = ++this.scheduleRequest;
      void insightsApi.getConfig().then(
        (c) => { if (schedule === this.scheduleRequest) this.schedule = c; },
        () => { if (schedule === this.scheduleRequest) this.schedule = null; },
      );
    }
    try {
      const listed = await insightsApi.listReports();
      if (background) await this.olderRead;
      if (request !== this.reportsRequest) return true;
      const next = this.keepUnchanged(listed);
      this.loadError = null;
      // Page offsets and completed deep-link lookups belong to this
      // archive snapshot. A shortened or reordered first page resets the tail.
      this.archiveRevision++;
      this.loadingMore = false;
      if (!background) this.olderError = null;
      this.routeChecked.clear();
      this.routeLookupSeq++;
      this.routeLoadingKey = null;
      // Preserve an already loaded tail when the only change is newly
      // published reports at the front. Count them in the next offset.
      const keys = next.map(r => periodKey(r));
      const added = keys.indexOf(this.archiveHead[0]);
      const before = this.reports;
      const keepTail = background && this.archiveOffset > this.archiveHead.length &&
        keys.length >= this.archiveHead.length && added >= 0 &&
        keys.slice(added).every((key, i) => key === this.archiveHead[i]);
      this.archiveHead = keys;
      if (keepTail) {
        this.archiveOffset += added;
        this.reports = mergeReportsSorted(this.reports, next);
      } else {
        this.reports = mergeReportsSorted([], next);
        this.archiveOffset = next.length;
        this.hasMoreReports = next.length === INSIGHTS_LIST_PAGE;
        this.listShown = INSIGHTS_LIST_PAGE;
        // What is being read stays open: a linked report older than this page.
        if (background && this.hasMoreReports) {
          const oldest = next[next.length - 1].period_end;
          const open = before.filter((r) => [routeKey, this.selectedKey].includes(periodKey(r)) && r.period_end < oldest);
          if (open.length) this.reports = mergeReportsSorted(this.reports, open);
        }
      }
      if (routeKey && !this.reports.some((r) => periodKey(r) === routeKey)) {
        // The archive succeeded. A separate linked report may need its own Retry.
        await this.ensureRouteReport(routeKey);
        if (request !== this.reportsRequest) return true;
      }
      this.invalidateChangedSummaries(this.reports);
      this.loadedOnce = true;
      void this.loadIndex();
      return true;
    } catch (e) {
      // A failed refresh keeps the listed reports; the page says so above them, with Retry.
      if (request === this.reportsRequest) this.loadError = insightsReadError('reports', e);
      return false;
    } finally {
      if (request === this.reportsRequest) this.loading = false;
    }
  }

  /** Something changed elsewhere (a run began or ended, a report was published,
   *  the schedule was saved) or events were missed: read again behind the page.
   *  No loading state; a failed read keeps what is shown and resolves false. */
  async follow(routeKey: string | null): Promise<boolean> {
    const schedule = ++this.scheduleRequest;
    const config = insightsApi.getConfig().then(
      (c) => { if (schedule === this.scheduleRequest) this.schedule = c; return true; },
      () => false,
    );
    const [reports, saved] = await Promise.all([this.load(routeKey, false, false), config, this.pollRunId ? undefined : this.restoreActiveRun(true)]);
    return reports && saved;
  }

  mount(routeKey: string | null): void {
    if (!this.loadedOnce) {
      void this.load(routeKey, true);
      void this.restoreActiveRun();
      return;
    }
    void this.load(routeKey, false);
    if (!this.pollRunId) void this.restoreActiveRun();
  }

  async loadOlderReports(windowEnd: number, filteredLen: number): Promise<void> {
    if (this.loadingMore) return;
    if (windowEnd < filteredLen) {
      this.olderError = null;
      this.listShown = windowEnd + INSIGHTS_LIST_PAGE;
      return;
    }
    const read = this.readOlder(windowEnd);
    this.olderRead = read;
    await read;
    if (this.olderRead === read) this.olderRead = null;
  }

  private async readOlder(windowEnd: number): Promise<void> {
    const revision = this.archiveRevision;
    const filter = this.filter;
    const shown = this.listShown;
    this.loadingMore = true;
    this.olderError = null;
    try {
      const page = await insightsApi.listReports(this.archiveOffset);
      if (revision !== this.archiveRevision) return;
      // Reports published since the list was read push known ones into this
      // page: only the new ones move the offset (the refresh counts the rest).
      const known = new Set(this.reports.map((r) => periodKey(r)));
      this.archiveOffset += page.filter((r) => !known.has(periodKey(r))).length || page.length;
      this.hasMoreReports = page.length === INSIGHTS_LIST_PAGE;
      this.reports = mergeReportsSorted(this.reports, this.keepUnchanged(page));
      this.invalidateChangedSummaries(page);
      if (this.filter === filter && this.listShown === shown) this.listShown = windowEnd + INSIGHTS_LIST_PAGE;
    } catch (e) {
      if (revision === this.archiveRevision) this.olderError = loadErrorText(e);
    } finally {
      if (revision === this.archiveRevision) this.loadingMore = false;
    }
  }

  /** Fetch a routed report key outside the currently loaded archive page (Codex UX #142). */
  async ensureRouteReport(routeKey: string): Promise<void> {
    if (!routeKey || this.reports.some((r) => periodKey(r) === routeKey)) return;
    if (this.routeChecked.has(routeKey) || this.routeLoadingKey === routeKey) return;
    const seq = ++this.routeLookupSeq;
    this.routeLoadingKey = routeKey;
    if (routeKey in this.routeError) {
      const rest = { ...this.routeError };
      delete rest[routeKey];
      this.routeError = rest;
    }
    try {
      const linked = await insightsApi.reportStatus(routeKey, true);
      if (seq !== this.routeLookupSeq) return;
      this.routeChecked.add(routeKey);
      // Paging may have loaded a newer copy while this lookup ran.
      if (linked.report && !this.reports.some(r => periodKey(r) === routeKey)) {
        this.reports = mergeReportsSorted(this.reports, [linked.report]);
      }
    } catch (e) {
      if (seq !== this.routeLookupSeq) return;
      this.routeError = { ...this.routeError, [routeKey]: loadErrorText(e) };
    } finally {
      if (seq === this.routeLookupSeq && this.routeLoadingKey === routeKey) {
        this.routeLoadingKey = null;
      }
    }
  }

  retryRouteReport(routeKey: string): Promise<void> {
    this.routeChecked.delete(routeKey);
    return this.ensureRouteReport(routeKey);
  }

  /** Read the full summary markdown of these reports (once each). A failed
   *  read keeps the listed excerpt and records why, for an inline Retry. */
  loadSummaries(reports: InsightReport[]): void {
    this.invalidateChangedSummaries(reports);
    for (const x of reports) {
      const k = periodKey(x);
      if (this.fullMdMap.has(k) || this.summaryReads.has(k)) continue;
      const rev = this.reportRevisionKey(x);
      const path = x.html_path ? siblingPath(x.html_path, 'summary') : null;
      const read = path ? insightsApi.readText(path) : insightsApi.reportStatus(k, true).then(({ report }) => report?.summary ?? '');
      this.summaryRevision.set(k, rev);
      this.summaryReads.set(k, read);
      const mine = (): boolean => this.summaryReads.get(k) === read && this.summaryReads.delete(k);
      void read.then(
        (text) => {
          if (!mine()) return;
          if (k in this.summaryError) {
            const rest = { ...this.summaryError };
            delete rest[k];
            this.summaryError = rest;
          }
          const val = text.trim() ? text : x.summary;
          this.fullMdMap.set(k, val);
          this.fullMd[k] = val;
        },
        (e: unknown) => {
          if (!mine()) return;
          this.summaryError = { ...this.summaryError, [k]: loadErrorText(e) };
          this.summaryRevision.delete(k);
        },
      );
    }
  }

  /** Retry a failed summary read. */
  retrySummary(r: InsightReport): void {
    const k = periodKey(r);
    this.fullMdMap.delete(k);
    delete this.fullMd[k];
    this.summaryRevision.delete(k);
    this.summaryReads.delete(k);
    this.loadSummaries([r]);
  }

  async loadIndex(): Promise<void> {
    const request = ++this.indexRequest;
    const html = this.reports.find((r) => r.html_path)?.html_path;
    const path = html ? indexPathFrom(html) : null;
    try {
      let rawIndex: unknown = null;
      if (path) {
        const res = safeJsonParseResult<unknown>(await insightsApi.readText(path));
        if (!res.ok) throw res.error;
        rawIndex = res.value;
      }
      const next = parseIndex(rawIndex);
      if (request === this.indexRequest) this.index = next;
    } catch {
      if (request === this.indexRequest) this.index = parseIndex(null); // Fall back to summaries.
    }
  }

  private pollGen = 0;

  /** The run shown was started elsewhere while this page was open: its report
   *  joins the list, but never changes the selection, the filter or says so. */
  private followed = false;

  async restoreActiveRun(followed = false): Promise<void> {
    const gen = this.pollGen;
    const request = ++this.restoreRequest;
    try {
      const runs = await insightsApi.activeRuns();
      const r = runs[runs.length - 1];
      if (!r || this.pollRunId || this.running || gen !== this.pollGen || request !== this.restoreRequest) return;
      this.pollGen++;
      this.followed = followed;
      this.pollRunId = r.run_id;
      this.runFailKind = null;
      this.runFailReason = this.endedRunId = this.pollError = null;
      this.pollGoneTicks = 0;
      this.pollReportKey = r.report_key;
      this.reportBeforeRun = r.report_revision;
      this.pollCount = 0;
      this.pollStartedAt = Number.isFinite(Date.parse(r.started_at)) ? Date.parse(r.started_at) : Date.now();
      this.schedulePoll();
    } catch {
      /* best-effort */
    }
  }

  private clearPollTimers(): void {
    if (this.pollTimer) {
      clearTimeout(this.pollTimer);
      this.pollTimer = null;
    }
    if (this.pollVisHandler && typeof document !== 'undefined') {
      document.removeEventListener('visibilitychange', this.pollVisHandler);
      this.pollVisHandler = null;
    }
  }

  async stopRun(): Promise<void> {
    const id = this.pollRunId;
    if (!id || this.stoppingRun) return;
    const ok = await confirmer.ask(
      'Stop generating this insights report? The agent session is ended; nothing already published is removed.',
      { title: 'Stop insights run', danger: true, confirmLabel: 'Stop run' },
    );
    if (!ok || this.pollRunId !== id || this.stoppingRun) return;
    this.stoppingRun = true;
    try {
      await insightsApi.cancelRun(id);
      if (this.pollRunId !== id) return;
      // UX #118: invalidate any in-flight poll tick for the stopped run.
      this.pollGen++;
      this.clearPollTimers();
      this.pollRunId = null;
      this.pollError = null;
      toasts.info('Insights run stopped');
    } catch (e) {
      toastError('Couldn’t stop the insights run', e);
    } finally {
      this.stoppingRun = false;
    }
  }

  /** No new run now: one is on its way, or no list was ever read (Retry comes
   *  first). A failed refresh of a list that is shown locks nothing. */
  get runLocked(): boolean {
    return this.loading || (!!this.loadError && !this.loadedOnce) || this.running || !!this.pollRunId;
  }

  async runNow(canRun: boolean, choice = this.runChoice): Promise<void> {
    if (!canRun || this.runLocked) return;
    const [p, o] = choice.split(':');
    this.running = true;
    this.runFailReason = null;
    this.runFailKind = null;
    this.endedRunId = null;
    this.pollCount = 0;
    this.pollStartedAt = Date.now();
    const period = p as InsightRunPeriod;
    const offset = Number(o) || 1;
    const fallbackKey = localReportKey(period, offset);
    try {
      const resp = await insightsApi.run({ period, offset });
      if (!resp.started) {
        this.runFailKind = 'start';
        this.runFailReason = resp.reason ?? 'Check that the insights skill is installed.';
        return;
      }
      if (resp.attached) {
        toasts.info('Already generating this report', 'Showing the run in progress instead of starting another.');
      }
      if (resp.run_id) {
        this.pollGen++;
        this.followed = false;
        this.pollRunId = resp.run_id;
        if (resp.attached) {
          void insightsApi
            .activeRuns()
            .then((runs) => {
              const active = runs.find((r) => r.run_id === resp.run_id);
              if (this.pollRunId === resp.run_id && active && Number.isFinite(Date.parse(active.started_at))) {
                this.pollStartedAt = Date.parse(active.started_at);
              }
            })
            .catch(() => {});
        }
        this.pollGoneTicks = 0;
        this.pollReportKey = resp.report_key ?? fallbackKey;
        this.reportBeforeRun = resp.report_revision;
        this.schedulePoll();
      } else {
        if (this.fallbackLoadTimer) clearTimeout(this.fallbackLoadTimer);
        this.fallbackLoadTimer = setTimeout(() => {
          this.fallbackLoadTimer = null;
          void this.load(null, false);
        }, 2500);
        toasts.success('Insights run started', 'The report appears here when it is ready.');
      }
    } catch (e) {
      toastError('Couldn’t start the insights run', e);
    } finally {
      this.running = false;
    }
  }

  private schedulePoll(immediate = false): void {
    if (!this.pollRunId) {
      void this.load(null, false);
      return;
    }
    this.clearPollTimers();
    // Pause completely while hidden: wait for visibilitychange instead of
    // firing hidden setTimeout loops (Codex UX #144).
    if (typeof document !== 'undefined' && document.visibilityState === 'hidden') {
      const onVis = () => {
        if (document.visibilityState === 'visible') {
          this.clearPollTimers();
          if (this.pollRunId) this.schedulePoll(true);
        }
      };
      this.pollVisHandler = onVis;
      document.addEventListener('visibilitychange', onVis);
      return;
    }
    const gen = this.pollGen;
    const runId = this.pollRunId;
    this.pollTimer = setTimeout(async () => {
      this.pollTimer = null;
      if (gen !== this.pollGen || !this.pollRunId || this.pollRunId !== runId) return;
      if (typeof document !== 'undefined' && document.visibilityState === 'hidden') {
        this.schedulePoll();
        return;
      }
      this.pollCount += 1;
      let ready: InsightReport | null = null;
      let noActivityDone = false;
      let tickError: string | null = null;
      try {
        if (!this.pollReportKey) {
          this.pollRunId = null;
          this.pollError = null;
          return;
        }
        const status = (await insightsApi.reportStatus(this.pollReportKey)) as Awaited<
          ReturnType<typeof insightsApi.reportStatus>
        > & {
          complete?: boolean;
          completed_run_id?: string | null;
          no_activity?: boolean;
        };
        if (gen !== this.pollGen || this.pollRunId !== runId) return;
        if (status.no_activity && (!status.completed_run_id || status.completed_run_id === runId)) {
          noActivityDone = true;
        } else if (
          status.report?.html_path &&
          status.html_revision &&
          (status.complete !== undefined
            ? status.complete &&
              (status.completed_run_id
                ? status.completed_run_id === runId
                : status.html_revision !== this.reportBeforeRun)
            : status.html_revision !== this.reportBeforeRun)
        ) {
          ready = status.report;
        }
      } catch (e) {
        if (gen !== this.pollGen || this.pollRunId !== runId) return;
        tickError = loadErrorText(e);
      }
      if (noActivityDone && this.pollRunId === runId) {
        this.pollRunId = null;
        this.pollError = null;
        this.pollGoneTicks = 0;
        void this.load(null, false);
        if (!this.followed) toasts.info('No activity in period', 'No agent sessions were found for this period.');
        return;
      }
      // A completed agent disappears from activeRuns too. Only a successful
      // report-status check can count as evidence it ended without publishing.
      if (!ready && !tickError && this.pollRunId === runId) {
        try {
          const active = await insightsApi.activeRuns();
          if (gen !== this.pollGen || this.pollRunId !== runId) return;
          this.pollGoneTicks = active.some((r) => r.run_id === runId) ? 0 : this.pollGoneTicks + 1;
          tickError = null;
        } catch (e) {
          if (gen !== this.pollGen || this.pollRunId !== runId) return;
          tickError ??= loadErrorText(e);
        }
        if (this.pollGoneTicks >= 2) {
          this.endedRunId = runId;
          this.pollRunId = null;
          this.pollGoneTicks = 0;
          this.pollError = null;
          if (!this.followed) {
            this.runFailKind = 'ended';
            this.runFailReason =
              'The insights run ended without publishing a report — it failed or was stopped. Its session shows what happened.';
          }
          void this.load(null, false);
          return;
        }
      }
      if (gen !== this.pollGen || this.pollRunId !== runId) return;
      this.pollError = ready ? null : tickError;
      if (ready) {
        this.pollRunId = null;
        this.pollError = null;
        // Before the reload: its reselect then reads the new summary at once,
        // and the old read (still in flight) can never land.
        this.summaryReads.clear();
        await this.load(null, false);
        if (gen !== this.pollGen) return;
        this.reports = mergeReportsSorted(this.reports, [ready]);
        if (this.followed) {
          this.invalidateChangedSummaries([ready]);
          void this.loadIndex();
          return;
        }
        this.fullMdMap.clear();
        this.fullMd = {};
        this.summaryRevision.clear();
        this.summaryError = {};
        this.setFilter('all');
        this.selectedKey = periodKey(ready);
        void this.loadIndex();
        toasts.success('Insights report ready', periodShort(ready));
      } else {
        this.schedulePoll();
      }
    }, immediate ? 0 : runPollDelay(this.pollCount));
  }

  resetForTests(): void {
    this.pollGen++;
    this.clearPollTimers();
    if (this.fallbackLoadTimer) clearTimeout(this.fallbackLoadTimer);
    this.fallbackLoadTimer = null;
    this.indexRequest++;
    this.reportsRequest++;
    this.archiveRevision++;
    this.scheduleRequest++;
    this.routeLookupSeq++;
    this.routeChecked.clear();
    this.routeLoadingKey = null;
    this.routeError = {};
    this.summaryRevision.clear();
    this.reports = [];
    this.loading = true;
    this.loadedOnce = false;
    this.loadError = null;
    this.hasMoreReports = false;
    this.archiveOffset = 0;
    this.archiveHead = [];
    this.loadingMore = false;
    this.olderError = null;
    this.index = { series: [], ledger: new Map() };
    this.fullMdMap.clear();
    this.fullMd = {};
    this.summaryError = {};
    this.summaryReads.clear();
    this.schedule = null;
    this.filter = 'all';
    this.selectedKey = null;
    this.listShown = INSIGHTS_LIST_PAGE;
    this.runChoice = 'day:1';
    this.running = false;
    this.runFailKind = null;
    this.runFailReason = null;
    this.endedRunId = null;
    this.pollRunId = null;
    this.pollCount = 0;
    this.pollGoneTicks = 0;
    this.pollStartedAt = Date.now();
    this.pollError = null;
    this.stoppingRun = false;
  }
}

export const capabilitiesStore = new CapabilitiesStore();
export const insightsStore = new InsightsStore();
