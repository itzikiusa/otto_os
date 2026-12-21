<script lang="ts">
  // Container Logs tab: tail selector, client-side timestamps toggle, stream
  // filter, pre-indexed in-buffer search, live Follow polling, soft-wrap
  // toggle, Jump to bottom, clipboard copy, and refresh.
  import { onDestroy, tick, untrack } from 'svelte';
  import { announce } from '../../lib/announce.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import VirtualList from '../../lib/components/VirtualList.svelte';
  import { containersApi } from '../../lib/api/containers';
  import { pollWhileVisible, type Poller } from '../../lib/poll';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { copyWithToast } from '../../lib/clipboard';
  import { plural } from '../../lib/plural';
  import type { ContainerLogLine } from '../../lib/api/types/containers';
  import {
    MAX_RETAINED_LOG_BYTES,
    MAX_RETAINED_LOG_LINES,
    clampLogLineText,
    enforceLogRetentionBudget,
    extractIncrementalLogLines,
    formatLogsForCopy,
    lastLogSinceSeconds,
    type LogStreamFilter,
  } from './containers-util';

  interface IndexedLogLine extends ContainerLogLine {
    id: number;
    gap?: boolean;
    /** Pre-lowercased search haystack (text + timestamp) built once on ingest. */
    searchHaystack: string;
  }

  import StackJournal from './StackJournal.svelte';
  import type { ContainerSummary } from '../../lib/api/types/containers';
  import { diagnosticsFor } from './diagnostics';

  interface Props {
    contextKey: string;
    members: ContainerSummary[];
    containerId: string;
    containerName: string;
    running?: boolean;
  }
  let { contextKey, members, containerId, containerName, running = false }: Props = $props();

  let stackOpen = $state(false);
  let previouslyRunning = false;
  const TAILS = [100, 200, 500, 1000, 5000] as const;

  const session = untrack(() => diagnosticsFor(contextKey, containerId));
  const saved = session.logs;
  let anchor = saved?.anchor;
  let tail = $state<number>(saved?.tail ?? 200);
  let timestamps = $state(saved?.timestamps ?? true);
  let softWrap = $state(saved?.softWrap ?? false);
  let follow = $state(false);
  let streamFilter = $state<LogStreamFilter>(saved?.streamFilter ?? 'all');
  let findQuery = $state(saved?.findQuery ?? '');
  let debouncedFind = $state(saved?.findQuery ?? '');
  let lines = $state.raw<IndexedLogLine[]>([]);
  let truncated = $state(false);
  let byteTrimmed = $state(false);
  let lastKnownSince = $state<number | null>(null);
  let boundaryUnknown = $state(false);
  let gapCount = $state(0);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let staleError = $state<string | null>(null);
  let pinnedToBottom = $state(true);
  let scrollerWrap: HTMLDivElement | undefined = $state();
  let loadSeq = 0;
  let nextLineId = 1;
  let activeAbort: AbortController | null = null;
  let followPoller: Poller | null = null;
  const isPageActive = usePageActive();

  onDestroy(() => {
    session.logs = { tail, timestamps, softWrap, streamFilter, findQuery, anchor };
  });

  // Debounce in-buffer log search so typing over 5,000 lines doesn't re-filter every keystroke.
  $effect(() => {
    const q = findQuery;
    if (!q) {
      debouncedFind = '';
      return;
    }
    const timer = setTimeout(() => {
      debouncedFind = q;
    }, 120);
    return () => clearTimeout(timer);
  });

  const visibleLines = $derived.by(() => {
    const q = debouncedFind.trim().toLowerCase();
    if (streamFilter === 'all' && !q) return lines;
    return lines.filter((l) => {
      if (l.gap) return !q;
      if (streamFilter !== 'all' && l.stream !== streamFilter) return false;
      if (!q) return true;
      return l.searchHaystack.includes(q);
    });
  });

  function indexLines(raw: readonly ContainerLogLine[]): IndexedLogLine[] {
    return raw.map((line) => {
      const clamped = clampLogLineText(line.text);
      if (clamped.clamped) byteTrimmed = true;
      const searchHaystack = (line.timestamp ? `${clamped.text}\0${line.timestamp}` : clamped.text).toLowerCase();
      return {
        stream: line.stream,
        timestamp: line.timestamp,
        text: clamped.text,
        id: nextLineId++,
        searchHaystack,
      };
    });
  }

  function makeGapLine(): IndexedLogLine {
    const text = `Log burst exceeded the ${tail}-line tail limit — intermediate lines were skipped`;
    return {
      id: nextLineId++,
      stream: 'tty',
      text,
      gap: true,
      searchHaystack: '',
    };
  }

  function jumpToBottom(): void {
    pinnedToBottom = true;
    // This is a one-shot jump. A persistent VirtualList scrollIndex would
    // re-pin readers when a debounced filter or viewport measurement lands.
    anchor = undefined;
    const vp = scrollerWrap?.querySelector<HTMLElement>('.ct-logs-vlist');
    if (vp) vp.scrollTop = vp.scrollHeight;
  }

  async function loadLogs(opts: { background?: boolean; signal?: AbortSignal; target?: string } = {}): Promise<boolean> {
    const targetId = containerId;
    const isBg = !!opts.background;
    if (isBg && activeAbort) return true; // An explicit tail load owns the window.
    if (!isBg) {
      activeAbort?.abort();
    }
    const ac = opts.signal ? null : new AbortController();
    if (!isBg && ac) activeAbort = ac;
    const signal = opts.signal ?? ac?.signal;
    const seq = ++loadSeq;
    // Advance Follow only against a confirmed response boundary; if the prior
    // response hit a hard read ceiling without EOF, re-read the tail window.
    const sinceSec = isBg && !boundaryUnknown ? (lastKnownSince ?? lastLogSinceSeconds(lines)) : null;
    if (!isBg) {
      loading = lines.length === 0;
      error = null;
      staleError = null;
    }
    try {
      // Always request timestamps so toggling the clock button is an instant
      // client-side toggle and Follow can advance incrementally via `since` (M07).
      const resp = await containersApi.logs(
        targetId,
        sinceSec !== null ? { tail, since: sinceSec, timestamps: true } : { tail, timestamps: true },
        signal, opts.target,
      );
      if (seq !== loadSeq || signal?.aborted || containerId !== targetId) return true;
      const unknownBoundary = Boolean(resp.boundary_unknown);
      boundaryUnknown = unknownBoundary;
      if (!isBg || sinceSec === null) lastKnownSince = null;
      if (!unknownBoundary) {
        const nextCursor = resp.next_since ?? lastLogSinceSeconds(resp.lines);
        if (nextCursor !== null) lastKnownSince = nextCursor;
      }
      const shouldPin = pinnedToBottom;
      let appended = false;
      const lineCap = Math.max(tail, MAX_RETAINED_LOG_LINES);
      if (sinceSec !== null) {
        const delta = extractIncrementalLogLines(lines, resp.lines, sinceSec, tail, resp.truncated);
        if (delta.gap || delta.added.length > 0) {
          const next = lines.slice();
          if (delta.gap) {
            gapCount += 1;
            const gapLine = makeGapLine();
            next.push(gapLine);
            announce(gapLine.text);
          }
          if (delta.added.length > 0) {
            next.push(...indexLines(delta.added));
          }
          const bounded = enforceLogRetentionBudget(next, lineCap, MAX_RETAINED_LOG_BYTES);
          lines = bounded.lines;
          if (bounded.trimmedByBytes) byteTrimmed = true;
          appended = true;
        }
        truncated = truncated || resp.truncated;
      } else {
        byteTrimmed = false;
        const bounded = enforceLogRetentionBudget(indexLines(resp.lines), lineCap, MAX_RETAINED_LOG_BYTES);
        lines = bounded.lines;
        if (bounded.trimmedByBytes) byteTrimmed = true;
        truncated = resp.truncated;
        gapCount = 0;
        appended = resp.lines.length > 0;
      }
      error = null;
      staleError = null;
      if (anchor && appended && !isBg && !pinnedToBottom) {
        const savedAnchor = anchor;
        await tick();
        const vp = scrollerWrap?.querySelector<HTMLElement>('.ct-logs-vlist');
        if (vp && seq === loadSeq && !signal?.aborted) {
          const i = savedAnchor.timestamp ? visibleLines.findIndex((l) => l.timestamp === savedAnchor.timestamp) : -1;
          vp.scrollTop = i < 0 ? savedAnchor.top : i * 19 + savedAnchor.top % 19;
        }
      } else if (shouldPin && appended) {
        await tick();
        if (seq === loadSeq && containerId === targetId && pinnedToBottom) {
          jumpToBottom();
        }
      }
      return true;
    } catch (e) {
      if (seq !== loadSeq || signal?.aborted || containerId !== targetId) return true;
      const msg = loadErrorText(e);
      if (lines.length > 0) {
        staleError = msg;
      } else {
        error = msg;
      }
      return false;
    } finally {
      if (activeAbort === ac) activeAbort = null;
      if (seq === loadSeq) loading = false;
    }
  }

  // Immediately clear the previous container's log buffer when containerId changes (UX #116).
  $effect(() => {
    const id = containerId;
    void id;
    untrack(() => {
      activeAbort?.abort();
      activeAbort = null;
      loadSeq += 1;
      lines = [];
      truncated = false;
      byteTrimmed = false;
      lastKnownSince = null;
      boundaryUnknown = false;
      gapCount = 0;
      error = null;
      staleError = null;
      pinnedToBottom = !anchor;
    });
  });

  // Fetch when containerId or tail changes (toggling `timestamps` is purely client-side).
  $effect(() => {
    void containerId;
    void tail;
    untrack(() => void loadLogs({ target: contextKey }));
    return () => {
      activeAbort?.abort();
      activeAbort = null;
    };
  });

  // A short-lived process can exit between two Follow ticks. Fetch the
  // final fragment once even when Follow is off, keeping prior lines on error.
  $effect(() => {
    const exited = previouslyRunning && !running;
    previouslyRunning = running;
    if (!exited) return;
    const ac = new AbortController();
    untrack(() => {
      activeAbort?.abort();
      activeAbort = null;
      void loadLogs({ background: true, signal: ac.signal, target: contextKey });
    });
    return () => ac.abort();
  });

  // Live Follow polling while running + follow toggled on + page visible.
  $effect(() => {
    const active = follow && running && isPageActive();
    void containerId;
    void tail;
    if (!active) {
      followPoller?.stop();
      followPoller = null;
      return;
    }
    const p = pollWhileVisible(
      async (signal) => loadLogs({ background: true, signal, target: contextKey }),
      { ms: 2000, floorMs: 1200, maxBackoff: 6, hidden: 'pause', immediate: false },
    );
    followPoller = p;
    return () => {
      p.stop();
      if (followPoller === p) followPoller = null;
    };
  });

  // Track whether the user has scrolled away from the bottom of the virtualized viewport.
  $effect(() => {
    const wrap = scrollerWrap;
    void visibleLines.length;
    if (!wrap) return;
    const vp = wrap.querySelector<HTMLElement>('.ct-logs-vlist');
    if (!vp) return;
    const onScroll = (): void => {
      const distance = vp.scrollHeight - (vp.scrollTop + vp.clientHeight);
      pinnedToBottom = distance <= 36;
      anchor = pinnedToBottom ? undefined : {
        top: vp.scrollTop,
        timestamp: visibleLines[Math.floor(vp.scrollTop / 19)]?.timestamp ?? undefined,
      };
    };
    vp.addEventListener('scroll', onScroll, { passive: true });
    return () => vp.removeEventListener('scroll', onScroll);
  });

  function copyVisible(): void {
    const text = formatLogsForCopy(visibleLines.filter((l) => !l.gap), timestamps);
    void copyWithToast(text, `${containerName} logs`);
  }
</script>

<div class="ct-logs">
  <div class="ct-logs-bar">
    <div class="ct-logs-find">
      <Icon name="search" size={12} />
      <input
        class="ct-logs-find-input"
        type="search"
        dir="ltr"
        aria-label="Find in logs"
        placeholder="Find in logs…"
        bind:value={findQuery}
      />
      {#if findQuery}
        <button
          type="button"
          class="icon-btn"
          aria-label="Clear log search"
          title="Clear log search"
          onclick={() => (findQuery = '')}
        >
          <Icon name="x" size={12} />
        </button>
      {/if}
    </div>

    <div class="segmented ct-stream-seg" role="group" aria-label="Filter log stream">
      <button
        type="button"
        class:active={streamFilter === 'all'}
        aria-pressed={streamFilter === 'all'}
        onclick={() => (streamFilter = 'all')}
      >
        All
      </button>
      <button
        type="button"
        class:active={streamFilter === 'stdout'}
        aria-pressed={streamFilter === 'stdout'}
        onclick={() => (streamFilter = 'stdout')}
      >
        stdout
      </button>
      <button
        type="button"
        class:active={streamFilter === 'stderr'}
        aria-pressed={streamFilter === 'stderr'}
        onclick={() => (streamFilter = 'stderr')}
      >
        stderr
      </button>
    </div>

    {#if members.length > 1}
      <button type="button" class="btn small" onclick={() => stackOpen = true}>Stack logs…</button>
    {/if}
    <select class="input ct-tail-select" aria-label="Tail line limit" bind:value={tail}>
      {#each TAILS as n (n)}
        <option value={n}>Last {n}</option>
      {/each}
    </select>

    <button
      type="button"
      class="btn small"
      class:ct-toggle-on={follow && running}
      disabled={!running}
      aria-pressed={follow && running}
      title={running ? (follow ? 'Stop following logs' : 'Follow new logs') : 'Start container to follow logs'}
      onclick={() => {
        follow = !follow;
        if (follow) jumpToBottom();
      }}
    >
      <Icon name={follow && running ? 'pause' : 'play'} size={12} />
      {follow && running ? 'Following' : 'Follow'}
    </button>

    <button
      type="button"
      class="icon-btn"
      class:ct-toggle-on={timestamps}
      aria-pressed={timestamps}
      aria-label={timestamps ? 'Hide timestamps' : 'Show timestamps'}
      title={timestamps ? 'Hide timestamps' : 'Show timestamps'}
      onclick={() => (timestamps = !timestamps)}
    >
      <Icon name="clock" size={13} />
    </button>

    <button
      type="button"
      class="icon-btn"
      class:ct-toggle-on={softWrap}
      aria-pressed={softWrap}
      aria-label={softWrap ? 'Disable soft wrap' : 'Enable soft wrap'}
      title={softWrap ? 'Disable soft wrap' : 'Enable soft wrap'}
      onclick={() => (softWrap = !softWrap)}
    >
      <Icon name="wrap" size={13} />
    </button>

    <button
      type="button"
      class="icon-btn"
      disabled={visibleLines.length === 0}
      aria-label="Copy visible logs"
      title="Copy visible logs"
      onclick={copyVisible}
    >
      <Icon name="copy" size={13} />
    </button>

    <button
      type="button"
      class="icon-btn"
      disabled={loading}
      aria-label="Refresh logs"
      title="Refresh logs"
      onclick={() => void loadLogs({ target: contextKey })}
    >
      <Icon name="refresh" size={13} />
    </button>
  </div>

  {#if staleError && lines.length > 0}
    <div class="ct-logs-stale">
      <LoadState
        variant="compact"
        what="container logs"
        error={staleError}
        onretry={() => void loadLogs({ target: contextKey })}
      />
    </div>
  {/if}

  <div class="ct-logs-body">
    <LoadState
      what="container logs"
      {loading}
      {error}
      empty={lines.length === 0}
      onretry={() => void loadLogs({ target: contextKey })}
    >
      {#snippet emptyView()}
        <EmptyState
          icon="terminal"
          title="No log output yet"
          body="This container hasn’t written any log lines for the selected tail window."
          actionLabel="Refresh logs"
          actionIcon="refresh"
          actionKind="secondary"
          onaction={() => void loadLogs({ target: contextKey })}
        />
      {/snippet}

      {#if visibleLines.length === 0}
        <EmptyState
          icon="search"
          title="No matching log lines"
          body="Adjust the search text or stream filter to see log output."
          actionLabel="Clear filters"
          actionKind="secondary"
          onaction={() => {
            findQuery = '';
            streamFilter = 'all';
          }}
        />
      {:else}
        <div class="ct-logs-scroller" class:wrap={softWrap} dir="ltr" bind:this={scrollerWrap}>
          <VirtualList
            items={visibleLines}
            estimateHeight={19}
            overscan={14}
            class="ct-logs-vlist"
            key={(line) => line.id}
            findText={(line) => (timestamps && line.timestamp ? `${line.timestamp} ${line.text}` : line.text)}
          >
            {#snippet row(line)}
              {#if line.gap}
                <div class="ct-log-gap" data-testid="ct-log-gap">
                  <Icon name="warning" size={12} />
                  <span>{line.text}</span>
                </div>
              {:else}
                <div class="ct-log-line" class:stderr={line.stream === 'stderr'}>
                  {#if timestamps && line.timestamp}
                    <span class="ct-log-ts">{line.timestamp}</span>
                  {/if}
                  <span class="ct-log-text">{line.text}</span>
                </div>
              {/if}
            {/snippet}
          </VirtualList>
        </div>
      {/if}
    </LoadState>
  </div>

  <div class="ct-logs-foot">
    <span>{plural(visibleLines.filter((l) => !l.gap).length, 'line')}</span>
    {#if visibleLines.length !== lines.length}
      <span>of {lines.filter((l) => !l.gap).length}</span>
    {/if}
    {#if gapCount > 0}
      <span class="ct-logs-trunc" data-testid="ct-logs-gap-badge">
        {gapCount === 1 ? 'Lines skipped during burst' : `${gapCount} bursts skipped lines`}
      </span>
    {:else if byteTrimmed}
      <span class="ct-logs-trunc">Retained logs trimmed to memory budget</span>
    {:else if truncated}
      <span class="ct-logs-trunc">Showing newest output within response limit</span>
    {/if}
    {#if !pinnedToBottom && visibleLines.length > 0}
      <button type="button" class="btn small ghost ct-logs-jump" onclick={jumpToBottom}>
        <Icon name="chevronDown" size={12} /> Jump to bottom
      </button>
    {/if}
  </div>
</div>

{#if stackOpen}<StackJournal {members} target={contextKey} onclose={() => stackOpen = false} />{/if}

<style>
  .ct-logs {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-block-size: 0;
  }
  .ct-logs-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding: 8px 12px;
    border-block-end: 1px solid var(--border);
    flex-shrink: 0;
  }
  .ct-logs-find {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: 1 1 160px;
    min-inline-size: 140px;
    block-size: 26px;
    padding-inline: 8px 4px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .ct-logs-find:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .ct-logs-find-input {
    flex: 1;
    min-inline-size: 0;
    border: 0;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-s);
    font-family: var(--font-mono);
    outline: none;
  }
  .ct-logs-find-input::placeholder {
    color: var(--text-dim);
    font-family: var(--font-ui);
  }
  .ct-stream-seg {
    flex-shrink: 0;
  }
  .ct-tail-select {
    block-size: 26px;
    font-size: var(--fs-s);
    inline-size: auto;
  }
  .ct-toggle-on {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .ct-logs-body {
    flex: 1;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .ct-logs-scroller {
    flex: 1;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    background: var(--term-bg);
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    line-height: 1.5;
  }
  .ct-logs-scroller :global(.ct-logs-vlist) {
    flex: 1;
    min-block-size: 0;
    padding: 10px 12px;
  }
  .ct-log-line {
    display: flex;
    gap: 10px;
    white-space: pre;
    color: var(--text);
  }
  .ct-logs-scroller.wrap .ct-log-line {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .ct-log-line.stderr .ct-log-text {
    color: var(--warning);
  }
  .ct-log-gap {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 8px;
    margin-block: 2px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font-family: var(--font-ui);
    font-size: var(--fs-xs);
  }
  .ct-log-ts {
    color: var(--text-dim);
    flex-shrink: 0;
    user-select: none;
  }
  .ct-log-text {
    min-inline-size: 0;
  }
  .ct-logs-foot {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 12px;
    border-block-start: 1px solid var(--border);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
    flex-shrink: 0;
  }
  .ct-logs-stale {
    padding: 6px 12px;
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    flex-shrink: 0;
  }
  .ct-logs-trunc {
    color: var(--warning);
  }
  .ct-logs-jump {
    margin-inline-start: auto;
  }
</style>
