<script lang="ts">
  // The build's log pane (design §3, §6): the whole console streamed by the
  // build's one poller (buildFeed), or one stage's log; virtualized
  // (VirtualList), at most the visible window + 2,000 lines kept, following
  // the end while the reader is at the bottom.
  import { untrack } from 'svelte';
  import VirtualList from '../../lib/components/VirtualList.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { jenkinsApi } from '../../lib/api/jenkins';
  import { loadErrorText } from '../../lib/loadError';
  import { openExternal } from '../../lib/external';
  import type { JenkinsStage } from '../../lib/api/types';
  import { acquireFeed, releaseFeed, type BuildFeed } from './buildFeed.svelte';
  import { logRows } from './jenkinsModel';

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
  // eslint-disable-next-line no-control-regex
  const ANSI = /\u001b\[[0-9;]*[A-Za-z]/g;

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

  let stageText = $state<string[]>([]);
  let stageDropped = $state(0);
  let stageLoading = $state(false);
  let stageError = $state('');
  let seq = 0;
  async function loadStage(s: JenkinsStage): Promise<void> {
    const my = ++seq;
    stageLoading = stageText.length === 0;
    try {
      const r = await jenkinsApi.stageLog(controller, job, number, s.id);
      if (my !== seq) return;
      stageText = r.text.replace(/\n$/, '').split('\n');
      stageDropped = r.dropped_lines;
      stageError = '';
    } catch (e) {
      if (my === seq) stageError = loadErrorText(e);
    } finally {
      if (my === seq) stageLoading = false;
    }
  }
  // (Re)read the stage's log when the stage changes or the build ticks;
  // untracked: loadStage reads and writes stageText.
  let shownStage = '';
  $effect(() => {
    void refresh;
    const s = stage;
    untrack(() => {
      if (s?.id !== shownStage) stageText = [];
      shownStage = s?.id ?? '';
      if (s) void loadStage(s);
    });
  });

  const rows = $derived(stage ? stageText : feed ? (void feed.version, logRows(feed.buf)) : []);
  const dropped = $derived(stage ? stageDropped : (feed ? (void feed.version, feed.buf.dropped) : 0));
  const headCut = $derived(!stage && !!feed?.truncated);
  const loading = $derived(stage ? stageLoading : !feed?.loaded);
  const error = $derived(stage ? stageError : (feed?.error ?? ''));

  // Follow the end while the reader is at the bottom.
  let follow = $state(true);
  let scrollVersion = $state(0);
  $effect(() => {
    void rows.length;
    void feed?.version;
    if (follow) untrack(() => scrollVersion++);
  });
  function onscroll(e: Event): void {
    const el = e.target as HTMLElement;
    follow = el.scrollTop + el.clientHeight >= el.scrollHeight - LINE_H * 2;
  }
</script>

<div class="log" data-testid="jk-log">
  {#if dropped > 0 || headCut}
    <p class="kept" data-testid="jk-log-kept">
      {headCut ? 'Earlier lines are not kept here.' : `${dropped.toLocaleString()} earlier lines are not kept here.`}
      <button type="button" class="btn link small" onclick={() => void openExternal(consoleUrl)}>Open the full log in Jenkins</button>
    </p>
  {/if}
  {#if error && rows.length === 0}
    <LoadState what="the log" {error} onretry={() => (stage ? void loadStage(stage) : feed?.retry())} variant="compact" empty />
  {:else if loading}
    <LoadState what="the log" loading variant="compact" empty rows={6} />
  {:else if rows.length === 0}
    <p class="none">{stage ? 'This stage wrote nothing to the log.' : 'Nothing in the log yet.'}</p>
  {:else}
    <div class="scroller" onscrollcapture={onscroll}>
      <VirtualList
        items={rows}
        estimateHeight={LINE_H}
        class="lines"
        version={feed?.version ?? 0}
        scrollIndex={rows.length - 1}
        {scrollVersion}
        findText={(l) => l}
      >
        {#snippet row(line, i)}<div class="line" data-line={i}>{line.replace(ANSI, '') || ' '}</div>{/snippet}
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
</style>
