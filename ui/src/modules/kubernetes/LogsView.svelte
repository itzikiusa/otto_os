<script lang="ts" module>
  import { getNumberFormat } from '../../lib/intlCache';
  const LOG_INT_FMT = getNumberFormat();
</script>

<script lang="ts">
  // Drawer "Logs" tab: container selector, tail / since / previous, follow
  // (streams `kubectl logs -f` over a fetch ReadableStream, aborted on any
  // option change or unmount), timestamps, in-buffer search with highlights,
  // download. Lines are windowed with `VirtualList` and capped so a chatty
  // pod can't grow the DOM or memory without bound.
  import { untrack, tick } from 'svelte';
  import { plural } from '../../lib/plural';
  import { announce, announceShown } from '../../lib/announce.svelte';
  import VirtualList from '../../lib/components/VirtualList.svelte';
  import WrappedLogList from './WrappedLogList.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { providerErrorText } from '../../lib/loadError';
  import Icon from '../../lib/components/Icon.svelte';
  import ContextPacketDialog from '../../lib/components/ContextPacketDialog.svelte';
  import { downloadText } from '../../lib/components/exporters';
  import { gapNotice, logTimestamp } from './investigation';
  import { followLogs } from '../../lib/api/k8s';
  import { k8s } from '../../lib/stores/k8s.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { clusterLabel, safeName, type PodContainer } from './k8s-util';
  import { buildK8sLogsPacket } from './podHttp';
  import { clusterContext, kubectlLogsCmd } from './cliSnippet';
  import {
    BoundedLogRing,
    DEFAULT_LOG_BUDGET,
    lineMatches,
    lineText,
    type LogLine,
  } from './logRing';
  import { friendlyLogsError } from './podDiagnostics';

  interface Props {
    clusterId: string;
    ns: string;
    /** One pod — or, for a workload, empty with `selector` set. */
    pod?: string;
    /** Workload mode: stream every pod matching this label selector; lines
     *  arrive `[pod/<pod>/<container>] `-prefixed and get a per-pod filter. */
    selector?: string;
    /** Display name for downloads in workload mode. */
    title?: string;
    containers: PodContainer[];
    podRestarts?: number | null;
    /** One-shot initial container + previous-instance seed (e.g. from a crash callout). */
    initialContainer?: string;
    initialPrevious?: boolean;
    /** Optional warning shown when a historical Monitor link points at a newer pod/restart instance. */
    instanceNote?: string;
    /** Workload mode: jump to one pod's own drawer (Logs tab). */
    onopenpod?: (pod: string) => void;
  }
  let { clusterId, ns, pod = '', selector = '', title = '', containers, podRestarts, initialContainer = '', initialPrevious = false, instanceNote = '', onopenpod }: Props = $props();

  const multi = $derived(!pod && !!selector);
  /** Stable color per pod so interleaved lines are scannable. */
  const HUES = [205, 150, 30, 280, 350, 90, 240, 60];
  const podColors = new Map<string, number>();
  function hue(p: string): number {
    let h = podColors.get(p);
    if (h === undefined) {
      h = HUES[podColors.size % HUES.length];
      podColors.set(p, h);
    }
    return h;
  }
  let podFilter = $state('');

  const MAX_LINES = DEFAULT_LOG_BUDGET.maxLines;
  const LINE_H = 18;
  const TAILS = [100, 500, 1000, 5000];
  const SINCES: { v: string; l: string }[] = [
    { v: '', l: 'all' },
    { v: '5m', l: '5m' },
    { v: '15m', l: '15m' },
    { v: '1h', l: '1h' },
    { v: '6h', l: '6h' },
    { v: '24h', l: '24h' },
  ];

  // svelte-ignore state_referenced_locally
  let container = $state(initialContainer);
  let tail = $state(500);
  let since = $state('');
  // svelte-ignore state_referenced_locally
  let previous = $state(initialPrevious);
  let follow = $state(false);
  let timestamps = $state(false);
  let wrapLines = $state(false);
  let search = $state('');
  // Unified byte/line-budgeted log ring across unfinished carry, pending, and retained lines.
  const ring = new BoundedLogRing(DEFAULT_LOG_BUDGET);
  let lines = $state.raw<LogLine[]>(ring.lines);
  let ver = $state(0);
  const lineCount = $derived((void ver, lines.length));
  const omittedLines = $derived((void ver, ring.omittedLines));
  const truncatedLines = $derived((void ver, ring.truncatedLines));
  /** `lines` narrowed by the pod filter + search — maintained incrementally
   *  per flush (only the new lines are tested); recomputed in full only when
   *  the filter itself changes. */
  let shown = $state.raw<LogLine[]>(ring.lines);
  /** Pods seen since the stream started (workload mode) — grown per flush. */
  let pods = $state.raw<string[]>([]);
  const podSet = new Set<string>();
  let streaming = $state(false);
  /** True when a follow stream ended cleanly (pod exited / connection closed). */
  let streamDisconnected = $state(false);
  let error = $state('');
  let autoScroll = $state(true);
  let wrapEl = $state<HTMLDivElement | null>(null);
  let searchEl = $state<HTMLInputElement | null>(null);

  let abort: AbortController | null = null;
  let flushRaf: number | null = null;

  function matches(l: LogLine, qq: string, pf: string): boolean {
    return lineMatches(l, qq, multi, pf);
  }

  let previousRange = new Map<string, number>();
  let currentRange = new Map<string, number>();
  let rotation = $state<string[]>([]);
  let readKey = '';
  function flush(): void {
    flushRaf = null;
    const { added, trimmed } = ring.flush();
    if (!added.length && !trimmed.length) return;
    if (timestamps) {
      for (const line of added) {
        const stamp = logTimestamp(lineText(line));
        if (stamp == null) continue;
        const source = [line.pod || pod, line.ctr || container].filter(Boolean).join('/');
        if (!currentRange.has(source)) {
          const gap = gapNotice(previousRange.get(source), stamp, source);
          if (gap && rotation.length < 8) rotation.push(gap);
        }
        currentRange.set(source, Math.max(stamp, currentRange.get(source) ?? 0));
      }
    }
    const filtered = shown !== lines;
    if (multi) {
      let grew = false;
      for (const l of added) {
        if (l.pod && !podSet.has(l.pod)) {
          podSet.add(l.pod);
          grew = true;
        }
      }
      if (grew) pods = [...podSet].sort();
    }
    if (filtered) {
      const qq = q;
      const pf = podFilter;
      for (const l of added) if (matches(l, qq, pf)) shown.push(l);
      let drop = 0;
      for (const l of trimmed) if (matches(l, qq, pf)) drop++;
      if (drop) shown.splice(0, drop);
    }
    ver++;
  }

  function ingest(text: string): void {
    const streamErr = ring.ingest(text, multi);
    if (streamErr) {
      error = friendlyLogsError(streamErr.message, previous);
      announce(`Log stream failed: ${error}`, { assertive: true });
    }
    scheduleFlush();
  }

  /** rAF while visible; a timer while hidden (rAF is paused then, and the
   *  ring should still be current when the window comes back). */
  let flushTimer: ReturnType<typeof setTimeout> | null = null;
  function scheduleFlush(): void {
    if (flushRaf !== null || flushTimer !== null) return;
    if (typeof document !== 'undefined' && document.hidden) {
      flushTimer = setTimeout(() => {
        flushTimer = null;
        flush();
      }, 500);
    } else {
      flushRaf = requestAnimationFrame(flush);
    }
  }

  async function start(): Promise<void> {
    abort?.abort();
    const ac = new AbortController();
    abort = ac;
    const key = JSON.stringify([clusterId, ns, selector, pod, container, previous, since, tail, timestamps]);
    previousRange = key === readKey ? currentRange : new Map();
    currentRange = new Map();
    readKey = key;
    rotation = [];
    ring.reset();
    lines = ring.lines;
    // Unfiltered, the view IS the ring (one array); filtered, its own.
    shown = q || (multi && podFilter) ? [] : lines;
    ver++;
    podSet.clear();
    pods = [];
    error = '';
    streamDisconnected = false;
    streaming = true;
    const wasFollow = follow;
    try {
      await followLogs(
        clusterId,
        ns,
        multi ? { selector } : { pod },
        { container: container || undefined, tail, since: since || undefined, previous, follow: wasFollow, timestamps },
        (text) => { if (!ac.signal.aborted) ingest(text); },
        ac.signal,
      );
      // Superseded while awaiting: `ring` now belongs to the new stream.
      if (ac.signal.aborted) return;
      const tailErr = ring.finish(multi);
      if (tailErr) {
        error = friendlyLogsError(tailErr.message, previous);
        announce(`Log stream failed: ${error}`, { assertive: true });
      }
      flush();
      if (wasFollow && !error) {
        streamDisconnected = true;
        announce('Log stream disconnected. Select Reconnect to resume.');
      }
    } catch (e) {
      if (!ac.signal.aborted) error = friendlyLogsError(providerErrorText(e), previous);
    } finally {
      if (abort === ac) streaming = false;
    }
  }

  // Default container once the list arrives (first non-init). Workload mode
  // defaults to ALL containers (kubectl --all-containers). Preserve a seeded
  // `initialContainer` until the manifest's container list has loaded.
  $effect(() => {
    const list = containers;
    const first = multi ? '' : (list.find((c) => !c.init)?.name ?? '');
    untrack(() => {
      if (!list.length) return;
      if (!container || !list.some((c) => c.name === container)) container = first;
    });
  });

  const isPageActive = usePageActive();

  // (Re)start whenever an option changes; pause live follow while the kept-alive
  // Kubernetes page is hidden off-screen so `kubectl logs -f` doesn't hold an
  // HTTP/1.1 connection open in the background; abort on unmount.
  $effect(() => {
    void clusterId;
    void ns;
    void pod;
    void selector;
    void container;
    void tail;
    void since;
    void previous;
    void follow;
    void timestamps;
    if (follow && !isPageActive()) {
      abort?.abort();
      abort = null;
      streaming = false;
      return;
    }
    untrack(() => void start());
    return () => {
      abort?.abort();
      abort = null;
      if (flushRaf !== null) cancelAnimationFrame(flushRaf);
      flushRaf = null;
      if (flushTimer !== null) clearTimeout(flushTimer);
      flushTimer = null;
    };
  });

  // The search applies ~100 ms after typing stops on a big buffer (each
  // change re-filters every buffered line).
  let searchQ = $state('');
  $effect(() => {
    const v = search;
    const big = untrack(() => lines.length) > 2000;
    if (!big) {
      searchQ = v;
      return;
    }
    const t = setTimeout(() => (searchQ = v), 100);
    return () => clearTimeout(t);
  });
  const q = $derived(searchQ.trim().toLowerCase());
  // Full recompute only when the filter changes (flush() keeps it current).
  $effect(() => {
    const qq = q;
    const pf = podFilter;
    const m = multi;
    untrack(() => {
      shown = qq || (m && pf) ? lines.filter((l) => matches(l, qq, pf)) : lines;
      ver++;
    });
  });
  const shownCount = $derived((void ver, shown.length));
  const matchCount = $derived(q ? shownCount : 0);
  const restartLabel = $derived.by(() => {
    if (multi) return '';
    const count = containers.find((c) => c.name === container)?.restarts;
    if (count != null) return plural(count, 'restart');
    return podRestarts == null ? 'Restarts unknown' : plural(podRestarts, 'pod restart');
  });
  const filtering = $derived(search.trim().toLowerCase() !== q);
  function clearFilters() {
    search = searchQ = podFilter = '';
    searchEl?.focus();
  }

  // Stick to the bottom while following (unless the user scrolled up).
  $effect(() => {
    void ver;
    void shown;
    if (!autoScroll) return;
    void tick().then(() => {
      const sc = wrapEl?.querySelector<HTMLElement>('.vlist');
      if (sc) sc.scrollTop = sc.scrollHeight;
    });
  });

  function onScroll(e: Event): void {
    const el = e.target as HTMLElement;
    if (!el.classList.contains('vlist')) return;
    autoScroll = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
  }

  /** Split a line around case-insensitive matches for <mark> rendering. */
  function segments(line: string): { t: string; m: boolean }[] {
    if (!q) return [{ t: line, m: false }];
    const out: { t: string; m: boolean }[] = [];
    const low = line.toLowerCase();
    let i = 0;
    for (;;) {
      const j = low.indexOf(q, i);
      if (j < 0) break;
      if (j > i) out.push({ t: line.slice(i, j), m: false });
      out.push({ t: line.slice(j, j + q.length), m: true });
      i = j + q.length;
    }
    if (i < line.length) out.push({ t: line.slice(i), m: false });
    return out;
  }

  function jumpToBottom(): void {
    autoScroll = true;
    const sc = wrapEl?.querySelector<HTMLElement>('.vlist');
    if (sc) sc.scrollTop = sc.scrollHeight;
  }

  function download(): void {
    if (!shownCount || filtering) return;
    const base = pod || title || 'workload';
    downloadText(shown.map((l) => l.raw).join('\n') + '\n', `${safeName(base)}${podFilter ? '-' + safeName(podFilter) : ''}${container ? '-' + safeName(container) : ''}.log`);
  }

  let agentPacket = $state<unknown>(null);
  const cluster = $derived(k8s.clusters.find((c) => c.id === clusterId) ?? null);
  function copyKubectlLogs(): void {
    const targetPod = pod || (multi && podFilter ? podFilter : undefined);
    const cmd = kubectlLogsCmd({
      pod: targetPod,
      selector: targetPod ? undefined : selector || undefined,
      ns,
      container: container || undefined,
      tail,
      since: since || undefined,
      previous,
      follow,
      timestamps,
      context: clusterContext(cluster),
    });
    void copyWithToast(cmd, 'kubectl logs command');
  }
  function sendLogsToAgent(): void {
    void ver;
    if (!shown.length) return;
    agentPacket = buildK8sLogsPacket({
      clusterName: clusterLabel(cluster),
      clusterEnv: cluster?.environment ?? null,
      ns,
      pod: pod || podFilter || undefined,
      selector: multi ? selector : undefined,
      container: container || undefined,
      search,
      lines: shown.map((l) => l.raw),
    });
  }

  export function focusSearch(): void {
    searchEl?.focus();
  }
</script>

<div class="logs">
  <div class="logs-bar">
    {#if multi}
      <select class="input log-select" bind:value={podFilter} aria-label="Pod" title="Show one pod’s lines">
        <option value="">all pods{pods.length ? ` (${pods.length})` : ''}</option>
        {#each pods as p (p)}<option value={p}>{p}</option>{/each}
      </select>
      {#if podFilter && onopenpod}
        <button class="btn small" onclick={() => onopenpod?.(podFilter)} title="Open this pod’s details"><Icon name="chevronRight" size={12} /> Open pod</button>
      {/if}
    {/if}
    {#if containers.length > 1 || (multi && containers.length)}
      <select class="input log-select" bind:value={container} aria-label="Container">
        {#if multi}<option value="">all containers</option>{/if}
        {#each containers as c (c.name)}<option value={c.name}>{c.init ? `init: ${c.name}` : c.name}</option>{/each}
      </select>
    {/if}
    <div class="instance">
      <span>{previous ? 'Previous instance' : 'Current instance'}{restartLabel ? ` · ${restartLabel}` : ''}</span>
      <button type="button" class="pill-toggle" class:on={previous} onclick={() => (previous = !previous)} title={previous ? 'View current logs' : 'View previous logs'}>
        {previous ? 'View current logs' : 'Previous'}
      </button>
    </div>
    <select class="input log-select" bind:value={tail} aria-label="Tail lines" title="Tail">
      {#each TAILS as t (t)}<option value={t}>tail {t}</option>{/each}
    </select>
    <select class="input log-select" bind:value={since} aria-label="Since" title="Since">
      {#each SINCES as s (s.v)}<option value={s.v}>since {s.l}</option>{/each}
    </select>
    <button class="pill-toggle" class:on={follow} onclick={() => (follow = !follow)} aria-pressed={follow} title="Stream new lines (kubectl logs -f)">
      <Icon name="play" size={12} /> Follow
    </button>
    <button class="pill-toggle" class:on={timestamps} onclick={() => (timestamps = !timestamps)} aria-pressed={timestamps} title="Include timestamps and check for log gaps on refresh">
      <Icon name="clock" size={12} /> Timestamps
    </button>

    <button class="pill-toggle" class:on={wrapLines} onclick={() => (wrapLines = !wrapLines)} aria-pressed={wrapLines} title="Wrap long log lines">
      Wrap
    </button>
    <span class="spacer"></span>
    <div class="input-group log-search">
      <Icon name="search" size={12} />
      <input dir="auto" bind:this={searchEl} class="search-in" placeholder="Search…" bind:value={search} aria-label="Search logs" />
      {#if q}<span class="count mono num">{matchCount}</span>{/if}
    </div>
    {#if ws.current}
      <button class="icon-btn" onclick={sendLogsToAgent} title="Send visible logs to a running agent (scrubbed & capped preview)" aria-label="Send logs to agent" disabled={!shownCount || filtering}><Icon name="send" size={13} /></button>
    {/if}
    <button class="icon-btn" onclick={copyKubectlLogs} title="Copy as kubectl logs" aria-label="Copy as kubectl logs" data-testid="k8s-logs-copy-kubectl"><Icon name="terminal" size={13} /></button>
    <button class="icon-btn" onclick={() => void copyWithToast(shown.map((l) => l.raw).join('\n'), 'logs')} title="Copy logs" aria-label="Copy logs" disabled={!shownCount || filtering}><Icon name="copy" size={13} /></button>
    <button class="icon-btn" onclick={() => void start()} title="Refresh logs" aria-label="Refresh logs"><Icon name="refresh" size={13} /></button>
    <button class="icon-btn" onclick={download} title={`Download ${plural(shownCount, 'line')}`} aria-label="Download logs" aria-describedby="log-export-count" disabled={!shownCount || filtering}><Icon name="arrowDown" size={13} /></button>
  </div>

  {#each rotation as gap (gap)}<div class="omit-bar" use:announceShown={gap}>{gap}</div>{/each}
  {#if instanceNote}
    <div class="omit-bar" data-testid="k8s-logs-instance-note">{instanceNote}</div>
  {/if}
  {#if error}
    <div class="err-wrap"><LoadState variant="compact" what="logs" {error} empty={false} onretry={() => void start()} /></div>
  {/if}

  {#if omittedLines > 0 || truncatedLines > 0}
    <div class="omit-bar" data-testid="k8s-logs-omitted">
      {#if omittedLines > 0}{LOG_INT_FMT.format(omittedLines)} older {omittedLines === 1 ? 'line' : 'lines'} omitted to stay within the log memory budget.{/if}
      {#if truncatedLines > 0} {LOG_INT_FMT.format(truncatedLines)} oversized {truncatedLines === 1 ? 'line' : 'lines'} truncated.{/if}
    </div>
  {/if}

  {#snippet logRow(pl: LogLine, i: number)}
    <div class="ln" class:wrap={wrapLines} style={wrapLines ? undefined : `height:${LINE_H}px`} data-i={i}>{#if pl.pod}<button class="podtag" data-find-skip style="--h:{hue(pl.pod)}" title={`${pl.pod} · ${pl.ctr}\nClick: only this pod · ⌥-click: open pod`} onclick={(e) => { if (e.altKey) onopenpod?.(pl.pod); else podFilter = podFilter === pl.pod ? '' : pl.pod; }}>{pl.pod.length > 22 ? '…' + pl.pod.slice(-21) : pl.pod}{#if !container}<span class="ctr">/{pl.ctr}</span>{/if}</button>{/if}{#each segments(lineText(pl)) as s, k (k)}{#if s.m}<mark>{s.t}</mark>{:else}{s.t}{/if}{/each}</div>
  {/snippet}

  <div class="logs-body" dir="ltr" bind:this={wrapEl} onscrollcapture={onScroll}>
    {#if !lineCount && !error}
      <div class="dim pad">{streaming ? 'Waiting for output…' : 'No log lines.'}</div>
    {:else if lineCount && !shownCount}
      <div class="pad dim">No matching lines. <button type="button" class="btn small" onclick={clearFilters}>Clear search</button></div>
    {:else if wrapLines}
      <WrappedLogList
        items={shown}
        version={ver}
        lineHeight={LINE_H}
        class="logs-vlist"
        findText={(line) => lineText(line)}
        extraChars={(line) => (line.pod ? Math.min(line.pod.length, 22) + (container ? 2 : line.ctr.length + 3) : 0)}
        row={logRow}
      />
    {:else}
      <VirtualList items={shown} version={ver} estimateHeight={LINE_H} class="logs-vlist" findText={(line) => lineText(line)} row={logRow} />
    {/if}
  </div>

  <div class="logs-foot">
    <span class="sr-only" id="log-export-count">{plural(shownCount, 'line')} available for download</span>
    <span class="dim">{lineCount}{lineCount >= MAX_LINES || omittedLines > 0 ? '+' : ''} {lineCount === 1 ? 'line' : 'lines'}{multi && pods.length ? ` · ${pods.length} pods` : ''}{podFilter ? ` · ${(void ver, shown.length)} from ${podFilter}` : ''}{q ? ` · ${matchCount} match` : ''}</span>
    {#if streaming && follow}<span class="live"><span class="live-dot"></span> live</span>{/if}
    {#if streamDisconnected && follow && !streaming && !error}
      <span class="disc" use:announceShown={'Log stream disconnected'}>Stream disconnected</span>
      <button type="button" class="btn small" onclick={() => void start()}>Reconnect</button>
    {/if}
    {#if !autoScroll && lineCount > 0}
      <button type="button" class="btn small" onclick={jumpToBottom}>Jump to bottom</button>
    {/if}
  </div>
</div>

{#if agentPacket !== null && ws.current}
  <ContextPacketDialog
    workspaceId={ws.current.id}
    sessionId={ws.targetAgentId}
    kind="broker"
    payload={agentPacket}
    onclose={() => (agentPacket = null)}
  />
{/if}

<style>
  .logs {
    display: flex;
    flex-direction: column;
    flex: 1;
    height: 100%;
    min-height: 0;
    overflow: hidden;
  }
  .instance {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    flex-wrap: wrap;
  }
  .logs-bar {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 10px;
    border-block-end: 1px solid var(--separator);
    flex-wrap: wrap;
    max-block-size: 45%;
    overflow-y: auto;
    flex-shrink: 0;
  }
  .logs-bar :global(.pill-toggle.on) { background: var(--sel-fill); border-color: var(--sel-edge); color: var(--text); }
  .log-select {
    height: 24px;
    font-size: var(--fs-s);
    padding: 0 6px;
  }
  .spacer {
    flex: 1;
  }
  .log-search {
    block-size: 24px;
    max-inline-size: 100%;
  }
  .search-in {
    font-size: var(--fs-s);
    inline-size: 140px;
  }
  .count {
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .logs-body {
    flex: 1;
    min-height: 0;
    background: var(--term-bg);
  }
  .logs-body :global(.logs-vlist) {
    height: 100%;
  }
  .ln {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    line-height: 18px;
    white-space: pre;
    padding: 0 10px;
    color: var(--text);
  }
  .ln.wrap {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    min-height: 18px;
  }
  .podtag {
    display: inline-block;
    margin-inline-end: 8px;
    padding: 0 6px;
    border: none;
    border-radius: var(--radius-s);
    background: hsl(var(--h) 50% 50% / 0.22); /* ui-guards: allow — per-pod hue (data colour) */
    /* Mixed toward the scheme's text colour so the tag reads in light AND dark. */
    color: color-mix(in srgb, hsl(var(--h) 70% 55%) 45%, var(--text)); /* ui-guards: allow — per-pod hue */
    font: inherit;
    font-size: var(--fs-xs);
    line-height: 16px;
    cursor: pointer;
    vertical-align: middle;
  }
  .podtag:hover {
    background: hsl(var(--h) 50% 50% / 0.38); /* ui-guards: allow — per-pod hue */
  }
  .podtag .ctr {
    opacity: 0.7;
  }
  .ln mark {
    background: var(--accent-line);
    color: inherit;
    border-radius: 2px;
  }
  .logs-foot {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 4px 10px;
    border-top: 1px solid var(--border);
    font-size: var(--fs-xs);
  }
  .live {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--success);
  }
  .disc {
    color: var(--warning);
    font-weight: 500;
  }
  .live-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--status-working);
    animation: otto-pulse 1s ease-in-out infinite;
  }
  @media (prefers-reduced-motion: reduce) {
    .live-dot { animation: none; }
  }
  .err-wrap {
    padding: 6px 10px;
  }
  .omit-bar {
    padding: 4px 10px;
    font-size: var(--fs-xs);
    color: var(--warning);
    background: var(--warning-soft);
    border-bottom: 1px solid var(--border);
  }
  .dim {
    color: var(--text-dim);
  }
  .pad {
    padding: 14px;
    font-size: var(--fs-m);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
