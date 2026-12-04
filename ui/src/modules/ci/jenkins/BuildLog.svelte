<script lang="ts">
  // The build's log pane (design §3, §6): the whole console streamed by the
  // build's one poller (buildFeed), or one stage's log; virtualized
  // (VirtualList), at most the visible window + 2,000 lines kept, following
  // the end while the reader is at the bottom.
  import { untrack } from 'svelte';
  import VirtualList from '../../../lib/components/VirtualList.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { isAbortError } from '../../../lib/api/client';
  import { loadErrorText } from '../../../lib/loadError';
  import { openExternal } from '../../../lib/external';
  import type { JenkinsStage } from '../../../lib/api/types';
  import { acquireFeed, releaseFeed, type BuildFeed } from './buildFeed.svelte';
  import { jenkinsExtApi } from './jenkinsExtApi';
  import { appendLog, emptyLog, logRows, stageStatus, stripAnsi, type LogBuf } from './jenkinsModel';

  interface Props {
    controller: string;
    job: string;
    number: number;
    /** The stage whose log is shown ("this stage"); null = the whole log. */
    stage: JenkinsStage | null;
    /** Bumped while the build runs, so a running stage's log is re-read. */
    refresh: number;
    /** The build's console in Jenkins (for lines not kept here). */
    consoleUrl: string;
  }
  let { controller, job, number, stage, refresh, consoleUrl }: Props = $props();

  const LINE_H = 18;

  let feed = $state<BuildFeed | null>(null);
  $effect(() => {
    if (stage) return;
    const f = acquireFeed(controller, job, number);
    feed = f;
    return () => {
      releaseFeed(f);
      feed = null;
    };
  });

  let stageBuf: LogBuf = emptyLog();
  let stageVersion = $state(0);
  let stageOffset = 0;
  let stageTruncated = $state(false);
  let stageLoading = $state(false);
  let stageError = $state('');
  let stageAbort: AbortController | null = null;
  let seq = 0;

  function resetStageBuf(): void {
    stageBuf = emptyLog();
    stageOffset = 0;
    stageTruncated = false;
    stageError = '';
    stageVersion++;
  }

  async function loadStage(s: JenkinsStage, reset = false): Promise<void> {
    stageAbort?.abort();
    const ac = new AbortController();
    stageAbort = ac;
    const my = ++seq;
    const startOffset = reset ? 0 : stageOffset;
    stageLoading = stageBuf.lines.length === 0 && !stageBuf.partial;
    try {
      const r = await jenkinsExtApi.stageLog(controller, job, number, s.id, startOffset > 0 ? startOffset : undefined, ac.signal);
      if (my !== seq || ac.signal.aborted) return;
      if (r.incremental && startOffset > 0) {
        if (r.dropped_lines > 0) stageBuf.dropped += r.dropped_lines;
        if (r.omitted_bytes && r.omitted_bytes > 0) stageBuf.omittedBytes += r.omitted_bytes;
        if (r.text.length > 0) appendLog(stageBuf, stripAnsi(r.text));
      } else {
        stageBuf = emptyLog();
        if (r.dropped_lines > 0) stageBuf.dropped = r.dropped_lines;
        if (r.omitted_bytes && r.omitted_bytes > 0) stageBuf.omittedBytes = r.omitted_bytes;
        if (r.text.length > 0) appendLog(stageBuf, stripAnsi(r.text));
      }
      if (r.next_offset !== undefined) stageOffset = r.next_offset;
      if (r.truncated) stageTruncated = true;
      stageError = '';
      stageVersion++;
    } catch (e) {
      if (my === seq && !ac.signal.aborted && !isAbortError(e)) stageError = loadErrorText(e);
    } finally {
      if (my === seq) stageLoading = false;
    }
  }
  $effect(() => () => {
    stageAbort?.abort();
    stageAbort = null;
  });
  // (Re)read the stage's log when the stage changes, and on each tick of the
  // build while that stage still runs; untracked: loadStage reads and writes
  // stageBuf.
  // (and once more on the tick it ends, for its last lines)
  let shownStage = '';
  let wasLive = false;
  $effect(() => {
    void refresh;
    const s = stage;
    untrack(() => {
      const changed = s?.id !== shownStage;
      const live = !!s && !!stageStatus(s.status).live;
      if (changed) {
        stageAbort?.abort();
        resetStageBuf();
      }
      shownStage = s?.id ?? '';
      if (s && (changed || live || wasLive)) void loadStage(s, changed);
      wasLive = live;
    });
  });

  const rows = $derived(stage ? (void stageVersion, logRows(stageBuf)) : feed ? (void feed.version, logRows(feed.buf)) : []);
  let search = $state('');
  const searchLower = $derived(search.trim().toLowerCase());
  const shownRows = $derived(searchLower ? rows.filter((l) => l.toLowerCase().includes(searchLower)) : rows);
  const dropped = $derived(stage ? (void stageVersion, stageBuf.dropped) : (feed ? (void feed.version, feed.buf.dropped) : 0));
  const omittedBytes = $derived(stage ? (void stageVersion, stageBuf.omittedBytes) : (feed ? (void feed.version, feed.buf.omittedBytes) : 0));
  const headCut = $derived(stage ? stageTruncated : !!feed?.truncated);
  const loading = $derived(stage ? stageLoading : !feed?.loaded);
  const error = $derived(stage ? stageError : (feed?.error ?? ''));
  const listVersion = $derived(stage ? stageVersion : (feed?.version ?? 0));

  // Follow the end while the reader is at the bottom.
  let follow = $state(true);
  let scrollVersion = $state(0);
  $effect(() => {
    void shownRows.length;
    void listVersion;
    if (follow) untrack(() => scrollVersion++);
  });
  function jumpToBottom(): void {
    follow = true;
    scrollVersion++;
  }
  function onscroll(e: Event): void {
    const el = e.target as HTMLElement;
    follow = el.scrollTop + el.clientHeight >= el.scrollHeight - LINE_H * 2;
    edges(el);
  }

  // Lines wider than the pane scroll sideways; the edge they continue past
  // fades (the stage graph's and the Tabs strip's affordance), so a phone
  // shows there is more to the right.
  let scroller = $state<HTMLElement | null>(null);
  let fadeStart = $state(false);
  let fadeEnd = $state(false);
  function edges(el: Element): void {
    const x = Math.abs(el.scrollLeft);
    fadeStart = x > 1;
    fadeEnd = x + el.clientWidth < el.scrollWidth - 1;
  }
  $effect(() => {
    void shownRows.length;
    void listVersion;
    const el = scroller?.querySelector('.vlist');
    if (el) untrack(() => edges(el));
  });
</script>

<div class="log" data-testid="jk-log">
  {#if rows.length > 0}
    <div class="log-tools">
      <div class="log-search">
        <Icon name="search" size={12} />
        <input dir="auto" class="log-search-in" placeholder="Filter log…" bind:value={search} aria-label="Filter log lines" />
        {#if searchLower}<span class="log-count mono">{shownRows.length}/{rows.length}</span>{/if}
        {#if search}<button type="button" class="icon-btn" onclick={() => (search = '')} aria-label="Clear log filter" title="Clear filter"><Icon name="x" size={12} /></button>{/if}
      </div>
      <span class="log-grow"></span>
      {#if !follow && shownRows.length > 0}
        <button type="button" class="btn small" onclick={jumpToBottom}>Jump to bottom</button>
      {/if}
      <button type="button" class="icon-btn" onclick={() => void copyWithToast(shownRows.join('\n'), 'build log')} aria-label="Copy build log" title="Copy log" disabled={!shownRows.length}><Icon name="copy" size={13} /></button>
    </div>
  {/if}
  {#if dropped > 0 || headCut || omittedBytes > 0}
    <p class="kept" data-testid="jk-log-kept">
      {#if dropped > 0}
        {dropped.toLocaleString()} earlier lines are not kept here.
      {:else if headCut}
        Earlier lines are not kept here.
      {/if}
      {#if omittedBytes > 0}
        Some oversized lines were truncated ({omittedBytes.toLocaleString()} bytes omitted).
      {/if}
      <button type="button" class="btn link small" onclick={() => void openExternal(consoleUrl)}>Open the full log in Jenkins</button>
    </p>
  {/if}
  {#if error && rows.length > 0}
    <div class="stale-err" data-testid="jk-log-stale">
      <LoadState what="the log" {error} onretry={() => (stage ? void loadStage(stage) : feed?.retry())} variant="compact" empty={false} />
    </div>
  {/if}
  {#if error && rows.length === 0}
    <LoadState what="the log" {error} onretry={() => (stage ? void loadStage(stage) : feed?.retry())} variant="compact" empty />
  {:else if loading}
    <LoadState what="the log" loading variant="compact" empty rows={6} />
  {:else if rows.length === 0}
    <p class="none">{stage ? 'This stage wrote nothing to the log.' : 'Nothing in the log yet.'}</p>
  {:else if shownRows.length === 0}
    <p class="none">No log lines match “{search.trim()}”. <button type="button" class="btn link small" onclick={() => (search = '')}>Clear</button></p>
  {:else}
    <div class="scroller" class:fade-start={fadeStart} class:fade-end={fadeEnd} bind:this={scroller} onscrollcapture={onscroll}>
      <VirtualList
        items={shownRows}
        estimateHeight={LINE_H}
        class="lines"
        version={listVersion}
        scrollIndex={shownRows.length - 1}
        {scrollVersion}
        findText={(l) => l}
      >
        {#snippet row(line, i)}<div class="line" data-line={i}>{line || ' '}</div>{/snippet}
      </VirtualList>
    </div>
  {/if}
</div>

<style>
  .log {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
    background: var(--bg);
  }
  .scroller {
    display: flex;
    flex: 1;
    min-height: 0;
  }
  .scroller :global(.lines) {
    flex: 1;
    min-height: 0;
    padding-block: 4px;
  }
  .scroller.fade-end :global(.lines) {
    -webkit-mask-image: linear-gradient(to right, var(--text) calc(100% - 28px), transparent);
    mask-image: linear-gradient(to right, var(--text) calc(100% - 28px), transparent);
  }
  .scroller.fade-start :global(.lines) {
    -webkit-mask-image: linear-gradient(to left, var(--text) calc(100% - 28px), transparent);
    mask-image: linear-gradient(to left, var(--text) calc(100% - 28px), transparent);
  }
  .scroller.fade-start.fade-end :global(.lines) {
    -webkit-mask-image: linear-gradient(to right, transparent, var(--text) 28px, var(--text) calc(100% - 28px), transparent);
    mask-image: linear-gradient(to right, transparent, var(--text) 28px, var(--text) calc(100% - 28px), transparent);
  }
  .line {
    height: 18px;
    padding-inline: 16px;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    line-height: 18px;
    white-space: pre;
    color: var(--text);
  }
  .kept,
  .none {
    margin: 0;
    padding: 6px 16px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .kept {
    border-bottom: 1px solid var(--separator);
  }
  .log-tools {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 16px;
    border-bottom: 1px solid var(--separator);
  }
  .log-search {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 24px;
    padding: 0 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .log-search:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .log-search-in {
    border: 0;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-s);
    width: 150px;
    outline: none;
  }
  .log-count {
    font-size: var(--fs-xs);
  }
  .log-grow {
    flex: 1;
  }
  .stale-err {
    padding: 4px 16px;
    border-bottom: 1px solid var(--separator);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
