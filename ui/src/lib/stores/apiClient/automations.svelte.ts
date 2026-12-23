// The API client's automations (collection runner): the automations list,
// run history, and the live run the editor follows. Split out of
// apiClient.svelte.ts (arch-6-03); `apiClient` stays the one facade the UI
// imports and forwards these fields and methods here. The host gives the
// workspace's API base and the publication-ownership token, so a response
// that lands after the workspace changed never touches the new one.

import { api } from '../../api/client';
import { toasts } from '../../toast.svelte';
import { loadErrorText } from '../../loadError';
import type {
  ApiAutomation, ApiAutomationRun, ApiRunResult, Id, StartApiAutomationRunReq, UpsertApiAutomationReq,
} from '../../api/types';

/** Fallback delta-poll interval for a running automation; progress normally
 *  arrives as `api_run_progress` WS events (perf F2). */
const RUN_POLL_FALLBACK_MS = 2000;
/** Re-entering the API page within this long of a successful load reuses it
 *  (the store's own lists use the same window). */
const RELOAD_FRESH_MS = 60_000;
/** Minimum gap between a running automation's delta fetches: a fast run
 *  emits `api_run_progress` per step; the view refetches at most 4×/s
 *  (a terminal status skips the wait — perf2 N3). */
const RUN_DELTA_MIN_MS = 250;
/** A failed delta poll is retried after this (doubling per consecutive
 *  failure); after RUN_POLL_MAX_FAILURES in a row the view gives up on the
 *  run — it is still running server-side, so that is "lost track", never a
 *  failed run. */
const RUN_POLL_RETRY_MS = 500;
const RUN_POLL_MAX_FAILURES = 5;
/** Gap between reads of the run list for runs followed from elsewhere. */
const RUNS_REFRESH_MS = 1000;
/** Rows of one run-list page (the daemon's page size). */
const RUNS_PAGE = 50;

export interface AutomationsHost {
  /** `/workspaces/{wid}/api-client`, or null with no workspace. */
  base(): string | null;
  /** Capture publication ownership (see `ApiClientStore.workspaceOwner`). */
  workspaceOwner(): () => boolean;
}

export class ApiAutomations {
  automations: ApiAutomation[] = $state.raw([]);
  /** The automations list is loading / failed to (shown inline with Retry —
   *  a failed load must never read as "No automations yet"). */
  automationsLoading = $state(false);
  automationsError: string | null = $state(null);
  /** Last runAutomation() report, shown in the run panel. */
  // Raw states: run records are replaced wholesale (a 1,000-step report was
  // deep-proxied on every 500 ms poll).
  lastRun: ApiRunResult | null = $state.raw(null);
  /** In-flight automation run. */
  running = $state(false);
  automationRuns: ApiAutomationRun[] = $state.raw([]);
  /** Run history is loading / failed to (inline, with Retry). */
  runsLoading = $state(false);
  runsError: string | null = $state(null);
  currentRun: ApiAutomationRun | null = $state.raw(null);
  /** The run whose progress polls kept failing: the view stopped following
   *  it (it may still be running) — not a failed run. */
  runLost: Id | null = $state(null);
  /** When the list last loaded for which base (stale-while-revalidate). */
  automationsLoadedAt: { base: string; at: number } | null = null;

  private listGeneration = 0;
  private runsGeneration = 0;
  private runsFor: Id | undefined;
  private saves = new Map<Id, Promise<ApiAutomation | null>>();

  constructor(private readonly host: AutomationsHost) {}

  /** A workspace switch: forget the previous workspace's run state. */
  resetRuns(): void {
    this.runsFor = undefined;
    this.runsLoading = false;
    this.automationsLoading = false;
    this.running = false; this.lastRun = null; this.currentRun = null; this.automationRuns = [];
    this.runLost = null; this.runsError = null; this.automationsError = null;
  }


  /** `quiet`: the list changed elsewhere — no loading state, and a failed read
   *  keeps the rows. */
  async loadAutomations(opts: { force?: boolean; quiet?: boolean } = {}): Promise<void> {
    const current = this.host.workspaceOwner();
    const base = this.host.base();
    if (!base) return;
    const last = this.automationsLoadedAt;
    if (!opts.force && last?.base === base && Date.now() - last.at < RELOAD_FRESH_MS) return;
    const quiet = !!opts.quiet && !this.automationsLoading;
    const generation = ++this.listGeneration, before = this.automations;
    if (!quiet) this.automationsLoading = true;
    try {
      const rows = await api.get<ApiAutomation[]>(`${base}/automations`, undefined, { noDedupe: !!opts.force });
      if (!current() || generation !== this.listGeneration || before !== this.automations) return;
      this.automations = rows;
      this.automationsError = null;
      this.automationsLoadedAt = { base, at: Date.now() };
    } catch (e) {
      if (!current() || generation !== this.listGeneration || before !== this.automations) return;
      if (quiet) this.automationsLoadedAt = null; // read again when next opened
      else this.automationsError = loadErrorText(e);
    } finally {
      if (current() && generation === this.listGeneration) this.automationsLoading = false;
    }
  }

  async saveAutomation(
    req: UpsertApiAutomationReq,
    id?: Id,
  ): Promise<ApiAutomation | null> {
    const current = this.host.workspaceOwner();
    const base = this.host.base();
    if (!base) return null;
    if (!id) return this.persistAutomation(base, current, req);
    // PATCH replaces every step. Keep writes from repeated saves in order.
    const previous = this.saves.get(id);
    const persist = () => current() ? this.persistAutomation(base, current, req, id) : null;
    const pending = previous ? previous.then(persist) : this.persistAutomation(base, current, req, id);
    this.saves.set(id, pending);
    try { return await pending; }
    finally { if (this.saves.get(id) === pending) this.saves.delete(id); }
  }

  private async persistAutomation(base: string, current: () => boolean, req: UpsertApiAutomationReq, id?: Id): Promise<ApiAutomation | null> {
    const editing = id && this.automations.some(a => a.id === id);
    try {
      const saved = id
        ? await api.patch<ApiAutomation>(`${base}/automations/${encodeURIComponent(id)}`, req)
        : await api.post<ApiAutomation>(`${base}/automations`, req);
      if (!current()) return saved;
      if (editing && !this.automations.some(a => a.id === id)) return null;
      this.automations = this.automations.some((a) => a.id === saved.id)
        ? this.automations.map((a) => (a.id === saved.id ? saved : a))
        : [...this.automations, saved];
      return saved;
    } catch (e) {
      if (!current()) return null;
      toasts.error('Couldn’t save automation', loadErrorText(e));
      return null;
    }
  }

  async deleteAutomation(id: Id): Promise<boolean> {
    const current = this.host.workspaceOwner();
    const base = this.host.base();
    if (!base) return false;
    try {
      await api.del(`${base}/automations/${encodeURIComponent(id)}`);
      if (!current()) return false;
      this.automations = this.automations.filter((a) => a.id !== id);
      if (this.lastRun?.automation_id === id) this.lastRun = null;
      return true;
    } catch (e) {
      if (!current()) return false;
      toasts.error('Couldn’t delete automation', loadErrorText(e));
      return false;
    }
  }

  /** The in-flight `runAutomation` loop's wake-up, armed while it waits. */
  private runWake: { runId: Id; wake: (final: boolean) => void } | null = null;
  private runGeneration = 0;

  /** Progress that arrived while no waiter was armed (the delta GET was in
   *  flight) — latched so the loop doesn't sleep through it (perf2 N3). */
  private runPending: { runId: Id; final: boolean } | null = null;

  /** `api_run_progress` for run `runId`: wake the running view's delta fetch
   *  (or latch it for the loop's next wait). `status` other than `running`
   *  skips the loop's minimum gap. A run started elsewhere moves the run list
   *  on screen instead (`automationId` is the one it belongs to). */
  noteRunProgress(runId: Id, status?: string, automationId?: Id): void {
    if (automationId && automationId === this.runsFor && this.currentRun?.id !== runId) this.runsChanged();
    const final = !!status && status !== 'running';
    if (this.runWake?.runId === runId) this.runWake.wake(final);
    else if (this.running) {
      this.runPending = { runId, final: final || (this.runPending?.runId === runId && this.runPending.final) };
    }
  }

  /** Wait for the next progress of run `runId`: a WS wake (or one latched
   *  while the last GET was in flight), at least RUN_DELTA_MIN_MS after the
   *  previous fetch unless the run ended; RUN_POLL_FALLBACK_MS if the socket
   *  is quiet. */
  private async waitRunProgress(runId: Id, lastFetch: number): Promise<void> {
    let final = false;
    const pending = this.runPending?.runId === runId ? this.runPending : null;
    this.runPending = null;
    if (pending) final = pending.final;
    else {
      final = await new Promise<boolean>((resolve) => {
        const timer = setTimeout(() => done(false), RUN_POLL_FALLBACK_MS);
        const done = (f: boolean): void => { clearTimeout(timer); this.runWake = null; resolve(f); };
        this.runWake = { runId, wake: done };
      });
    }
    const gap = RUN_DELTA_MIN_MS - (performance.now() - lastFetch);
    if (!final && gap > 0) {
      // Coalesce: wakes during the gap fold into this fetch (a terminal one
      // cuts the gap short).
      await new Promise<void>((resolve) => {
        const timer = setTimeout(done, gap);
        function done(): void { clearTimeout(timer); resolve(); }
        this.runWake = { runId, wake: (f) => { if (f) done(); } };
      });
      this.runWake = null;
      this.runPending = null;
    }
  }

  /** One whole run (every step + snapshot) — run-list rows carry neither. */
  async getAutomationRun(id: Id): Promise<ApiAutomationRun | null> {
    const base = this.host.base(); if (!base) return null;
    try {return await api.get<ApiAutomationRun>(`${base}/automation-runs/${encodeURIComponent(id)}`);}
    catch (e) {toasts.error('Couldn’t load run',loadErrorText(e)); return null;}
  }

  /** Paginate older runs while distinguishing fetch failure from end-of-history (UX #72). */
  async loadOlderAutomationRuns(automationId: Id, before: Id): Promise<{ ok: boolean; count: number; error: string | null }> {
    const current = this.host.workspaceOwner(), base = this.host.base();
    if (!base) return { ok: false, count: 0, error: 'No workspace selected' };
    const history = this.runsGeneration;
    try {
      const page = await api.get<ApiAutomationRun[]>(`${base}/automation-runs?${new URLSearchParams({ automation_id: automationId, before })}`);
      if (!current() || history !== this.runsGeneration) return { ok: false, count: 0, error: null };
      const seen = new Set(this.automationRuns.map((r) => r.id));
      const fresh = page.filter((r) => !seen.has(r.id));
      if (fresh.length > 0) this.automationRuns = [...this.automationRuns, ...fresh];
      return { ok: true, count: page.length, error: null };
    } catch (e) {
      return { ok: false, count: 0, error: current() && history === this.runsGeneration ? loadErrorText(e) : null };
    }
  }

  async loadAutomationRuns(automationId?: Id, before?: Id): Promise<void> {
    const base = this.host.base(); if (!base) return;
    const ownsWorkspace = this.host.workspaceOwner();
    if (!before) this.runsFor = automationId;
    const generation = before ? this.runsGeneration : ++this.runsGeneration;
    const current = () => ownsWorkspace() && generation === this.runsGeneration && this.runsFor === automationId;
    const query = new URLSearchParams();
    if (automationId) query.set('automation_id',automationId);
    if (before) query.set('before',before);
    // "Load older runs" over a loaded list keeps it: only a first page shows
    // the inline loading / error state.
    if (!before) this.runsLoading = true;
    try {
      const runs = await api.get<ApiAutomationRun[]>(`${base}/automation-runs?${query}`, undefined, { noDedupe: true });
      if (current()) {
        this.automationRuns = before ? [...this.automationRuns,...runs] : runs;
        if (!before) this.runsError = null;
      }
    } catch (e) {
      if (!current()) return;
      if (before) toasts.error('Couldn’t load older runs',loadErrorText(e));
      else this.runsError = loadErrorText(e);
    } finally {
      if (!before && current()) this.runsLoading = false;
    }
  }

  private runsTimer: ReturnType<typeof setTimeout> | null = null;
  /** An event came during a read that may have begun before it. */
  private runsBehind = false;
  /** The run list on screen may be behind: read its first page again, at most
   *  about once a second (a run reports every step), never two at a time. */
  runsChanged(): void {
    if (!this.runsFor) return;
    if (this.runsTimer !== null) { this.runsBehind = true; return; }
    this.runsTimer = setTimeout(() => {
      this.runsBehind = false;
      void this.refreshRunsQuietly().finally(() => {
        this.runsTimer = null;
        if (this.runsBehind) this.runsChanged();
      });
    }, RUNS_REFRESH_MS);
  }

  /** The newest runs over the rows shown: older pages stay, there is no
   *  loading state, and a failed read keeps the list. */
  private async refreshRunsQuietly(): Promise<void> {
    const base = this.host.base(), automationId = this.runsFor;
    if (!base || !automationId) return;
    if (this.runsLoading) { this.runsBehind = true; return; }
    const ownsWorkspace = this.host.workspaceOwner(), generation = this.runsGeneration;
    try {
      const page = await api.get<ApiAutomationRun[]>(`${base}/automation-runs?${new URLSearchParams({ automation_id: automationId })}`, undefined, { noDedupe: true });
      if (!ownsWorkspace() || generation !== this.runsGeneration || this.runsFor !== automationId) return;
      const ids = new Set(page.map((r) => r.id));
      const last = this.automationRuns.findLastIndex((r) => ids.has(r.id));
      const older = last >= 0 && page.length >= RUNS_PAGE ? this.automationRuns.slice(last + 1) : [];
      this.automationRuns = [...page, ...older];
      this.runsError = null;
    } catch {
      /* the next progress event or reconnect reads again */
    }
  }

  private refreshRunHistory(id: Id): void {
    if (!this.runsFor || this.runsFor === id) void this.loadAutomationRuns(id);
  }

  async cancelAutomationRun(id: Id): Promise<void> {
    const base = this.host.base(); if (!base) return;
    try {await api.post(`${base}/automation-runs/${encodeURIComponent(id)}/cancel`,{});}
    catch (e) {toasts.error('Couldn’t cancel run',loadErrorText(e));}
  }
  async runAutomation(id: Id, options: StartApiAutomationRunReq = {}): Promise<ApiRunResult | null> {
    const base = this.host.base(); if (!base) return null;
    const ownsWorkspace = this.host.workspaceOwner();
    const generation = ++this.runGeneration;
    const current = () => ownsWorkspace() && this.runGeneration === generation;
    this.runWake?.wake(true);
    this.running = true;
    this.runLost = null;
    try {
      const start = (o: StartApiAutomationRunReq) => api.post<ApiAutomationRun>(`${base}/automations/${encodeURIComponent(id)}/runs`,o);
      let run: ApiAutomationRun;
      try { run = await start(options); }
      catch (e) {
        // It delivers messages to production: nothing ran yet, the person decides.
        if (!current() || !(e instanceof Error && e.message.includes('needs_confirm=message'))) throw e;
        const agreed = await (await import('./messageSend')).startWithMessages(start, options, e);
        if (!agreed) return null;
        run = agreed;
      }
      if (!current()) return null;
      this.currentRun = run; this.lastRun = run.report;
      this.runPending = null;
      let lastFetch = 0;
      let pollFailures = 0;
      while (current()) {
        if (run.status !== 'running') {this.refreshRunHistory(id); return run.report;}
        await this.waitRunProgress(run.id, lastFetch);
        if (!current()) break;
        // Delta poll: only the steps after the ones we have (+ status); the
        // snapshot is not re-sent. Nothing new → no reassignment, no re-render.
        const have = run.report.steps.length;
        lastFetch = performance.now();
        let delta: ApiAutomationRun;
        try {
          delta = await api.get<ApiAutomationRun>(`${base}/automation-runs/${encodeURIComponent(run.id)}?after=${have}`);
          pollFailures = 0;
        } catch (e) {
          // One failed poll (a daemon blip, a timeout, a 5xx) is not a failed
          // run: keep following it with backoff, and only after repeated
          // failures say we lost track — never "Last run failed".
          if (!current()) return null;
          if (++pollFailures >= RUN_POLL_MAX_FAILURES) {
            this.runLost = run.id;
            toasts.error('Lost track of this run', `It may still be running. Refresh run history to see how it ended. (${loadErrorText(e)})`);
            this.refreshRunHistory(id);
            return null;
          }
          await new Promise<void>((resolve) => setTimeout(resolve, RUN_POLL_RETRY_MS * 2 ** (pollFailures - 1)));
          continue;
        }
        if (!current()) return null;
        if (delta.report.steps.length === 0 && delta.status === run.status && delta.error === run.error) continue;
        // Append in place: the arrays are this loop's own (raw state, so the
        // reassignment below is what re-renders) — O(delta), not O(run).
        const steps = run.report.steps;
        for (const s of delta.report.steps) steps.push(s);
        for (const r of delta.result_rows) run.result_rows.push(r);
        for (const r of delta.result_ids) run.result_ids.push(r);
        run = { ...delta, snapshot: run.snapshot, report: { ...delta.report, steps }, result_rows: run.result_rows, result_ids: run.result_ids };
        this.currentRun = run; this.lastRun = run.report;
      }
      return null;
    } catch (e) {if (current()) toasts.error('Couldn’t run automation',loadErrorText(e)); return null;}
    finally {if (current()) this.running = false;}
  }
}
