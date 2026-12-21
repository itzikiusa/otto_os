<script lang="ts" module>
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  // The grid's dialogs load on first open. Module-level: ONE loader per
  // dialog, so a later open renders in the same frame, and a failed chunk
  // surfaces through LazyMount (toast + the open flag reset, so the next
  // click retries) instead of a silent, sticky no-op.
  const DocEditorLazy = lazyComponent(() => import('./DocEditor.svelte'));
  const RawDocViewerLazy = lazyComponent(() => import('./RawDocViewer.svelte'));
  const ExportDialogLazy = lazyComponent(() => import('./ExportDialog.svelte'));
  const RecordDiffLazy = lazyComponent(() => import('./RecordDiff.svelte'));
  const AggregateBuilderLazy = lazyComponent(() => import('./AggregateBuilder.svelte'));
  const ReviewModalLazy = lazyComponent(() => import('./ReviewModal.svelte'));
  const ContextPacketDialogLazy = lazyComponent(() => import('../../lib/components/ContextPacketDialog.svelte'));
  const VerticalViewLazy = lazyComponent(() => import('./VerticalView.svelte'));
  const JsonViewLazy = lazyComponent(() => import('./JsonView.svelte'));
  const CellViewerLazy = lazyComponent(() => import('./CellViewer.svelte'));
  const MongoFilterBarLazy = lazyComponent(() => import('./MongoFilterBar.svelte'));
  const ErrorPanelLazy = lazyComponent(() => import('./ErrorPanel.svelte'));</script>

<script lang="ts">
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { formatBytes } from '../../lib/metric-format';
  import { plural, pluralNoun } from '../../lib/plural'; import { INT_FMT } from '../../lib/dateFmt';
  // Result view orchestrator (GridView / JsonView / VerticalView) with
  // toolbar search, copy/export, quick-filter chips, selection, pending edits and footer.
  import { onDestroy, untrack } from 'svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { stashGridState, takeGridState, type GridTabState } from '../../lib/database/grid-tab-state';
  import Icon from '../../lib/components/Icon.svelte';
  import { onTabKey } from '../../lib/tabKeys';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { isCacheClipped, BUDGET_STORAGE_KEY, isReleased, releasedRows, resultBudget } from '../../lib/stores/db-result-budget';
  import { findInPage } from '../../lib/findinpage.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { downloadBlob } from '../../lib/downloadBlob';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import {
    database,
    effectiveViewMode,
    viewModeReason,
    type ViewMode,
  } from '../../lib/stores/database.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import ResultViewPicker from './ResultViewPicker.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { isTouchFirst } from '../../lib/enterSends';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { obviousWriteVerb, splitModeFor } from '../../lib/database/sql-dialect';
  import { isSingleRead, statementLine } from '../../lib/database/sql-util';
  import { confirmer } from '../../lib/confirm.svelte';
  import { buildFilteredQuery, type FilterMode } from './query-filter';
  import { chipsMatch, compileChip, type CompiledChip } from '../../lib/database/filter-chips';
  import { databaseAccessChild } from '../../lib/access-options';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import type { QueryResult, DbForeignKey } from '../../lib/api/types';
  import GridView from './GridView.svelte';
  // Alt views, CellViewer, MongoFilterBar and modal-only children load on first
  // use through the module-level `lazyComponent`s above, so the default grid
  // (and Home's DB widget) stays lean.
  import InsertActions, { insertItems } from './InsertActions.svelte';
  import { EditFlow, SET_EMPTY, SET_NULL, type RowPatch } from './EditFlow.svelte';
  import { orderRisk, precisionRisk } from './grid-inspection';
  import { filterPresetScope, filterPresetItems } from './grid-presets';
  import MongoSample from './MongoSample.svelte';
  let sampleOpen = $state(false);
  import { qid, valueLiteral } from './edit-sql';
  import { ALT_BATCH, altBatchSize, cellStr, copyWithToast, isComplex } from './results-format';
  import { newExpansionState } from '../../lib/jsonTree/expansion-plan';
  import { cellMatchesFilter, resultSetLabel } from './grid-format';
  import { columnStats } from './column-stats';
  import { tsvLine } from './grid-range';
  import { sortView, toggleThen, type SortKey } from './grid-sort';
  import SortChip from './SortChip.svelte';
  import { bufferIsRan, serverSortSql } from './server-sort';
  import { fillMenu, planFill } from './grid-fill';
  import { api } from '../../lib/api/client';
  import { copyNumericText, confirmPrecision } from './spreadsheet-copy';
  import { CheckedPages } from './checked-pages';
  import { carryOrDrop, carryScope, parkOpenEditors, restorePending } from './pending-carry';
  import { hiddenCols } from './hidden-cols.svelte';
  import { tableLayoutKey } from './grid-layout';
  import { gridValue } from '../../lib/database/blob-text';
  import { binaryFilterOff } from '../../lib/database/binary-cells';
  import {
    colCellAt,
    dropColScans,
    dropScan,
    filterRowsChunked,
    gridResultScope,
    memoFilter,
    memoSort,
    prebuild,
    scanRowAt,
    type ViewRow,
  } from './grid-view-cache';
  import RowDetail, { prefetchRowDetail } from './RowDetail.svelte';
  import AddRowButton from './AddRowButton.svelte';
  import InsertRowHost from './InsertRowHost.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';

  // Menu actions capture cell values. Destroying this result (source switch,
  // closure or access revocation) must release them without closing a newer
  // menu opened elsewhere in the app.
  let menuSeq: number | null = null;
  function showMenu(event: MouseEvent | KeyboardEvent, items: MenuItem[]): void {
    ctxMenu.show(event, items);
    menuSeq = ctxMenu.seq;
  }
  onDestroy(() => {
    if (ctxMenu.open && ctxMenu.seq === menuSeq) ctxMenu.close();
  });

  // ── Send-to-agent dialog (B2a) ────────────────────────────────────────────────
  let sendToAgentOpen = $state(false);
  let sendToAgentPayload = $state<unknown>(null);
  // ── WP4: aggregate pipeline builder + compare-two-records ───────────────────
  let pipelineOpen = $state(false);
  // AggregateBuilder stays mounted once opened (it keeps its draft pipeline
  // across close/reopen) but isn't loaded until the first open.
  let pipelineMounted = $state(false);
  $effect(() => {
    if (pipelineOpen) pipelineMounted = true;
  });
  /** liveRows indices of the two records being compared (null = closed). */
  let compare = $state<[number, number] | null>(null);
  /** A record exactly as the Vertical/JSON views build it (uniqueColNames-keyed). */
  function objRowAt(idx: number): Record<string, unknown> {
    const o: Record<string, unknown> = {};
    uniqueColNames.forEach((n, i) => (o[n] = liveRows[idx]?.[i]));
    return o;
  }

  interface Props {
    result: QueryResult | null;
    error?: string | null;
    /** Compact mode for dashboard widget mini-grids (no toolbar/footer). */
    mini?: boolean;
    /** Active statement — enables editability detection when set. */
    statement?: string;
    /** Connection id the result came from — required for inline editing. */
    connectionId?: string | null;
    /**
     * The scope node the result RAN with (the tab's `ran_node`; `null` = no
     * database selected at run time). Edits, "Copy as INSERT" and the
     * post-apply refresh target it — never whatever the selector shows now.
     * Omitted where there is no query tab (widgets, Athena).
     */
    ranNode?: string | null;
    /** True while the active tab's query is in flight — drives the running overlay. */
    running?: boolean;
    /**
     * When the in-flight run started (epoch ms, the tab's `pending.startedAt`).
     * The overlay counts from it, so switching tab / connection / view or
     * reloading doesn't restart the clock at 0s. Absent → counts from mount.
     */
    startedAt?: number | null;
    /**
     * Stable key of the query tab this grid currently shows (its uid). Sort,
     * search, column filters and un-applied edits are kept per tab under it
     * (grid-tab-state.ts) instead of leaking across tabs / being discarded.
     */
    tabKey?: string | null;
    /** Active tab's current row offset (footer pager). */
    offset?: number;
    /**
     * The result view to render, resolved by the owner (QueryEditor →
     * `effectiveViewMode`: tab pick → column threshold → connection memory →
     * engine default). Without it the component keeps a local grid/vertical/json
     * state — dashboard mini widgets and the Athena view have no query tab.
     */
    viewMode?: ViewMode;
    /** Why `viewMode` is what it is (the view switch's tooltip). */
    viewReason?: string;
    /** The tab's explicit pick, if any — shows the "Auto" chip that clears it. */
    tabPick?: ViewMode | null;
    /**
     * User picked a view (`null` = back to automatic). The store write happens in
     * the owner — this component is also mounted where there is no tab to write.
     */
    onviewmode?: (m: ViewMode | null) => void;
    /**
     * Cancel the in-flight query behind `running`. A DB Explorer tab (a
     * `connectionId` is set) defaults to `database.abortQuery()`; a host with no
     * tab (Athena) passes its own — without one the running card has no Cancel,
     * rather than a button that would stop some OTHER query in the explorer.
     */
    oncancel?: () => void;
    /** Messages: a statement's line clicked → show it in the editor. */
    onrevealline?: (line: number) => void;
  }
  let {
    result: resultProp,
    onrevealline,
    error = null,
    mini = false,
    statement,
    connectionId,
    ranNode,
    running = false,
    startedAt = null,
    tabKey = null,
    offset = 0,
    viewMode,
    viewReason,
    tabPick = null,
    onviewmode,
    oncancel,
  }: Props = $props();
  $effect(() => { if (running) ErrorPanelLazy.prefetch(); }); // a failure then mounts its panel at once

  // A result from a DB Explorer query tab (vs a dashboard mini widget or the
  // Athena view). Everything that reads or writes the explorer's store — its
  // engine, quick-filter chips, pager, statement splicing, the DB Assistant —
  // is gated on this, so another page's grid can't show the explorer's filter
  // chips, label an Athena error "MYSQL", or rewrite the explorer's editor.
  const hosted = $derived(!!connectionId);
  /** The DB Assistant spawns an agent — the editor's Ask AI buttons need this too. */
  const canAssist = $derived(auth.can('agents', 'edit'));
  const cancelQuery = $derived.by<(() => void) | null>(() => {
    const cancel = oncancel ?? (hosted ? () => void database.abortQuery(undefined, { report: true }) : null);
    return cancel ? () => { cancelAsked = true; cancel(); } : null;
  });

  // ── Multi-result switcher (multi-statement batches) ──────────────────────────
  // The server returns the first statement's result at top level and the rest in
  // `more_results` (each with a statement preview + errored flag). The switcher
  // picks which set is shown; everything below reads `result` (the SHOWN set), so
  // Grid/Vertical/JSON, export, editing and the footer all follow the selection.
  let resultIdx = $state(0);
  let showMessages = $state(false); // C-103: one line per statement of the batch
  const resultSets = $derived<QueryResult[]>(
    resultProp ? [resultProp, ...(resultProp.more_results ?? [])] : [],
  );
  const result = $derived<QueryResult | null>(resultSets[resultIdx] ?? resultProp);
  // A brand-new upstream result resets the selection to the first set.
  $effect(() => {
    void resultProp;
    resultIdx = 0;
    showMessages = false;
  });

  // What to say when a result carries no columns. SQL engines return column
  // metadata even for an empty SELECT, so a column-less result there really is a
  // bare statement ack — but Mongo is schemaless: its columns are inferred from
  // the returned documents, so a `find` that matches NOTHING also arrives with
  // zero columns. Labelling that "Statement OK" reads as "your query ran but the
  // data is hidden". Distinguish by the write metadata the drivers do set:
  // `rows_affected` (and a `message`) mark a write; their absence is a read that
  // matched nothing.
  const emptyResultLabel = $derived(
    result?.message ??
      (result?.rows_affected != null
        ? `${INT_FMT.format(result.rows_affected)} ${pluralNoun(result.rows_affected, 'row')} affected`
        : result
          ? offset > 0 ? 'No more rows' : 'No rows returned'
          : 'Statement OK'),
  );

  // ── Running overlay elapsed counter ──────────────────────────────────────────
  // Ticks while the active tab's query is in flight so the overlay shows elapsed
  // seconds; stops + resets when the query settles or the component unmounts.
  let elapsed = $state(0);
  const isPageActive = usePageActive();
  $effect(() => {
    if (!running || !isPageActive()) return;
    const start = startedAt ?? Date.now();
    const tick = (): void => {
      elapsed = Math.max(0, Math.floor((Date.now() - start) / 1000));
    };
    // Immediately: no "0s" flash for a run that has been going for minutes.
    tick();
    // The label shows whole seconds: tick once per second, aligned to the next
    // second boundary of the run (not 4×/s).
    let iv: ReturnType<typeof setInterval> | undefined;
    const align = setTimeout(() => {
      tick();
      iv = setInterval(tick, 1000);
    }, 1000 - ((Date.now() - start) % 1000) + 5);
    return () => {
      clearTimeout(align);
      if (iv !== undefined) clearInterval(iv);
    };
  });

  // ── Run announcements (screen readers) ───────────────────────────────────────
  // The ticking "Running… Ns" text is visual only: a live region holding it was
  // re-read every second for the whole run. One always-mounted status says the
  // EDGES instead — "Running query" once, then finished / failed / canceled.
  let runAnnounce = $state('');
  let wasRunning = false;
  let cancelAsked = false;
  $effect(() => {
    const now = running;
    untrack(() => {
      if (now && !wasRunning) {
        cancelAsked = false;
        runAnnounce = 'Running query';
      } else if (!now && wasRunning) {
        runAnnounce = cancelAsked
          ? 'Stopped waiting for the query. Check the server cancellation result.'
          : error
            ? 'Query failed'
            : elapsed >= 1 ? `Query finished in ${elapsed} s` : 'Query finished';
      }
      wasRunning = now;
    });
  });
  // ── Footer pager (single auto-limited result only) ───────────────────────────
  // `auto_limited` (the server's applied LIMIT) lives on the top-level result and
  // is present only for a single paginatable SELECT / Mongo find — never batches.
  const pageSize = $derived(resultSets.length === 1 ? (resultProp?.auto_limited ?? 0) : 0);
  const showPager = $derived(!mini && hosted && pageSize > 0 && !!result);
  const pageRowCount = $derived(result?.rows.length ?? 0);
  const pageFrom = $derived(pageRowCount === 0 ? 0 : offset + 1);
  const pageTo = $derived(offset + pageRowCount);
  // Drivers fetch one row past the page: `truncated` says a next page exists.
  const hasNextPage = $derived(pageSize > 0 && !!result?.truncated);
  // Mini widget grids are previews — cap their rendering. The main grid renders
  // ALL fetched rows via windowed virtualization (only the visible slice is in
  // the DOM), so there's no row cap there.
  const MINI_MAX = 200;
  // The rows we render/filter/sort over. Re-seeded whenever the upstream result
  // changes (edits run against the DB and refresh via re-query, not in place).
  // `$state.raw`: only ever REASSIGNED. A deep proxy made every filter / sort /
  // search pass over 100k rows walk proxies (the first search key 0.7–0.9 s).
  let liveRows = $state.raw<unknown[][]>([]);
  // Column-name signature of the shown result. GridView takes it as its
  // `resetToken` (widths + scroll reset only when it changes).
  const colKey = $derived((result?.columns ?? []).map((c) => c.name).join('\u0001'));
  // Signature of the last rendered result (non-reactive — used only to decide
  // whether the view state should reset).
  let prevColKey: string | null = null;
  // The tab whose view state is live in this instance (non-reactive).
  const checkedPages = new CheckedPages();
  let prevTabKey: string | null = null;
  // The result the live view state was built on (non-reactive): on a tab
  // switch `resultProp` is already the INCOMING tab's when the effect runs.
  let shownResult: unknown = null, shownScope: string | null = null; // + what produced it (carryScope)
  /** The live view state, to park under the tab it belongs to. */
  function currentGridState(): GridTabState<RowPatch> {
    return {
      result: shownResult,
      colKey: prevColKey ?? '',
      search: searchInput,
      sortCol,
      sortDir,
      sortThen,
      colFilters: colFiltersInput,
      pending: parkOpenEditors(flow), // a half-typed cell / viewer edit survives the switch
    };
  }
  // Re-check the outgoing profile before carrying a draft onto fresh rows.
  let shownTarget: (() => boolean) | undefined;
  onDestroy(() => {
    if (prevTabKey) stashGridState(prevTabKey, untrack(currentGridState));
  });
  $effect(() => {
    // Rows always re-seed (edits re-query, not patch in place); a new result of the SAME tab + shape carries its drafts by key (pending-carry.ts).
    const scope = untrack(() => carryScope(statement, ranNode, connectionId)), moved = (tabKey ?? null) === prevTabKey && resultProp !== shownResult ? untrack(() => carryOrDrop(flow, liveRows, colKey === prevColKey && scope === shownScope && shownTarget?.() !== false)) : null;
    const checked = untrack(() => checkedPages.move(
      tabKey && statement && !mini && shownTarget?.() !== false && !error ? JSON.stringify([tabKey, colKey, connectionId, ranNode, statement, database.accessRevision]) : '',
      offset, flow.result, result, flow.editPkCols, flow.selected,
    ));
    liveRows = result ? (mini ? result.rows.slice(0, MINI_MAX) : result.rows) : [];
    // A different query tab: park the outgoing tab's sort/search/filters and
    // un-applied edits, and bring back the incoming tab's (when its result is
    // still the one they were made on) — never carry one tab's onto another.
    const key = tabKey ?? null;
    shownTarget = key ? untrack(() => database.tab?.ranCurrent) : undefined;
    if (key) resultBudget.touch(key);
    if (key !== prevTabKey) {
      if (prevTabKey) stashGridState(prevTabKey, untrack(currentGridState));
      prevTabKey = key;
      const saved = key ? takeGridState<RowPatch>(key) : null;
      if (saved && saved.colKey === colKey) {
        setSearch(saved.search);
        [sortCol, sortDir, sortThen] = [saved.sortCol, saved.sortDir, saved.sortThen ?? []];
        setColFilters(saved.colFilters);
        filterRow = Object.values(saved.colFilters).some((v) => v.trim() !== '');
        detailIdx = null; expansion = newExpansionState();
        prevColKey = colKey;
        flow.resetForResult();
        if (saved.result === resultProp && saved.pending.size > 0) flow.pending = saved.pending;
        compare = null;
        shownResult = resultProp; shownScope = scope;
        return;
      }
      // No parked state for this tab: start it clean (the shape check below
      // would otherwise keep the previous tab's sort when columns match).
      prevColKey = null;
    }
    // Preserve sort / search (and, in GridView, column widths / scroll) when the
    // new result has the SAME columns (a re-run of the same query), so the grid
    // doesn't jump; reset them only when the shape actually changes.
    if (colKey !== prevColKey) {
      setSearch('');
      setSort(null);
      setColFilters({});
      filterRow = false;
      detailIdx = null; expansion = newExpansionState(); // a different shape invalidates every per-path toggle
      prevColKey = colKey;
    }
    // A new result clears the selection and the (index-keyed) drafts; the carried ones come back on their rows.
    flow.resetForResult();
    if (checked.size) flow.selected = checked;
    if (moved && moved.dropped + (moved.carry ? untrack(() => restorePending(flow, moved.carry!, liveRows)) : 0) > 0) toasts.info('Some un-applied changes were dropped', moved.carry ? 'Their rows are no longer in the result.' : 'The query, its database or its connection changed, so they were not moved onto the new result.');
    compare = null; shownResult = resultProp; shownScope = scope;
  });
  $effect(() => { if (flow.pending.size === 0) pendingOnly = false; }); // the filter ends with the last draft
  // Tell the store how many un-applied edits the active tab holds (a tab
  // close asks before discarding them). Explorer grids only.
  $effect(() => {
    if (!hosted || mini) return;
    database.livePendingEdits = flow.pendingCells;
    return () => {
      database.livePendingEdits = 0;
    };
  });
  // Engine behind this result (drives dialect for inline edits).
  const engine = $derived(hosted ? (database.capabilities?.engine ?? null) : null);
  const rerunSafe = $derived(!!statement && isSingleRead(statement, splitModeFor(engine))); // C-082
  // A plain table view keeps its column layout per table (grid-layout.ts);
  // anything else per tab. `hiddenNow` names only columns this result has.
  const layoutKey = $derived(hosted ? tableLayoutKey(connectionId, statement, engine, ranNode) : null);
  const hideScope = $derived(layoutKey ?? tabKey);
  const hiddenNow = $derived(hosted ? hiddenCols.of(hideScope, colKey).filter((n) => colKey.split('\u0001').includes(n)) : []);
  // "Expand JSON" mode pretty-prints complex grid cells inline (GridView grows
  // its rows to a fixed taller height so the virtualization math stays exact).
  let expandJson = $state(false);
  // ── WP2: nested-document expansion (Vertical + JSON views) ──────────────────
  // Node budget + sticky per-path toggles + Expand/Collapse all, shared by both
  // alt views so a branch opened in one is open in the other. The views mutate
  // it through `expansion-plan.ts`'s helpers (`setOverride`/`setExpansionMode`),
  // which bump its `version` — that is what their derived plans key on.
  let expansion = $state(newExpansionState());
  // Result view mode: columnar grid, one JSON object per row, or a vertical
  // row-per-record layout (like Postgres `\x` / ClickHouse FORMAT Vertical).
  // Controlled by the `viewMode` prop when the owner has a query tab to keep it
  // on; otherwise (mini widgets, Athena) a local pick that starts at Grid.
  let localMode = $state<ViewMode>('grid');
  // The owner resolves the view against the tab's FIRST result set, but a
  // multi-statement batch shows one set at a time (the switcher above), each with
  // its own width. Without a tab pick, re-resolve against the SHOWN set so the
  // Settings → Appearance "Auto-Vertical by engine" threshold applies to Result 2
  // as it does to Result 1 — and the tooltip says why for the set on screen.
  const autoInputs = $derived({
    tabPick: null,
    connPick: database.connView,
    columnCount: result?.columns.length ?? 0,
    autoVerticalCols: ui.dbAutoVerticalFor(database.capabilities?.engine),
    engine: database.capabilities?.engine ?? null,
  });
  const ownerAuto = $derived(!!onviewmode && viewMode !== undefined && tabPick === null);
  const mode = $derived<ViewMode>(
    ownerAuto ? effectiveViewMode(autoInputs) : (viewMode ?? localMode),
  );
  const modeReason = $derived(ownerAuto ? viewModeReason(autoInputs) : viewReason);
  function pickView(m: ViewMode | null): void {
    if (onviewmode) onviewmode(m);
    else localMode = m ?? 'grid';
  }
  // The "Auto" chip only makes sense where a pick can be cleared back to the
  // automatic resolution — i.e. a tab-owned grid with an explicit pick on it.
  const showAutoChip = $derived(!!onviewmode && tabPick !== null);
  // What clearing the pick would land on (same resolution minus the tab pick).
  const VIEW_LABEL: Record<ViewMode, string> = { grid: 'Grid', vertical: 'Record', json: 'JSON' };
  const autoTitle = $derived(
    `Back to automatic: ${VIEW_LABEL[effectiveViewMode(autoInputs)]} (${viewModeReason(autoInputs)})`,
  );
  const VIEW_CAP = 500;
  let altShown = $state(ALT_BATCH);
  $effect(() => {
    const r = result;
    const selectedIndex = mode === 'vertical' ? untrack(() =>
      flow.selected.size ? viewRows.slice(0, VIEW_CAP).findIndex(row => flow.selected.has(row.idx)) : -1) : -1;
    altShown = Math.max(selectedIndex + 1, altBatchSize(r?.columns.length ?? 1));
  });
  // ── Search / filter ─────────────────────────────────────────────────────────
  // `searchInput` is what the box shows; `search` is what filters. Above
  // SEARCH_DEBOUNCE_ROWS loaded rows the filter pass (every row, plus the
  // highlight of every visible cell) runs once typing pauses, not per key —
  // the box itself stays instant.
  let searchInput = $state('');
  let search = $state('');
  const SEARCH_DEBOUNCE_ROWS = 20_000;
  const SEARCH_DEBOUNCE_MS = 120;
  let searchTimer: ReturnType<typeof setTimeout> | null = null;
  function setSearch(value: string, debounce = false): void {
    searchInput = value;
    if (searchTimer !== null) clearTimeout(searchTimer);
    searchTimer = null;
    if (!debounce || value === '' || liveRows.length <= SEARCH_DEBOUNCE_ROWS) {
      search = value;
      return;
    }
    searchTimer = setTimeout(() => {
      searchTimer = null;
      search = value;
    }, SEARCH_DEBOUNCE_MS);
  }
  $effect(() => () => {
    if (searchTimer !== null) clearTimeout(searchTimer);
  });
  const searchLc = $derived(search.trim().toLowerCase());
  const filtering = $derived(searchLc.length > 0);
  const gridText = (v: unknown, ci: number) => cellStr(gridValue(result, ci, v));
  // Per-row scan text, built ONCE per result rather than per keystroke (the
  // old code re-serialized every cell on every character typed — megabytes of
  // `JSON.stringify` per key on fat Mongo documents). It lives in
  // grid-view-cache.ts, keyed by the rows array: it survives a tab switch while
  // the tab's search is active, is pre-built in idle slices once the box is
  // focused on a big result (so the first key finds it done), and is freed
  // when the search is cleared or the box loses focus empty.
  /** Big results pre-build their search / column text while the user aims at
   *  the box (smaller ones build in one go on the first key, in < 20 ms). */
  let cancelPrebuild: (() => void) | null = null;
  function startPrebuild(target: 'search' | number): void {
    cancelPrebuild?.();
    cancelPrebuild = liveRows.length > SEARCH_DEBOUNCE_ROWS ? prebuild(liveRows, target, gridText) : null;
  }
  function stopPrebuild(): void {
    cancelPrebuild?.();
    cancelPrebuild = null;
  }
  $effect(() => () => stopPrebuild());
  function onSearchFocus(): void {
    if (!filtering) startPrebuild('search');
  }
  function onSearchBlur(): void {
    stopPrebuild();
    if (!filtering && searchInput === '') dropScan(liveRows);
  }
  // A cleared search frees its text (a re-seed with no search does too).
  $effect(() => {
    const rows = liveRows;
    if (!filtering) untrack(() => dropScan(rows));
  });
  // ── Quick-filter chips, applied CLIENT-SIDE over the loaded rows ─────────────
  // "Filter:"/"Exclude:" (database.filters) narrow the grid IMMEDIATELY here — the
  // same chips also rewrite the statement so pressing Run re-queries the server
  // for the full (uncapped) set. `raw` chips are hand-written SQL we can't
  // evaluate in the browser, so they're skipped client-side.
  const colIndexByName = $derived.by<Map<string, number>>(() => {
    const m = new Map<string, number>();
    result?.columns.forEach((c, i) => {
      if (!m.has(c.name)) m.set(c.name, i);
    });
    return m;
  });
  // A chip is "active" (worth filtering on) only when it has at least one value.
  const activeChips = $derived(
    (hosted ? database.filters : []).filter((c) => c.kind === 'col' && c.values.length > 0),
  );
  // Each active chip compiled into Set lookups (`compileChip`, filter-chips.ts).
  const compiledChips = $derived.by<CompiledChip[]>(() => {
    const out: CompiledChip[] = [];
    for (const c of activeChips) {
      const ci = c.kind === 'col' ? colIndexByName.get(c.column) : undefined;
      if (c.kind === 'col' && ci !== undefined) out.push(compileChip(c, ci));
    }
    return out;
  });
  const chipMatches = (row: unknown[]): boolean => chipsMatch(row, compiledChips, cellStr);
  // ── Header filter row (per column, client-side) ──────────────────────────────
  // Toggled from the toolbar; each column gets a "contains" box (plus =exact,
  // >n / <n, NULL, !NULL). Keyed by ORIGINAL column index; cleared when the
  // result's shape changes.
  let filterRow = $state(false);
  // `colFiltersInput` is what the boxes show; `colFilters` is what filters —
  // the same split (and the same SEARCH_DEBOUNCE_ROWS rule) as the toolbar
  // search, so typing into a header box over 100k rows doesn't run a full
  // filter pass per key.
  let colFiltersInput = $state.raw<Record<number, string>>({});
  let colFilters = $state.raw<Record<number, string>>(untrack(() => colFiltersInput));
  let colFilterTimer: ReturnType<typeof setTimeout> | null = null;
  /** Replace BOTH maps at once (reset / tab restore) — never debounced. */
  function setColFilters(next: Record<number, string>): void {
    if (colFilterTimer !== null) clearTimeout(colFilterTimer);
    colFilterTimer = null;
    colFiltersInput = next;
    colFilters = next;
  }
  function setColFilter(ci: number, text: string): void {
    colFiltersInput = { ...colFiltersInput, [ci]: text };
    if (colFilterTimer !== null) clearTimeout(colFilterTimer);
    colFilterTimer = null;
    // Clearing a box (or a small result) applies at once.
    if (text.trim() === '' || liveRows.length <= SEARCH_DEBOUNCE_ROWS) {
      colFilters = colFiltersInput;
      return;
    }
    colFilterTimer = setTimeout(() => {
      colFilterTimer = null;
      colFilters = colFiltersInput;
    }, SEARCH_DEBOUNCE_MS);
  }
  $effect(() => () => {
    if (colFilterTimer !== null) clearTimeout(colFilterTimer);
  });
  const activeColFilters = $derived(
    Object.entries(colFilters)
      .filter(([, t]) => t.trim() !== '')
      .map(([ci, t]) => [Number(ci), t] as const),
  );
  // Per-column display text, built on a column's FIRST filtered key (or in
  // idle slices once its box is focused on a big result) and reused for every
  // following key and every other box until the rows change — for a JSON
  // column `cellStr` is a full `JSON.stringify` per document. Cached per rows
  // array in grid-view-cache.ts; columns whose filter is cleared are freed.
  let focusedFilterCol: number | null = null;
  function onColFilterFocus(ci: number | null): void {
    stopPrebuild();
    focusedFilterCol = ci;
    if (ci !== null && !activeColFilters.some(([c]) => c === ci)) startPrebuild(ci);
    else if (ci === null) freeColScans(liveRows);
  }
  function freeColScans(rows: unknown[][]): void {
    const keep = new Set(activeColFilters.map(([c]) => c));
    if (focusedFilterCol !== null) keep.add(focusedFilterCol);
    dropColScans(rows, keep);
  }
  $effect(() => {
    const rows = liveRows;
    void activeColFilters;
    untrack(() => freeColScans(rows));
  });
  function colFilterMatches(rows: unknown[][], idx: number): boolean {
    for (const [ci, text] of activeColFilters) {
      const s = colCellAt(rows, ci, idx, gridText);
      const isNull = s === null || s === undefined;
      if (!cellMatchesFilter(isNull ? '' : s, isNull, text)) return false;
    }
    return true;
  }
  function toggleFilterRow(): void {
    filterRow = !filterRow;
    if (!filterRow) setColFilters({});
  }
  const unfilteredMemo = new WeakMap<unknown[][], ViewRow[]>();
  function unfilteredView(rows: unknown[][]): ViewRow[] {
    let v = unfilteredMemo.get(rows);
    if (!v) {
      v = rows.map((row, idx) => ({ row, idx }));
      unfilteredMemo.set(rows, v);
    }
    return v;
  }
  let asyncFiltered = $state.raw<{ key: string; rows: unknown[][]; view: ViewRow[] } | null>(null);
  let filteringBusy = $state(false);
  const filterKey = $derived.by(() => {
    const hasChips = activeChips.length > 0;
    const hasCols = activeColFilters.length > 0;
    if (!filtering && !hasChips && !hasCols) return '';
    return [filtering ? searchLc : '', JSON.stringify(activeColFilters), JSON.stringify(activeChips.map((c) => (c.kind === 'col' ? [c.column, c.op, c.values] : null)))].join('\u0001');
  });
  $effect(() => {
    const rows = liveRows;
    const key = filterKey;
    const hasChips = activeChips.length > 0;
    const hasCols = activeColFilters.length > 0;
    const needle = searchLc;
    if (!key || rows.length <= SEARCH_DEBOUNCE_ROWS || (!filtering && !hasCols)) {
      asyncFiltered = null;
      filteringBusy = false;
      return;
    }
    filteringBusy = true;
    return filterRowsChunked(
      rows,
      (row, idx) => (!hasChips || chipMatches(row)) && (!hasCols || colFilterMatches(rows, idx)) && (!needle || scanRowAt(rows, idx, gridText).includes(needle)),
      (view) => { asyncFiltered = { key, rows, view }; filteringBusy = false; },
    );
  });
  // Row actions wait through both the debounce and the chunked scan. Until
  // both finish the grid may show the previous filter or every loaded row.
  const filterStale = $derived(searchInput !== search || colFiltersInput !== colFilters ||
    (!!filterKey && liveRows.length > SEARCH_DEBOUNCE_ROWS && (filtering || activeColFilters.length > 0)
      && !(asyncFiltered && asyncFiltered.rows === liveRows && asyncFiltered.key === filterKey)));
  const filteredRows = $derived.by<ViewRow[]>(() => {
    const rows = liveRows;
    const key = filterKey;
    if (!key) return unfilteredView(rows);
    if (rows.length > SEARCH_DEBOUNCE_ROWS && (filtering || activeColFilters.length > 0)) {
      // Only a result for THIS rows array AND filter key may stand in (else rows from an older filter show).
      if (asyncFiltered && asyncFiltered.rows === rows && asyncFiltered.key === key) return asyncFiltered.view;
      return unfilteredView(rows);
    }
    const hasChips = activeChips.length > 0;
    const hasCols = activeColFilters.length > 0;
    return memoFilter(rows, key, () => {
      const all = unfilteredView(rows);
      const needle = searchLc;
      const out: ViewRow[] = [];
      for (let idx = 0; idx < rows.length; idx++) {
        const row = rows[idx];
        if (hasChips && !chipMatches(row)) continue;
        if (hasCols && !colFilterMatches(rows, idx)) continue;
        if (needle && !scanRowAt(rows, idx, gridText).includes(needle)) continue;
        out.push(all[idx]);
      }
      return out;
    });
  });
  // ── Row detail side panel (grid view) ────────────────────────────────────────
  // The record under the grid's cursor, one field per line — TablePlus's
  // "row detail". Remembered per device; the panel is user-toggled, so it never
  // appears on its own and shifts the grid.
  const DETAIL_KEY = 'db.rowDetail';
  let showDetail = $state(
    ((): boolean => {
      try {
        return localStorage.getItem(DETAIL_KEY) === '1';
      } catch {
        return false;
      }
    })(),
  );
  function toggleDetail(): void {
    showDetail = !showDetail;
    try {
      localStorage.setItem(DETAIL_KEY, showDetail ? '1' : '0');
    } catch {
      /* storage unavailable — non-fatal */
    }
  }
  /** liveRows index shown in the panel: the cursor row, else the first
   *  selected row, else the first row in view. */
  let detailIdx = $state<number | null>(null);
  const detailRow = $derived.by<number | null>(() => {
    if (detailIdx !== null && detailIdx < liveRows.length) return detailIdx;
    const sel = flow.selected.size > 0 ? [...flow.selected][0] : null;
    if (sel !== null && sel !== undefined) return sel;
    return viewRows[0]?.idx ?? null;
  });
  function stepDetail(delta: number): void {
    const cur = detailRow;
    if (cur === null) return;
    const pos = viewRows.findIndex((r) => r.idx === cur);
    const next = viewRows[Math.max(0, Math.min(viewRows.length - 1, pos + delta))];
    if (next) detailIdx = next.idx;
  }
  // ── Sort (client-side, over the filtered view) ───────────────────────────────
  // A header click cycles the primary column none → asc → desc → none; Shift+
  // click adds / flips / drops a secondary key (grid-sort.ts compares).
  let sortCol = $state<number | null>(null);
  let sortDir = $state<'asc' | 'desc' | null>(null);
  const sorting = $derived(sortCol !== null && sortDir !== null);
  /** Secondary sort keys after sortCol / sortDir (Shift+click a header, C-218). */
  let sortThen = $state.raw<SortKey[]>([]);
  const sortKeys = $derived<SortKey[]>(sortCol !== null && sortDir !== null ? [{ col: sortCol, dir: sortDir }, ...sortThen] : []);
  function setSort(col: number | null, dir: 'asc' | 'desc' | null = null): void { [sortCol, sortDir, sortThen] = [col, col === null ? null : dir, []]; }
  function cycleSort(colIndex: number, add = false): void {
    if (add && sorting && colIndex !== sortCol) sortThen = toggleThen(sortThen, colIndex);
    else if (sortCol !== colIndex) setSort(colIndex, 'asc');
    else if (sortDir === 'asc') sortDir = 'desc';
    else setSort(null);
  }
  // Final displayed rows: filter first, then sort (grid-sort.ts, stable). The
  // last sorted view is kept per rows array: switching back to a sorted tab
  // skips the 100k-string collator sort (150–400 ms in JSC).
  /** "Changed rows only" in the pending bar (C-281): the view keeps rows with a parked draft. */
  let pendingOnly = $state(false);
  const viewRows = $derived.by<{ row: unknown[]; idx: number }[]>(() => {
    const base = pendingOnly && flow.pending.size > 0 ? filteredRows.filter((r) => flow.pending.has(r.idx)) : filteredRows;
    if (!sortKeys.length) return base;
    const keys = sortKeys;
    return memoSort(liveRows, base, keys.map((k) => `${k.col}|${k.dir}`).join(','), () => sortView(base, keys));
  });
  // Filtered/sorted rows as plain objects (for the JSON / vertical views),
  // capped. `idx` is the ORIGINAL liveRows index so per-document edits can
  // target the row's key regardless of filter/sort order.
  /** How many records the alt views may draw right now (batch ∩ hard cap). */
  const altCap = $derived(Math.min(altShown, VIEW_CAP));
  // Duplicate column names (e.g. `SELECT a.id, b.id …` or `SELECT a, "a (2)", a`)
  // must never silently collide when rows are objectified for JSON / Vertical views.
  const uniqueColNames = $derived.by<string[]>(() => {
    const used = new Set<string>();
    return (result?.columns ?? []).map((c) => {
      if (!used.has(c.name)) {
        used.add(c.name);
        return c.name;
      }
      let n = 2;
      let candidate = `${c.name} (${n})`;
      while (used.has(candidate)) {
        n++;
        candidate = `${c.name} (${n})`;
      }
      used.add(candidate);
      return candidate;
    });
  });
  const objRows = $derived.by<{ obj: Record<string, unknown>; idx: number }[]>(() => {
    if (!result || mode === 'grid') return [];
    const names = uniqueColNames;
    return viewRows.slice(0, altCap).map(({ row, idx }) => {
      const o: Record<string, unknown> = {};
      names.forEach((n, i) => (o[n] = row[i]));
      return { obj: o, idx };
    });
  });
  /** Records still drawable below the current batch (excludes the hard-capped tail). */
  const altRemaining = $derived(
    mode === 'grid' ? 0 : Math.max(0, Math.min(viewRows.length, VIEW_CAP) - altCap),
  );
  const viewTruncated = $derived(mode !== 'grid' && viewRows.length > VIEW_CAP);
  // Every record the JSON / Vertical views may draw, for ⌘F to search past the
  // drawn batch (json-find.ts). Lazy: only a find reads it.
  const findRows = $derived.by<Record<string, unknown>[]>(() => {
    if (!result || mode === 'grid') return [];
    const names = uniqueColNames;
    return viewRows.slice(0, VIEW_CAP).map(({ row }) => {
      const o: Record<string, unknown> = {};
      names.forEach((n, i) => (o[n] = row[i]));
      return o;
    });
  });
  // ── Edit flow ────────────────────────────────────────────────────────────────
  // Editability, cell drafts, selection, viewer / doc editor and the review
  // modal live on ONE EditFlow instance. Its inputs are pushed from here (a
  // `.svelte.ts` class must not create effects at construction); the views get
  // `flow` as a prop and read/call it directly.
  const accessChild = $derived(databaseAccessChild(connectionId === database.selectedConnId ? database.activeDb : undefined));
  // Edits run in the scope the result RAN with (`ranNode`), so authorize them
  // against that scope rather than the selector's current value.
  const editAccessChild = $derived(
    ranNode === undefined
      ? accessChild
      : databaseAccessChild(connectionId === database.selectedConnId ? ranNode : undefined),
  );
  const canModify = $derived(!!connectionId && (!tabKey || database.tab?.ranCurrent?.() !== false) && resourceAccess.can('connection',connectionId,'db_data','database','edit',editAccessChild));
  const canExport = $derived(!!connectionId && resourceAccess.can('connection',connectionId,'db_export','database','view',accessChild));
  $effect(()=>{if(connectionId)void resourceAccess.load('connection',connectionId,accessChild);});
  $effect(()=>{if(connectionId&&editAccessChild!==accessChild&&editAccessChild!==undefined)void resourceAccess.load('connection',connectionId,editAccessChild);});
  // `viewOrder` per view array (memoised like `unfilteredView`): a tab switch
  // back to an unchanged 100k-row view reuses it instead of re-mapping.
  const viewOrderMemo = new WeakMap<{ row: unknown[]; idx: number }[], number[]>();
  function viewOrderOf(view: { row: unknown[]; idx: number }[]): number[] {
    let o = viewOrderMemo.get(view);
    if (!o) {
      o = view.map((r) => r.idx);
      viewOrderMemo.set(view, o);
    }
    return o;
  }
  const flow = new EditFlow();
  // While an error is shown, `result` is still the PREVIOUS run's while
  // `statement` is the failed one — never pair them (BUG-7: the edit flow and
  // the PK lookup ran the old rows against the failed statement's table). The
  // ErrorPanel / agent paths keep the failed `statement`.
  const gridStatement = $derived(error ? undefined : statement);
  $effect(() => {
    flow.update({
      result,
      liveRows,
      statement: gridStatement,
      connectionId,
      ranNode,
      engine,
      canModify,
      uniqueColNames,
      mini,
      viewOrder: viewOrderOf(viewRows),
      filterStale,
      resultCount: resultSets.length,
    });
  });
  // Resolve table PK/FK metadata once per result (hits client/server RAM cache; 1 pooled conn on cold miss).
  $effect(() => {
    void gridStatement; void connectionId; void ranNode; void result?.columns;
    if (ranNode === undefined) void database.activeDb;
    void database.capabilities?.sql;
    void flow.resolveTarget(true);
  });
  // "Query by value" / "Add to query": write the rebuilt query into the editor
  // AND the clipboard — never run it (the user reviews + presses Run). The query
  // is built from the active statement by the same WHERE/find-filter splicer the
  // quick-filter chips use (see ./query-filter + the store's splitStatement).
  function applyFilterQuery(query: string, mode: FilterMode): void {
    // Sets the editor statement AND clears any quick-filter chips (the rewritten
    // query now owns the WHERE) so the chip bar can't later discard the splice.
    database.setStatementFromCellFilter(query); // reflects in the editor (CodeEditor rebuilds)
    // Clipboard parity with the editor; a failed copy toasts its own error, so
    // the confirmation only claims "copied" when the copy landed.
    const title = mode === 'set' ? 'Query by value' : 'Added to query';
    void copyWithToast(query).then((ok) =>
      toasts.success(title, ok ? 'Query updated & copied — press Run to execute' : 'Query updated — press Run to execute'),
    );
  }
  // ── Quick-filter context menus (cell + header) ───────────────────────────────
  function shortLabel(v: unknown): string {
    const s = v === null || v === undefined ? 'NULL' : cellStr(v);
    return s.length > 28 ? s.slice(0, 28) + '…' : s;
  }
  /** All FKs whose `columns` include `col` — drives in-grid FK nav. */
  const pageRisk = $derived(showPager && (hasNextPage || offset > 0) && engine !== 'mongodb' ? orderRisk(statement ?? '', flow.editPkCols) : null);
  function fksForColumn(col: string): DbForeignKey[] {
    return flow.editFks.filter((fk) => fk.columns.includes(col));
  }
  /** Build `SELECT * FROM <ref_table> WHERE <ref_col> = <val> [AND …] LIMIT 1`
   *  targeting the row a single-table FK points at. Every FK column is matched
   *  to its referenced column using THIS row's values (composite-FK safe). A
   *  NULL local value short-circuits to null (no navigable target). */
  function fkTargetSql(fk: DbForeignKey, rowIdx: number): string | null {
    if (!result || result.cells_truncated || result.masked || fk.columns.length !== fk.ref_columns.length) return null;
    if (new Set(fk.columns).size !== fk.columns.length || new Set(fk.ref_columns).size !== fk.ref_columns.length) return null;
    const conds: string[] = [];
    for (let i = 0; i < fk.columns.length; i++) {
      const localCol = fk.columns[i];
      const refCol = fk.ref_columns[i];
      if (!refCol || result.columns.filter(c => c.name === localCol).length !== 1) return null;
      const ci = result.columns.findIndex((c) => c.name === localCol);
      if (ci < 0) return null;
      const v = liveRows[rowIdx][ci];
      if (v === null || v === undefined) return null; // no row referenced
      conds.push(`${qid(engine, refCol)} = ${valueLiteral(engine, v, result.columns[ci]?.type_hint)}`);
    }
    if (conds.length === 0) return null;
    const ref = fk.ref_schema
      ? `${qid(engine, fk.ref_schema)}.${qid(engine, fk.ref_table)}`
      : qid(engine, fk.ref_table);
    return `SELECT * FROM ${ref} WHERE ${conds.join(' AND ')} LIMIT 1`;
  }
  /** C-213: the row an FK field of the detail row references — one keyed SELECT … LIMIT 1, peeked in the detail pane (the tab's result is untouched). */
  function peekFk(ci: number): Promise<QueryResult> | null {
    const fk = fksForColumn(result?.columns[ci]?.name ?? '')[0];
    const sql = fk && detailRow !== null && connectionId ? fkTargetSql(fk, detailRow) : null;
    return sql && database.selectedConnId === connectionId && database.tab.ranCurrent?.() !== false ? api.post<QueryResult>(`${database.connBase(connectionId!)}/query`, { statement: sql, node: flow.scopeNode(), read_only: true }) : null;
  }
  function buildCellMenuItems(ci: number, v: unknown, rowIdx: number): MenuItem[] {
    const col = result?.columns[ci]?.name;
    if (!col) return [];
    const short = shortLabel(gridValue(result, ci, v));
    const binOff = binaryFilterOff(result?.columns[ci], v);
    const items: MenuItem[] = hosted
      ? [
          { label: `Filter:  ${col} = ${short}`, icon: 'search', action: () => database.addQuickFilter(col, v, 'include'), ...binOff },
          { label: `Exclude:  ${col} ≠ ${short}`, icon: 'x', action: () => database.addQuickFilter(col, v, 'exclude'), ...binOff },
        ]
      : [];
    const fks = fksForColumn(col);
    for (const fk of fks) {
      const sql = fkTargetSql(fk, rowIdx);
      if (sql) {
        const refLabel = fk.ref_schema ? `${fk.ref_schema}.${fk.ref_table}` : fk.ref_table;
        items.push({ label: `→ Go to ${refLabel}`, icon: 'external', action: () => {
          if (!connectionId || database.selectedConnId !== connectionId || database.tab.ranCurrent?.() === false) return;
          const node = flow.scopeNode();
          database.newTab(sql);
          database.tab.name = fk.ref_table;
          void database.runQuery(sql, node, { readOnly: true, strictReadOnly: true });
        } });
      }
    }
    const fe = engine === 'mysql' || engine === 'clickhouse' || engine === 'mongodb' || engine === 'postgres' ? engine : null;
    if (fe) {
      const base = (connectionId ? database.tab?.statement : undefined) || statement || '';
      const setQ = buildFilteredQuery(fe, base, col, v, 'set');
      const andQ = buildFilteredQuery(fe, base, col, v, 'and');
      if (setQ || andQ) {
        items.push({ separator: true });
        if (setQ) items.push({ label: `Query by value:  ${col} = ${short}`, icon: 'search', action: () => applyFilterQuery(setQ, 'set'), ...binOff });
        if (andQ) items.push({ label: `Add to query:  AND ${col} = ${short}`, icon: 'plus', action: () => applyFilterQuery(andQ, 'and'), ...binOff });
      }
    }
    if (items.length > 0) items.push({ separator: true });
    items.push(
      { label: 'Expand value', icon: 'maximize', action: () => flow.openCell(v, rowIdx, ci) },
      { label: 'Copy value', icon: 'file', action: () => {
        const text = v == null ? '' : gridText(v, ci);
        if (precisionRisk(text)) void copyNumericText(text, 'Cell value copied', false);
        else void copyWithToast(text);
      } },
      { label: flow.rawDocLabel, icon: 'eye', action: () => flow.openRawDoc(rowIdx) },
    );
    if (flow.pendingValue(rowIdx, ci) !== undefined) items.push({ label: 'Revert cell edit', icon: 'undo', action: () => flow.revertCell(rowIdx, ci) });
    if (flow.isEditableCell(ci)) {
      items.push(
        { separator: true },
        { label: 'Set NULL', icon: 'x', disabled: v === null || v === undefined, action: () => flow.parkValue(rowIdx, ci, SET_NULL) },
        { label: 'Set empty string', icon: 'edit', action: () => flow.parkValue(rowIdx, ci, SET_EMPTY) },
        { label: 'Fill selection', icon: 'edit', children: fillMenu((k) => flow.parkCells(planFill(k, gridView?.selCells({ rowIdx, colIdx: ci }) ?? [{ rowIdx, colIdx: ci }], (c) => flow.shownText(c)))) },
      );
    }
    if (flow.copyTarget) {
      const rows = flow.selected.has(rowIdx) ? flow.selectedIndices() : [rowIdx];
      items.push(...insertItems(flow, filterStale, rows, rows.length > 1 ? `Copy ${rows.length} rows as INSERT` : 'Copy row as INSERT'));
    }
    if (flow.editable) {
      items.push({ separator: true });
      if (flow.selected.size > 0) items.push({ label: `Delete selected (${flow.selected.size})…`, icon: 'trash', danger: true, disabled: filterStale, action: () => flow.deleteSelected() });
      if (!flow.selected.has(rowIdx)) items.push({ label: 'Delete this row…', icon: 'trash', danger: true, action: () => flow.deleteRows([rowIdx]) });
    }
    return items;
  }
  function cellMenu(e: MouseEvent, ci: number, v: unknown, rowIdx: number): void {
    if (mini || !result?.columns[ci]?.name) return;
    showMenu(e, buildCellMenuItems(ci, v, rowIdx));
    const seq = menuSeq;
    if (flow.hasDeferredTarget) {
      void flow.ensureTarget().then((ok) => { if (ok && ctxMenu.open && ctxMenu.seq === seq) ctxMenu.items = buildCellMenuItems(ci, v, rowIdx); });
    }
  }
  function copyColumnAsIn(ci: number): void {
    if (filterStale) return;
    const col = result?.columns[ci];
    if (!col) return;
    const rows = exportRows();
    const seen = new Set<string>();
    const literals: string[] = [];
    for (const r of rows) {
      const v = r[ci];
      if (v === null || v === undefined) continue;
      const lit = valueLiteral(engine, v, col.type_hint);
      if (!seen.has(lit)) {
        seen.add(lit);
        literals.push(lit);
      }
    }
    if (literals.length === 0) {
      toasts.info('No non-NULL values', `Column “${col.name}” has no non-NULL values in the current view.`);
      return;
    }
    void copyWithToast(`${qid(engine, col.name)} IN (${literals.join(', ')})`, [
      'Copied',
      `${INT_FMT.format(literals.length)} distinct values as IN (…)`,
    ]);
  }
  function headerMenu(
    e: MouseEvent,
    ci: number,
    layout?: {
      pinned: boolean;
      togglePin: () => void;
      autoFit: () => void;
      resetLayout: () => void;
      hasCustomLayout: boolean;
    },
  ): void {
    if (mini) return;
    const col = result?.columns[ci]?.name;
    if (!col) return;
    showMenu(e, [
      { label: 'Sort ascending', icon: 'arrowUp', action: () => setSort(ci, 'asc') },
      { label: 'Sort descending', icon: 'arrowDown', action: () => setSort(ci, 'desc') },
      { label: 'Clear sort', disabled: sortCol !== ci, action: () => setSort(null) },
      { separator: true },
      ...(hosted ? [{ label: `Filter by ${col}…`, icon: 'search' as const, action: () => database.addColumnFilter(col) }] : []),
      { label: 'Copy column name', icon: 'file', action: () => copyWithToast(col) },
      { label: 'Copy column values as IN (…)', icon: 'copy', disabled: filterStale, action: () => copyColumnAsIn(ci) },
      ...(layout
        ? [
            { separator: true as const },
            { label: layout.pinned ? 'Unpin column' : 'Pin column left', icon: 'pin' as const, action: layout.togglePin },
            { label: 'Auto-fit width', icon: 'columns' as const, action: layout.autoFit },
            { label: 'Reset column layout', icon: 'undo' as const, disabled: !layout.hasCustomLayout, action: layout.resetLayout },
          ]
        : []),
      ...(hosted && tabKey ? [{ separator: true as const }, { label: 'Hide column', icon: 'eyeOff' as const, disabled: hiddenNow.length >= (result?.columns.length ?? 0) - 1, action: () => hiddenCols.hide(hideScope, colKey, col, (result?.columns ?? []).map((c) => c.name)) }] : []),
      ...(hiddenNow.length ? [{ label: `Show all columns (${hiddenNow.length} hidden)`, icon: 'eye' as const, action: () => hiddenCols.showAll(hideScope, colKey) }] : []),
    ]);
  }
  // Per-chip "add value" input text (keyed by chip index).
  let addValText = $state<Record<number, string>>({});
  function submitFilterValue(i: number): void {
    const text = (addValText[i] ?? '').trim();
    if (!text) return;
    const c = database.filters[i];
    database.chips.addFilterValue(i, text, c?.kind === 'col' ? result?.columns.find((x) => x.name === c.column)?.type_hint : null);
    addValText[i] = '';
  }
  // ── Export / copy (reflect the current filtered + sorted view) ───────────────
  function exportText(v: unknown): string {
    if (v === null || v === undefined) return '';
    // Same rendering as the grid: a BSON sentinel exports as its typed form
    // (ObjectId("…")/ISODate("…")), never as "[object Object]".
    return cellStr(v);
  }
  const resultScope = $derived(gridResultScope(liveRows, viewRows, filterKey, sorting));
  function exportRows(): unknown[][] {
    return resultScope.rows;
  }
  const CHUNKED_FROM = 20_000;
  const CHUNK_ROWS = 5_000;
  const yieldTask = (): Promise<void> => new Promise((res) => setTimeout(res, 0));
  /** `header` + one line per row (joined by `sep`), as string parts. */
  async function buildParts(header: string, line: (r: unknown[]) => string, sep = '\n', tail = ''): Promise<string[]> {
    const rows = exportRows();
    const parts: string[] = [header];
    for (let i = 0; i < rows.length; i += CHUNK_ROWS) {
      if (i > 0) await yieldTask();
      const chunk = rows.slice(i, i + CHUNK_ROWS).map(line).join(sep);
      parts.push(i > 0 ? sep + chunk : chunk);
    }
    if (tail) parts.push(tail);
    return parts;
  }
  /** Run `work` behind a "Preparing…" toast when the export is large. */
  async function withProgress<T>(what: string, work: () => Promise<T>): Promise<T> {
    const big = exportRows().length > CHUNKED_FROM;
    const id = big ? toasts.info(`Preparing ${what}…`, `${INT_FMT.format(exportRows().length)} rows`) : null;
    try {
      return await work();
    } finally {
      if (id !== null) toasts.dismiss(id);
    }
  }
  function tsvParts(): Promise<string[]> {
    if (!result) return Promise.resolve(['']);
    return buildParts(`${tsvLine(result.columns.map((c) => c.name), String)}\n`, (r) => tsvLine(r, cellStr));
  }
  function csvParts(): Promise<string[]> {
    if (!result) return Promise.resolve(['']);
    return buildParts(`${result.columns.map((c) => csvCell(c.name)).join(',')}\n`, (r) => r.map(csvCell).join(','));
  }
  function jsonParts(): Promise<string[]> {
    if (!result || exportRows().length === 0) return Promise.resolve(['[]']);
    const names = uniqueColNames;
    // Each element pretty-printed and indented one level: byte-identical to
    // JSON.stringify(array, null, 2).
    return buildParts(
      '[\n',
      (r) => '  ' + JSON.stringify(Object.fromEntries(names.map((n, i) => [n, r[i] ?? null])), null, 2).replace(/\n/g, '\n  '),
      ',\n',
      '\n]',
    );
  }
  /**
   * Copy text that may take a while to build. WebKit only honours a clipboard
   * write inside the click's activation, so the write starts NOW with a
   * promised ClipboardItem; browsers without it fall back to writeText.
   */
  async function copyBuilt(build: () => Promise<string[]>): Promise<void> {
    const text = build().then((p) => p.join(''));
    const CI = (globalThis as { ClipboardItem?: typeof ClipboardItem }).ClipboardItem;
    if (CI && navigator.clipboard?.write) {
      try {
        await navigator.clipboard.write([new CI({ 'text/plain': text.then((t) => new Blob([t], { type: 'text/plain' })) })]);
        return;
      } catch {
        /* fall through to the shared copy (legacy path on insecure origins) */
      }
    }
    await copyTextOrThrow(await text);
  }
  function csvCell(v: unknown): string {
    let s = exportText(v);
    // Formula-injection guard: a STRING cell starting with = + - @ executes when
    // the CSV lands in a spreadsheet — neutralize with a leading apostrophe.
    // Non-string values (a bare -5 is data, not a formula) are left alone.
    if (typeof v === 'string' && /^[=+\-@]/.test(s)) s = `'${s}`;
    return /[",\n\r]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s; // not-sql: CSV field quoting
  }
  const exportScope = $derived.by(() => {
    const parts: string[] = [];
    if (resultScope.filtered) parts.push('filtered');
    if (sorting) parts.push('sorted');
    return parts.length ? ` (${parts.join(' + ')} view)` : '';
  });
  function copyApproval() {
    const source = resultScope;
    if (!source.rows.some(row => row.some(precisionRisk))) return true;
    return confirmPrecision().then(ok => ok && source === resultScope && !filterStale);
  }
  async function copyTsv(): Promise<void> {
    if (filterStale) return;
    if (!await copyApproval()) return;
    const scope = exportScope;
    try {
      await withProgress('TSV', () => copyBuilt(tsvParts));
      toasts.success('Copied', `Result copied as TSV${scope}`);
    } catch {
      toasts.error('Couldn’t copy', 'Select the text and copy it manually.');
    }
  }
  function download(parts: string[], name: string, mime: string): void {
    downloadBlob(new Blob(parts, { type: mime }), name);
  }
  async function exportCsv(): Promise<void> {
    if (!canExport || filterStale) return;
    download(await withProgress('CSV', csvParts), 'result.csv', 'text/csv');
  }
  async function exportJson(): Promise<void> {
    if (!canExport || filterStale) return;
    download(await withProgress('JSON', jsonParts), 'result.json', 'application/json');
  }
  function mdCell(v: unknown): string {
    return (v === null || v === undefined ? 'NULL' : exportText(v))
      .replace(/\|/g, '\\|')
      .replace(/\r?\n/g, ' ');
  }
  function markdownParts(): Promise<string[]> {
    if (!result) return Promise.resolve(['']);
    const headers = result.columns.map((c) => mdCell(c.name));
    const head = `| ${headers.join(' | ')} |\n| ${headers.map(() => '---').join(' | ')} |\n`;
    return buildParts(head, (r) => `| ${r.map(mdCell).join(' | ')} |`);
  }
  const copyScopeCount = $derived(exportRows().length);
  const copyScopeLabel = $derived(
    `${INT_FMT.format(copyScopeCount)} ${resultScope.filtered ? 'filtered ' : ''}${pluralNoun(copyScopeCount, 'row')}`,
  );
  async function copyAs(kind: 'csv' | 'json' | 'markdown' | 'columns'): Promise<void> {
    if (kind === 'csv' && !await copyApproval()) return;
    if (kind !== 'columns' && filterStale) return;
    try {
      const what = kind === 'columns' ? 'Column names copied' : `${copyScopeLabel} copied as ${kind === 'markdown' ? 'Markdown' : kind.toUpperCase()}`;
      if (kind === 'columns') await copyTextOrThrow((result?.columns ?? []).map((c) => c.name).join(', '));
      else await withProgress(kind.toUpperCase(), () => copyBuilt(kind === 'csv' ? csvParts : kind === 'markdown' ? markdownParts : jsonParts));
      toasts.success('Copied', what);
    } catch {
      toasts.error('Couldn’t copy', 'Select the text and copy it manually.');
    }
  }
  // Focused column quick stats (sum · avg · distinct) for `.grid-foot`.
  let focusCol = $state<number | null>(null);
  let statsColOverride = $state<number | null>(null);
  let rangeSummary = $state<string | null>(null);
  $effect(() => {
    void colKey;
    focusCol = null;
    statsColOverride = null;
  });
  const activeStatsCol = $derived(
    statsColOverride !== null && result?.columns[statsColOverride]
      ? statsColOverride
      : focusCol !== null && result?.columns[focusCol]
        ? focusCol
        : sortCol !== null && result?.columns[sortCol]
          ? sortCol
          : null,
  );
  let colStats = $state.raw<{ col: string; ci: number; summary: string } | null>(null);
  $effect(() => {
    colStats = null;
    const ci = activeStatsCol;
    if (mini || !result || ci === null || filterStale) return;
    const col = result.columns[ci];
    if (!col) return;
    return columnStats(viewRows, ci, (summary) => {
      colStats = { col: col.name, ci, summary };
    });
  });
  function openStatsMenu(e: MouseEvent): void {
    if (!result) return;
    const items: MenuItem[] = [];
    const stats = colStats;
    if (stats) {
      items.push(
        { label: `Copy stats (${stats.col})`, icon: 'copy', action: () => void copyWithToast(`${stats.col}: ${stats.summary}`, ['Copied column stats', stats.col]) },
        { label: `Copy ${stats.col} values as IN (…)`, icon: 'copy', action: () => copyColumnAsIn(stats.ci) },
        { separator: true },
      );
    }
    for (let i = 0; i < result.columns.length; i++) {
      const c = result.columns[i];
      items.push({
        label: c.name,
        checked: activeStatsCol === i,
        action: () => (statsColOverride = i),
      });
    }
    showMenu(e, items);
  }
  // ── Toolbar menus ────────────────────────────────────────────────────────────
  // One row, fixed height: the rarely-used verbs live in two menus (Export:
  // copy + download + export + import; ⋯) instead of a wrapping strip of
  // buttons that re-flowed when the editability probe added items. 
  function copyItems(): MenuItem[] {
    const items: MenuItem[] = [
      { label: `Copy ${copyScopeLabel} as TSV`, icon: 'copy', disabled: filterStale, action: () => void copyTsv() },
      { label: `Copy ${copyScopeLabel} as CSV`, icon: 'copy', disabled: filterStale, action: () => void copyAs('csv') },
      { label: `Copy ${copyScopeLabel} as JSON`, icon: 'copy', disabled: filterStale, action: () => void copyAs('json') },
      { label: `Copy ${copyScopeLabel} as Markdown table`, icon: 'copy', disabled: filterStale, action: () => void copyAs('markdown') },
      ...(activeStatsCol !== null && result?.columns[activeStatsCol]
        ? [{ label: `Copy ${result.columns[activeStatsCol].name} as IN (…)`, icon: 'copy' as const, disabled: filterStale, action: () => copyColumnAsIn(activeStatsCol) }]
        : []),
      { label: 'Copy column names', icon: 'file', action: () => void copyAs('columns') },
    ];
    if (flow.copyTarget) {
      const rows = flow.selected.size > 0 ? flow.selectedIndices() : viewRows.map((r) => r.idx);
      const scope = flow.selected.size > 0 ? 'selected' : 'all';
      items.push({ separator: true }, ...insertItems(flow, filterStale || !rows.length, rows, engine === 'mongodb'
        ? `Open ${scope} as insertMany(…)` : `Open ${scope} as INSERT statements`));
    }
    return items;
  }
  function exportItems(): MenuItem[] {
    const items: MenuItem[] = [
      ...copyItems(),
      { separator: true },
      { label: `Download ${copyScopeLabel} as CSV`, icon: 'download', disabled: !canExport || filterStale, action: exportCsv },
      { label: `Download ${copyScopeLabel} as JSON`, icon: 'download', disabled: !canExport || filterStale, action: exportJson },
    ];
    if (connectionId && statement) {
      // Export RE-RUNS the statement uncapped — for an obvious write
      // (`UPDATE … RETURNING *`) that would apply it twice, so it's disabled
      // with the reason (the daemon runs exports read-only regardless).
      const writeVerb = obviousWriteVerb(statement);
      items.push(
        { separator: true },
        {
          label: result?.truncated ? 'Export all rows… (result is capped)' : 'Export all rows…',
          icon: 'arrowDown',
          disabled: !canExport || !!writeVerb,
          title: writeVerb ? `Export re-runs the statement — not available for a write (${writeVerb})` : undefined,
          action: openExportDialog,
        },
      );
    }
    if (connectionId && (database.capabilities?.sql || database.capabilities?.engine === 'mongodb')) {
      items.push({ separator: true }, { label: 'Import file…', icon: 'arrowUp', action: () => database.openImportDialog() });
    }
    return items;
  }
  const exportMenu = (e: MouseEvent): void => showMenu(e, exportItems());
  let gridView = $state<{ revealColumn: (ci: number) => void; selCells: (at?: { rowIdx: number; colIdx: number }) => { rowIdx: number; colIdx: number }[] } | null>(null);
  /** C-211 / C-212: a searchable list of the columns — jump to one, or tick which are shown. */
  function columnsMenu(btn: HTMLElement | null, go: boolean): void {
    const names = result?.columns.map((c) => c.name) ?? [];
    const setHidden = (next: string[]) => { hiddenCols.showAll(hideScope, colKey); for (const n of next) hiddenCols.hide(hideScope, colKey, n, names); };
    const empty = liveRows.length ? names.filter((_n, ci) => liveRows.every((r) => r[ci] == null)) : [];
    const hiddenSet = new Set(hiddenNow);
    const items: MenuItem[] = go ? names.flatMap((n, ci) => (hiddenSet.has(n) ? [] : [{ label: n, action: () => gridView?.revealColumn(ci) }])) : [
      { label: 'Show all columns', icon: 'eye', pinned: true, disabled: !hiddenNow.length, action: () => setHidden([]) },
      { label: `Hide empty columns (${empty.length})`, icon: 'eyeOff', pinned: true, disabled: !empty.length, title: 'Columns that are NULL in every loaded row', action: () => setHidden([...new Set([...hiddenNow, ...empty])]) },
      { separator: true, pinned: true },
      ...names.map((n) => ({ label: n, checked: !hiddenSet.has(n), action: () => setHidden(hiddenSet.has(n) ? hiddenNow.filter((x) => x !== n) : [...hiddenNow, n]) })),
    ];
    setTimeout(() => ctxMenu.showAt(btn, items, { filter: true, filterPlaceholder: 'Find a column…' }));
  }
  /** C-195: a typed condition joins the tab's WHERE (a removable chip) and the server re-runs it. */
  async function serverFilter(): Promise<void> {
    const c = await confirmer.promptText("A condition for the WHERE clause, e.g. status = 'paid'", { title: 'Filter on the server', confirmLabel: 'Filter' });
    if (c?.trim()) { database.chips.addRawFilter(c); void database.runQuery(); }
  }
  const hiddenSelected = $derived(!filterStale && flow.selected.size && viewRows.length < liveRows.length
    ? flow.selected.size - flow.selectedIndices().length : 0);
  const selectionCopyDisabled = $derived(filterStale || hiddenSelected === flow.selected.size);
  function selectionMenu(e: MouseEvent): void {
    const items: MenuItem[] = [];
    if (flow.copyTarget) items.push(...insertItems(flow, selectionCopyDisabled, flow.selectedIndices(), 'Copy as INSERT'));
    if (flow.editable && engine !== 'redis') items.push({ label: 'Copy WHERE pk IN (…)', icon: 'copy', disabled: selectionCopyDisabled, action: () => flow.copySelectedWhere() });
    if (flow.selected.size === 2) items.push({ label: 'Compare', icon: 'split', action: () => (compare = [...flow.selected] as [number, number]) });
    if (flow.editable) items.push({
      label: 'Delete selected rows…', icon: 'trash', danger: true, disabled: filterStale,
      action: () => flow.deleteSelected(),
    });
    ctxMenu.show(e, items);
  }
  function moreMenu(e: MouseEvent): void { // a phone keeps the view switch + filter in the toolbar, the rest here
    const btn = e.currentTarget as HTMLElement | null;
    const items: MenuItem[] = viewport.navDrawer ? [...(mode === 'grid' ? [{ label: 'Filter row', icon: 'filter', checked: filterRow, action: toggleFilterRow }, { label: 'Row detail', icon: 'info', checked: showDetail, action: toggleDetail }] : []), ...(flow.insert.target ? [{ label: engine === 'mongodb' ? 'Insert document' : 'Add row', icon: 'plus', action: () => void flow.insert.open() }] : []), { separator: true }, ...exportItems(), { separator: true }] : [];
    if (engine === 'mongodb' && connectionId) {
      items.push({ label: 'Field type frequencies…', disabled: !result?.rows.length, action: () => (sampleOpen = true) });
      items.push({ label: 'Aggregate pipeline…', icon: 'layers', action: () => (pipelineOpen = true) });
    }
    if (mode !== 'grid') {
      // Row checkboxes live in the Grid view only — here the per-record ⋯ menu
      // ("Compare with…") is the way in, so a disabled item names it.
      items.push({
        label: flow.selected.size === 2 ? 'Compare two records…' : 'Compare two records… (use a record’s ⋯ → Compare with…)',
        icon: 'columns',
        disabled: flow.selected.size !== 2,
        action: () => (compare = [...flow.selected] as [number, number]),
      });
    }
    if (flow.insert.target && engine !== 'mongodb') items.push({ label: 'Insert row from JSON…', icon: 'plus', action: () => flow.openDocEditor(-1) });
    if (mode === 'grid') {
      items.push({
        label: expandJson ? 'Collapse JSON cells' : 'Expand JSON cells',
        icon: expandJson ? 'minimize' : 'maximize',
        action: () => (expandJson = !expandJson),
      });
    }
    if (hosted) items.push({
      label: 'Result cache · ' + Math.ceil(resultBudget.total / 1048576) + ' MiB estimated', icon: 'grid',
      children: [32, 64, 96, 192].map(mb => ({
        label: mb + ' MiB' + (mb === 96 ? ' (default)' : ''), checked: resultBudget.budget === mb * 1048576,
        action: () => {
          resultBudget.budget = mb * 1048576;
          try { localStorage.setItem(BUDGET_STORAGE_KEY, String(mb)); } catch { /* Session only. */ }
          database.enforceResultBudget();
          toasts.info('Result cache updated', 'Active queries and unsaved edits stay in memory.');
        },
      })),
    });
    if (hosted && mode === 'grid' && !result?.masked) {
      const scope = filterPresetScope(auth.me?.id, ws.currentId, database.accessRevision, connectionId, ranNode, colKey);
      items.push({ label: 'Grid filters', icon: 'filter', children: filterPresetItems(scope, colFiltersInput, next => {
        setColFilters(next);
        filterRow = true;
      }) });
    }
    if (mode === 'grid') items.push({ label: 'Go to column…', icon: 'search', action: () => columnsMenu(btn, true) });
    if (hosted && hideScope) items.push({ label: hiddenNow.length ? `Columns… (${hiddenNow.length} hidden)` : 'Columns…', icon: 'columns', action: () => columnsMenu(btn, false) });
    if (hosted && database.capabilities?.sql && engine !== 'mongodb' && bufferIsRan(database.tab?.statement, statement)) items.push({ label: 'Filter on the server…', icon: 'filter', action: () => void serverFilter() });
    items.push({ label: 'Find in results', icon: 'search', hint: '⌘F', action: () => findInPage.show() }, { separator: true });
    items.push({ label: 'Send to running agent…', icon: 'send', action: sendToRunningAgent });
    // Same gate as the editor's Ask AI buttons: the DB Assistant runs an agent.
    if (connectionId && canAssist) items.push({ label: 'Examine with AI', icon: 'sparkle', action: examineWithAi });
    showMenu(e, items);
  }
  // ── Large-batch streaming export to a local file ─────────────────────────────
  // The dialog itself (format / folder / row limit / live progress) is
  // ExportDialog.svelte; it mounts fresh on every open.
  let showExportDialog = $state(false);
  function openExportDialog(): void {
    if (tabKey && database.tab?.ranCurrent?.() === false) return void toasts.info('Connection settings changed. Run the query again before exporting.');
    if (canExport) showExportDialog = true;
  }
  // Paste the query + result rows into the running agent's input (bracketed
  // paste, not auto-submitted) so it can act on the real DB state.
  // B2a: open the redacted-preview dialog instead of injecting raw text.
  // The dialog runs the payload through the server-side redaction pass so the
  // operator sees what the agent will receive before committing.
  function sendToRunningAgent(): void {
    if (!result || !ws.current) {
      toasts.error('No result to send', 'Run a query first');
      return;
    }
    if (filterStale) return;
    const cols = result.columns.map((c) => c.name);
    const cap = 50;
    const rowsObj = viewRows.slice(0, cap).map(({ row }) => {
      const o: Record<string, unknown> = {};
      cols.forEach((c, i) => (o[c] = row[i]));
      return o;
    });
    const connName =
      (connectionId ? database.connections.find((c) => c.id === connectionId)?.name : null) ?? 'db';
    const more = viewRows.length > cap ? `, first ${cap} shown` : '';
    sendToAgentPayload = {
      connection: connName,
      statement: statement ?? null,
      rows: rowsObj,
      total_rows: viewRows.length,
      note: more ? `first ${cap} of ${viewRows.length} rows` : null,
    };
    sendToAgentOpen = true;
  }
  // ── Examine with AI (investigate) ────────────────────────────────────────────
  // Open the embedded DB Assistant in investigate mode, seeded with the current
  // statement + a small sample of the result columns/rows. The agent runs in its
  // own live shell beside the editor and can sample more data read-only.
  function examineWithAi(): void {
    if (!result) return;
    const cols = result.columns.map((c) => c.name).join(', ');
    const sample = (result.rows ?? []).slice(0, 8);
    const lines: string[] = [];
    if (statement) lines.push(`Statement:\n${statement}`);
    lines.push(`Columns: ${cols}`);
    lines.push(
      `Rows returned: ${result.stats.row_count} in ${result.stats.duration_ms} ms`,
    );
    if (sample.length) lines.push(`Sample rows:\n${JSON.stringify(sample, null, 2)}`);
    database.openAssist('investigate', lines.join('\n\n'));
  }
  // "Ask AI to fix" (from the error panel): open the DB Assistant in investigate
  // mode seeded with the failed statement + the engine error, so the agent can
  // diagnose and propose a corrected query. Same path as examineWithAi.
  function askAiToFix(): void {
    const parts: string[] = [];
    if (statement) parts.push(`Statement:\n${statement}`);
    if (error) parts.push(`Error:\n${error}`);
    parts.push('Explain what is wrong and propose a corrected query.');
    database.openAssist('investigate', parts.join('\n\n'));
  }
</script>
{#snippet runningCard()}
  <!-- Inline running card (mini grids only — the main grid keeps its frame). -->
  <div class="rg-overlay rg-inline">
    <div class="rg-overlay-card">
      <span class="spinner" style="--spinner-size: 16px" aria-hidden="true"></span>
      <span class="rg-overlay-text">Running… {elapsed}s</span>
      {#if cancelQuery}
        <button class="rg-cancel" onclick={cancelQuery} title="Cancel the running query">
          <Icon name="x" size={12} />Cancel
        </button>
      {/if}
    </div>
  </div>
{/snippet}
{#snippet loadingFrame()}
  <!-- First run on a tab (nothing to dim yet): draw the FINAL frame — toolbar,
       grid box with its header band and row skeletons, status bar — at the
       dimensions the loaded grid will have, so the rows land in place instead
       of the whole results area re-laying out when the data arrives. -->
  <div class="grid-wrap" data-state="loading">
    <div class="grid-toolbar" aria-hidden="true">
      <div class="gt-search skel-box"><Icon name="search" size={12} /></div>
    </div>
    <div class="grid-body">
      <div class="grid-skeleton" data-grid-frame role="status" aria-live="polite" aria-label="Running query">
        <div class="skel-head"></div>
        {#each { length: 8 } as _, i (i)}
          <div class="skel-row"><span class="skel-bar" style="width:{38 + ((i * 17) % 40)}%"></span></div>
        {/each}
      </div>
    </div>
    <div class="grid-foot">
      <span class="spinner" style="--spinner-size: 11px" aria-hidden="true"></span>
      <span class="rg-overlay-text">Running… {elapsed}s</span>
      {#if cancelQuery}
        <button class="pg-btn" onclick={cancelQuery} title="Cancel the running query">Cancel</button>
      {/if}
    </div>
  </div>
{/snippet}
<span class="sr-only" role="status">{runAnnounce}</span>
{#if !mini && resultSets.length > 1}
  <!-- Multi-statement batch: a segmented switcher over the result sets. Errored
       statements (execution stopped there) get a red dot; the tooltip previews
       the statement that produced each set. Sits above the active view. -->
  <div class="segmented rg-switch" role="tablist" aria-label="Result sets">
    {#each resultSets as rs, i (i)}
      <button
        class="rg-seg"
        class:on={resultIdx === i && !showMessages}
        class:err={rs.errored}
        role="tab"
        aria-selected={resultIdx === i && !showMessages}
        tabindex={resultIdx === i && !showMessages ? 0 : -1}
        onkeydown={onTabKey}
        title={rs.statement ?? `Result ${i + 1}`}
        onclick={() => { resultIdx = i; showMessages = false; }}
      >
        {#if rs.errored}<span class="rg-seg-dot" aria-hidden="true"></span>{/if}
        {resultSetLabel(rs.statement, i)}
        <span class="rg-seg-meta">
          ({rs.errored ? 'err' : rs.columns.length > 0 ? INT_FMT.format(rs.stats.row_count) : rs.rows_affected != null ? `${INT_FMT.format(rs.rows_affected)} aff` : 'ok'})
        </span>
        {#if rs.errored}<span class="sr-only">, failed</span>{/if}
      </button>
    {/each}
    <button class="rg-seg" class:on={showMessages} role="tab" aria-selected={showMessages} tabindex={showMessages ? 0 : -1} onkeydown={onTabKey} onclick={() => (showMessages = true)} title="Every statement of the run: outcome, time and error">Messages</button>
  </div>
{/if}
{#if showMessages && resultSets.length > 1}
  <ol class="rg-msgs" aria-label="Messages">
    {#each resultSets as rs, i (i)}
      <li><button class="rg-msg" class:err={rs.errored} onclick={() => { resultIdx = i; showMessages = false; const l = statementLine(database.tab?.statement ?? '', statement ?? '', i, splitModeFor(engine)); if (l) onrevealline?.(l); }}>
        <strong>{resultSetLabel(rs.statement, i)}</strong>
        <span class="mono rg-msg-stmt">{rs.statement}</span>
        <span class="rg-seg-meta">{rs.errored ? 'failed' : rs.columns.length > 0 ? plural(rs.stats.row_count, 'row') : rs.rows_affected != null ? `${INT_FMT.format(rs.rows_affected)} affected` : 'ok'} · {INT_FMT.format(rs.stats.duration_ms)} ms</span>
        {#if rs.errored && rs.message}<span class="mono rg-msg-err">{rs.message}</span>{/if}
      </button></li>
    {/each}
  </ol>
{:else if error}
  {#if mini}
    <div class="grid-error mono">
      <Icon name="x" size={14} />
      <span>{error}</span>
    </div>
  {:else}
    <LazyMount lazy={ErrorPanelLazy} what="the error" variant="compact" props={{ error, engine, statement: statement ?? '', onAskAi: hosted && canAssist ? askAiToFix : undefined }} />
  {/if}
{:else if !resultProp}
  {#if !mini}
    {#if running}
      {@render loadingFrame()}
    {:else}
      <div class="grid-empty idle">
        <EmptyState icon="grid" title="No results yet" body={isTouchFirst() ? 'Run a query — the statement under the cursor, or your selection.' : 'Run a query with ⌘↵ — the statement under the cursor, or your selection.'} />
      </div>
    {/if}
  {/if}
{:else if isReleased(resultProp)}
  <!-- The memory budget released this hidden tab's rows (db-result-budget.ts):
       columns/stats survive, the rows come back by re-running the statement. -->
  {#if running}
    {#if !mini}{@render loadingFrame()}{/if}
  {:else if !mini}
    <div class="grid-released" data-testid="db-result-released">
      <EmptyState
        icon="refresh"
        title="Result released to save memory"
        body={`${INT_FMT.format(releasedRows(resultProp))} rows were dropped while this tab was in the background. ${rerunSafe ? 'Re-run the query to bring them back.' : 'It ran a batch or a write: run it again from the editor.'}`}
        actionLabel={hosted && rerunSafe ? 'Re-run' : undefined}
        actionIcon="play"
        onaction={() => void database.rerunReleased()}
      />
    </div>
  {/if}
{:else if !result || result.columns.length === 0}
  {#if running && !mini}
    {@render loadingFrame()}
  {:else if running}
    <div class="grid-empty">{@render runningCard()}</div>
  {:else}
    <div class="grid-empty">
      <Icon name="check" size={mini ? 16 : 24} />
      <span>{emptyResultLabel}</span>
      {#if !mini && result}
        <span class="ge-meta">{result.stats.duration_ms} ms{#if result.rows_affected != null} · {result.rows_affected} affected{/if}</span>
      {/if}
      {#if !mini && result?.rows_affected == null && offset === 0}<AddRowButton {flow} variant="empty" />{/if}
    </div>
  {/if}
{:else}
  <div class="grid-wrap" class:mini data-state="ready">
    {#if result.message && !mini}
      <div class="grid-notice mono" title={result.message}>{result.message}</div>
    {/if}
    {#if !mini}
      <div class="grid-toolbar">
        <div class="gt-search">
          <Icon name="search" size={12} />
          <input dir="ltr"
            class="gt-search-input mono"
            type="text"
            placeholder="Filter rows…"
            aria-label="Filter rows"
            value={searchInput}
            oninput={(e) => setSearch(e.currentTarget.value, true)}
            onfocus={onSearchFocus}
            onblur={onSearchBlur}
            spellcheck="false"
            autocomplete="off"
          />
          {#if filtering || searchInput}
            <button class="gt-search-clear" title="Clear filter" aria-label="Clear filter" onclick={() => setSearch('')}>
              <Icon name="x" size={12} />
            </button>
          {/if}
        </div>
        <ResultViewPicker {mode} {modeReason} {showAutoChip} {autoTitle} {pickView} />
        {#if mode === 'grid' && !viewport.navDrawer}
          <button
            class="icon-btn tb-toggle"
            class:on={filterRow}
            aria-pressed={filterRow}
            onclick={toggleFilterRow}
            aria-label="Filter row"
            title="Filter row — a filter box under every column header"
          ><Icon name="filter" size={13} /></button>
          <button
            class="icon-btn tb-toggle"
            class:on={showDetail}
            aria-pressed={showDetail}
            onpointerenter={prefetchRowDetail}
            onfocus={prefetchRowDetail}
            onclick={toggleDetail}
            aria-label="Row detail"
            title="Row detail — the selected record, one field per line (⌥⌘B)"
          ><Icon name="info" size={13} /></button>
        {/if}
        <span class="grow"></span>
        {#if !viewport.navDrawer}<AddRowButton {flow} variant="toolbar" />
        <button class="btn small" class:export-nudge={result?.truncated} onclick={exportMenu} title="Copy, download, export all rows, or import a file" aria-haspopup="menu">
          <Icon name="download" size={12} /><span class="tb-label">Export</span><Icon name="chevronDown" size={12} />
        </button>{/if}
        <button class="icon-btn rg-more" onclick={moreMenu} aria-label="More result actions" title="More — find, pipeline, compare, insert, expand JSON, send to agent, examine with AI" aria-haspopup="menu">
          <Icon name="more" size={14} />
        </button>
      </div>
    {/if}
    {#if !mini && flow.selected.size > 0}
      <div class="sel-bar">
        <span class="sel-count">{flow.selected.size} selected{hiddenSelected ? ` (${hiddenSelected} hidden)` : ''}</span>
        {#if viewport.navDrawer}
          {#if flow.copyTarget || flow.editable || flow.selected.size === 2}
            <button class="btn small ghost" aria-haspopup="menu" onclick={selectionMenu}>Actions <Icon name="chevronDown" size={12} /></button>
          {/if}
        {:else}
        {#if flow.copyTarget}
          <InsertActions {flow} disabled={selectionCopyDisabled} />
        {/if}
        {#if flow.editable && engine !== 'redis'}
          <button
            class="sel-gen"
            disabled={selectionCopyDisabled}
            onclick={() => flow.copySelectedWhere()}
            title="Copy a `pk IN (…)` predicate for the selected rows to the clipboard"
          >
            <Icon name="file" size={12} />WHERE pk IN (…)
          </button>
        {/if}
        {#if flow.selected.size === 2}
          <button class="sel-gen" onclick={() => (compare = [...flow.selected] as [number, number])} title="Compare the two selected records side by side"><Icon name="split" size={12} />Compare</button>
        {/if}
        {#if flow.editable}
        <button class="sel-del" onclick={() => flow.deleteSelected()} disabled={filterStale} title={filterStale ? 'Still filtering…' : 'Delete selected rows (you review before it runs)'}>
          <Icon name="trash" size={12} />Delete…
        </button>
        {/if}
        {/if}
        <button class="sel-clear" onclick={() => flow.clearSelection()}>Clear</button>
        {#if flow.editable}<span class="sel-hint">you’ll review the statement before it runs</span>{/if}
      </div>
    {/if}
    {#if !mini && hosted && database.filters.length > 0}
      <div class="filter-bar">
        <span class="fb-label"><Icon name="search" size={12} />Filters</span>
        {#each database.filters as cond, ci (ci)}
          {#if cond.kind === 'raw'}
            <span class="cond raw" title="Existing WHERE condition">
              <span class="cond-text mono">{cond.text}</span>
              <button class="cond-x" title="Remove" aria-label="Remove" onclick={() => database.removeFilterCond(ci)}><Icon name="x" size={12} /></button>
            </span>
          {:else}
            <span class="cond" class:exclude={cond.op === 'not_in'}>
              <button
                class="cond-op"
                title={cond.op === 'in' ? 'Include (click to exclude)' : 'Exclude (click to include)'}
                onclick={() => database.toggleFilterMode(ci)}
              >{cond.op === 'in' ? '=' : '≠'}</button>
              <span class="cond-col mono">{cond.column}</span>
              {#each cond.values as val, vi (vi)}
                <span class="cond-val mono">
                  {val.isNull ? 'NULL' : val.raw}
                  <button class="val-x" aria-label="Remove value" title="Remove value" onclick={() => database.removeFilterValue(ci, vi)}><Icon name="x" size={12} /></button>
                </span>
              {/each}
              <input dir="ltr"
                class="cond-add mono"
                placeholder="+ value"
                aria-label="Add a value to the {cond.column} filter"
                bind:value={addValText[ci]}
                onkeydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) submitFilterValue(ci); }}
              />
              <button class="cond-x" title="Remove filter" aria-label="Remove filter" onclick={() => database.removeFilterCond(ci)}><Icon name="x" size={12} /></button>
            </span>
          {/if}
        {/each}
        <button class="fb-clear" onclick={() => database.clearFilters()} title="Clear all filters">Clear all</button>
        {#if bufferIsRan(database.tab?.statement, statement)}<span class="fb-hint">filtered on the server</span>
        {:else}<span class="fb-hint">{result.truncated || hasNextPage || offset > 0 ? 'in loaded rows' : 'in these rows'}</span><button class="fb-clear" onclick={() => void database.runQuery()}>Filter on server</button>{/if}
      </div>
    {/if}
    {#if !mini && activeColFilters.length > 0 && (!filterRow || mode !== 'grid')}
      <div class="filter-bar">
        <span class="fb-label"><Icon name="filter" size={12} />Column filters</span>
        {#each activeColFilters as [ci, text] (ci)}
          <span class="cond">
            <span class="cond-col mono">{result.columns[ci]?.name ?? `#${ci + 1}`}</span>
            <span class="cond-val mono">{text}
              <button class="val-x" aria-label="Clear filter on {result.columns[ci]?.name ?? 'column'}" title="Clear column filter" onclick={() => setColFilter(ci, '')}><Icon name="x" size={12} /></button>
            </span>
          </span>
        {/each}
        {#if mode === 'grid'}<button class="fb-clear" onclick={() => (filterRow = true)}>Edit</button>{/if}
        <button class="fb-clear" onclick={() => setColFilters({})}>Clear</button>
      </div>
    {/if}
    {#if !mini && liveRows.length === 0 && !running && offset === 0}<AddRowButton {flow} variant="cta" />{/if}
    <!-- WP4: filter bar -->
    {#if engine === 'mongodb' && !mini && statement}
      <LazyMount
        lazy={MongoFilterBarLazy}
        what="the MongoDB filter bar"
        quiet
        props={{
          statement,
          columns: result.columns.map((c) => c.name),
          // The buffer holds more than the find on screen: run the rewrite without replacing it (C-205).
          onrun: (q: string) => { if (bufferIsRan(database.tab?.statement, statement)) { database.setStatementFromCellFilter(q); void database.runQuery(); } else void database.runQuery(q, undefined, { transient: true }); },
        }}
      />
    {/if}
    {#if mode === 'json'}
      <LazyMount
        lazy={JsonViewLazy}
        what="the JSON view"
        variant="panel"
        props={{
          result,
          objRows,
          uniqueColNames,
          engine,
          flow,
          mini,
          altRemaining,
          viewTruncated,
          viewCap: VIEW_CAP,
          totalRows: viewRows.length,
          onshowmore: () => (altShown += altBatchSize(result?.columns.length ?? 1)),
          oncopyall: () => void copyAs('json'),
          expansion,
          oncompare: (l: number, r: number) => (compare = [l, r]),
          findRows,
        }}
      />
    {:else if mode === 'vertical'}
      <LazyMount
        lazy={VerticalViewLazy}
        what="the vertical view"
        variant="panel"
        props={{
          result,
          objRows,
          uniqueColNames,
          engine,
          flow,
          mini,
          altRemaining,
          viewTruncated,
          viewCap: VIEW_CAP,
          totalRows: viewRows.length,
          onshowmore: () => (altShown += altBatchSize(result?.columns.length ?? 1)),
          oncopyall: () => void copyAs('json'),
          expansion,
          oncompare: (l: number, r: number) => (compare = [l, r]),
          findRows,
        }}
      />
    {:else}
      <div class="grid-body" class:mini>
        <GridView
          bind:this={gridView}
          {result}
          {liveRows}
          {viewRows}
          {mini}
          {expandJson}
          {flow}
          {filtering}
          {searchLc}
          {sortCol}
          {sortDir}
          resetToken={colKey} hidden={hiddenNow} {layoutKey}
          filterRow={filterRow && !mini}
          colFilters={colFiltersInput}
          oncolfilter={setColFilter}
          oncolfocus={onColFilterFocus}
          onfocusrow={(i) => { if (i !== null) detailIdx = i; }}
          onfocuscol={(ci) => { if (ci !== null) focusCol = ci; }}
          onrange={(s) => (rangeSummary = s)}
          oncellmenu={cellMenu}
          onheadermenu={headerMenu}
          oncyclesort={cycleSort} sortThen={sortThen}
        />
        {#if !mini}
          <RowDetail open={showDetail} ontoggle={toggleDetail}
            {result}
            row={detailRow === null ? null : (liveRows[detailRow] ?? null)}
            rowIdx={detailRow}
            position={detailRow === null ? -1 : viewRows.findIndex((r) => r.idx === detailRow)}
            total={viewRows.length}
            onstep={stepDetail}
            onopen={(ci) => { if (detailRow !== null) flow.openCell(liveRows[detailRow]?.[ci], detailRow, ci); }}
            onfilter={hosted ? (col, val) => database.addQuickFilter(col, val, 'include') : undefined}
            rawLabel={flow.rawDocLabel}
            onraw={() => { if (detailRow !== null) flow.openRawDoc(detailRow); }}
            onpeek={peekFk} fkCols={new Set(flow.editFks.flatMap((fk) => fk.columns))}
            onclose={toggleDetail}
          />
        {/if}
      </div>
    {/if}
    {#if flow.pendingCells > 0}
      <div class="pending-bar" data-testid="pending-edits-bar">
        <Icon name="edit" size={12} />
        <span>
          <strong>{flow.pendingCells}</strong> {pluralNoun(flow.pendingCells, 'pending change')} on
          <strong>{flow.pendingEdits.size}</strong> {pluralNoun(flow.pendingEdits.size, 'row')} — nothing
          is written until you review &amp; run.
        </span>
        <span class="pending-spacer"></span>
        <button class="btn small ghost" aria-pressed={pendingOnly} title="Show only the rows with a pending change" onclick={() => (pendingOnly = !pendingOnly)}>{pendingOnly ? 'Show all rows' : 'Changed rows only'}</button>
        <button class="btn small ghost" title="Discard every pending change (⌘Z in the grid brings them back)" onclick={() => flow.discardPending()}>Discard</button>
        <button class="btn small primary" onclick={() => flow.reviewPending()}>Review &amp; apply</button>
      </div>
    {/if}
    {#if !mini}
      <!-- Status bar: one fixed-height line. Late-arriving facts (the edit
           probe's verdict) land in its trailing slot without moving anything. -->
      <div class="grid-foot">
        {#if filterStale}<span>Filtering {INT_FMT.format(liveRows.length)} {pluralNoun(liveRows.length, 'row')}…</span>
        {:else if resultScope.filtered && showPager && pageRowCount > 0}
          <span><strong>{INT_FMT.format(viewRows.length)}</strong> shown from rows {INT_FMT.format(pageFrom)}–{INT_FMT.format(pageTo)}</span>
        {:else if resultScope.filtered}
          <span><strong>{INT_FMT.format(viewRows.length)}</strong> of {INT_FMT.format(liveRows.length)} {pluralNoun(liveRows.length, 'row')}{filteringBusy ? ' (filtering…)' : ''}</span>
        {:else}
          <span><strong>{INT_FMT.format(result.stats.row_count)}</strong> {pluralNoun(result.stats.row_count, 'row')}</span>
        {/if}
        {#if mode === 'grid' && hiddenNow.length}
          <button type="button" class="foot-stats hidden-count" aria-haspopup="menu" title="Choose which columns to show"
            onclick={(e) => columnsMenu(e.currentTarget, false)}>{hiddenNow.length} hidden {pluralNoun(hiddenNow.length, 'column')}</button>
        {/if}
        {#if rangeSummary && !mini}<span class="foot-stats mono" data-testid="range-stats">{rangeSummary}</span>
        {:else if colStats}
          <button
            type="button"
            class="foot-stats mono"
            onclick={openStatsMenu}
            aria-haspopup="menu"
            title={`${colStats.col}: ${colStats.summary} — click to copy or pick another column`}
          >
            {colStats.col}: {colStats.summary}
          </button>
        {/if}
        {#if sorting && sortCol !== null && sortDir !== null}
          <!-- A capped / paged result sorts only its loaded rows: the chip says so and offers an ORDER BY re-run. -->
          <SortChip name={sortKeys.map((k) => result.columns[k.col]?.name).join(', ')} dir={sortDir} loaded={result.truncated || (showPager && (hasNextPage || offset > 0)) ? liveRows.length : null}
            scopeLabel={ranNode}
            serverSql={serverSortSql(database.tab?.statement, statement, result.columns, sortCol, sortDir, engine, sortThen, flow.editPkCols)} onclear={() => setSort(null)}
            onserver={(q) => {
              if (connectionId && database.selectedConnId !== connectionId) { toasts.info('Connection changed', 'Switch back to that connection before re-sorting on the server.'); return; }
              setSort(null); database.setStatementFromCellFilter(q); void database.runQuery(undefined, ranNode);
            }} />
        {/if}
        <span class="dot">·</span>
        <span>{INT_FMT.format(result.stats.duration_ms)} ms</span>
        {#if result.stats.bytes_read != null}
          <span class="dot">·</span>
          <span>{formatBytes(result.stats.bytes_read)} read</span>
        {/if}
        {#if result.rows_affected != null}
          <span class="dot">·</span>
          <span>{INT_FMT.format(result.rows_affected)} affected</span>
        {/if}
        {#if result.truncated && isCacheClipped(result)}
          <span class="trunc-badge" title="Use Next to continue at the first omitted row.">Page limited by result cache</span>
        {:else if result.truncated && result.truncated_reason === 'bytes'}
          <span
            class="trunc-badge"
            title="The response reached the 32 MB size budget. Narrow the query to retrieve omitted data."
            >first {INT_FMT.format(result.stats.row_count)} rows (32 MB budget)</span
          >
        {:else if result.truncated}
          <span
            class="trunc-badge"
            title="Row cap reached — more rows exist. Raise the row limit or narrow the query to fetch more."
            >capped at {INT_FMT.format(result.stats.row_count)}</span
          >
        {/if}
        {#if showPager}
          <span class="dot">·</span>
          <span class="pager">
            <button class="pg-btn" disabled={offset <= 0} onclick={() => database.runPage(-1)} title="Previous page" aria-label="Previous page"><Icon name="chevronLeft" size={12} />Prev</button>
            <input dir="ltr" class="pg-num mono" inputmode="numeric" size="3" value={Math.floor(offset / pageSize) + 1} aria-label="Page" title="Page: type a number, then Enter"
              onkeydown={(e) => { if (e.isComposing || e.keyCode === 229) return; const p = Number(e.currentTarget.value); if (e.key === 'Enter' && Number.isSafeInteger(p) && p >= 1) void (e.preventDefault(), database.runPage({ page: p })); }} />
            <span class="pg-range mono">rows {INT_FMT.format(pageFrom)}–{INT_FMT.format(pageTo)}</span>
            <button class="pg-btn" disabled={!hasNextPage} onclick={() => database.runPage(1)} title="Next page" aria-label="Next page">Next<Icon name="chevronRight" size={12} /></button>
            {#if pageRisk}<span class="pg-unordered" title={pageRisk.note}>{pageRisk.label}</span>{/if}
          </span>
        {/if}
        <span class="grow"></span>
        {#if result?.masked}
          <span class="tb-masked" title="Server-side PII masking was applied — sensitive values were redacted before leaving the server">
            <Icon name="lock" size={12} />Masked
          </span>
        {/if}
        {#if flow.editable}
          <span
            class="gt-edit-hint"
            title={flow.engine === 'mongodb' ? 'Double-click a cell to edit (you review the statement before it runs). An _id change copies the document under the new _id, then deletes the old one.' : `Double-click a cell to edit (you review the SQL before it runs). Primary key ${flow.editPkCols.length > 1 ? 'columns' : 'column'} (${flow.editPkCols.join(', ')}) ${flow.editPkCols.length > 1 ? 'are' : 'is'} read-only.`}
          >
            <Icon name="edit" size={12} />Editable{viewport.navDrawer ? '' : ' · double-click a cell'}
          </span>
        {:else if flow.hasDeferredTarget && canModify}
          <button type="button" class="gt-edit-hint" style="background:none;border:0;padding:0;cursor:pointer" onclick={() => void flow.ensureTarget()} title="Double-click a cell or click here to enable row editing">
            <Icon name="edit" size={12} />Edit rows…
          </button>
        {:else if result.message}
          <span class="msg" title={result.message}>{result.message}</span>
        {:else if statement && flow.editReason}
          <span class="edit-note" title={flow.editReason}>{flow.editReason}</span>
        {/if}
      </div>
    {/if}
    {#if running && !mini}
      <!-- Running overlay: dims the stale grid while the active tab's query is in
           flight, with an elapsed counter + inline Cancel (client + engine stop). -->
      <div class="rg-overlay">
        <div class="rg-overlay-card">
          <span class="spinner" style="--spinner-size: 16px" aria-hidden="true"></span>
          <span class="rg-overlay-text">Running… {elapsed}s</span>
          {#if cancelQuery}
            <button class="rg-cancel" onclick={cancelQuery} title="Cancel the running query">
              <Icon name="x" size={12} />Cancel
            </button>
          {/if}
        </div>
      </div>
    {/if}
  </div>
{/if}
{#if sampleOpen && result && engine === 'mongodb'}
  <MongoSample {result} onclose={() => (sampleOpen = false)} />
{/if}
{#if flow.viewer}
  <LazyMount lazy={CellViewerLazy} what="the cell viewer" quiet onerror={() => (flow.viewer = null)} props={{ flow }} />
{/if}
{#if flow.docEditor}
  <LazyMount lazy={DocEditorLazy} what="the document editor" quiet props={{ flow }} onerror={() => (flow.docEditor = null)} />
{/if}
<InsertRowHost {flow} active={hosted && !mini} {running} result={resultProp ?? null} failed={!!error} {canModify} />
{#if flow.rawDoc}
  <LazyMount lazy={RawDocViewerLazy} what="the document viewer" quiet props={{ flow }} onerror={() => (flow.rawDoc = null)} />
{/if}
{#if showExportDialog && connectionId && statement}
  <LazyMount
    lazy={ExportDialogLazy}
    what="the export dialog"
    quiet
    props={{ statement, connectionId, node: ranNode, canExport, mask: !!(result?.masked ?? database.tab?.mask), onclose: () => (showExportDialog = false) }}
    onerror={() => (showExportDialog = false)}
  />
{/if}
{#if compare && result}
  <LazyMount
    lazy={RecordDiffLazy}
    what="the row comparison"
    quiet
    props={{
      left: objRowAt(compare[0]),
      right: objRowAt(compare[1]),
      leftLabel: `#${compare[0] + 1}`,
      rightLabel: `#${compare[1] + 1}`,
      onclose: () => (compare = null),
    }}
    onerror={() => (compare = null)}
  />
{/if}
{#if connectionId && pipelineMounted}
  <LazyMount
    lazy={AggregateBuilderLazy}
    what="the pipeline builder"
    quiet
    props={{
      collection: engine === 'mongodb' ? flow.editTable : null,
      open: pipelineOpen,
      connId: connectionId,
      onclose: () => (pipelineOpen = false),
      oninsert: (stmt: string) => database.setStatement(stmt),
      onrun: (stmt: string) => { database.setStatement(stmt); void database.runQuery(stmt); },
    }}
    onerror={() => { pipelineOpen = false; pipelineMounted = false; }}
  />
{/if}
{#if flow.reviewSql}
  <LazyMount
    lazy={ReviewModalLazy}
    what="the write review"
    quiet
    props={{
      title: flow.reviewSql.title,
      sql: flow.reviewSql.sql,
      diff: flow.reviewSql.diff,
      target: flow.reviewSql.target,
      error: flow.reviewError, undoSql: flow.reviewSql.undo,
      running: flow.runningReview,
      onsql: (s: string) => flow.setReviewSql(s),
      onrun: () => void flow.runReview(),
      onclose: () => flow.closeReview(),
    }}
    onerror={() => flow.closeReview()}
  />
{/if}
{#if sendToAgentOpen && ws.current && sendToAgentPayload !== null}
  <LazyMount
    lazy={ContextPacketDialogLazy}
    what="the send-to-agent dialog"
    quiet
    props={{
      workspaceId: ws.current.id,
      sessionId: ws.targetAgentId,
      kind: 'db',
      payload: sendToAgentPayload,
      onclose: () => (sendToAgentOpen = false),
    }}
    onerror={() => (sendToAgentOpen = false)}
  />
{/if}
<style>
  .grid-wrap {
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
    height: 100%;
    /* Anchors the running overlay. */
    position: relative;
    /* The toolbar collapses its labels against the RESULTS width (a docked
       pane is narrower than the viewport). */
    container-type: inline-size;
  }
  /* ── Multi-result switcher ── */
  .rg-switch {
    display: flex;
    align-items: center;
    gap: 2px;
    flex-wrap: wrap;
    padding: 2px 2px 8px;
    flex-shrink: 0;
  }
  .rg-seg {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 24px;
    padding: 0 10px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
    font-size: var(--fs-s);
    cursor: pointer;
    white-space: nowrap;
  }
  .rg-seg:hover {
    color: var(--text);
  }
  .rg-seg.on {
    border-color: var(--accent-line-strong);
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .rg-seg.err {
    border-color: color-mix(in srgb, var(--status-exited) 45%, transparent);
  }
  .rg-seg-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--status-exited);
    flex-shrink: 0;
  }
  /* ── Running overlay ── */
  .rg-overlay {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    /* Opaque-ish scrim, no blur: a table under a dimmer stays crisp (tables are never frosted). */
    background: color-mix(in srgb, var(--bg) 70%, transparent);
    z-index: 5;
  }
  /* Inline variant for the no-result branches — same card, no dimmer. */
  .rg-overlay.rg-inline {
    position: static;
    inset: auto;
    background: none;
  }
  .rg-overlay-card {
    display: inline-flex;
    align-items: center;
    gap: 10px;
    padding: 8px 14px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    box-shadow: var(--glass-shadow);
    font-size: var(--fs-m);
    color: var(--text);
  }
  .rg-overlay-text {
    font-variant-numeric: tabular-nums;
  }
  .rg-cancel {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: 1px solid color-mix(in srgb, var(--status-exited) 55%, transparent);
    background: color-mix(in srgb, var(--status-exited) 14%, transparent);
    color: var(--danger);
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
    font-weight: 600;
    padding: 2px 8px;
    cursor: pointer;
  }
  .rg-cancel:hover {
    background: color-mix(in srgb, var(--status-exited) 24%, transparent);
  }
  /* ── Footer pager ── */
  .pager {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .pg-btn {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    border: 1px solid var(--border);
    background: var(--surface-2);
    color: var(--text);
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
    padding: 1px 8px;
    cursor: pointer;
  }
  .pg-btn:hover:not(:disabled) {
    border-color: var(--accent);
    color: var(--accent-text);
  }
  .pg-btn:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .pg-num {
    width: 4ch;
    font-size: var(--fs-xs);
    text-align: center;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
  }
  .pg-range {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .pg-unordered {
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--warning);
    background: var(--status-warn-soft);
    border-radius: 999px;
    padding: 1px 6px;
  }
  .grid-empty,
  .grid-error {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 8px;
    padding: 28px 16px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .grid-released {
    display: flex;
    justify-content: center;
    padding-block-start: 10vh;
  }
  .grid-empty.idle {
    flex-direction: column;
    gap: 6px;
    padding-top: 12vh;
    text-align: center;
  }
  .ge-meta {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .grid-error {
    color: var(--danger);
    justify-content: flex-start;
    align-items: flex-start;
    white-space: pre-wrap;
    word-break: break-word;
    user-select: text;
  }
  /* One row, fixed height — see the toolbar-menus note in the script. */
  .grid-toolbar {
    display: flex;
    flex-wrap: nowrap;
    align-items: center;
    gap: 6px;
    height: 32px;
    padding: 0 0 6px;
    box-sizing: content-box;
    flex-shrink: 0;
    min-width: 0;
  }
  /* Grid + the row detail (its Detail pane), side by side. */
  .grid-body {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
  }
  .grid-body.mini {
    display: contents;
  }
  .tb-toggle.on {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .tb-label {
    white-space: nowrap;
  }
  /* ── Loading frame (first run on a tab) ── */
  .grid-skeleton {
    flex: 1;
    min-height: 0;
    overflow: hidden;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
  }
  .skel-head {
    height: 40px;
    background: var(--surface-2);
    border-bottom: 1px solid var(--border);
  }
  .skel-row {
    display: flex;
    align-items: center;
    height: 26px;
    padding: 0 12px;
    border-bottom: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
  }
  .skel-bar {
    height: 8px;
    border-radius: var(--radius-s);
    background: linear-gradient(
      90deg,
      var(--surface-2) 0%,
      color-mix(in srgb, var(--text-dim) 14%, var(--surface-2)) 50%,
      var(--surface-2) 100%
    );
    background-size: 200% 100%;
    animation: otto-shimmer 1.5s ease-in-out infinite;
  }
  .skel-box {
    opacity: 0.6;
  }
  @media (prefers-reduced-motion: reduce) {
    .skel-bar {
      animation: none;
    }
  }
  /* Notice shown above results (e.g. the Mongo command a SQL query translated to). */
  .grid-notice {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    background: var(--accent-soft);
    border: 1px solid var(--accent-soft-strong);
    border-radius: var(--radius-s);
    padding: 4px 8px;
    margin-bottom: 6px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* ── Quick-filter bar ── */
  .filter-bar {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    padding: 6px 8px;
    margin-bottom: 8px;
    border: 1px solid color-mix(in srgb, var(--accent) 30%, var(--border));
    border-radius: var(--radius-s);
    background: color-mix(in srgb, var(--accent) 5%, var(--surface-2));
  }
  .fb-label {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .cond {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 22px;
    padding-block: 0; padding-inline: 0 4px;
    border: 1px solid var(--accent-line);
    border-radius: 999px;
    background: var(--surface);
    font-size: var(--fs-xs);
  }
  .cond.exclude {
    border-color: color-mix(in srgb, var(--status-exited) 45%, transparent);
  }
  .cond.raw {
    padding-block: 0; padding-inline: 8px 4px;
    border-style: dashed;
  }
  .cond-op {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 20px;
    height: 20px;
    margin-block: 0; margin-inline: 1px 0;
    border: none;
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--accent-text);
    font-weight: 600;
    cursor: pointer;
  }
  .cond.exclude .cond-op {
    background: color-mix(in srgb, var(--status-exited) 16%, transparent);
    color: var(--danger);
  }
  .cond-col {
    font-weight: 600;
    color: var(--text);
  }
  .cond-val {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    padding-block: 0; padding-inline: 6px 2px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--text-dim) 12%, transparent);
    color: var(--text);
  }
  .val-x {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 14px;
    height: 14px;
    border: none;
    border-radius: 999px;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    padding: 0;
  }
  .val-x:hover {
    background: color-mix(in srgb, var(--status-exited) 20%, transparent);
    color: var(--danger);
  }
  .cond-add {
    width: 64px;
    height: 18px;
    border: none;
    border-bottom: 1px dashed var(--border);
    background: transparent;
    color: var(--text);
    font-size: var(--fs-xs);
    outline: none;
  }
  .cond-text {
    color: var(--text-dim);
    max-width: 280px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .cond-x {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 16px;
    height: 16px;
    border: none;
    border-radius: 999px;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
  }
  .cond-x:hover {
    background: color-mix(in srgb, var(--status-exited) 20%, transparent);
    color: var(--danger);
  }
  .fb-clear {
    height: 20px;
    padding: 0 8px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .fb-clear:hover {
    color: var(--danger);
    border-color: color-mix(in srgb, var(--status-exited) 40%, transparent);
  }
  .fb-hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-style: italic;
    margin-inline-start: auto;
  }
  .gt-search {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 26px;
    box-sizing: border-box;
    padding: 0 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface-2);
    color: var(--text-dim);
    flex: 0 1 240px;
    min-width: 96px;
  }
  .gt-search:focus-within {
    border-color: var(--accent-line-strong);
    color: var(--accent-text);
  }
  .gt-search-input {
    flex: 1;
    min-width: 0;
    border: none;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-s);
    outline: none;
    padding: 0;
  }
  .gt-search-input::placeholder {
    color: var(--text-dim);
  }
  .gt-search-clear {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 15px;
    height: 15px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
  }
  .gt-search-clear:hover {
    color: var(--text);
    background: var(--hover);
  }
  .gt-edit-hint {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 18px;
    padding: 0 6px;
    border-radius: 999px;
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--accent-text);
    background: var(--accent-soft);
    cursor: help;
  }
  /* Nudge the user toward the full export when the shown result is capped. */
  .export-nudge {
    border-color: var(--accent-line-strong);
    color: var(--accent-text);
  }
  /* Server-side masking badge — shown in toolbar when result.masked is true. */
  .tb-masked {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 22px;
    padding: 0 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--accent-line-strong);
    background: var(--accent-soft);
    color: var(--accent-text);
    font-size: var(--fs-s);
    font-weight: 600;
  }
  /* Selection action bar (shown when ≥1 row is selected). */
  .sel-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 4px 10px;
    border-bottom: 1px solid var(--border);
    background: color-mix(in srgb, var(--accent) 6%, var(--surface-2));
    font-size: var(--fs-xs);
  }
  .sel-count {
    font-weight: 600;
    color: var(--accent-text);
  }
  .sel-del {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 8px;
    border-radius: var(--radius-s);
    border: 1px solid color-mix(in srgb, var(--danger) 50%, transparent);
    background: color-mix(in srgb, var(--danger) 14%, transparent);
    color: var(--danger);
    cursor: pointer;
  }
  .sel-del:hover {
    background: color-mix(in srgb, var(--danger) 24%, transparent);
  }
  /* Generate-SQL-from-selection actions (0003b) — neutral chips next to Delete. */
  .sel-bar :global(.sel-gen) {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface);
    color: var(--text-dim);
    cursor: pointer;
  }
  .sel-bar :global(.sel-gen:hover) {
    color: var(--text);
    border-color: color-mix(in srgb, var(--accent) 50%, var(--border));
  }
  .sel-clear {
    padding: 2px 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
  }
  .sel-clear:hover {
    color: var(--text);
    border-color: color-mix(in srgb, var(--accent) 40%, var(--border));
  }
  .sel-hint {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .pending-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 8px;
    padding: 6px 10px;
    border: 1px solid color-mix(in srgb, var(--status-warn) 45%, transparent);
    background: color-mix(in srgb, var(--status-warn) 10%, transparent);
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
    color: var(--text);
    flex-shrink: 0;
  }
  .pending-bar strong {
    font-variant-numeric: tabular-nums;
  }
  .pending-spacer {
    flex: 1;
  }
  /* Status bar: ONE fixed-height line (24px + top gap), never wraps. */
  .grid-foot {
    display: flex;
    align-items: center;
    gap: 6px;
    height: 24px;
    margin-top: 4px;
    padding: 0 2px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    flex-wrap: nowrap;
    flex-shrink: 0;
    overflow: hidden;
    white-space: nowrap;
    min-width: 0;
  }
  .grid-foot > * { flex-shrink: 0; }
  .grid-foot .edit-note,
  .grid-foot .msg {
    flex-shrink: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .grid-foot strong { color: var(--text); font-variant-numeric: tabular-nums; }
  .dot { opacity: 0.5; }
  .trunc-badge {
    padding: 0 6px;
    height: 16px;
    line-height: 16px;
    border-radius: 999px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--warning);
    background: var(--warning-soft);
  }
  .msg { color: var(--text-dim); font-style: italic; }
  .edit-note { color: var(--text-dim); font-style: italic; opacity: 0.85; }
  .grow { flex: 1; }
  .rg-msgs { list-style: none; margin: 0; padding: 0; overflow: auto; min-block-size: 0; }
  .rg-msg { display: flex; flex-wrap: wrap; gap: var(--sp-1) var(--sp-2); inline-size: 100%; text-align: start; padding: var(--sp-1) var(--sp-2); border: 0; border-block-end: 1px solid var(--border); background: none; color: var(--text); cursor: pointer; }
  .rg-msg:hover, .rg-msg:focus-visible { background: var(--surface-2); }
  .rg-msg.err strong, .rg-msg-err { color: var(--danger); }
  .rg-msg-stmt { color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; flex: 1 1 12rem; min-inline-size: 0; }
  .rg-msg-err { flex-basis: 100%; white-space: pre-wrap; font-size: var(--fs-xs); }
  .rg-seg-meta { color: var(--text-dim); font-size: var(--fs-xs); font-variant-numeric: tabular-nums; margin-inline-start: var(--sp-1); }
  .foot-stats { border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); padding: 0 var(--sp-2); height: 18px; font-size: var(--fs-xs); font-variant-numeric: tabular-nums; cursor: pointer; max-width: 300px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .foot-stats:hover { border-color: var(--accent-line); color: var(--accent-text); }
  .foot-stats.hidden-count { height: 22px; color: var(--accent-text); outline-offset: -2px; }
  @container (max-width: 560px) {
    .tb-label { display: none; }
    .grid-foot { height: auto; min-height: 24px; flex-wrap: wrap; overflow: visible; }
    .grid-foot > * { max-inline-size: 100%; }
    .grid-foot .grow { display: none; }
    .grid-foot .pager { flex-wrap: wrap; flex-shrink: 1; }
    .grid-foot .gt-edit-hint { white-space: normal; }
  }
  @media (max-width: 640px), (max-width: 1024px) and (max-height: 500px) and (pointer: coarse) {
    .grid-foot:has(.hidden-count) { min-height: 44px; }
    .foot-stats.hidden-count { min-height: 44px; }
    .grid-toolbar { flex-wrap: wrap; row-gap: 6px; height: auto; }
    .gt-search { flex: 1 1 0; min-height: 44px; min-width: 88px; }
    .gt-search-clear { min-height: 44px; min-width: 44px; }
    .sel-bar { flex: none; flex-wrap: wrap; padding-block: 0; }
    .sel-bar button { flex: none; min-height: 44px; }
    .sel-hint { display: none; }
    .rg-more { height: 44px; min-width: 44px; }
    .rg-more::after { inset: 0; }
    .gt-search-input { font-size: var(--fs-m); align-self: stretch; }
    .grid-empty, .grid-error { font-size: var(--fs-m); }
  }
</style>
