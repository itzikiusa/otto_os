<script lang="ts">
  import { announce } from '../../lib/announce.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import { toastError } from '../../lib/toastError';
  import { lsGet, lsSet } from '../../lib/storage';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  // Athena: three-pane like the DB Explorer — catalog tree (databases → tables
  // → columns) feeding `CodeEditor` sql completion, an editor with workgroup /
  // database selectors + Run (⌘↵, Edit-gated), results through the shared
  // `ResultsGrid` (`connectionId={null}` — Athena rows are never editable), a
  // status bar (state · scanned bytes · $5/TB estimate · Cancel) and a History
  // tab. Status is polled every 1 s while QUEUED/RUNNING.
  import { onDestroy, untrack } from 'svelte';
  import type { CompletionContext, CompletionResult } from '@codemirror/autocomplete';
  import { aws, type AthenaCatalog } from '../../lib/stores/aws.svelte';
  import { awsApi, isLoginRequired } from '../../lib/api/aws';
  import { api } from '../../lib/api/client';
  import { exportCsv } from '../../lib/components/exporters';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import CodeEditor from '../../lib/components/CodeEditor.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import ResultsGrid from '../database/ResultsGrid.svelte';
  import RegionPicker from './RegionPicker.svelte';
  import { athenaCostUsd, fmtAgo, fmtBytes, fmtMs, awsErrorText } from './util';
  import { awsLoadText } from './loadText';
  import { followAthena } from './athenaLive.svelte';
  import { keepIfSame } from '../../lib/quietRead';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { statusPollMs } from '../../lib/pollBackoff';
  import { confirmProd, isProdEnv } from '../../lib/confirmProd';
  import { athenaIsRead, athenaLeadKeyword } from './athena-sql';
  import {
    appendAthenaPage, createAthenaPages, currentAthenaPage, stepAthenaPage,
    hasNextAthenaPage, hasPrevAthenaPage, type AthenaPageState,
    athenaCsvRows, buildAthenaCompletions, resolveAthenaCompletion,
  } from './athenaResults';
  import type { AthenaExecution, AthenaQueryState, AthenaTable, AthenaWorkgroup, AwsAccount } from '../../lib/api/types';

  interface Props {
    account: AwsAccount;
    onsignin: () => void;
  }
  let { account, onsignin }: Props = $props();

  $effect(() => { void resourceAccess.load('aws_account', account.id); });
  const canRun = $derived(resourceAccess.can('aws_account', account.id, 'athena_query', 'aws_athena', 'edit'));
  // A-1: workgroups, catalogs and history are per region.
  // svelte-ignore state_referenced_locally
  let region = $state(account.region);
  /** `''` = the account default region, else the override sent as `?region=`. */
  const rq = $derived(region === account.region ? '' : region);
  const catalog = $derived(aws.athena[`${account.id}:${rq}`] ?? null);
  let catLoading = $state(false);
  let catError = $state('');
  let treeFilter = $state('');
  let openDbs = $state.raw<Record<string, boolean>>({});
  let openTables = $state.raw<Record<string, boolean>>({});
  let tablesLoading = $state.raw<Record<string, number>>({});
  /** A database whose table list failed: shown inline under it, with Retry. */
  let tablesError = $state.raw<Record<string, string>>({});

  // Editor state — the SQL text is remembered per account. The view is
  // remounted per account (AwsPage {#key}s on account+service), so reading the
  // initial account id for the storage keys is intentional.
  // svelte-ignore state_referenced_locally
  const acctId = account.id;
  const SQL_KEY = `otto_aws_athena_sql_${acctId}`;
  const WG_KEY = `otto_aws_athena_wg_${acctId}`;
  const DB_KEY = `otto_aws_athena_db_${acctId}`;
  // Storage can throw (private window, blocked site data): the editor then
  // just starts empty and nothing is remembered (lib/storage guards it).
  const readKey = (key: string): string => lsGet(key) ?? '';
  const writeKey = lsSet;
  let sql = $state(readKey(SQL_KEY));
  let workgroup = $state(readKey(WG_KEY));
  let database = $state(readKey(DB_KEY));
  let editorSel = $state<{ text: string; cursor: number }>({ text: '', cursor: 0 });
  // Execution state.
  let qid = $state<string | null>(null);
  /** Region the running query was started in (status/cancel must follow it). */
  let qRegion = '';
  let executionGeneration = 0;
  let qstate = $state.raw<AthenaQueryState | null>(null);
  let scanned = $state(0), execMs = $state(0);
  let pageState = $state.raw<AthenaPageState | null>(null);
  const currentPage = $derived(currentAthenaPage(pageState));
  const result = $derived(currentPage?.result ?? null);
  const hasPrevPage = $derived(hasPrevAthenaPage(pageState));
  const hasNextPage = $derived(hasNextAthenaPage(pageState));
  let loadingMoreRows = $state(false);
  let resultError = $state<string | null>(null);
  let ranSql = $state('');
  let submitting = $state(false);
  let pollTimer: ReturnType<typeof setTimeout> | null = null;
  const running = $derived(qstate === 'QUEUED' || qstate === 'RUNNING' || submitting);
  /** Lazily loaded workgroup details (`${account.id}:${rq}:${wgName}`) so catalog startup skips 20 GetWorkGroup calls. */
  let wgDetails = $state.raw<Record<string, { output_location?: string | null; loaded: boolean }>>({});
  const wgDetailKey = (name: string): string => `${account.id}:${rq}:${name}`;
  function workgroupLabel(w: AthenaWorkgroup): string {
    const d = wgDetails[wgDetailKey(w.name)];
    const loaded = d?.loaded ?? Boolean(w.details_loaded || w.output_location);
    const outLoc = d?.loaded ? d.output_location : w.output_location;
    return loaded && !outLoc ? `${w.name} (no output location)` : w.name;
  }
  async function loadWorkgroupDetail(name: string, targetRegion: string): Promise<void> {
    if (!name) return;
    const targetAcct = account.id, key = `${targetAcct}:${targetRegion}:${name}`;
    if (wgDetails[key]?.loaded) return;
    try {
      const r = await api.get<AthenaWorkgroup>(
        `/aws/accounts/${encodeURIComponent(targetAcct)}/athena/workgroups/${encodeURIComponent(name)}${targetRegion ? `?region=${encodeURIComponent(targetRegion)}` : ''}`,
      );
      if (account.id === targetAcct) wgDetails = { ...wgDetails, [key]: { output_location: r.output_location ?? null, loaded: true } };
    } catch {
      /* best-effort metadata; start_query validates server-side */
    }
  }

  type Tab = 'results' | 'history';
  let tab = $state<Tab>('results');
  let history = $state.raw<AthenaExecution[]>([]);
  let historyLoading = $state(false);
  let historyError = $state('');
  let historyRegion = '', historyWorkgroup = '';
  let historyGeneration = 0, catalogGeneration = 0;

  async function loadCatalog(useCache = false): Promise<void> {
    const seq = ++catalogGeneration;
    const requestedRegion = rq;
    catLoading = true;
    try {
      const c: AthenaCatalog = useCache && catalog ? catalog : await aws.loadAthenaCatalog(account.id, rq);
      if (seq !== catalogGeneration || requestedRegion !== rq) return;
      catError = '';
      // A remembered choice must also be selectable in this region.
      const enabled = c.workgroups.filter((w) => w.state === 'ENABLED');
      if (!enabled.some((w) => w.name === workgroup)) {
        workgroup = enabled.find((w) => w.name === 'primary')?.name ?? enabled[0]?.name ?? '';
      }
      if (!c.databases.includes(database)) database = c.databases[0] ?? '';
    } catch (e) {
      if (seq !== catalogGeneration || requestedRegion !== rq) return;
      catError = awsLoadText(e);
      if (!catalog) workgroup = database = '';
    } finally {
      if (seq === catalogGeneration && requestedRegion === rq) catLoading = false;
    }
  }

  /** `reload`: (re)load an expanded database's tables without folding it. */
  async function toggleDb(db: string, reload = false): Promise<void> {
    const open = reload || !openDbs[db];
    openDbs = { ...openDbs, [db]: open };
    if (open && !catalog?.tables[db] && !tablesLoading[db]) {
      const seq = catalogGeneration, requestedRegion = rq;
      // A catalog refresh keeps the same database reads. Region switches
      // clear the map so older completions cannot finish a newer read.
      tablesLoading = { ...tablesLoading, [db]: seq };
      try {
        await aws.loadAthenaTables(account.id, db, requestedRegion);
        if (tablesLoading[db] === seq && tablesError[db]) tablesError = { ...tablesError, [db]: '' };
      } catch (e) {
        if (tablesLoading[db] === seq) tablesError = { ...tablesError, [db]: awsLoadText(e) };
      } finally {
        if (tablesLoading[db] === seq) tablesLoading = { ...tablesLoading, [db]: 0 };
      }
    }
  }

  $effect(() => {
    void rq;
    untrack(() => {
      tablesLoading = {};
      tablesError = {};
      void loadCatalog(true);
    });
  });

  // UX #83: key Athena History to BOTH (region, workgroup) so switching
  // workgroup within the same region clears stale rows and reloads.
  $effect(() => {
    const r = rq;
    const wg = workgroup;
    untrack(() => {
      if (historyRegion === r && historyWorkgroup === wg) return;
      historyGeneration++;
      history = [];
      historyError = '';
      historyLoading = false;
      historyRegion = r;
      historyWorkgroup = wg;
      if (tab === 'history') void loadHistory();
    });
  });

  followAthena({
    historyShown: () => tab === 'history', history: () => loadHistory(true),
    catalog: async () => !catalog || catLoading || aws.refreshAthenaCatalog(account.id, rq, Object.keys(openDbs).filter((d) => openDbs[d])),
  });

  // Persist the editor (debounced so typing never hits synchronous localStorage) + selectors.
  let sqlSaveTimer: ReturnType<typeof setTimeout> | null = null;
  function flushDraft(): void {
    if (!sqlSaveTimer) return;
    clearTimeout(sqlSaveTimer);
    sqlSaveTimer = null;
    writeKey(SQL_KEY, sql);
  }
  function queueDraft(): void {
    void sql;
    if (sqlSaveTimer) clearTimeout(sqlSaveTimer);
    sqlSaveTimer = setTimeout(flushDraft, 400);
  }
  // Effect cleanup runs before onDestroy. Only the next edit replaces a pending save.
  $effect(queueDraft);
  $effect(() => {
    const wg = workgroup;
    const rg = rq;
    if (!wg) return;
    untrack(() => void loadWorkgroupDetail(wg, rg));
  });
  $effect(() => {
    if (workgroup) writeKey(WG_KEY, workgroup);
    if (database) writeKey(DB_KEY, database);
  });

  const treeDbs = $derived.by(() => {
    const q = treeFilter.trim().toLowerCase();
    const dbs = catalog?.databases ?? [];
    if (!q) return dbs;
    // Match a database by name OR by any loaded table name inside it.
    return dbs.filter(
      (d) => d.toLowerCase().includes(q) || (catalog?.tables[d] ?? []).some((t) => t.name.toLowerCase().includes(q)),
    );
  });
  function treeTables(db: string): AthenaTable[] {
    const q = treeFilter.trim().toLowerCase();
    const ts = catalog?.tables[db] ?? [];
    return q && !db.toLowerCase().includes(q) ? ts.filter((t) => t.name.toLowerCase().includes(q)) : ts;
  }

  // ── completion from the tree (memoized) ──
  const unqualifiedCompletions = $derived(buildAthenaCompletions(catalog, database));
  function completionSource(ctx: CompletionContext): CompletionResult | null {
    return resolveAthenaCompletion(ctx, catalog, database, unqualifiedCompletions);
  }

  // ── run / poll ──
  function stopPoll(): void {
    if (pollTimer) clearTimeout(pollTimer);
    pollTimer = null;
  }

  async function run(): Promise<void> {
    if (!canRun || running || (!catalog && catLoading)) return;
    const text = (editorSel.text.trim() || sql).trim();
    if (!text) return;
    // DDL / DML (DROP, INSERT, CTAS, ALTER, MSCK…) runs through the same call
    // as a SELECT: confirm where and what first — typed on a prod account —
    // and tell the daemon it was confirmed (it refuses an unconfirmed write
    // on prod).
    const write = !athenaIsRead(text);
    if (write) {
      const target = () => JSON.stringify([account.id, account.environment, account.region, rq, workgroup, database, executionGeneration]);
      const requested = target();
      const prod = isProdEnv(account.environment);
      const ok = await confirmProd({
        env: account.environment,
        verb: `Run ${athenaLeadKeyword(text) || 'statement'}`,
        title: prod ? 'Run a write on production?' : 'Run a write statement?',
        where: `Athena · ${account.name} · ${rq || account.region}${workgroup ? ` · workgroup ${workgroup}` : ''}${database ? ` · ${database}` : ''}`,
        what: text,
        typed: prod ? account.name : undefined,
        danger: true,
      });
      if (!ok || running) return;
      if (requested !== target()) {
        toasts.warn('Query not sent', 'The Athena target changed. Review the selection and run again.');
        return;
      }
    }
    const seq = ++executionGeneration;
    stopPoll();
    // Clear the previous execution id BEFORE submitting so clicking Cancel
    // while submitting never targets the previous query execution.
    qid = null;
    qRegion = '';
    qstate = null;
    submitting = true;
    resultError = null;
    pageState = null;
    loadingMoreRows = false;
    scanned = 0;
    execMs = 0;
    ranSql = text;
    tab = 'results';
    pollFails = 0;
    statusUnknown = '';
    try {
      const started = rq;
      const r = await awsApi.athenaQuery(account.id, {
        sql: text,
        database: database || undefined,
        workgroup: workgroup || undefined,
        ...(write ? { confirm: true } : {}),
      }, started || undefined);
      if (seq !== executionGeneration) {
        // UX #82: never orphan a billable query if cancelled, unmounted, or
        // superseded while starting.
        void awsApi.athenaCancel(account.id, r.query_execution_id, started || undefined).catch(() => {});
        return;
      }
      qRegion = started;
      qid = r.query_execution_id;
      qstate = 'QUEUED';
      pollN = 0;
      schedulePoll(0);
    } catch (e) {
      if (seq !== executionGeneration) return;
      qstate = 'FAILED';
      resultError = awsLoadText(e);
    } finally {
      if (seq === executionGeneration) submitting = false;
    }
  }

  // Status-poll backoff: each poll is an `aws` CLI process (~0.3 s CPU), so a
  // 10-minute scan polled every second burned ~30% of a core. 1,1,2,2,3,5 s…
  // capped at 5 s (15 s while the window is hidden) — lib/pollBackoff, shared
  // with Logs Insights.
  let pollN = 0;
  /** Consecutive failed status polls. A transient error must not mark a
   *  still-running query FAILED (that hid Cancel while it kept scanning):
   *  the state stays as last known, polls retry with backoff, and after
   *  MAX_POLL_FAILS the bar offers "Check again". */
  let pollFails = $state(0);
  const MAX_POLL_FAILS = 5;
  let statusUnknown = $state('');
  function nextPollMs(): number {
    return statusPollMs(pollN++, typeof document !== 'undefined' && document.visibilityState === 'hidden');
  }

  function schedulePoll(ms: number): void {
    stopPoll();
    pollTimer = setTimeout(() => void poll(), ms);
  }

  async function poll(): Promise<void> {
    if (!qid) return;
    const id = qid;
    const seq = executionGeneration;
    const requestedRegion = qRegion;
    try {
      const s = await awsApi.athenaStatus(account.id, id, undefined, undefined, requestedRegion || undefined);
      if (qid !== id || seq !== executionGeneration) return;
      pollFails = 0;
      statusUnknown = '';
      resultError = null;
      qstate = s.state;
      scanned = s.stats?.data_scanned_bytes ?? 0;
      execMs = s.stats?.execution_ms ?? 0;
      if (s.state === 'QUEUED' || s.state === 'RUNNING') {
        schedulePoll(nextPollMs());
        return;
      }
      if (s.state === 'SUCCEEDED') {
        const first = s.result ?? { columns: [], rows: [], stats: { duration_ms: execMs, row_count: 0 }, truncated: false };
        pageState = createAthenaPages(first, s.next_token ?? null);
      } else {
        resultError = `${s.state}${s.reason ? `: ${s.reason}` : ''}`;
        pageState = null;
      }
      void loadHistory();
    } catch (e) {
      if (qid !== id || seq !== executionGeneration) return;
      pollFails++;
      statusUnknown = awsLoadText(e);
      if (!running) resultError = statusUnknown;
      if (pollFails < MAX_POLL_FAILS) schedulePoll(Math.min(30_000, 2_000 * 2 ** (pollFails - 1)));
    }
  }

  function prevPage(): void {
    if (pageState) pageState = stepAthenaPage(pageState, -1);
  }

  async function nextPage(): Promise<void> {
    if (!pageState || loadingMoreRows) return;
    if (pageState.currentIndex < pageState.pages.length - 1) {
      pageState = stepAthenaPage(pageState, 1);
      return;
    }
    const token = currentPage?.nextToken ?? null;
    if (!qid || !token) return;
    const id = qid;
    const seq = executionGeneration;
    const requestedRegion = qRegion;
    loadingMoreRows = true;
    try {
      const s = await awsApi.athenaStatus(account.id, id, token, undefined, requestedRegion || undefined);
      if (qid !== id || seq !== executionGeneration) return;
      if (s.result && pageState) {
        pageState = appendAthenaPage(pageState, s.result, s.next_token ?? null);
      }
    } catch (e) {
      if (qid !== id || seq !== executionGeneration) return;
      toastError('Couldn’t load the next page', e);
    } finally {
      if (qid === id && seq === executionGeneration) loadingMoreRows = false;
    }
  }

  function exportPageCsv(): void {
    const r = result;
    if (!r || !r.rows.length) return;
    const num = currentPage?.pageNumber ?? 1;
    exportCsv(athenaCsvRows(r), `athena-${(qid ?? 'results').slice(0, 8)}-p${num}.csv`);
  }

  function checkAgain(): void {
    pollFails = 0;
    statusUnknown = '';
    resultError = null;
    schedulePoll(0);
  }

  async function cancel(): Promise<void> {
    const targetId = qid, targetRegion = qRegion;
    if (!targetId) {
      if (submitting) {
        executionGeneration++;
        submitting = false;
        qstate = 'CANCELLED';
        toasts.info('Cancel requested');
      }
      return;
    }
    try {
      await awsApi.athenaCancel(account.id, targetId, targetRegion || undefined);
      toasts.info('Cancel requested');
    } catch (e) {
      toastError('Couldn’t cancel', e);
    }
  }

  /** `quiet`: a background read; a failure keeps the rows shown. */
  async function loadHistory(quiet = false): Promise<boolean> {
    if (quiet && historyLoading) return true;
    const seq = ++historyGeneration, requestedRegion = rq, requestedWorkgroup = workgroup;
    historyLoading = !quiet;
    try {
      const rows = (await awsApi.athenaHistory(account.id, requestedWorkgroup || undefined, 50, requestedRegion || undefined)).executions;
      if (seq !== historyGeneration || requestedRegion !== rq || requestedWorkgroup !== workgroup) return true;
      history = quiet ? keepIfSame(history, rows) : rows;
      historyRegion = requestedRegion;
      historyWorkgroup = requestedWorkgroup;
      historyError = '';
      return true;
    } catch (e) {
      if (seq === historyGeneration && requestedRegion === rq && requestedWorkgroup === workgroup && !quiet) historyError = awsLoadText(e);
      return false;
    } finally {
      if (seq === historyGeneration) historyLoading = false;
    }
  }

  /** Open a past execution: put its SQL in the editor and fetch its result. */
  async function openExecution(x: AthenaExecution): Promise<void> {
    const seq = executionGeneration;
    const current = () => seq === executionGeneration && historyRegion === rq && historyWorkgroup === workgroup && history.includes(x);
    if (!current()) return;
    // UX #82: never silently replace a starting or running billable query
    // without cancelling it first.
    if (running && x.id !== qid) {
      const ok = await confirmer.ask(
        'A query is currently running in Athena and may continue incurring scan charges. Cancel it before opening this execution?',
        { title: 'Cancel running query?', confirmLabel: 'Cancel & open', danger: true },
      );
      if (!ok || !current()) return;
      if (qid && (qstate === 'QUEUED' || qstate === 'RUNNING')) {
        try {
          await awsApi.athenaCancel(account.id, qid, qRegion || undefined);
          if (!current()) return;
        } catch (e) {
          toastError('Couldn’t cancel the running query', e);
          return;
        }
      }
    }
    executionGeneration++;
    qRegion = historyRegion;
    submitting = false;
    sql = x.query;
    stopPoll();
    qid = x.id;
    qstate = x.state;
    ranSql = x.query;
    pageState = null;
    loadingMoreRows = false;
    resultError = null;
    scanned = x.data_scanned_bytes ?? 0;
    execMs = x.execution_ms ?? 0;
    tab = 'results';
    pollN = 0;
    pollFails = 0;
    statusUnknown = '';
    schedulePoll(0);
  }

  function insertTable(db: string, t: AthenaTable): void {
    phoneOpen = true;
    sql = `SELECT *\nFROM ${db}.${t.name}\nLIMIT 100;`;
    database = db;
  }

  async function copy(text: string, what: string): Promise<void> {
    try {
      await copyTextOrThrow(text);
      toasts.success(`Copied ${what}`);
    } catch {
      toasts.error('Couldn’t copy', 'The clipboard isn’t available here. Select the text and copy it manually.');
    }
  }

  function tableMenu(e: MouseEvent | KeyboardEvent, db: string, t: AthenaTable): void {
    ctxMenu.show(e, [
      { label: 'SELECT * … LIMIT 100', icon: 'play', action: () => insertTable(db, t) },
      { label: 'Insert name', icon: 'edit', action: () => (sql = `${sql}${sql && !sql.endsWith(' ') ? ' ' : ''}${db}.${t.name}`) },
      { label: 'Copy qualified name', icon: 'copy', action: () => void copy(`${db}.${t.name}`, 'name') },
      { separator: true },
      { label: 'DESCRIBE', icon: 'info', action: () => { sql = `DESCRIBE ${db}.${t.name};`; } },
    ]);
  }

  onDestroy(() => {
    flushDraft();
    // Leaving the view cancels a still-running query: nothing would poll it,
    // and Athena bills for every byte it keeps scanning.
    if (qid && (qstate === 'QUEUED' || qstate === 'RUNNING')) {
      void awsApi.athenaCancel(account.id, qid, qRegion || undefined).catch(() => {});
    }
    executionGeneration++;
    historyGeneration++;
    catalogGeneration++;
    stopPoll();
  });
  const loginNeeded = $derived(isLoginRequired(new Error(catError)));
  // Phone: the editor is the page; "‹ Catalog" shows the catalog (the list
  // page), and putting a table into the editor brings the editor back.
  let phoneOpen = $state(true);
  $effect(() => { if (statusUnknown) announce(`Query status unknown. ${statusUnknown}`); });
</script>

{#snippet catalogFilter()}
  <label class="input-group">
    <Icon name="search" size={12} />
    <input dir="ltr" type="search" bind:value={treeFilter} placeholder="Filter catalog…" aria-label="Filter catalog" />
  </label>
{/snippet}

<ListDetail module="aws" pane="athena" name="Catalog" open={phoneOpen} onback={() => (phoneOpen = false)}>
  {#snippet list()}
    <ListPane
      searchRow={catalogFilter}
      menu={() => [{ label: 'Refresh catalog', icon: 'refresh', disabled: catLoading, action: () => void loadCatalog() }]}
      loading={catLoading && !catalog}
      testid="athena-catalog"
    >
      {#if catError && !catalog}
        <LoadState what="the catalog" error={awsErrorText(catError)} empty variant="compact" onretry={() => void loadCatalog()}>{#snippet errorActions()}{#if loginNeeded}<button class="btn primary small" onclick={onsignin}><Icon name="key" size={12} /> Sign in</button>{/if}{/snippet}</LoadState>
      {:else}
        <div role="tree" aria-label="Athena catalog">
          {#each treeDbs as db (db)}
            {@const open = openDbs[db] === true || treeFilter.trim() !== ''}
            <div class="side-row">
              <button class="side-row-main" data-side-row data-side-toggle role="treeitem" aria-level={1} aria-selected={db === database} aria-expanded={open} onclick={() => void toggleDb(db)}>
                <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
                <Icon name="db" size={14} />
                <span class="side-row-title" class:cur={db === database}>{db}</span>
              </button>
            </div>
            {#if open}
              {#if tablesLoading[db]}
                <div class="sub dim">loading…</div>
              {:else if !catalog?.tables[db] && tablesError[db]}
                <LoadState what="the tables in {db}" error={awsErrorText(tablesError[db])} empty variant="compact" onretry={() => void toggleDb(db, true)} />
              {:else if !catalog?.tables[db]}
                <div class="sub"><button class="link" onclick={() => void toggleDb(db, true)}>load tables</button></div>
              {:else}
                {#each treeTables(db) as t (t.name)}
                  {@const tk = `${db}.${t.name}`}
                  {@const topen = openTables[tk] === true}
                  <div class="side-row" style:--side-depth={1}>
                    <button use:rowMenu
                      class="side-row-main"
                      data-side-row
                      data-side-toggle
                      role="treeitem"
                      aria-level={2}
                      aria-selected="false"
                      aria-expanded={topen}
                      onclick={() => (openTables = { ...openTables, [tk]: !topen })}
                      ondblclick={() => insertTable(db, t)}
                      oncontextmenu={(e) => tableMenu(e, db, t)}
                      title={`${tk} · double-click to SELECT`}
                    >
                      <Icon name={topen ? 'chevronDown' : 'chevronRight'} size={12} />
                      <Icon name="grid" size={14} />
                      <span class="side-row-title">{t.name}</span>
                      <span class="side-row-trailing">{t.columns.length}</span>
                    </button>
                  </div>
                  {#if topen}
                    {#each t.columns as c (c.name)}
                      <div class="col"><span class="mono">{c.name}</span><span class="dim">{c.type}</span></div>
                    {/each}
                  {/if}
                {:else}
                  <div class="sub dim">no tables</div>
                {/each}
              {/if}
            {/if}
          {:else}
            <div class="sub dim">{treeFilter ? 'No matches.' : 'No databases.'}</div>
          {/each}
        </div>
      {/if}
    </ListPane>
  {/snippet}

  <section class="main">
    <div class="bar">
      <RegionPicker {account} service="athena" bind:region />
      <label class="sel"><span class="lbl">Workgroup</span>
        <select bind:value={workgroup} aria-label="Workgroup">
          {#each catalog?.workgroups ?? [] as w (w.name)}<option value={w.name} disabled={w.state !== 'ENABLED'}>{workgroupLabel(w)}</option>{/each}
        </select>
      </label>
      <label class="sel"><span class="lbl">Database</span>
        <select bind:value={database} aria-label="Database">
          {#each catalog?.databases ?? [] as d (d)}<option value={d}>{d}</option>{/each}
        </select>
      </label>
      <span class="spacer"></span>
      {#if running}
        {#if statusUnknown && qid}
          <span class="dim" title={statusUnknown}>Status unknown{pollFails < MAX_POLL_FAILS ? ' · retrying' : ''}</span>
          {#if pollFails >= MAX_POLL_FAILS}
            <button class="btn small" onclick={checkAgain}>Check again</button>
          {/if}
        {/if}
        <button class="btn small" onclick={() => void cancel()}><Icon name="x" size={12} /> Cancel</button>
      {:else if statusUnknown && qid && pollFails >= MAX_POLL_FAILS}
        <button class="btn small" onclick={checkAgain}>Check again</button>
      {/if}
      <button
        class="btn primary small"
        onclick={() => void run()}
        disabled={!canRun || running || (!catalog && catLoading) || !sql.trim()}
        title={canRun ? 'Run (⌘↵) — runs the selection when there is one' : 'Needs Edit on Athena'}
        data-testid="athena-run"
      >
        <Icon name="play" size={12} /> {running ? 'Running…' : editorSel.text.trim() ? 'Run selection' : 'Run'}
      </button>
    </div>

    <div class="editor">
      <CodeEditor
        path={`athena-${account.id}.sql`}
        content={sql}
        root=""
        language="sql"
        readOnly={false}
        minimal={true}
        completionSource={completionSource}
        onchange={(v) => (sql = v)}
        onsubmit={() => void run()}
        onselect={(s) => (editorSel = s)}
      />
    </div>

    <!-- Not a live region: execMs/scanned rewrite on every poll and the bar
         holds the Copy-id button and the output tabs. Only the query STATE
         is announced, once per change. -->
    <span class="sr-only" role="status">{qstate ? `Query ${qstate.toLowerCase()}` : ''}</span>
    <div class="status">
      {#if qstate}
        <span class="st {qstate.toLowerCase()}">{qstate}</span>
        <span class="dim">scanned <strong>{fmtBytes(scanned)}</strong></span>
        <span class="dim">≈ <strong>{athenaCostUsd(scanned)}</strong> <span title="$5 per TB scanned, 10 MB minimum">@ $5/TB</span></span>
        {#if execMs}<span class="dim">{fmtMs(execMs)}</span>{/if}
        {#if qid}<button class="link mono" onclick={() => qid && void copy(qid, 'execution id')} title="Copy execution id">{qid.slice(0, 8)}…</button>{/if}
        {#if currentPage && tab === 'results'}
          {#if hasPrevPage || hasNextPage}
            <span class="dim">Page {currentPage.pageNumber}</span>
            <button type="button" class="btn small" disabled={!hasPrevPage || loadingMoreRows} onclick={prevPage}>Prev</button>
            <button type="button" class="btn small" disabled={!hasNextPage || loadingMoreRows} onclick={() => void nextPage()}>
              {loadingMoreRows ? 'Loading page…' : 'Next page'}
            </button>
          {/if}
          {#if result?.rows.length}
            <button type="button" class="icon-btn" onclick={exportPageCsv} aria-label="Export page as CSV" title="Export current page as CSV"><Icon name="download" size={13} /></button>
          {/if}
        {/if}
      {:else}
        <span class="dim">{canRun ? 'Write a query and press ⌘↵.' : 'You can browse the catalog and history; running queries needs Edit on Athena.'}</span>
      {/if}
      <span class="spacer"></span>
      <div class="out-tabs">
        <Tabs
          label="Query output"
          tabs={[{ id: 'results', label: 'Results' }, { id: 'history', label: 'History' }]}
          value={tab}
          onchange={(id) => {
            tab = id;
            if (id === 'history') void loadHistory();
          }}
        />
      </div>
    </div>

    <div class="results">
      {#if tab === 'results'}
        {#if !qstate && !result}
          <EmptyState icon="db" title="No results yet" body="Run a query to see rows here." />
        {:else}
          <ResultsGrid {result} error={resultError} statement={ranSql} connectionId={null} running={running} oncancel={() => void cancel()} />
        {/if}
      {:else if historyLoading && history.length === 0}
        <div class="pad"><Skeleton rows={6} label="query history" /></div>
      {:else if historyError}
        <LoadState what="query history" error={awsErrorText(historyError)} empty onretry={() => void loadHistory()} />
      {:else if history.length === 0}
        <EmptyState icon="clock" title="No recent executions" body={`Nothing has run in workgroup ${workgroup || '—'} lately.`} />
      {:else}
        <table class="hist">
          <thead><tr><th>State</th><th>Query</th><th class="hide-sm">Submitted</th><th class="num hide-sm">Scanned</th><th class="num hide-sm">Time</th></tr></thead>
          <tbody>
            {#each history as x (x.id)}
              <tr use:rowMenu class="trow" tabindex="0" onclick={() => void openExecution(x)} onkeydown={(e) => { if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); void openExecution(x); } }} oncontextmenu={(e) => ctxMenu.show(e, [
                { label: 'Load into editor', icon: 'edit', action: () => { sql = x.query; } },
                { label: 'Open result', icon: 'play', action: () => void openExecution(x) },
                { label: 'Copy SQL', icon: 'copy', action: () => void copy(x.query, 'SQL') },
                { label: 'Copy execution id', icon: 'copy', action: () => void copy(x.id, 'id') },
              ])}>
                <td><span class="st {x.state.toLowerCase()}">{x.state}</span></td>
                <td class="q mono" title={x.query}>{x.query.replace(/\s+/g, ' ').slice(0, 160)}</td>
                <td class="dim hide-sm">{fmtAgo(x.submitted_at)}</td>
                <td class="num mono hide-sm">{fmtBytes(x.data_scanned_bytes)}</td>
                <td class="num mono hide-sm">{fmtMs(x.execution_ms)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/if}
    </div>
  </section>
</ListDetail>

<style>
  .cur { font-weight: 600; }
  .col { display: flex; justify-content: space-between; gap: 8px; padding-block: 1px; padding-inline: 52px 8px; font-size: var(--fs-s); overflow: hidden; }
  .col span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sub { padding-block: 2px; padding-inline: 32px 8px; font-size: var(--fs-s); }
  .dim { color: var(--text-dim); }
  .pad { padding: 10px; }
  .main { flex: 1; display: flex; flex-direction: column; min-width: 0; min-height: 0; position: relative; }
  .bar { display: flex; align-items: center; gap: 8px; padding: 6px 10px; border-bottom: 1px solid var(--border); flex-wrap: wrap; background: var(--surface); }
  .sel { display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-s); }
  .lbl { color: var(--text-dim); }
  .sel select { height: 26px; max-width: 200px; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--bg); color: var(--text); font: inherit; font-size: var(--fs-s); }
  .spacer { flex: 1; }
  .editor { height: 34%; min-height: 120px; max-height: 50vh; border-bottom: 1px solid var(--border); overflow: hidden; }
  .status { display: flex; align-items: center; gap: 12px; padding: 0 10px; min-height: 32px; border-bottom: 1px solid var(--border); font-size: var(--fs-s); flex-wrap: wrap; background: var(--surface); }
  .st { font-size: var(--fs-xs); font-weight: 600; padding: 1px 6px; border-radius: 999px; background: var(--surface-2); color: var(--text-dim); letter-spacing: .06em; }
  .st.succeeded { color: var(--success); background: color-mix(in srgb, var(--status-working) 16%, transparent); }
  .st.running, .st.queued { color: var(--warning); background: color-mix(in srgb, var(--status-warn) 16%, transparent); }
  .st.failed, .st.cancelled { color: var(--danger); background: color-mix(in srgb, var(--status-exited) 16%, transparent); }
  .out-tabs :global(.otabs) { border-block-end: 0; padding-inline: 0; }
  .results { flex: 1; min-height: 0; overflow: auto; display: flex; flex-direction: column; }
  .hist { width: 100%; border-collapse: collapse; font-size: var(--fs-m); }
  .hist th { position: sticky; top: 0; z-index: 1; background: var(--surface); text-align: start; font-weight: 600; font-size: var(--fs-xs); text-transform: uppercase; letter-spacing: .06em; color: var(--text-dim); padding: 6px 10px; border-bottom: 1px solid var(--border); }
  .hist td { padding: 6px 10px; border-bottom: 1px solid var(--border); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 480px; }
  .hist .num { text-align: end; }
  .trow { cursor: pointer; }
  .trow:hover { background: var(--hover); }
  .trow:focus-visible { background: var(--surface-2); outline: none; box-shadow: inset 0 0 0 2px var(--accent-text); }
  .q { font-size: var(--fs-s); }
  .link { border: 0; background: transparent; color: var(--accent-text); cursor: pointer; padding: 0; font: inherit; font-size: var(--fs-s); }
  @media (max-width: 640px) { .hide-sm { display: none; } }
</style>
