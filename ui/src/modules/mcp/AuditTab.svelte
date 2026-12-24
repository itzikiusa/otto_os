<script module lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  // Hoisted once per module — avoids constructing a locale formatter per row on every render.
  const auditTimeFmt = getDateTimeFormat(undefined, { dateStyle: 'short', timeStyle: 'medium' });
  function formatAuditTime(iso: string): string {
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? iso : auditTimeFmt.format(d);
  }
</script>

<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  import { formatBytes } from '../../lib/metric-format';
  import { untrack } from 'svelte';
  import { plural } from '../../lib/plural';
  // The governed-call audit ledger — every invoke (UI tester, gateway, inward
  // read-only server, outward otto.* tools) writes one redacted row here. The
  // table is filterable by server, tool, and decision; rows show the decision,
  // ok/error, latency, bytes, and time.
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { sentenceCase } from '../../lib/labels';
  import { loadErrorText } from '../../lib/loadError';
  import { announce } from '../../lib/announce.svelte';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { ws } from '../../lib/stores/workspace.svelte';
  import type { McpCallLogRow, McpServerDetail } from '../../lib/api/types';
  import McpPill from './McpPill.svelte';
  import StatsTab from './StatsTab.svelte';
  import { holdScroll } from '../../lib/scrollAnchor';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';

  interface Props {
    servers: McpServerDetail[];
    refreshKey?: number;
    initialServer?: string;
    initialTool?: string;
    initialRule?: string;
    initialRuleName?: string;
    onback?: () => void;
    backLabel?: string;
  }
  let { servers, refreshKey = 0, initialServer = '', initialTool = '', initialRule = '', initialRuleName = '', onback, backLabel = 'Back' }: Props = $props();

  let rows = $state.raw<McpCallLogRow[]>([]);
  let loading = $state(false);
  /** Failed load — inline with Retry, never the empty state. */
  let loadError = $state<string | null>(null);
  let fServer = $state(untrack(() => initialServer));
  let fTool = $state(untrack(() => initialTool));
  let fRule = $state(untrack(() => initialRule));
  let fDecision = $state('');
  let view = $state<'log' | 'stats'>('log');
  let filtersOpen = $state(untrack(() => !!(initialServer || initialTool || initialRule)));

  /** Rows per request. The server pages the ledger BEFORE its per-row
   *  visibility check, so `offset` counts ledger rows, not shown ones. */
  const PAGE = 200;
  const MAX_RENDERED_ROWS = 200;
  let nextOffset = 0;
  let hasMore = $state(false);
  let loadingMore = $state(false);
  let moreError = $state<string | null>(null);
  /** Bumped per (re)load so a stale "load more" never appends to new filters. */
  let generation = 0;
  let seenIds = new Set<string>();
  let windowStart = $state(0);
  const visibleRows = $derived(rows.slice(windowStart, windowStart + MAX_RENDERED_ROWS));
  const rowCount = $derived(hasMore ? `${rows.length}+ rows` : plural(rows.length, 'row'));
  const windowRange = $derived(`Showing ${windowStart + 1}–${Math.min(rows.length, windowStart + MAX_RENDERED_ROWS)} of ${rows.length}`);

  /** The filters of the rows on screen: Load more pages THEM, never a tool
   *  name typed into the box but not yet applied. */
  let applied = { server: '', tool: '', decision: '', rule: '' };
  /** Rows on screen come from a filtered query: an empty result then means
   *  "nothing matches", not "no calls yet" (the filter bar may be collapsed). */
  let filtered = $state(false);

  function clearFilters(): void {
    // The $effect below already reloads when the server/decision select
    // changes; load here only when the tool box was the sole filter.
    const effectReloads = !!(fServer || fDecision);
    fServer = '';
    fTool = '';
    fRule = '';
    fDecision = '';
    if (!effectReloads) void load();
  }

  function query(offset: number) {
    return {
      server_id: applied.server || undefined,
      rule_id: applied.rule || undefined,
      tool: applied.tool || undefined,
      decision: applied.decision || undefined,
      limit: PAGE,
      offset,
    };
  }

  async function load(): Promise<void> {
    const gen = ++generation;
    applied = { server: fServer, tool: fTool.trim(), decision: fDecision, rule: fRule };
    filtered = !!(applied.server || applied.tool || applied.decision || applied.rule);
    loading = true;
    moreError = null;
    if (typeof windowStart !== 'undefined') windowStart = 0;
    // A page still loading for the old filters is dropped by the generation
    // guard, which also skips its `loadingMore = false` — clear it here or
    // Load more stays disabled until the tab remounts.
    loadingMore = false;
    try {
      const page = await mcpCpApi.cpAudit(query(0));
      if (gen !== generation) return;
      seenIds = new Set(page.rows.map((r) => r.id));
      rows = page.rows;
      // The server reads PAGE ledger rows and THEN drops the ones this caller
      // can't see, so a short (even empty) page doesn't mean the end: it says
      // where the ledger continues and whether it has more (S17-304).
      nextOffset = page.next_offset;
      hasMore = page.has_more;
      loadError = null;
    } catch (e) {
      if (gen === generation) loadError = loadErrorText(e);
    } finally {
      if (gen === generation) loading = false;
    }
  }

  let grid = $state<HTMLElement>();
  let newestRead = 0;
  /** New calls while the tab is open (`mcp_audit`): the newest page is merged
   *  over the rows on screen. The pages read with Load more, the window, the
   *  filters, an open "Call details" and the scroll position stay; there is no
   *  loading state, and a failed read keeps what is shown. */
  async function refreshNewest(): Promise<void> {
    if (loading) {
      // The read on the wire may predate the call: ask once it has landed.
      setTimeout(() => void refreshNewest(), 500);
      return;
    }
    const gen = generation, read = ++newestRead;
    try {
      const page = await mcpCpApi.cpAudit(query(0));
      if (gen !== generation || read !== newestRead) return;
      const ids = new Set(page.rows.map((r) => r.id));
      // What was read further back stays, unless more than a page of calls
      // arrived meanwhile: joining the two would hide the hole between them.
      const last = rows.findLastIndex((r) => ids.has(r.id));
      const older = last >= 0 && page.has_more ? rows.slice(last + 1) : [];
      const added = page.rows.filter((r) => !seenIds.has(r.id)).length;
      const next = [...page.rows, ...older];
      seenIds = new Set(next.map((r) => r.id));
      if (older.length > 0) nextOffset += added;
      else {
        nextOffset = page.next_offset;
        hasMore = page.has_more;
      }
      await holdScroll(grid, '.arow', () => {
        rows = next;
        // Reading an older window: the same rows stay in it.
        if (windowStart > 0) windowStart = Math.max(0, Math.min(windowStart + added, next.length - MAX_RENDERED_ROWS));
        loadError = null;
      });
    } catch {
      /* keep the rows on screen; the next call or reconnect reads again */
    }
  }
  const pageShowing = usePageActive();
  // An agent at work writes a row every second or so: one read per few seconds.
  useResourceSync({
    kinds: ['mcp_audit'],
    refetch: refreshNewest,
    debounceMs: 1_000,
    maxWaitMs: 4_000,
    active: () => pageShowing() && view === 'log',
  });

  /** The next page, appended incrementally (rows already shown are skipped by id). */
  async function loadMore(): Promise<void> {
    if (loadingMore) return;
    const gen = generation;
    loadingMore = true;
    try {
      const page = await mcpCpApi.cpAudit(query(nextOffset));
      if (gen !== generation) return;
      const added: McpCallLogRow[] = [];
      for (const r of page.rows) {
        if (!seenIds.has(r.id)) {
          seenIds.add(r.id);
          added.push(r);
        }
      }
      if (added.length > 0) {
        const nextRows = [...rows, ...added];
        rows = nextRows;
        if (typeof windowStart !== 'undefined' && typeof MAX_RENDERED_ROWS !== 'undefined' && nextRows.length > MAX_RENDERED_ROWS) {
          windowStart = Math.max(0, nextRows.length - MAX_RENDERED_ROWS);
        }
      }
      nextOffset = page.next_offset;
      hasMore = page.has_more;
      moreError = null;
    } catch (e) {
      if (gen === generation) {
        moreError = loadErrorText(e);
        // Keep the pagination failure announcement at the request edge.
        announce(`Couldn’t load more rows: ${moreError}`, { assertive: true });
      }
    } finally {
      if (gen === generation) loadingMore = false;
    }
  }

  // LazyMount passes the props as one object, so a new server list signals every
  // prop. Only a new value reloads: a reload drops the pages already on screen.
  const refresh = $derived(refreshKey);
  $effect(() => {
    // Server + decision selects apply immediately; the tool box applies on submit.
    void fServer;
    void fDecision;
    void refresh;
    // untrack: load() reads the tool box, which applies on Enter / Apply —
    // tracked, every keystroke reloaded the ledger.
    untrack(() => void load());
  });

  /** Tool tooltip naming the agent session behind the call, when known. */
  function callTitle(r: McpCallLogRow): string {
    const sid = r.caller_session_id;
    if (!sid) return r.tool;
    const title = ws.getSession(sid)?.title;
    return `${r.tool} — from session ${title ?? `${sid.slice(0, 8)}…`}`;
  }
</script>

<div class="audit" data-testid="mcp-audit">
  <span class="sr-only" aria-live="polite" aria-atomic="true">
    {view === 'log' && !loading && !loadError ? (rows.length > MAX_RENDERED_ROWS ? windowRange : rowCount) : ''}
  </span>
  <div class="head">
    {#if onback}<button type="button" class="btn small" onclick={onback}><Icon name="chevronLeft" size={12} />{backLabel}</button>{/if}
    <h2>History</h2>
    {#if view === 'log'}
      {#if !loading && !loadError}<Badge><span class="count num">{rowCount}</span></Badge>{/if}
      {#if rows.length > MAX_RENDERED_ROWS}
        <div class="window-nav" role="group" aria-label="Visible audit rows">
          <span class="window-range num">{windowRange}</span>
          <button class="btn small ghost" disabled={windowStart === 0} onclick={() => (windowStart = Math.max(0, windowStart - MAX_RENDERED_ROWS))}>Newer</button>
          <button class="btn small ghost" disabled={windowStart + MAX_RENDERED_ROWS >= rows.length} onclick={() => (windowStart = Math.min(rows.length - MAX_RENDERED_ROWS, windowStart + MAX_RENDERED_ROWS))}>Older</button>
        </div>
      {/if}
    {/if}
    <div class="head-actions">
      {#if view === 'log'}
        <button
          class="btn small ghost"
          aria-expanded={filtersOpen}
          onclick={() => (filtersOpen = !filtersOpen)}
        >
          Filters
          <Icon name={filtersOpen ? 'chevronDown' : 'chevronRight'} size={12} />
        </button>
      {/if}
      <div class="segmented" role="group" aria-label="History view">
        <button aria-pressed={view === 'log'} onclick={() => (view = 'log')}>Log</button>
        <button
          data-testid="mcp-audit-bytool"
          aria-pressed={view === 'stats'}
          onclick={() => (view = 'stats')}
        >
          By tool
        </button>
      </div>
    </div>
  </div>

  {#if view === 'stats'}
    {#if filtered}<p class="more-note">By tool includes all visible calls. Return to Log to see the filtered results.</p>{/if}
    <StatsTab {refreshKey} />
  {:else}
    {#if filtersOpen}
      <div class="filter-fields">
        {#if fRule}
          <button type="button" class="btn small rule-filter" aria-label="Remove rule filter {initialRuleName || fRule}" title={fRule} onclick={() => { fRule = ''; void load(); }}>
            Rule · {initialRuleName || fRule}<Icon name="x" size={12} />
          </button>
        {/if}
        <select class="input filter-field" aria-label="Server" bind:value={fServer}>
          <option value="">All servers</option>
          {#each servers as s (s.id)}<option value={s.id}>{s.name}</option>{/each}
        </select>
        <input dir="ltr" aria-label="Filter by tool"
          bind:value={fTool}
          placeholder="Filter tool…"
          class="input mono filter-field"
          onkeydown={(e) => e.key === 'Enter' && !isImeComposing(e) && void load()}
        />
        <select class="input filter-field" aria-label="Decision" bind:value={fDecision}>
          <option value="">All decisions</option>
          <option value="allowed">{sentenceCase('allowed')}</option>
          <option value="approved">{sentenceCase('approved')}</option>
          <option value="auto_approved">{sentenceCase('auto_approved')}</option>
          <option value="denied">{sentenceCase('denied')}</option>
          <option value="dry_run">{sentenceCase('dry_run')}</option>
          <option value="pending_approval">{sentenceCase('pending_approval')}</option>
          <option value="error">{sentenceCase('error')}</option>
        </select>
        <button class="btn small" onclick={() => void load()}>Apply</button>
      </div>
    {/if}
    <LoadState what="the audit log" {loading} error={loadError} empty={rows.length === 0} onretry={() => void load()}>
      {#snippet emptyView()}
        {#if filtered}
          <EmptyState icon="note" title="No calls match these filters" body="Change a filter or clear them all to see every visible call." actionLabel="Clear filters" actionKind="secondary" onaction={clearFilters} />
        {:else}
          <EmptyState icon="note" title="No calls yet" body="Calls made by external MCP clients and by sessions through the gateway appear here." />
        {/if}
      {/snippet}
      <div class="grid" bind:this={grid}>
        <div class="thead">
          <span>Time</span>
          <span>Server</span>
          <span>Tool</span>
          <span>Decision</span>
          <span>Direction</span>
          <span class="num">Result</span>
          <span class="num">Latency</span>
          <span class="num">Bytes</span>
        </div>
        {#each visibleRows as r (r.id)}
          <!-- Each cell carries its column name (`.cl`): visually hidden while the
               header row shows, inline once rows stack on a phone. -->
          <div class="arow">
            <span class="cell when"><span class="cl">Time</span>{formatAuditTime(r.created_at)}</span>
            <span class="cell"><span class="cl">Server</span><span class="trunc" title={r.server_name ?? undefined}>{r.server_name ?? '—'}</span></span>
            <span class="cell mono"><span class="cl">Tool</span><span class="trunc" title={callTitle(r)}>{r.tool}</span>{#if r.dry_run}<span class="dry">dry run</span>{/if}</span>
            <span class="cell" title={r.decision_reason ?? undefined}><span class="cl">Decision</span><McpPill kind="decision" value={r.decision} small /></span>
            <span class="cell"><span class="cl">Direction</span><McpPill kind="direction" value={r.direction} small /></span>
            <span class="cell num">
              <span class="cl">Result</span>
              <!-- Words, not just a glyph: the icon is decorative. -->
              {#if r.ok}<span class="ok" title="Succeeded"><Icon name="check" size={13} /><span class="cl">OK</span></span>{:else}<span class="bad" title={r.error ?? 'Failed'}><Icon name="x" size={13} /><span class="cl">Failed</span></span>{/if}
            </span>
            <span class="cell num"><span class="cl">Latency</span>{r.latency_ms != null ? `${r.latency_ms}ms` : '—'}</span>
            <span class="cell num"><span class="cl">Bytes</span>{formatBytes(r.bytes)}</span>
            <details class="call-details">
              <summary>Call details</summary>
              <dl>
                <dt>Server</dt><dd>{r.server_name ?? '—'}</dd>
                <dt>Tool</dt><dd>{r.tool}</dd>
                {#if r.decision_reason}<dt>Decision reason</dt><dd>{r.decision_reason}</dd>{/if}
                {#if !r.ok}<dt>Error</dt><dd>{r.error ?? 'Failed'}</dd>{/if}
              </dl>
            </details>
          </div>
        {/each}
      </div>
    </LoadState>
    <LoadState what="more audit rows" variant="compact" loading={loadingMore && !!moreError} error={moreError} empty onretry={loadMore} />
    {#if !loading && !loadError && hasMore && !moreError}
      <div class="more">
        {#if rows.length === 0}
          <span class="more-note">No visible rows in this batch — more entries exist in the ledger.</span>
        {/if}
        <button
          class="btn small"
          data-testid="mcp-audit-more"
          disabled={loadingMore}
          onclick={() => void loadMore()}
        >
          {loadingMore ? 'Loading more rows…' : 'Load more'}
        </button>
      </div>
    {/if}
  {/if}
</div>

<style>
  .rule-filter { max-inline-size: 100%; white-space: normal; overflow-wrap: anywhere; }
  .audit {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-4);
    padding: var(--sp-4) var(--sp-5);
    border-block-end: 1px solid var(--border);
  }
  h2 {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .head-actions,
  .window-nav,
  .filter-fields {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-4);
  }
  .head-actions {
    margin-inline-start: auto;
  }
  .filter-fields {
    padding: var(--sp-4) var(--sp-5);
    border-block-end: 1px solid var(--border);
  }
  .filter-field {
    max-inline-size: 100%;
  }
  input.filter-field { flex: 1 1 min(30ch, 100%); }
  @media (max-width: 640px) {
    input.filter-field { flex-basis: 100%; }
  }
  .window-range,
  .more-note {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .grid {
    overflow: auto;
  }
  .thead,
  .arow {
    display: grid;
    grid-template-columns: 170px minmax(110px, 1fr) minmax(140px, 1.4fr) 130px 80px 64px 80px 80px;
    align-items: center;
    gap: 8px;
    padding: 6px 14px;
  }
  .thead {
    position: sticky;
    top: 0;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    z-index: 1;
  }
  .arow {
    border-bottom: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
    font-size: var(--fs-m);
    content-visibility: auto;
    contain-intrinsic-size: auto 68px;
  }
  .arow:hover {
    background: var(--hover);
  }
  .call-details {
    grid-column: 1 / -1;
    min-inline-size: 0;
  }
  .call-details summary {
    cursor: pointer;
    min-block-size: 32px;
    align-content: center;
    inline-size: fit-content;
  }
  .call-details dl {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 4px;
    margin: 8px 0;
  }
  .call-details dt { font-weight: 500; }
  .call-details dd {
    margin: 0 0 8px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    min-inline-size: 0;
  }
  .cell {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* `.cell` is a flex box, so its own text-overflow never reaches a bare text
     node — long server/tool names need a real block child to get an ellipsis. */
  .trunc {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .num {
    justify-content: flex-end;
    text-align: end;
  }
  .when {
    font-variant-numeric: tabular-nums;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
  .dry {
    margin-inline-start: 4px;
    flex: none;
    font-size: var(--fs-xs);
    text-transform: uppercase;
    color: var(--info);
  }
  .bad {
    color: var(--danger);
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .ok {
    color: var(--success);
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .cl {
    position: absolute;
    inline-size: 1px;
    block-size: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
  .more {
    display: flex;
    align-items: center;
    justify-content: center;
    flex-wrap: wrap;
    gap: var(--sp-4);
    padding: var(--sp-5);
  }

  @media (max-width: 640px) {
    .thead {
      display: none;
    }
    .arow {
      grid-template-columns: 1fr 1fr;
      gap: 4px 8px;
    }
    .cell.num {
      justify-content: flex-start;
    }
    .cl {
      position: static;
      inline-size: auto;
      block-size: auto;
      overflow: visible;
      clip-path: none;
      flex: none;
      font-size: var(--fs-xs);
      color: var(--text-dim);
    }
  }
</style>
