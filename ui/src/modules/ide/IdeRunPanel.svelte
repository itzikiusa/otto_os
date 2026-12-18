<script lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  // Structured Test Runner & Streaming Output panel: the tests are the list of
  // a ListDetail nested in the tool window (suites are tree nodes, a failed
  // test keeps Debug and Fix with Agent and its message), beside
  // `IdeConsoleView` (structured JSON logs, file:line links, wrap, filter). A
  // phone pushes: the tests fill the tool, a tapped test shows the output with
  // "‹ Tests" in the page header (the one Back).
  import { untrack } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import SideRow from '../../lib/components/side/SideRow.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { pollWhileVisible } from '../../lib/poll';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { router } from '../../lib/router.svelte';
  import { formatSeconds } from '../../lib/metric-format';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import type { BadgeTone } from '../../lib/status';
  import {
    ide,
    ideBasename,
    type IdeRunState,
    type IdeTestResult,
  } from './ideStore.svelte';
  import { ideAgent } from './store/ideAgentController.svelte';
  import IdeConsoleView, { type ConsoleLineInput } from './debug/IdeConsoleView.svelte';
  import IdeRunTestDetailCard from './debug/IdeRunTestDetailCard.svelte';
  import { stripAnsiCodes } from './debug/ideLogParser';
  import {
    browserPresetForDevice,
    buildBrowserPreviewHash,
    buildDevBrowserRoute,
    detectDevServerUrls,
  } from './devices/ideDevServerDetect';
  import { ideDevices } from './devices/ideDevicesState.svelte';
  import { planFailedTestDebug, type FailedTestDebugPlan } from './debug/ideFailedTestDebug';
  import { runOutputSeqBase } from './store/ideDebugSnapshotSync';
  import { ideCoverage } from './store/ideCoverage.svelte';
  import { coverageTree } from './store/ideCoverageTree';
  import { failedReason } from './store/ideParkedRuns';
  import { api } from '../../lib/api/client';
  import { toastError } from '../../lib/toastError';
  import type { IdeTestHistoryResp, IdeTestSession } from '../../lib/api/types';

  /** Runners whose failed tests the daemon can select (`rerun_failed::supports`). */
  const RERUN_FAILED_RUNNERS = new Set(['go_test', 'cargo_test', 'pytest', 'vitest', 'jest', 'maven']);

  let selectedRunId = $state<string | null>(null);
  let filterMode = $state<'all' | 'failed' | 'skipped'>('all');
  let sortSlowest = $state(false);
  let query = $state('');
  let collapsedSuites = $state<Record<string, boolean>>({});
  let selectedTestKey = $state<string | null>(null);
  let debuggingTestKey = $state<string | null>(null);
  let showTestsPane = $state(true);
  let listMode = $state<'tests' | 'coverage'>('tests');
  let liveNow = $state(Date.now());
  /** A past session from the test history, shown instead of the run's own results. */
  let historySession = $state.raw<IdeTestSession | null>(null); let historySelectSeq = 0;
  const phone = $derived(viewport.navDrawer);
  let phoneOpen = $state(false);

  let lastActiveId = '';
  $effect(() => {
    const id = ide.activeRun?.id ?? '';
    if (id && id !== lastActiveId) {
      lastActiveId = id; historySelectSeq++; selectedRunId = id; historySession = null;
    }
  });

  // A coverage run that finished shows its report in the editor (once).
  let autoLoadedId = '';
  $effect(() => {
    const run = ide.activeRun;
    if (run && run.id !== autoLoadedId && run.status !== 'running' && run.coverage_report) {
      autoLoadedId = run.id;
      untrack(() => void ideCoverage.load(run.id, resolveReportPath));
    }
  });

  // Load coverage automatically when switching to another run that has coverage.
  $effect(() => {
    const run = shownRun;
    if (!run || historySession || !run.coverage_report || run.status === 'running') return;
    if (coverageShown && ideCoverage.runId !== run.id) {
      untrack(() => void ideCoverage.load(run.id, resolveReportPath));
    }
  });

  // Live elapsed timer ticker while a run is executing and page is active.
  let runStartById = new Map<string, number>();
  const isPageActive = usePageActive();
  $effect(() => {
    const run = shownRun;
    if (!isPageActive() || !run || run.status !== 'running') return;
    if (!runStartById.has(run.id)) {
      const parsedStart = run.started_at ? Date.parse(run.started_at) : NaN;
      runStartById.set(run.id, Number.isFinite(parsedStart) ? parsedStart : Date.now());
    }
    liveNow = Date.now();
    const ticker = pollWhileVisible(async () => { liveNow = Date.now(); }, { ms: 1000 });
    return () => ticker.stop();
  });

  const liveElapsedMs = $derived.by(() => {
    const cur = historySession ?? shownRun;
    if (!cur) return null;
    if (cur.duration_ms != null) return cur.duration_ms;
    if (!historySession && shownRun?.status === 'running') {
      const started = runStartById.get(shownRun.id) ?? (shownRun.started_at ? Date.parse(shownRun.started_at) : liveNow);
      return Math.max(0, liveNow - (Number.isFinite(started) ? started : liveNow));
    }
    return null;
  });

  function resolveReportPath(p: string): string {
    return ide.resolvePath(p);
  }

  function toggleCoverageView(): void {
    if (!shownRun) return;
    historySelectSeq++; listMode = listMode === 'coverage' ? 'tests' : 'coverage';
    if (listMode === 'coverage') {
      showTestsPane = true;
      if (ideCoverage.runId !== shownRun.id) void ideCoverage.load(shownRun.id, resolveReportPath);
    }
  }

  const RUN_TIME_FMT = getDateTimeFormat(undefined, { timeStyle: 'short' });
  const RUN_DATETIME_FMT = getDateTimeFormat(undefined, { dateStyle: 'short', timeStyle: 'short' });
  function sessionTime(s: IdeTestSession): string {
    const when = new Date(s.started_at);
    if (Number.isNaN(when.getTime())) return s.started_at;
    return when.toDateString() === new Date().toDateString() ? RUN_TIME_FMT.format(when) : RUN_DATETIME_FMT.format(when);
  }

  function sessionResult(s: IdeTestSession): string {
    const failed = s.failed_count ?? s.tests.filter((t) => t.status === 'failed').length;
    const total = s.total_tests ?? s.tests.length;
    return `${failed > 0 ? `${failed} failed` : 'passed'} · ${total} tests`;
  }

  async function selectHistorySession(s: IdeTestSession, parentRunId: string): Promise<void> {
    const seq = ++historySelectSeq;
    if (allRuns.some((r) => r.id === s.run_id)) { selectedRunId = s.run_id; historySession = null; listMode = 'tests'; return; }
    if (s.details_omitted || (s.tests.length === 0 && (s.total_tests ?? 0) > 0)) {
      try {
        const full = await api.get<IdeTestSession>(`/ide/runs/${encodeURIComponent(parentRunId)}/history/${encodeURIComponent(s.run_id)}`);
        if (seq === historySelectSeq) { historySession = full; listMode = 'tests'; }
        return;
      } catch { if (seq !== historySelectSeq) return; }
    }
    if (seq === historySelectSeq) { historySession = s; listMode = 'tests'; }
  }

  let historyMenuReqId = 0;
  async function openHistory(e: MouseEvent): Promise<void> {
    if (!shownRun) return;
    const reqId = ++historyMenuReqId;
    const parentId = shownRun.id;
    const anchor = e.currentTarget as HTMLElement;
    let sessions: IdeTestSession[];
    try {
      sessions = (await api.get<IdeTestHistoryResp>(`/ide/runs/${encodeURIComponent(parentId)}/history`)).sessions;
    } catch (err) {
      if (reqId === historyMenuReqId) toastError('Couldn’t load test history', err);
      return;
    }
    if (reqId !== historyMenuReqId || shownRun?.id !== parentId || !anchor.isConnected) return;
    if (sessions.length === 0) {
      ctxMenu.showAt(anchor, [{ label: 'No finished test sessions yet', disabled: true, action: () => {} }]);
      return;
    }
    const current = historySession?.run_id ?? parentId;
    ctxMenu.showAt(
      anchor,
      sessions.map((s) => ({
        label: sessionTime(s),
        hint: sessionResult(s),
        checked: s.run_id === current,
        action: () => { void selectHistorySession(s, parentId); },
      })),
    );
  }

  const allRuns = $derived.by((): IdeRunState[] => {
    const cur = ide.activeRun;
    const hist = ide.runsHistory;
    if (!cur) return hist;
    return [cur, ...hist.filter((r) => r.id !== cur.id)];
  });

  const shownRun = $derived(
    allRuns.find((r) => r.id === selectedRunId) ?? ide.activeRun ?? allRuns[0] ?? null,
  );
  const shownRunCwd = $derived.by((): string | null => {
    if (!shownRun) return null;
    const memo = ide.envState.runLaunchById[shownRun.id] ?? ide.envState.lastRunLaunch;
    return memo?.cwd ?? memo?.adhoc?.cwd ?? null;
  });
  const isRunning = $derived(!historySession && shownRun?.status === 'running');
  /** Stop was pressed and the program is still ending: Stop / Restart kill now. */
  const stoppingRun = $derived(isRunning && Boolean(shownRun?.stopping));

  const runBadge = $derived.by((): { label: string; tone: BadgeTone; live: boolean; dot: boolean } => {
    const src = historySession ?? shownRun;
    if (!src) return { label: 'Idle', tone: 'neutral', live: false, dot: false };
    if (src.status === 'running') return stoppingRun ? { label: 'Stopping…', tone: 'warn', live: true, dot: true } : { label: 'Running', tone: 'info', live: true, dot: true };
    if (src.status === 'passed') return { label: 'Passed', tone: 'ok', live: false, dot: true };
    if (src.status === 'failed') {
      const reason = historySession ? '' : failedReason(shownRun!);
      return { label: `Failed${reason}`, tone: 'bad', live: false, dot: true };
    }
    return { label: 'Stopped', tone: 'neutral', live: false, dot: false };
  });

  const tests = $derived(historySession?.tests ?? shownRun?.tests ?? []);
  // A per-file report opens as a tree; a percentage from the console is a plain badge.
  const hasCoverage = $derived(!historySession && shownRun?.coverage_report === true);
  const coverageShown = $derived(hasCoverage && listMode === 'coverage');
  let coverageQuery = $state('');
  const coverageDirs = $derived.by(() => {
    if (!coverageShown || ideCoverage.runId !== shownRun?.id || !ideCoverage.report) return [];
    const dirs = coverageTree(ideCoverage.report.files, coverageQuery);
    return dirs
      .map((d) => ({ ...d, files: [...d.files].sort((a, b) => a.pct - b.pct) }))
      .sort((a, b) => a.pct - b.pct);
  });
  const canRerunFailed = $derived(
    !!shownRun && !historySession && shownRun.status !== 'running' && RERUN_FAILED_RUNNERS.has(shownRun.runner) && ide.hasTarget && !ide.collabIsGuest,
  );
  const testCounts = $derived.by(() => {
    let passed = 0;
    let failed = 0;
    let skipped = 0;
    for (let i = 0; i < tests.length; i++) {
      const st = tests[i].status;
      if (st === 'passed') passed++;
      else if (st === 'failed') failed++;
      else if (st === 'skipped') skipped++;
    }
    return { passed, failed, skipped };
  });
  const passedCount = $derived(testCounts.passed);
  const failedCount = $derived(testCounts.failed);
  const skippedCount = $derived(testCounts.skipped);

  const filteredTests = $derived.by((): IdeTestResult[] => {
    const q = query.trim().toLowerCase();
    const out: IdeTestResult[] = [];
    for (let i = 0; i < tests.length; i++) {
      const t = tests[i];
      if (filterMode === 'failed' && t.status !== 'failed') continue;
      if (filterMode === 'skipped' && t.status !== 'skipped') continue;
      if (
        q &&
        !t.name.toLowerCase().includes(q) &&
        !(t.suite ?? '').toLowerCase().includes(q) &&
        !(t.file ?? '').toLowerCase().includes(q)
      ) {
        continue;
      }
      out.push(t);
    }
    return out;
  });

  interface SuiteGroup {
    suite: string;
    items: IdeTestResult[];
    failed: number;
    passed: number;
  }

  const suiteGroups = $derived.by((): SuiteGroup[] => {
    const map = new Map<string, { items: IdeTestResult[]; failed: number; passed: number }>();
    for (let i = 0; i < filteredTests.length; i++) {
      const t = filteredTests[i];
      const key = t.suite?.trim() || 'Test suite';
      let bucket = map.get(key);
      if (!bucket) {
        bucket = { items: [], failed: 0, passed: 0 };
        map.set(key, bucket);
      }
      bucket.items.push(t);
      if (t.status === 'failed') bucket.failed++;
      else if (t.status === 'passed') bucket.passed++;
    }
    const out: SuiteGroup[] = [];
    for (const [suite, bucket] of map.entries()) {
      const items = sortSlowest
        ? [...bucket.items].sort((a, b) => (b.duration_ms ?? -1) - (a.duration_ms ?? -1))
        : bucket.items;
      out.push({
        suite,
        items,
        failed: bucket.failed,
        passed: bucket.passed,
      });
    }
    return out;
  });

  const allSuitesCollapsed = $derived(
    suiteGroups.length > 0 && suiteGroups.every((g) => Boolean(collapsedSuites[g.suite])),
  );

  function toggleAllSuites(): void {
    if (allSuitesCollapsed) {
      collapsedSuites = {};
    } else {
      const next: Record<string, boolean> = {};
      for (const g of suiteGroups) next[g.suite] = true;
      collapsedSuites = next;
    }
  }

  // Incremental dev-server URL detection: only scan newly appended lines per run.
  let devSrvScan = { runId: '', scannedLen: 0, urls: [] as ReturnType<typeof detectDevServerUrls>, seen: new Set<string>() };
  const detectedServers = $derived.by(() => {
    const run = shownRun;
    const output = run?.output ?? [];
    if (!run || output.length === 0) {
      devSrvScan = { runId: '', scannedLen: 0, urls: [], seen: new Set() };
      return [];
    }
    if (devSrvScan.runId !== run.id || output.length < devSrvScan.scannedLen) {
      const fresh = detectDevServerUrls(output);
      devSrvScan = { runId: run.id, scannedLen: output.length, urls: fresh, seen: new Set(fresh.map((s) => s.url)) };
      return fresh;
    }
    if (output.length > devSrvScan.scannedLen) {
      const delta = detectDevServerUrls(output.slice(devSrvScan.scannedLen));
      devSrvScan.scannedLen = output.length;
      if (delta.length > 0) {
        const merged = [...devSrvScan.urls];
        for (const s of delta) {
          if (!devSrvScan.seen.has(s.url)) {
            devSrvScan.seen.add(s.url);
            merged.push(s);
          }
        }
        devSrvScan.urls = merged;
      }
    }
    return devSrvScan.urls;
  });
  const httpServers = $derived(
    detectedServers.filter((s) => s.scheme === 'http' || s.scheme === 'https'),
  );

  // Memoize clean ANSI-stripped messages and failed-test debug plans per test object.
  const cleanMsgCache = new WeakMap<IdeTestResult, string>();
  function cleanTestMsg(t: IdeTestResult): string {
    if (!t.message) return '';
    let cached = cleanMsgCache.get(t);
    if (cached === undefined) {
      cached = stripAnsiCodes(t.message);
      cleanMsgCache.set(t, cached);
    }
    return cached;
  }

  const failedDebugPlanByTest = $derived.by(() => {
    const map = new WeakMap<IdeTestResult, FailedTestDebugPlan | null>();
    if (!shownRun || !ide.hasTarget || ide.collabIsGuest) return map;
    for (let i = 0; i < filteredTests.length; i++) {
      const t = filteredTests[i];
      if (t.status !== 'failed') continue;
      map.set(
        t,
        planFailedTestDebug({
          test: t,
          runner: shownRun.runner,
          targetRoot: ide.target.root,
          activePath: ide.activePath,
          activeLanguage: ide.activeTab?.language,
          gutterByPath: ide.gutterByPath,
          resolvePath: (p) => ide.resolvePath(p),
        }),
      );
    }
    return map;
  });

  function rerunSingleTest(t: IdeTestResult): void {
    if (!shownRun || !ide.hasTarget || ide.collabIsGuest || isRunning) return;
    const plan = failedDebugPlanByTest.get(t);
    if (plan && plan.kind === 'gutter') {
      ide.runFromGutter(plan.item, 'run');
      return;
    }
    void ide.startRun({
      adhoc: {
        name: t.name,
        runner: shownRun.runner,
        target_path: t.file || undefined,
        test_filter: t.name,
      },
    });
  }

  function covMeterTone(pct: number): 'ok' | 'warn' | 'bad' {
    if (pct >= 80) return 'ok';
    if (pct >= 50) return 'warn';
    return 'bad';
  }

  function openServerOnSimulator(url: string): void {
    const dev = ideDevices.bootedDevices[0] ?? ideDevices.selectedDevice;
    if (dev && dev.state === 'booted') {
      void ideDevices.openUrl(dev, url);
    } else {
      ide.openBottomTab('devices');
    }
  }

  function openServerInBrowser(url: string): void {
    const dev = ideDevices.selectedDevice;
    const target =
      dev && dev.state === 'booted'
        ? (`simulator:${dev.id}` as const)
        : browserPresetForDevice(dev);
    window.location.hash = buildBrowserPreviewHash({ url, device: target });
  }

  function openDevUrlInBrowser(e: MouseEvent): void {
    if (httpServers.length === 0) return;
    if (httpServers.length === 1) {
      const route = buildDevBrowserRoute(httpServers[0].url);
      if (route) router.go(route);
      return;
    }
    ctxMenu.show(
      e,
      httpServers.map((s) => ({
        label: s.url,
        icon: 'globe',
        action: () => {
          const route = buildDevBrowserRoute(s.url);
          if (route) router.go(route);
        },
      })),
    );
  }
  // Line `i` is sequence `base + i` (the daemon counts every line ever written),
  // so Clear and row keys survive the 2,000-line window sliding.
  // Incrementally extend/slide the cached ConsoleLineInput array so streaming chunks
  // do not re-allocate 2,000 wrapper objects on every stdout tick.
  let runConsoleCache = { runId: '', base: 0, lines: [] as ConsoleLineInput[] };
  const consoleLines = $derived.by((): readonly ConsoleLineInput[] => {
    const run = shownRun;
    if (!run || run.output.length === 0) {
      runConsoleCache = { runId: run?.id ?? '', base: 0, lines: [] };
      return [];
    }
    const base = runOutputSeqBase(run);
    const out = run.output;
    if (runConsoleCache.runId === run.id && runConsoleCache.lines.length > 0) {
      const prevBase = runConsoleCache.base;
      const prevLines = runConsoleCache.lines;
      if (base === prevBase && out.length >= prevLines.length && out[0] === prevLines[0]?.text) {
        if (out.length === prevLines.length && out[out.length - 1] === prevLines[prevLines.length - 1]?.text) {
          return prevLines;
        }
        const next = prevLines.slice();
        for (let i = prevLines.length; i < out.length; i++) {
          next.push({ text: out[i], seq: base + i });
        }
        runConsoleCache = { runId: run.id, base, lines: next };
        return next;
      }
      const shift = base - prevBase;
      if (shift > 0 && shift < prevLines.length && out[0] === prevLines[shift]?.text) {
        const kept = prevLines.length - shift;
        const next = prevLines.slice(shift);
        for (let i = kept; i < out.length; i++) {
          next.push({ text: out[i], seq: base + i });
        }
        runConsoleCache = { runId: run.id, base, lines: next };
        return next;
      }
    }
    const fresh = new Array<ConsoleLineInput>(out.length);
    for (let i = 0; i < out.length; i++) fresh[i] = { text: out[i], seq: base + i };
    runConsoleCache = { runId: run.id, base, lines: fresh };
    return fresh;
  });

  function testKey(t: IdeTestResult, idx: number): string {
    return `${t.suite ?? ''}::${t.name}::${idx}`;
  }

  function onSelectTest(t: IdeTestResult, key: string): void {
    phoneOpen = true; // a push (phone, or a tool window too narrow for the list)
    if (phone) {
      selectedTestKey = key;
      return;
    }
    selectedTestKey = selectedTestKey === key ? null : key;
    if (t.file) void ide.openFile(t.file, { line: t.line ?? 1 });
  }

  const selectedTestEntry = $derived.by((): { test: IdeTestResult; key: string } | null => {
    if (!selectedTestKey) return null;
    for (const g of suiteGroups) {
      for (let i = 0; i < g.items.length; i++) {
        const t = g.items[i];
        const k = testKey(t, i);
        if (k === selectedTestKey) return { test: t, key: k };
      }
    }
    return null;
  });

  function toggleSuite(suite: string): void {
    collapsedSuites = { ...collapsedSuites, [suite]: !collapsedSuites[suite] };
  }

  async function debugFailedTest(plan: FailedTestDebugPlan, key: string): Promise<void> {
    if (debuggingTestKey !== null || ide.debugLoading) return;
    debuggingTestKey = key;
    try {
      if (plan.kind === 'gutter') {
        ide.runFromGutter(plan.item, 'debug');
      } else {
        await ide.startDebug({ language: plan.language, launch: plan.launch });
      }
    } finally {
      debuggingTestKey = null;
    }
  }
</script>

<div class="run-root" data-testid="ide-run-panel">
  {#if !shownRun}
    <div class="run-empty">
      <EmptyState icon="play" title="No runs yet" body="Run a configuration from the toolbar or click the run icon in the gutter next to any main function or test." actionLabel={ide.hasTarget ? 'Run' : undefined} actionIcon="play" actionKind="secondary" onaction={ide.hasTarget ? () => void ide.startRun() : undefined} headingLevel={2} />
    </div>
  {:else}
    <header class="run-bar">
      {#if allRuns.length > 1}
        <select class="input run-picker" dir="ltr" aria-label="Select run" value={shownRun.id} onchange={(e) => { historySelectSeq++; selectedRunId = (e.currentTarget as HTMLSelectElement).value; historySession = null; }}>
          {#each allRuns as r (r.id)}<option value={r.id}>{r.title} ({r.status})</option>{/each}
        </select>
      {:else}
        <span class="run-title ellipsis" title={shownRun.title}>{shownRun.title}</span>
      {/if}

      <Badge tone={runBadge.tone} label={runBadge.label} dot={runBadge.dot} live={runBadge.live} status={(historySession ?? shownRun).status} />
      <Badge tone="neutral" variant="outline" label={(historySession ?? shownRun).runner} />
      {#if historySession}
        <Badge tone="neutral" variant="outline" label={`History · ${sessionTime(historySession)}`} />
        <button type="button" class="run-pane-toggle" title="Return to latest run" onclick={() => { historySelectSeq++; historySession = null; }}>Latest</button>
      {/if}
      {#if hasCoverage}
        <button type="button" class="run-pane-toggle" class:is-on={coverageShown} aria-pressed={coverageShown} title={coverageShown ? 'Show the test results' : 'Show the coverage of each file'} onclick={toggleCoverageView} data-testid="ide-run-coverage-toggle">
          <Icon name="shield" size={12} /><span>{shownRun.coverage_summary ?? `${shownRun.coverage_pct?.toFixed(1)}% lines`}</span>
        </button>
      {:else if !historySession && shownRun.coverage_pct != null}
        <Badge tone="neutral" variant="outline" label={shownRun.coverage_summary ?? `${shownRun.coverage_pct.toFixed(1)}%`} />
      {/if}

      {#if tests.length > 0}
        <span class="run-counts">
          <span class="run-cnt-ok">{passedCount} passed</span>
          {#if failedCount > 0}<span class="run-cnt-bad">· {failedCount} failed</span>{/if}
          {#if skippedCount > 0}<span class="dim">· {skippedCount} skipped</span>{/if}
        </span>
      {/if}
      {#if liveElapsedMs != null}<span class="run-dur dim">{formatSeconds(liveElapsedMs / 1000)}</span>{/if}
      <span class="grow"></span>

      {#if canRerunFailed && failedCount > 0}
        <button type="button" class="btn small run-compact-btn" title="Run only the {failedCount} failed {failedCount === 1 ? 'test' : 'tests'} again" onclick={() => void ide.rerunFailedTests(shownRun.id)} data-testid="ide-run-rerun-failed"><Icon name="refresh" size={12} /><span>Rerun Failed</span></button>
      {/if}
      {#if tests.length > 0 || historySession}
        <button type="button" class="icon-btn" aria-label="Test history" title="Test history: the last 10 sessions of this configuration" onclick={(e) => void openHistory(e)} data-testid="ide-run-history"><Icon name="clock" size={13} /></button>
      {/if}
      {#if tests.length > 0}
        <button type="button" class="run-pane-toggle" class:is-on={showTestsPane} aria-pressed={showTestsPane} title={showTestsPane ? 'Hide test tree column' : 'Show test tree column'} onclick={() => (showTestsPane = !showTestsPane)}>Tests ({tests.length})</button>
      {/if}
      <button type="button" class="btn small run-compact-btn" disabled={!ide.hasTarget} title={!ide.hasTarget ? 'Select a workspace target to run' : stoppingRun ? 'Kill it now and run again' : isRunning ? 'Stop, then run again (press again to kill)' : 'Re-run'} onclick={() => void ide.restartRun(shownRun.id)} data-testid="ide-run-rerun"><Icon name="refresh" size={12} /><span>{stoppingRun ? 'Kill & restart' : isRunning ? 'Restart' : 'Re-run'}</span></button>
      <button type="button" class="icon-btn" class:run-kill={stoppingRun} aria-label={stoppingRun ? 'Kill run now' : 'Stop run'} title={stoppingRun ? 'Still stopping: kill it now' : 'Stop run (press again to kill)'} disabled={!isRunning} onclick={() => void ide.stopRun(shownRun.id, stoppingRun)} data-testid="ide-run-stop"><Icon name={stoppingRun ? 'zap' : 'stop'} size={13} /></button>
    </header>

    {#if detectedServers.length > 0}
      {@const primarySrv = detectedServers[0]}
      <div class="run-devsrv-bar" role="region" aria-label="Detected local dev server" data-testid="ide-run-devserver-bar">
        <Icon name="globe" size={12} />
        <span class="run-devsrv-url mono ellipsis" dir="ltr">{primarySrv.url}</span>
        {#if httpServers.length > 0}
          <button type="button" class="btn small ghost run-compact-btn" aria-haspopup={httpServers.length > 1 ? 'menu' : undefined} title={httpServers.length === 1 ? `Open ${httpServers[0].url} in Otto Browser` : `Open a detected local server (${httpServers.length}) in Otto Browser`} onclick={openDevUrlInBrowser} data-testid="ide-run-open-browser"><Icon name="globe" size={12} /><span>Open in Browser</span></button>
        {/if}
        <button type="button" class="btn small ghost run-compact-btn" onclick={() => openServerOnSimulator(primarySrv.url)} title={ideDevices.bootedDevices[0] ? `Open ${primarySrv.url} on ${ideDevices.bootedDevices[0].name}` : 'Open Mobile Devices tool window'} data-testid="ide-run-open-sim"><Icon name="phone" size={12} /><span>{ideDevices.bootedDevices[0] ? `Open on ${ideDevices.bootedDevices[0].name}` : 'Open on Simulator'}</span></button>
        <button type="button" class="btn small ghost run-compact-btn" onclick={() => openServerInBrowser(primarySrv.url)} title={`Preview ${primarySrv.url} in Otto Browser mobile emulator`} data-testid="ide-run-open-browser-emu"><Icon name="compass" size={12} /><span>Browser Emulator</span></button>
      </div>
    {/if}

    <div class="run-flex">
      <ListDetail module="ide" pane="runTree" name={coverageShown ? 'Coverage' : 'Tests'} open={phoneOpen} onback={() => (phoneOpen = false)} empty={!(showTestsPane && (tests.length > 0 || coverageShown))} defaultWidth={320} legacy={{ w: 'otto.ide.runTreeW' }}>
        {#snippet list()}
          <ListPane count={coverageShown ? (ideCoverage.report?.files.length ?? 0) : tests.length}>
            {#snippet searchRow()}
              <div class="input-group">
                <Icon name="search" size={12} />
                {#if coverageShown}
                  <input type="search" dir="ltr" aria-label="Filter files by path" placeholder="Filter files…" bind:value={coverageQuery} />
                {:else}
                  <input type="search" dir="ltr" aria-label="Filter tests by name" placeholder="Filter tests…" bind:value={query} />
                {/if}
              </div>
            {/snippet}
            {#snippet filterRow()}
              {#if coverageShown}
                <button type="button" class="btn small ghost" aria-pressed={ideCoverage.visible} disabled={!ideCoverage.report} onclick={() => (ideCoverage.visible = !ideCoverage.visible)} data-testid="ide-coverage-editor-toggle"><Icon name={ideCoverage.visible ? 'eyeOff' : 'eye'} size={12} /><span>{ideCoverage.visible ? 'Hide in editor' : 'Show in editor'}</span></button>
              {:else}
                <div class="run-filter-tools">
                  <div class="segmented" role="group" aria-label="Filter tests by status">
                    <button type="button" aria-pressed={filterMode === 'all'} onclick={() => (filterMode = 'all')}>All</button>
                    <button type="button" aria-pressed={filterMode === 'failed'} onclick={() => (filterMode = 'failed')}>Failed ({failedCount})</button>
                    {#if skippedCount > 0}<button type="button" aria-pressed={filterMode === 'skipped'} onclick={() => (filterMode = 'skipped')}>Skipped ({skippedCount})</button>{/if}
                  </div>
                  <button type="button" class="run-pane-toggle" class:is-on={sortSlowest} aria-pressed={sortSlowest} title="Sort slowest tests first" onclick={() => (sortSlowest = !sortSlowest)}>Slowest ↓</button>
                  <button type="button" class="icon-btn" aria-label={allSuitesCollapsed ? 'Expand all suites' : 'Collapse all suites'} title={allSuitesCollapsed ? 'Expand all suites' : 'Collapse all suites'} disabled={suiteGroups.length === 0} onclick={toggleAllSuites}><Icon name={allSuitesCollapsed ? 'unfold' : 'fold'} size={12} /></button>
                </div>
              {/if}
            {/snippet}
            {#if coverageShown}
              <LoadState what="the coverage report" variant="compact" loading={ideCoverage.runId !== shownRun.id || (!ideCoverage.report && !ideCoverage.loadError)} error={ideCoverage.runId === shownRun.id ? ideCoverage.loadError : null} empty={coverageDirs.length === 0} onretry={() => void ideCoverage.load(shownRun.id, resolveReportPath, true)}>
                {#snippet emptyView()}<div class="run-filter-empty"><p class="dim">No files match.</p></div>{/snippet}
                <div role="tree" aria-label="Coverage by file" data-testid="ide-coverage-tree">
                  {#each coverageDirs as d (d.dir)}
                    {@const collapsed = Boolean(collapsedSuites[`cov:${d.dir}`])}
                    <SideRow tree title={d.dir} tip={`${d.dir} — ${d.covered} of ${d.total} lines`} expanded={!collapsed} ontoggle={() => toggleSuite(`cov:${d.dir}`)} onclick={() => toggleSuite(`cov:${d.dir}`)}>
                      {#snippet trailing()}
                        <span class="cov-metric">
                          <span class="cov-bar" aria-hidden="true"><span class="cov-fill is-{covMeterTone(d.pct)}" style:inline-size="{Math.max(0, Math.min(100, d.pct))}%"></span></span>
                          <span class="cov-pct mono">{d.pct.toFixed(1)}%</span>
                        </span>
                      {/snippet}
                    </SideRow>
                    {#if !collapsed}
                      {#each d.files as f (f.path)}
                        <SideRow tree depth={1} title={f.name} tip={`${f.path} — ${f.covered} of ${f.total} lines`} onclick={() => void ide.openFile(f.path)}>
                          {#snippet trailing()}
                            <span class="cov-metric">
                              <span class="cov-bar" aria-hidden="true"><span class="cov-fill is-{covMeterTone(f.pct)}" style:inline-size="{Math.max(0, Math.min(100, f.pct))}%"></span></span>
                              <span class="cov-pct mono" class:run-cnt-bad={f.pct < 50} class:run-cnt-ok={f.pct >= 80}>{f.pct.toFixed(1)}%</span>
                            </span>
                          {/snippet}
                        </SideRow>
                      {/each}
                    {/if}
                  {/each}
                </div>
              </LoadState>
            {:else if filteredTests.length === 0}
              <div class="run-filter-empty">
                <p class="dim">No tests match.</p>
                <button type="button" class="btn small ghost" onclick={() => { filterMode = 'all'; query = ''; }}>Clear filter</button>
              </div>
            {:else}
              <div role="tree" aria-label="Structured test results">
                {#each suiteGroups as group (group.suite)}
                  {@const collapsed = Boolean(collapsedSuites[group.suite])}
                  <SideRow tree title={group.suite} tip={group.suite} expanded={!collapsed} ontoggle={() => toggleSuite(group.suite)} onclick={() => toggleSuite(group.suite)}>
                    {#snippet trailing()}{group.failed > 0 ? `${group.failed} failed` : `${group.passed}/${group.items.length}`}{/snippet}
                  </SideRow>
                  {#if !collapsed}
                    {#each group.items as t, idx (testKey(t, idx))}
                      {@const k = testKey(t, idx)}
                      {@const showMsg = Boolean(t.message) && (t.status === 'failed' || selectedTestKey === k)}
                      <div class="side-row" class:two-line={!!t.file} class:selected={selectedTestKey === k} style:--side-depth={1}>
                        <button type="button" class="side-row-main" data-side-row role="treeitem" aria-level={2} aria-selected={selectedTestKey === k} title={t.file ? `${t.name} — ${t.file}:${t.line ?? 1}` : t.name} onclick={() => onSelectTest(t, k)}>
                          {#if t.status === 'passed'}<span class="run-icon is-ok" aria-hidden="true"><Icon name="check" size={12} /></span>
                          {:else if t.status === 'failed'}<span class="run-icon is-bad" aria-hidden="true"><Icon name="x" size={12} /></span>
                          {:else if t.status === 'running'}<span class="spinner" style="--spinner-size: 12px" aria-hidden="true"></span>
                          {:else}<span class="run-icon dim" aria-hidden="true"><Icon name="dot" size={12} /></span>{/if}
                          <span class="side-row-text">
                            <span class="side-row-title mono" dir="ltr">{t.name}</span>
                            {#if t.file}<span class="side-row-meta mono" dir="ltr">{ideBasename(t.file)}{t.line ? `:${t.line}` : ''}</span>{/if}
                          </span>
                          <span class="side-row-trailing">
                            <span class="run-test-status" class:is-ok={t.status === 'passed'} class:is-bad={t.status === 'failed'}>{t.status}</span>
                            {#if t.duration_ms != null}<span>{formatSeconds(t.duration_ms / 1000)}</span>{/if}
                          </span>
                        </button>
                        {#if ide.hasTarget && !ide.collabIsGuest}
                          <button type="button" class="icon-btn reveal-on-hover" aria-label="Re-run {t.name}" title="Re-run {t.name}" disabled={isRunning} onclick={() => rerunSingleTest(t)} data-testid="ide-test-rerun-one"><Icon name="play" size={12} /></button>
                        {/if}
                        {#if t.status === 'failed'}
                          {@const debugPlan = failedDebugPlanByTest.get(t) ?? null}
                          {#if debugPlan}
                            <button type="button" class="icon-btn" aria-label="Debug {t.name}" title={ide.debugLoading || debuggingTestKey !== null ? 'Starting debug session…' : `Debug ${t.name}`} disabled={ide.debugLoading || debuggingTestKey !== null} onclick={() => void debugFailedTest(debugPlan, k)} data-testid="ide-test-debug-btn">{#if debuggingTestKey === k}<span class="spinner" style="--spinner-size: 12px" aria-hidden="true"></span>{:else}<Icon name="bug" size={14} />{/if}</button>
                          {/if}
                          <button type="button" class="icon-btn run-fix-btn" aria-label="Fix {t.name} with Agent" title="Fix with Agent" onclick={() => ideAgent.attachTestFailure(t, (historySession ? [] : (shownRun?.output ?? [])).map((line) => stripAnsiCodes(line)), { openPanel: true })} data-testid="ide-test-fix-agent"><Icon name="assistant" size={14} /></button>
                        {/if}
                      </div>
                      {#if showMsg && t.message}
                        {@const cleanMsg = cleanTestMsg(t)}
                        <div class="run-test-msg-wrap">
                          <pre class="run-test-msg mono" dir="ltr">{cleanMsg}</pre>
                          <button type="button" class="icon-btn run-msg-copy" aria-label="Copy failure output" title="Copy failure output" onclick={() => void copyWithToast(cleanMsg, 'test output')}><Icon name="copy" size={12} /></button>
                        </div>
                      {/if}
                    {/each}
                  {/if}
                {/each}
              </div>
            {/if}
          </ListPane>
        {/snippet}
        <section class="run-log-pane" aria-label="Console output">
          {#if phone && selectedTestEntry}
            {@const sel = selectedTestEntry}
            {@const selPlan = sel.test.status === 'failed' ? (failedDebugPlanByTest.get(sel.test) ?? null) : null}
            <IdeRunTestDetailCard
              test={sel.test}
              cleanMsg={cleanTestMsg(sel.test)}
              canRunActions={ide.hasTarget && !ide.collabIsGuest}
              {isRunning}
              hasDebugPlan={Boolean(selPlan)}
              debugging={ide.debugLoading || debuggingTestKey !== null}
              onopenfile={() => { if (sel.test.file) void ide.openFile(sel.test.file, { line: sel.test.line ?? 1 }); }}
              onrerun={() => rerunSingleTest(sel.test)}
              ondebug={() => { if (selPlan) void debugFailedTest(selPlan, sel.key); }}
              onfixagent={() => ideAgent.attachTestFailure(sel.test, (historySession ? [] : (shownRun?.output ?? [])).map((line) => stripAnsiCodes(line)), { openPanel: true })}
            />
          {/if}
          <IdeConsoleView cwd={shownRunCwd} sessionKey={historySession ? `history:${historySession.run_id}` : shownRun.id} lines={historySession ? [] : consoleLines} emptyText={historySession ? 'Archived test history stores test results only; console output and coverage are unavailable.' : isRunning ? 'Waiting for process output…' : 'Process finished with no console output.'} />
        </section>
      </ListDetail>
    </div>
  {/if}
</div>

<style>
  .run-root { display: flex; flex-direction: column; block-size: 100%; min-block-size: 0; min-inline-size: 0; background: var(--surface); }
  .run-empty { flex: 1; min-block-size: 0; overflow-y: auto; display: flex; align-items: center; justify-content: center; }
  .run-bar {
    display: flex; align-items: center; gap: 6px;
    block-size: 32px; min-block-size: 32px; max-block-size: 32px;
    padding-inline: 8px; border-block-end: 1px solid var(--border);
    background: var(--surface); flex-shrink: 0; overflow-x: auto; overflow-y: hidden;
  }
  .run-picker { block-size: 22px; font-size: var(--fs-xs); max-inline-size: 220px; flex-shrink: 0; }
  .run-title { font-size: var(--fs-s); font-weight: 600; max-inline-size: 220px; flex-shrink: 0; }
  .run-counts { display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-xs); font-variant-numeric: tabular-nums; white-space: nowrap; flex-shrink: 0; }
  .run-cnt-ok { color: var(--success); font-weight: 500; }
  .run-cnt-bad { color: var(--danger); font-weight: 500; }
  .run-dur { font-size: var(--fs-xs); font-variant-numeric: tabular-nums; white-space: nowrap; flex-shrink: 0; }
  .run-pane-toggle {
    display: inline-flex; align-items: center; block-size: 22px; padding-inline: 6px;
    border: 1px solid var(--border); border-radius: var(--radius-s);
    background: var(--surface-2); color: var(--text-dim); font-size: var(--fs-xs); white-space: nowrap; cursor: pointer; flex-shrink: 0;
  }
  .run-pane-toggle:hover { background: var(--hover); color: var(--text); }
  .run-pane-toggle.is-on { border-color: var(--accent-line); background: var(--accent-soft); color: var(--accent-text); }
  .run-compact-btn { block-size: 22px; padding-block: 0; flex-shrink: 0; }
  .run-kill { color: var(--danger); background: var(--danger-soft); }
  .run-devsrv-bar {
    display: flex; align-items: center; gap: 6px; padding-block: 4px; padding-inline: 8px;
    border-block-end: 1px solid var(--border); background: var(--surface-2); flex-shrink: 0;
    overflow-x: auto; font-size: var(--fs-xs); min-inline-size: 0;
  }
  .run-devsrv-url { color: var(--accent-text); font-weight: 500; flex-shrink: 1; min-inline-size: 0; max-inline-size: 240px; }
  .run-flex { flex: 1; min-block-size: 0; min-inline-size: 0; display: flex; overflow: hidden; }
  .run-filter-empty { display: flex; flex-direction: column; align-items: center; gap: 6px; padding: 20px 12px; font-size: var(--fs-s); }
  .run-fix-btn { color: var(--accent-text); }
  .run-icon { display: inline-flex; align-items: center; flex-shrink: 0; }
  .run-icon.is-ok, .run-test-status.is-ok { color: var(--success); }
  .run-icon.is-bad, .run-test-status.is-bad { color: var(--danger); }
  .run-test-msg-wrap { position: relative; }
  .run-test-msg { margin: 0 0 2px; padding-block: 6px; padding-inline: 40px 32px; border-radius: var(--radius-s); background: var(--danger-soft); color: var(--danger); font-size: var(--fs-xs); white-space: pre-wrap; overflow-wrap: anywhere; }
  .run-msg-copy { position: absolute; inset-block-start: 4px; inset-inline-end: 4px; }
  .run-filter-tools { display: flex; align-items: center; gap: 4px; flex-wrap: wrap; inline-size: 100%; }
  .cov-metric { display: inline-flex; align-items: center; gap: 6px; }
  .cov-bar { inline-size: 44px; block-size: 6px; border-radius: var(--radius-s); background: var(--surface-2); border: 1px solid var(--border); overflow: hidden; flex-shrink: 0; }
  .cov-fill { display: block; block-size: 100%; }
  .cov-fill.is-ok { background: var(--success); }
  .cov-fill.is-warn { background: var(--warning); }
  .cov-fill.is-bad { background: var(--danger); }
  .cov-pct { min-inline-size: 40px; text-align: end; font-variant-numeric: tabular-nums; }
  .run-log-pane { flex: 1; min-block-size: 0; min-inline-size: 0; display: flex; flex-direction: column; }
</style>
