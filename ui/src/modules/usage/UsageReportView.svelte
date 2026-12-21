<script lang="ts">
  // Usage report: daily / monthly / per-model / per-session tables for the
  // page's window, tokens first and cost as the last (secondary) column — in
  // the style of ccusage. "Download HTML" saves the same tables as one
  // self-contained file (reportHtml.ts). Root also gets the opt-in ccusage
  // cross-check below the tables.
  import { onMount } from 'svelte';
  import { formatNumber } from '../../lib/intlCache';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { downloadText } from '../../lib/components/exporters';
  import { usage } from '../../lib/api/usage.svelte';
  import { buildReportHtml, reportFileName, reportSessionName, reportPrices, tokenCells, TOKEN_HEADERS } from './reportHtml';
  import { outageTime } from './usageHealth';
  import { scrollFocus, focusSection } from './scrollFocus';
  import ReportActivity from './ReportActivity.svelte';
  import CcusagePanel from './CcusagePanel.svelte';

  let { admin }: { admin: boolean } = $props();

  const sections = { daily: 'Daily', monthly: 'Monthly', model: 'By model', session: 'By session' };
  const tableWins: Record<keyof typeof sections, ListWindow> = {
    daily: new ListWindow('tbody tr:not(.tw-spacer)', { min: 50, overscan: 12, rowH: 27 }),
    monthly: new ListWindow('tbody tr:not(.tw-spacer)', { min: 50, overscan: 12, rowH: 27 }),
    model: new ListWindow('tbody tr:not(.tw-spacer)', { min: 50, overscan: 12, rowH: 27 }),
    session: new ListWindow('tbody tr:not(.tw-spacer)', { min: 50, overscan: 12, rowH: 27 }),
  };
  function jump(id: string) {
    const heading = document.getElementById('usage-report-' + id);
    if (heading) focusSection(heading);
  }

  const SESSION_PAGE = 100;
  /** One report page. The overview's Session tab can fetch further pages. */
  const REPORT_SESSION_CAP = 1000;
  /** Model rows rendered (a provider can record thousands of model names). */
  const MODEL_CAP = 50;
  let sessionLimit = $state(SESSION_PAGE);

  onMount(() => usage.watchReport());

  const report = $derived(usage.report);
  // A slim report (a range switch after "Show more") shows the first page again.
  const limit = $derived(usage.reportFull ? sessionLimit : SESSION_PAGE);
  const sessions = $derived(report ? report.sessions.slice(0, limit) : []);
  // UX #120: slim load requests `SESSION_PAGE` rows, so a full first page has
  // `sessions.length === SESSION_PAGE` (never `> SESSION_PAGE`) while more rows
  // may exist in the full report.
  const hasMoreSessions = $derived(
    !!report && ((!usage.reportFull && report.sessions.length >= SESSION_PAGE) || report.sessions.length > limit),
  );
  const sessionsCapped = $derived(!!report && usage.reportFull && report.sessions.length >= REPORT_SESSION_CAP);

  interface TableRow {
    key: string;
    lead: string[];
    cells: string[];
  }
  const prices = $derived(report && reportPrices(report));
  const totalCells = $derived(prices ? tokenCells(prices.total) : undefined);
  const dailyRows = $derived<TableRow[]>(
    report ? report.daily.map((d) => ({ key: d.day, lead: [d.day], cells: tokenCells(d) })) : [],
  );
  const monthlyRows = $derived<TableRow[]>(
    prices ? prices.monthly.map((m) => ({ key: m.month, lead: [m.month], cells: tokenCells(m) })) : [],
  );
  const modelRows = $derived<TableRow[]>(
    report
      ? report.models.slice(0, MODEL_CAP).map((m) => ({
          key: m.provider + '\u0000' + m.model,
          lead: [m.model || 'unknown', m.provider],
          cells: tokenCells(m),
        }))
      : [],
  );
  const sessionRows = $derived<TableRow[]>(
    sessions.map((s) => ({
      key: s.session_id,
      lead: [
        reportSessionName(s),
        s.workspace_name ?? '—',
        [s.provider_slug || s.provider, s.account_label, s.model || 'unknown'].filter(Boolean).join(' · '),
        s.last_active.slice(0, 16),
      ],
      cells: tokenCells(s),
    })),
  );

  async function download(): Promise<void> {
    // The export requests the first 1,000 measured sessions and the
    // day×model table, fetched once on demand.
    const full = await usage.fullReport();
    if (!full) {
      toasts.error('Couldn’t load the full usage report', usage.reportError ?? undefined);
      return;
    }
    const file = reportFileName(full);
    let html = buildReportHtml(full);
    // UX #121: note when the session table hit this file's 1,000-row cap while
    // summary totals above still reflect the full date range.
    if (full.sessions.length >= REPORT_SESSION_CAP) {
      const note = `<p class="dim">Session list is capped at the top ${formatNumber(REPORT_SESSION_CAP, undefined, 'en-US')} measured sessions. Totals above cover the full range.</p>`;
      html = html.includes('</main>') ? html.replace('</main>', `${note}</main>`) : html.replace('</body>', `${note}</body>`);
    }
    if (!(await downloadText(html, file, 'text/html'))) return;
    toasts.success('Saved the usage report', file);
  }

  async function showMore(): Promise<void> {
    const from = limit;
    if (!usage.reportFull && !(await usage.fullReport())) return;
    sessionLimit = from + SESSION_PAGE;
  }

  function scopeLabel(): string {
    if (!report) return '';
    if (report.scope === 'own') return 'Your sessions';
    return report.otto_only ? 'Otto sessions' : 'All sessions on this Mac';
  }
</script>

<div class="report" data-testid="usage-report">
  <div class="report-bar">
    <span class="dim small">
      {#if report}{scopeLabel()} · last {report.days} days · generated {outageTime(report.generated_at)} · Current rate card · {report.priced_as_of}{/if}
    </span>
    <button class="btn small" disabled={!report || usage.reportLoading || !!usage.reportError} onclick={() => void download()} title={report ? 'Save this report as one HTML file' : 'Load the report first'}>
      <Icon name="download" size={12} /> Download HTML
    </button>
  </div>

  {#if report}
    {#if report.breakdown}
      {#key JSON.stringify([report.days, report.scope, report.otto_only])}
        <ReportActivity {report} detail={report.breakdown} stale={usage.reportLoading || !!usage.reportError} />
      {/key}
    {:else if usage.reportFull}
      <LoadState what="task activity" variant="compact" empty loading={usage.reportLoading}
        error={usage.reportError || 'The summary is still available.'} onretry={() => void usage.loadReport(true)} />
    {:else}
      <div class="report-bar">
        <button class="btn small" disabled={usage.reportLoading} onclick={() => void usage.loadReport(true)}>
          {usage.reportLoading ? 'Loading report…' : 'Show task activity and coverage'}
        </button>
      </div>
    {/if}
  {/if}

  {#if usage.reportError && !report}
    <LoadState what="the usage report" error={usage.reportError} empty onretry={() => void usage.loadReport()} loading={usage.reportLoading} />
  {:else if !report}
    <LoadState what="the usage report" loading empty rows={6} />
  {:else if report.totals.total_tokens === 0 && report.daily.length === 0 && !report.unmetered_session_count}
    <EmptyState icon="chart" title="No usage in this window" body={admin && usage.ottoOnly ? 'Choose a longer window or turn off Otto sessions only in More actions.' : 'Choose a longer window.'} />
  {:else}
    <nav aria-label="Report sections">
      {#each Object.entries(sections) as [id, caption] (id)}
        <button class="btn small" onclick={() => jump(id)}>{caption}</button>
      {/each}
    </nav>

    {#snippet tokenTable(id: keyof typeof sections, lead: string[], rows: TableRow[], total?: string[])}
      {@const caption = sections[id]}
      {@const lw = tableWins[id]}
      {@const win = lw.range(rows.length)}
      {@const colSpan = lead.length + TOKEN_HEADERS.length}
      <section class="panel card" aria-labelledby="usage-report-{id}">
        <h3 tabindex="-1" id="usage-report-{id}">{caption}</h3>
        {#if rows.length === 0}
          <p class="dim small">No usage in this window.</p>
        {:else}
          <div class="tbl-scroll" use:scrollFocus role="region" aria-label="{caption} usage table">
            <table aria-labelledby="usage-report-{id}" {@attach lw.attach}>
              <thead>
                <tr>
                  {#each lead as h (h)}<th scope="col">{h}</th>{/each}
                  {#each TOKEN_HEADERS as h (h)}<th scope="col" class="num">{h}</th>{/each}
                </tr>
              </thead>
              <tbody>
                {#if win.top}<tr class="tw-spacer" aria-hidden="true"><td colspan={colSpan} style:height="{win.top}px"></td></tr>{/if}
                {#each rows.slice(win.start, win.end) as row (row.key)}
                  <tr>
                    {#each row.lead as c, i (i)}<td title={c} class:lead-cell={i === 0}>{c}</td>{/each}
                    {#each row.cells as c, i (i)}<td class="num" class:dim={i === 5} class:strong={i === 4}>{c}</td>{/each}
                  </tr>
                {/each}
                {#if win.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan={colSpan} style:height="{win.bottom}px"></td></tr>{/if}
              </tbody>
              {#if total}
                <tfoot>
                  <tr>
                    <th scope="row" colspan={lead.length}>Total</th>
                    {#each total as c, i (i)}<td class="num" class:dim={i === 5}>{c}</td>{/each}
                  </tr>
                </tfoot>
              {/if}
            </table>
          </div>
        {/if}
      </section>
    {/snippet}

    {@render tokenTable('daily', ['Date'], dailyRows, totalCells)}
    {@render tokenTable('monthly', ['Month'], monthlyRows, totalCells)}
    {@render tokenTable('model', ['Model', 'Provider'], modelRows, totalCells)}
    {#if report.models.length > MODEL_CAP}
      <p class="dim small" data-testid="usage-report-models-more">{report.models.length - MODEL_CAP} smaller models are in the total · Download HTML lists every one</p>
    {/if}
    {@render tokenTable('session', ['Session', 'Workspace', 'Model', 'Last active'], sessionRows)}
    {#if hasMoreSessions}
      <div class="more">
        <button class="btn small" disabled={usage.reportLoading} onclick={() => void showMore()}>
          {#if usage.reportFull}Show more sessions ({report.sessions.length - limit} hidden){:else}Show more sessions{/if}
        </button>
      </div>
    {:else if sessionsCapped}
      <p class="dim small" data-testid="usage-report-sessions-cap">Showing the top {formatNumber(REPORT_SESSION_CAP, undefined, 'en-US')} measured sessions. Open Session in the overview for more history.</p>
    {/if}
  {/if}

  {#if admin}
    <CcusagePanel />
  {/if}
</div>

<style>
  .report {
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-width: 0;
  }
  .report-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 8px;
  }
  nav {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-3);
  }
  @media (pointer: coarse) {
    nav button { min-block-size: 44px; }
  }
  .panel {
    padding: 14px 16px;
    min-width: 0;
  }
  h3 {
    font-size: var(--fs-m);
    font-weight: 600;
    margin: 0 0 10px;
    color: var(--text);
  }
  .tbl-scroll {
    overflow: auto;
    max-block-size: min(60dvh, 480px);
    max-width: 100%;
    border-radius: var(--radius-s);
  }
  .tbl-scroll:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
  table {
    width: 100%;
    border-spacing: 0;
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
  }
  th,
  td {
    padding: 4px 8px;
    border-bottom: 1px solid var(--separator);
    text-align: start;
    white-space: nowrap;
  }
  .tw-spacer td {
    padding: 0;
    border: 0;
  }
  thead th {
    position: sticky;
    inset-block-start: 0;
    z-index: 1;
    background: var(--surface);
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  tfoot th,
  tfoot td {
    font-weight: 600;
    color: var(--text);
    border-bottom: none;
    border-top: 1px solid var(--border);
  }
  .num {
    text-align: end;
  }
  tr > :first-child {
    position: sticky;
    inset-inline-start: 0;
    background: var(--surface);
  }
  thead th:first-child { z-index: 2; }
  .lead-cell {
    color: var(--text);
    max-inline-size: min(280px, 36vw);
    white-space: normal;
    overflow-wrap: anywhere;
  }
  tbody tr:hover > td { background: color-mix(in srgb, var(--surface), var(--text) 6%); }
  .strong {
    font-weight: 600;
    color: var(--text);
  }
  .dim {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-s);
  }
  p.small {
    margin: 0;
  }
  .more {
    display: flex;
    justify-content: center;
  }
</style>
