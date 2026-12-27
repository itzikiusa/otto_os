<script lang="ts">
  import { getCollator, getDateTimeFormat } from '../../lib/intlCache';
  import { announce, focusAppContent } from '../../lib/announce.svelte';
  import { untrack } from 'svelte';
  import { plural } from '../../lib/plural';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  // Insights view — two tabs:
  //   • Reports: list/detail. Left = a timeline of generated reports (period
  //     chips, date, the one-line headline, KPI deltas, action-item status);
  //     right = the selected report rendered (ReportDetail: key findings,
  //     Action Plan checklist, summary markdown, sandboxed HTML). Opens on the
  //     last-viewed report, else the newest — never an empty "pick one" pane.
  //   • Health:  Capability & Health Registry (B3, GET /capabilities)
  // Scheduled reports are opt-in (Settings → Insights) and catch-up.
  //
  // Routes: `#/insights`, `#/insights/health`, and `#/insights/r/<kind>/<start>/<end>`
  // (deep link to one report — what "Open in new window" pops out, where the
  // list pane is hidden and only the report shows).
  import { insightsApi } from '../../lib/api/insights';
  import { toastError } from '../../lib/toastError';
  import Tabs from '../../lib/components/Tabs.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import type { InsightReport } from '../../lib/api/types';
  import { failingSchedules, scheduleCopy } from './scheduleStatus';
  import { toasts } from '../../lib/toast.svelte';
  import { router } from '../../lib/router.svelte'; import { useOwnRouteParts, usePageActive } from '../../lib/pageActive.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { rel, now } from '../../lib/stores/now.svelte';
  import { isPopout, isDesktopApp, openPopout } from '../../lib/desktop';
  import { initialSelection, rememberSelection } from '../../lib/lastSelection';
  import Icon from '../../lib/components/Icon.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { downloadJson, downloadText } from '../../lib/components/exporters';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import type { Kpi, ViewMode } from './ReportDetail.svelte';
  import type { SupportBundle } from './capabilities';
  const CapabilitiesLazy = lazyComponent(() => import('./CapabilitiesPage.svelte'));
  const ReportDetailLazy = lazyComponent(() => import('./ReportDetail.svelte'));
  import { escapeHtml } from '../../lib/html';
  import { METRIC_KEYS, delta, parseSummaryCached,
    periodKey, reportMetrics, type MetricKey, type ParsedSummary } from './insightsParse';
  import {
    METRIC_LABEL,
    buildRowStats,
    createInsightsDerivations,
    kindLabel,
    statText,
    statTitle,
    summarizeActions,
  } from './insightsListHelpers';
  import { insightsStore as s, type InsightsFilter } from './insightsStore.svelte';
  import { useInsightsLive } from './insightsLive.svelte';

  // Routing
  const pageActive = usePageActive(), insightsParts = useOwnRouteParts('insights', () => router.parts, pageActive);
  const tab = $derived(insightsParts()[1] === 'health' ? 'health' : 'reports');

  /** `daily:20260923_20260923` when the route names one report. */
  const routeKey = $derived.by(() => {
    const [, r, kind, start, end] = insightsParts();
    if (r !== 'r' || !kind || !start || !end) return null;
    return periodKey({ kind, period_start: start, period_end: end });
  });
  /** A pop-out window of one report: no list pane, just the report. */
  const detailOnly = $derived(isPopout && routeKey != null);

  // ---------------------------------------------------------------------------
  // Health tab: redacted support bundle
  // ---------------------------------------------------------------------------

  let bundleLoading = $state(false);
  async function downloadBundle(): Promise<void> {
    if (bundleLoading) return;
    bundleLoading = true;
    try {
      const { capabilitiesApi } = await import('./capabilities');
      const bundle: SupportBundle = await capabilitiesApi.bundle();
      const ts = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19);
      if (!(await downloadJson(bundle, `otto-support-bundle-${ts}.json`))) return;
      toasts.success(
        'Support bundle downloaded',
        `${plural(bundle.redaction_hits, 'secret value')} redacted.`,
      );
    } catch (e) {
      toastError('Couldn’t download the support bundle', e);
    } finally {
      bundleLoading = false;
    }
  }

  // ---------------------------------------------------------------------------
  // Reports: load (backed by singleton insightsStore so state survives navigation)
  // ---------------------------------------------------------------------------

  let mountedReports = false;
  $effect(() => {
    if (tab !== 'reports') return;
    if (mountedReports) return;
    mountedReports = true;
    s.mount(untrack(() => routeKey));
  });
  useInsightsLive(() => (mountedReports ? s.follow(routeKey) : undefined));

  const emptySchedule = $derived(scheduleCopy(s.schedule));
  const scheduleFailures = $derived(failingSchedules(s.schedule));
  let scheduleWarnDismissed = $state(false);

  function load(): Promise<boolean> {
    return s.load(routeKey, true, false);
  }

  function loadOlderReports(): Promise<void> {
    return s.loadOlderReports(windowEnd, filtered.length);
  }

  // ---------------------------------------------------------------------------
  // Derived: parsed summaries, filter, selection
  // ---------------------------------------------------------------------------

  const keyOf = (r: InsightReport): string => periodKey(r);
  const derivations = createInsightsDerivations();
  const parsedByKey = $derived(derivations.deriveParsed(s.reports, s.fullMdMap));
  const seriesByKey = $derived(new Map(s.index.series.map((x) => [x.periodKey, x])));
  const metricsByKey = $derived(derivations.deriveMetrics(s.reports, parsedByKey, seriesByKey));

  function metricsOf(r: InsightReport) {
    return metricsByKey.get(keyOf(r)) ?? reportMetrics(parsedByKey.get(keyOf(r))?.metrics ?? {}, seriesByKey.get(keyOf(r)));
  }

  const kinds: { id: InsightsFilter; label: string }[] = [
    { id: 'all', label: 'All' },
    { id: 'daily', label: 'Daily' },
    { id: 'weekly', label: 'Weekly' },
    { id: 'monthly', label: 'Monthly' },
    { id: 'adhoc', label: 'Ad-hoc' },
  ];
  const counts = $derived.by(() => {
    const c: Record<string, number> = { all: s.reports.length };
    for (const r of s.reports) c[r.kind] = (c[r.kind] ?? 0) + 1;
    return c;
  });
  // Only offer kinds that exist (plus All) — no dead "Ad-hoc 0" chip.
  const visibleKinds = $derived(kinds.filter((k) => k.id === 'all' || (counts[k.id] ?? 0) > 0));
  const filtered = $derived(s.filter === 'all' ? s.reports : s.reports.filter((r) => r.kind === s.filter));

  const ROW_WINDOW = 200;
  const selectedIndex = $derived(s.selectedKey ? filtered.findIndex((r) => keyOf(r) === s.selectedKey) : -1);
  // Reveal a changed selection once. Paging back to newer reports must
  // remain possible while the older selection is still open.
  $effect(() => {
    const i = selectedIndex;
    untrack(() => s.revealReport(i));
  });
  const windowEnd = $derived(Math.min(filtered.length, s.listShown));
  const windowStart = $derived(Math.max(0, windowEnd - ROW_WINDOW));
  const shownRows = $derived(filtered.slice(windowStart, windowEnd));
  /** Phone: list/detail is push navigation — the report is pushed ("‹ Reports"). */
  let phoneDetail = $state(false);
  $effect(() => { phoneDetail = routeKey !== null; });

  // Open on the routed report (fetching older ones outside the loaded archive
  // page when needed — Codex UX #142), else the last-viewed one, else newest.
  $effect(() => {
    if (s.loading) return;
    if (routeKey) {
      if (s.selectedKey !== routeKey) s.selectedKey = routeKey;
      if (!s.reports.some((r) => keyOf(r) === routeKey)) {
        untrack(() => void s.ensureRouteReport(routeKey));
      }
      return;
    }
    if (s.reports.length === 0) return;
    if (s.selectedKey && filtered.some((r) => keyOf(r) === s.selectedKey)) return;
    s.selectedKey = initialSelection('insights', filtered, keyOf);
  });
  $effect(() => {
    if (s.selectedKey && !detailOnly) rememberSelection('insights', s.selectedKey);
  });

  const selected = $derived(s.reports.find((r) => keyOf(r) === s.selectedKey) ?? null);

  function select(r: InsightReport): void {
    s.selectedKey = keyOf(r);
    phoneDetail = true;
    if (routeKey) router.replace('insights');
  }
  function backToList(): void {
    phoneDetail = false;
    if (routeKey) router.replace('insights');
  }

  // The list pane's ⋯: on a phone, where the list is the page and the page's
  // Run now / period select are not in the one header row, the runs live here.
  function paneMenu(): MenuItem[] {
    const busy = s.runLocked;
    return [
      ...(canRun ? RUN_OPTIONS.map((o): MenuItem => ({ label: `Run report: ${o.label}`, icon: 'play', disabled: busy, action: () => void runNow(o.value) })) : []),
      ...(canRun ? [{ separator: true } as MenuItem] : []),
      { label: 'Schedule settings', icon: 'gear', action: () => router.go('settings/insights') },
    ];
  }

  $effect(() => {
    const r = selected;
    if (!r) return;
    const prev = previousOf(r);
    untrack(() => s.loadSummaries([r, ...(prev ? [prev] : [])]));
  });

  // ---------------------------------------------------------------------------
  // KPIs for the selected report: value, delta vs the previous report of the
  // same kind, and a trend over the last 12 of that kind.
  // ---------------------------------------------------------------------------

  const TREND_LEN = 12;

  const INSIGHTS_COLLATOR = getCollator();
  function sameKind(r: InsightReport): InsightReport[] {
    return s.reports
      .filter((x) => x.kind === r.kind)
      .sort((a, b) => INSIGHTS_COLLATOR.compare(b.period_end, a.period_end) || INSIGHTS_COLLATOR.compare(b.period_start, a.period_start));
  }
  const previousByKey = $derived.by(() => {
    const m = new Map<string, InsightReport | null>();
    const byKind = new Map<string, InsightReport[]>();
    for (const r of s.reports) {
      const list = byKind.get(r.kind);
      if (list) list.push(r);
      else byKind.set(r.kind, [r]);
    }
    for (const list of byKind.values()) {
      list.sort((a, b) => INSIGHTS_COLLATOR.compare(b.period_end, a.period_end) || INSIGHTS_COLLATOR.compare(b.period_start, a.period_start));
      list.forEach((r, i) => m.set(keyOf(r), list[i + 1] ?? null));
    }
    return m;
  });
  function previousOf(r: InsightReport): InsightReport | null {
    return previousByKey.get(keyOf(r)) ?? null;
  }

  const INSIGHTS_DATE_FMT = getDateTimeFormat(undefined, { weekday: 'short', day: 'numeric', month: 'short' });
  const INSIGHTS_TIME_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
  function formatCreatedAt(ts: string): string { const d = new Date(ts); return Number.isNaN(d.getTime()) ? ts : INSIGHTS_TIME_FMT.format(d); }
  function shortDate(iso: string): string {
    const d = new Date(`${iso}T00:00:00`);
    return Number.isNaN(d.getTime()) ? iso : INSIGHTS_DATE_FMT.format(d);
  }
  function periodShort(r: InsightReport): string {
    return r.period_start === r.period_end
      ? shortDate(r.period_start)
      : `${shortDate(r.period_start)} – ${shortDate(r.period_end)}`;
  }

  const kpis = $derived.by<Kpi[]>(() => {
    const r = selected;
    if (!r) return [];
    const { values, source } = metricsOf(r);
    const prev = previousOf(r);
    const prevValues = prev ? metricsOf(prev).values : {};
    const list = sameKind(r);
    const i = list.findIndex((x) => keyOf(x) === keyOf(r));
    const window = list.slice(i, i + TREND_LEN).reverse();
    const out: Kpi[] = [];
    for (const k of METRIC_KEYS) {
      const v = values[k];
      if (v == null) continue;
      out.push({
        key: k,
        label: METRIC_LABEL[k],
        value: v,
        source: source[k] ?? 'summary',
        delta: delta(k, v, prevValues[k]),
        trend: window.map((x) => metricsOf(x).values[k] ?? null),
        trendLabels: window.map(periodShort),
      });
    }
    return out;
  });

  // ---------------------------------------------------------------------------
  // Detail view mode + exports
  // ---------------------------------------------------------------------------

  const MODE_KEY = 'otto.insights.viewMode';
  function readMode(): ViewMode {
    try {
      const m = localStorage.getItem(MODE_KEY);
      return m === 'markdown' || m === 'html' ? m : 'preview';
    } catch {
      return 'preview';
    }
  }
  let mode: ViewMode = $state(readMode());
  function setMode(m: ViewMode): void {
    mode = m;
    try {
      localStorage.setItem(MODE_KEY, m);
    } catch {
      /* per-device convenience only */
    }
  }

  function markdownReadyOf(r: InsightReport): boolean {
    const k = keyOf(r);
    return s.fullMdMap.has(k) && !s.summaryError[k] && !s.summaryReads.has(k);
  }
  function markdownOf(r: InsightReport): string {
    return s.fullMdMap.get(keyOf(r)) ?? r.summary;
  }
  function fileStem(r: InsightReport): string {
    return `insights-${r.kind}-${r.period_start}${r.period_end !== r.period_start ? `_${r.period_end}` : ''}`;
  }
  async function exportMd(r: InsightReport): Promise<void> {
    const text = markdownOf(r);
    if (!markdownReadyOf(r) || !text.trim()) {
      if (s.summaryError[keyOf(r)]) {
        toastError('Summary couldn’t be loaded yet', s.summaryError[keyOf(r)]);
        s.retrySummary(r);
      } else {
        toasts.info('Summary is still loading', 'Try exporting again once the full summary finishes loading.');
      }
      return;
    }
    if (!(await downloadText(text, `${fileStem(r)}.md`, 'text/markdown'))) return;
    toasts.success('Summary exported', `${fileStem(r)}.md`);
  }
  async function downloadHtml(r: InsightReport): Promise<void> {
    if (!r.html_path) return;
    try {
      const text = await insightsApi.readText(r.html_path);
      downloadText(text, r.html_path.split('/').at(-1) ?? `${fileStem(r)}.html`, 'text/html');
    } catch (e) {
      toastError('Couldn’t download the report', e);
    }
  }

  /** Desktop: a native pop-out window on this report's route. Browser: a new
   *  tab whose only content is the report in a sandboxed, opaque-origin
   *  iframe — never the report itself at the app's origin. Popups it opens
   *  stay sandboxed (no `allow-popups-to-escape-sandbox`). */
  async function openWindow(r: InsightReport): Promise<void> {
    const route = `insights/r/${r.kind}/${r.period_start}/${r.period_end}`;
    try {
      if (isDesktopApp && (await openPopout(route, `Insights · ${periodShort(r)}`))) return;
      if (!r.html_path) return;
      const html = await insightsApi.readText(r.html_path);
      const attr = escapeHtml(html);
      const wrapper =
        '<!doctype html><meta charset="utf-8"><title>Insight report</title>' +
        '<style>html,body{margin:0;height:100%}iframe{border:0;width:100%;height:100%}</style>' +
        `<iframe title="Insight report" sandbox="allow-scripts allow-popups" srcdoc="${attr}"></iframe>`;
      const url = URL.createObjectURL(new Blob([wrapper], { type: 'text/html' }));
      window.open(url, '_blank', 'noopener,noreferrer');
      setTimeout(() => URL.revokeObjectURL(url), 60_000);
    } catch (e) {
      toastError('Couldn’t open the report window', e);
    }
  }

  const RUN_OPTIONS: { value: string; label: string }[] = [
    { value: 'day:1', label: 'Yesterday' },
    { value: 'day:2', label: '2 days ago' },
    { value: 'week:1', label: 'Last week' },
    { value: 'week:2', label: '2 weeks ago' },
    { value: 'month:1', label: 'Last month' },
    { value: 'month:2', label: '2 months ago' },
  ];
  const canRun = $derived(auth.isRoot);
  const runLabel = $derived(RUN_OPTIONS.find((o) => o.value === s.runChoice)?.label ?? RUN_OPTIONS[0].label);
  /** The period switcher: the header's menu button (redesign.md "HeaderChrome"). */
  function pickPeriod(e: MouseEvent): void {
    ctxMenu.show(e, RUN_OPTIONS.map((o) => ({ label: o.label, checked: o.value === s.runChoice, action: () => (s.runChoice = o.value) })));
  }
  const pollElapsed = $derived(Math.max(0, Math.floor((now() - s.pollStartedAt) / 1000)));
  function runNow(choice = s.runChoice): Promise<void> {
    return s.runNow(canRun, choice);
  }

  // ---------------------------------------------------------------------------
  // ⌘K
  // ---------------------------------------------------------------------------

  $effect(() => { if (!pageActive()) return; const r = selected; return registry.register('insights', [
      ...(canRun ? [
      { id: 'insights.run', title: "Run yesterday’s insights report", group: 'Insights', keywords: 'generate usage report now', run: () => void runNow('day:1') },
      { id: 'insights.run-week', title: "Run last week’s insights report", group: 'Insights', keywords: 'generate weekly usage report', run: () => void runNow('week:1') },
      ] : []),
      ...(r
        ? [
            { id: 'insights.export-md', title: 'Export insights summary as Markdown', group: 'Insights', keywords: 'download md report', run: () => exportMd(r) },
            { id: 'insights.open-window', title: 'Open insights report in new window', group: 'Insights', keywords: 'pop out html', run: () => void openWindow(r) },
          ]
        : []),
    ]);
  });

  // ---------------------------------------------------------------------------
  // List-row helpers
  // ---------------------------------------------------------------------------

  function rowStats(r: InsightReport) {
    const prev = previousOf(r);
    return buildRowStats(metricsOf(r).values, prev ? metricsOf(prev).values : {});
  }
  function actionSummary(r: InsightReport) {
    return summarizeActions(parsedByKey.get(keyOf(r)), s.index.ledger);
  }
  $effect(() => { if (s.runFailReason) announce(`${s.runFailKind === 'ended' ? 'The insights run didn’t publish a report.' : 'Couldn’t start the insights run.'} ${s.runFailReason}`, { assertive: true }); });
</script>

{#snippet reportView()}
  <section class="report-view" aria-label="Report">
    {#if selected}
      {@const parsed = parsedByKey.get(keyOf(selected)) ?? parseSummaryCached(selected.summary)}
      {@const prev = previousOf(selected)}
      <LazyMount
        lazy={ReportDetailLazy}
        what="this report"
        variant="page"
        props={{
          report: selected, parsed, markdown: markdownOf(selected),
          summaryError: s.summaryError[keyOf(selected)] ?? null,
          summaryLoading: s.summaryReads.has(keyOf(selected)),
          summaryReady: markdownReadyOf(selected),
          onretrysummary: () => s.retrySummary(selected),
          kpis, compareLabel: prev ? periodShort(prev) : null,
          ledger: s.index.ledger, mode, onmode: setMode,
          onopenwindow: () => openWindow(selected),
          onexportmd: () => exportMd(selected),
          ondownloadhtml: () => downloadHtml(selected),
        }}
      />
    {:else if routeKey && s.routeLoadingKey === routeKey}
      <Skeleton rows={4} height={36} label="report" />
    {:else if routeKey && s.routeError[routeKey]}
      <LoadState what="this report" variant="page" error={s.routeError[routeKey]} empty onretry={() => void s.retryRouteReport(routeKey)} />
    {:else if routeKey}
      <EmptyState variant="page" icon="gauge" title="This report isn’t on disk" body="It may have been removed from the insights folder. Open the list to pick another period.">
        <button class="btn ghost" onclick={() => router.go('insights')}>Show all reports</button>
      </EmptyState>
    {/if}
  </section>
{/snippet}

<div class="insights-page">
  <PageHeader title="Insights">
    {#snippet tabs()}
      {#if !detailOnly}
        <Tabs label="Insights view" tabs={[{ id: 'reports', label: 'Reports' }, { id: 'health', label: 'Health' }]}
          value={tab} onchange={(id) => router.go(id === 'health' ? 'insights/health' : 'insights')} />
      {/if}
    {/snippet}
    {#snippet actions()}
      {#if !detailOnly}
        <button class="icon-btn" data-overflow="-1" data-icon="gear" data-label="Schedule settings" onclick={() => router.go('settings/insights')} aria-label="Schedule settings" title="Schedule settings">
          <Icon name="gear" size={14} />
        </button>
      {/if}
      {#if tab === 'health'}
        <button class="btn small" data-icon="download" onclick={downloadBundle} disabled={bundleLoading} title="Download a redacted support bundle (secrets stripped)">
          <Icon name="download" size={12} />
          {bundleLoading ? 'Preparing…' : 'Download support bundle'}
        </button>
      {:else if !detailOnly}
        {#if canRun && (s.reports.length > 0 || s.loading) && !viewport.navDrawer}
          <button type="button" class="btn small ghost run-period" aria-haspopup="menu" disabled={s.runLocked} aria-label="Period to report on: {runLabel}" title="Period to report on" onclick={pickPeriod}>
            {runLabel}<Icon name="chevronDown" size={12} />
          </button>
          <button class="btn small primary" disabled={s.runLocked} onclick={() => void runNow()}>
            <Icon name="play" size={12} />
            {s.running ? 'Starting…' : s.pollRunId ? 'Running…' : 'Run now'}
          </button>
        {/if}
      {/if}
    {/snippet}
  </PageHeader>

  <!-- Always mounted (outside the tab switch), so the edge is spoken; never
       holds the ticking elapsed clock. -->
  <div class="sr-only" role="status">{s.pollRunId ? 'Generating the report' : ''}</div>
  {#if tab === 'health'}
    <PageBody width="readable">
      <LazyMount lazy={CapabilitiesLazy} what="capabilities" variant="page" />
    </PageBody>
  {:else}
    <PageBody fill padded={false}>
      {#if s.runFailReason || s.pollRunId || (s.reports.length > 0 && scheduleFailures.length > 0 && !scheduleWarnDismissed)}
        <div class="banners">
          {#if s.reports.length > 0 && scheduleFailures.length > 0 && !scheduleWarnDismissed}
            {@const sf = scheduleFailures[0]}
            <div class="banner warn">
              <Icon name="warning" size={14} />
              <div class="banner-body">
                <strong>Scheduled {sf.cadence} reports failed ({sf.period}).</strong>
                <span>{sf.error}</span>
              </div>
              <button class="btn small" onclick={() => router.go('settings/insights')}>Schedule settings</button>
              <button class="icon-btn" onclick={() => (scheduleWarnDismissed = true)} aria-label="Dismiss schedule warning" title="Dismiss"><Icon name="x" size={14} /></button>
            </div>
          {/if}
          {#if s.runFailReason}
            <div class="banner warn">
              <Icon name="warning" size={14} />
              <div class="banner-body">
                <strong>{s.runFailKind === 'ended' ? 'The insights run didn’t publish a report.' : 'Couldn’t start the insights run.'}</strong>
                <span>{s.runFailReason}</span>
              </div>
              {#if s.runFailKind === 'ended' && s.endedRunId}
                <button class="btn small" onclick={() => s.endedRunId && ws.navigateToSession(s.endedRunId)}><Icon name="terminal" size={12} /> View live session</button>
              {:else}
                <button class="btn small" onclick={() => router.go('skills-eval/bundled')}>Open Skills Lab → Bundled</button>
              {/if}
              <button class="icon-btn" onclick={() => { s.runFailReason = null; s.runFailKind = null; s.endedRunId = null; void focusAppContent(); }} aria-label="Dismiss" title="Dismiss"><Icon name="x" size={14} /></button>
            </div>
          {/if}
          {#if s.pollRunId}
            <!-- Not a live region: the elapsed clock ticks every second and the
                 buttons' names would be re-read with it. The sr-only status
                 above the banners says "Generating the report" once. -->
            <div class="banner" class:warn={!!s.pollError}>
              <Icon name={s.pollError ? 'warning' : 'refresh'} size={14} />
              <span class="banner-text">
                {#if s.pollError}
                  Status check couldn’t reach Otto ({s.pollError}) — retrying. The report may still be generating.
                {:else}
                  Generating the report — an agent is reading your transcripts. This can take a few minutes; it appears in the list when it’s done.
                {/if}
              </span>
              <span class="dim" aria-hidden="true">{Math.floor(pollElapsed / 60)}:{String(pollElapsed % 60).padStart(2, '0')} elapsed</span>
              <button class="btn small" onclick={() => s.pollRunId && ws.navigateToSession(s.pollRunId)}><Icon name="terminal" size={12} /> View live session</button>
              {#if canRun}<button class="btn small" disabled={s.stoppingRun} aria-busy={s.stoppingRun} onclick={() => void s.stopRun()}><Icon name="stop" size={12} /> {s.stoppingRun ? 'Stopping…' : 'Stop'}</button>{/if}
            </div>
          {/if}
        </div>
      {/if}

      {#if s.loadError && s.reports.length > 0}
        <LoadState what="insight reports" variant="compact" error={s.loadError} empty={true} onretry={load} />
      {/if}
      {#if s.loadError && s.reports.length === 0 && !s.loading}
        <!-- Same inline error + Retry as every other module's failed load. -->
        <LoadState what="insight reports" variant="page" loading={s.loading} error={s.loadError} empty onretry={load} />
      {:else if s.reports.length === 0 && !s.loading}
        <EmptyState
          variant="page"
          icon="gauge"
          title="No insight reports yet"
          body={`An agent reads your recent sessions and writes an action-first report: what’s working, what’s slowing you down, and five things to change. ${emptySchedule.text}`.trim()}
          actionLabel={canRun && !s.pollRunId ? (s.running ? 'Starting…' : "Run yesterday’s report") : undefined}
          actionIcon="play"
          onaction={canRun && !s.pollRunId ? () => void runNow('day:1') : undefined}
        >
          <button class="btn ghost" onclick={() => router.go('settings/insights')}>{emptySchedule.offerTurnOn ? 'Turn on scheduled reports' : 'Schedule settings'}</button>
        </EmptyState>
      {:else if detailOnly}
        <!-- A pop-out window of one report: no list pane, just the report. -->
        {@render reportView()}
      {:else}
        <ListDetail module="insights" name="Reports" open={phoneDetail && !!selected} onback={backToList} legacy={{ w: 'insights.listW' }}>
          {#snippet list()}
            <ListPane
              count={s.reports.length}
              primary={viewport.navDrawer && canRun && !s.pollRunId ? { icon: 'play', label: 'Run now', onclick: () => void runNow() } : undefined}
              menu={paneMenu}
              loading={s.loading && s.reports.length === 0}
              testid="report-list"
            >
              {#snippet filterRow()}
                <div class="filters" role="group" aria-label="Filter by period">
                  {#each visibleKinds as k (k.id)}
                    <button class="filter-chip" class:active={s.filter === k.id} aria-pressed={s.filter === k.id} onclick={() => { s.setFilter(k.id); if (routeKey) router.replace('insights'); }}>
                      {k.label} <span class="count">{counts[k.id] ?? 0}</span>
                    </button>
                  {/each}
                </div>
              {/snippet}
              {#if windowStart > 0}
                <button class="btn small ghost more-reports" onclick={() => (s.listShown = Math.max(ROW_WINDOW, windowStart))}>
                  Show newer reports
                </button>
              {/if}
              {#each shownRows as r (keyOf(r))}
                {@const p = parsedByKey.get(keyOf(r))}
                {@const acts = actionSummary(r)}
                {@const stats = rowStats(r)}
                <div class="side-row rep" class:selected={keyOf(r) === s.selectedKey}>
                  <button type="button" class="side-row-main rep-row" data-side-row aria-current={keyOf(r) === s.selectedKey ? 'true' : undefined} onclick={() => select(r)}>
                    <span class="rep-body">
                      <span class="row-top">
                        <span class="chip">{kindLabel(r.kind)}</span>
                        <span class="row-date">{periodShort(r)}</span>
                        <span class="grow"></span>
                        {#if r.created_at}<span class="dim row-rel" title={formatCreatedAt(r.created_at)}>{rel(r.created_at)}</span>{/if}
                      </span>
                      {#if p?.headline}
                        <span class="row-headline">{p.headline}</span>
                      {:else if !r.summary.trim() && !r.html_path}
                        <span class="row-headline dim">{Date.now() - Date.parse(r.created_at) > 2 * 3600_000 ? 'Files missing — no HTML report was saved.' : 'No summary yet — the run may still be writing it.'}</span>
                      {/if}
                      {#if stats.length > 0}
                        <span class="row-stats">
                          {#each stats as st (st.key)}
                            <span class="stat {st.d?.tone ?? 'neutral'}" title={statTitle(st.key, st.value)}>
                              {statText(st.key, st.value)}
                              {#if st.d && st.d.direction !== 'flat'}<Icon name={st.d.direction === 'up' ? 'arrowUp' : 'arrowDown'} size={12} />{/if}
                            </span>
                          {/each}
                        </span>
                      {/if}
                      {#if acts.total > 0}
                        <span class="row-actions">
                          <span class="dim">{plural(acts.total, 'action')}</span>
                          {#if acts.regressed}<StatusBadge variant="text" tone="warning" label="{acts.regressed} regressed" />{/if}
                          {#if acts.improved}<StatusBadge variant="text" tone="success" label="{acts.improved} improved" />{/if}
                          {#if acts.fresh}<StatusBadge variant="text" tone="info" label="{acts.fresh} new" />{/if}
                        </span>
                      {/if}
                    </span>
                  </button>
                </div>
              {:else}
                <p class="dim list-empty">No {s.filter === 'adhoc' ? 'ad-hoc' : s.filter} reports. <button class="btn small ghost" onclick={() => s.setFilter('all')}>Show all</button></p>
              {/each}
              {#if s.olderError}
                <LoadState what="older reports" variant="compact" loading={s.loadingMore} error={s.olderError} empty onretry={loadOlderReports} />
              {:else if filtered.length > windowEnd || s.hasMoreReports}
                <button class="btn small ghost more-reports" onclick={loadOlderReports} disabled={s.loadingMore}>
                  {s.loadingMore ? 'Loading older reports…' : 'Show older reports'}
                </button>
              {/if}
            </ListPane>
          {/snippet}
          {#if s.loading && s.reports.length === 0}
            <div class="report-view"><Skeleton rows={4} height={36} announce={false} /></div>
          {:else}
            {@render reportView()}
          {/if}
        </ListDetail>
      {/if}
    </PageBody>
  {/if}
</div>

<style>
  @media (max-width: 640px) {
    .insights-page :global(.page-header-bar .otab) { min-block-size: 44px; }
  }
  .insights-page {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .banners {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 16px 0;
  }
  .banner {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 10px;
    padding: 8px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    font-size: var(--fs-s);
  }
  .banner-text {
    flex: 1 1 180px;
    min-width: 0;
  }
  .banner.warn {
    border-color: color-mix(in srgb, var(--warning) 35%, transparent);
    background: var(--warning-soft);
  }
  .banner.warn > :global(svg) {
    color: var(--warning);
  }
  .banner-body {
    flex: 1 1 160px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .report-view {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .filters {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .filter-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 22px;
    padding: 0 8px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 500;
    cursor: pointer;
  }
  .filter-chip:hover {
    background: var(--hover);
    color: var(--text);
  }
  .filter-chip.active {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    color: var(--text);
  }
  .filter-chip .count {
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }

  @media (pointer: coarse), (max-width: 640px) {
    .filter-chip { min-height: var(--hit-min); height: auto; }
  }

  /* A rich report row on the shared row look (.side-row): ~96 px, so the
     list paints only what is on screen. */
  .rep {
    content-visibility: auto;
    contain-intrinsic-size: auto 96px;
  }
  .rep-body {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-block: 8px;
  }
  .row-top,
  .row-stats,
  .row-actions {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .row-date {
    font-weight: 600;
    font-size: var(--fs-m);
  }
  .row-rel {
    font-size: var(--fs-xs);
  }
  .row-headline {
    font-size: var(--fs-s);
    font-weight: 400;
    line-height: 1.45;
    color: var(--text);
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .row-headline.dim {
    color: var(--text-dim);
  }
  .row-stats {
    gap: 10px;
    flex-wrap: wrap;
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .stat { display: inline-flex; align-items: center; gap: 2px; color: var(--text-dim); }
  .stat.good { color: var(--success); }
  .stat.bad { color: var(--warning); }
  .row-actions { flex-wrap: wrap; font-size: var(--fs-xs); }
  .more-reports { display: block; margin: 6px auto; }
  .list-empty { padding: 12px; font-size: var(--fs-s); }
</style>
