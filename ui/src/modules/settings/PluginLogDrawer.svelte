<script lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  const PLOG_TIME_FMT = getDateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit', second: '2-digit' });
  const fmtSnapTime = (ms: number | string): string => { const d = new Date(ms); return Number.isNaN(d.getTime()) ? '' : PLOG_TIME_FMT.format(d); };
  // Collapsible live log tail drawer for a managed runtime plugin helper (E-20).
  // Reads GET /api/v1/plugins/{slug}/logs?limit=200 (root only).
  import { onDestroy } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { api } from '../../lib/api/client';
  import { copyWithToast } from '../../lib/clipboard';
  import { loadErrorText } from '../../lib/loadError';
  import { type Poller } from '../../lib/poll';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  const pageActive = usePageActive();

  export interface PluginLogLine {
    ts: string;
    stream: 'stdout' | 'stderr';
    line: string;
  }
  interface PluginLogsResp {
    slug: string;
    running: boolean;
    pid: number | null;
    lines: PluginLogLine[];
  }

  interface Props {
    slug: string;
    name: string;
  }
  let { slug, name }: Props = $props();

  let open = $state(false);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let lines = $state.raw<PluginLogLine[]>([]);
  let streamFilter = $state<'all' | 'stderr' | 'stdout'>('all');
  let liveTail = $state(false);
  let lastReadAt = $state<number | null>(null);
  let poller: Poller | null = null;
  let seq = 0;

  async function fetchLogs(signal?: AbortSignal): Promise<boolean> {
    const mySeq = ++seq;
    const s = slug;
    loading = true;
    error = null;
    try {
      const resp = await api.get<PluginLogsResp>(`/plugins/${encodeURIComponent(s)}/logs?limit=200`, signal);
      if (mySeq !== seq || s !== slug || signal?.aborted) return false;
      lines = resp.lines ?? [];
      lastReadAt = Date.now();
      return true;
    } catch (e) {
      if (mySeq !== seq || s !== slug || signal?.aborted) return false;
      error = loadErrorText(e);
      return false;
    } finally {
      if (mySeq === seq && s === slug) loading = false;
    }
  }

  $effect(() => {
    if (!open || !liveTail) {
      poller?.stop();
      poller = null;
      return;
    }
    const p = pagePollWhileVisible((signal) => fetchLogs(signal), { ms: 4000, immediate: false }, pageActive);
    poller = p;
    return () => {
      p.stop();
      if (poller === p) poller = null;
    };
  });
  onDestroy(() => poller?.stop());

  function toggle(): void {
    open = !open;
    if (open) void fetchLogs();
  }

  const shown = $derived(
    streamFilter === 'all' ? lines : lines.filter((l) => l.stream === streamFilter),
  );
  function copyLogs(): void {
    const text = shown.map((l) => `[${l.ts}] [${l.stream}] ${l.line}`).join('\n');
    void copyWithToast(text, `${name} logs`);
  }
</script>

<div class="plog-wrap" data-testid="plugin-log-drawer">
  <button type="button" class="plog-toggle" aria-expanded={open} onclick={toggle}>
    <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
    <span>Helper logs</span>
  </button>
  {#if open}
    <div class="plog-box">
      <div class="plog-bar">
        <div class="segmented" role="group" aria-label="Log stream filter">
          <button type="button" class:active={streamFilter === 'all'} aria-pressed={streamFilter === 'all'} onclick={() => (streamFilter = 'all')}>All</button>
          <button type="button" class:active={streamFilter === 'stderr'} aria-pressed={streamFilter === 'stderr'} onclick={() => (streamFilter = 'stderr')}>stderr</button>
          <button type="button" class:active={streamFilter === 'stdout'} aria-pressed={streamFilter === 'stdout'} onclick={() => (streamFilter = 'stdout')}>stdout</button>
        </div>
        <span class="grow"></span>
        {#if lastReadAt}
          <span class="plog-snap">{liveTail ? 'Live' : `Snapshot ${fmtSnapTime(lastReadAt)}`}</span>
        {/if}
        <label class="checkbox-row plog-live">
          <input type="checkbox" bind:checked={liveTail} />
          Live
        </label>
        <button type="button" class="btn small ghost" disabled={shown.length === 0} onclick={copyLogs}>
          <Icon name="copy" size={12} /> Copy
        </button>
        <button type="button" class="btn small" disabled={loading} onclick={() => void fetchLogs()}>
          <Icon name="refresh" size={12} /> {loading ? 'Refreshing…' : 'Refresh'}
        </button>
      </div>
      <LoadState what="helper logs" variant="compact" {loading} {error} empty={shown.length === 0} rows={3} onretry={() => void fetchLogs()}>
        {#snippet emptyView()}
          <p class="plog-empty">No {streamFilter === 'all' ? '' : `${streamFilter} `}log lines captured yet.</p>
        {/snippet}
        <pre class="plog-pre" dir="ltr">{#each shown as entry, i (`${entry.ts}:${i}`)}<span class="plog-line" class:stderr={entry.stream === 'stderr'}><span class="plog-ts">{entry.ts.slice(11, 19)}</span> <span class="plog-st">[{entry.stream}]</span> {entry.line}
</span>{/each}</pre>
      </LoadState>
    </div>
  {/if}
</div>

<style>
  .plog-wrap { flex-basis: 100%; min-width: 0; }
  .plog-toggle {
    display: inline-flex; align-items: center; gap: 4px; padding: 4px 0;
    border: 0; background: transparent; color: var(--text-dim); font: inherit; font-size: var(--fs-s); cursor: pointer;
  }
  .plog-toggle:hover { color: var(--text); }
  .plog-box {
    margin-block-start: 6px; border: 1px solid var(--border); border-radius: var(--radius-s);
    background: var(--bg); padding: 8px; display: flex; flex-direction: column; gap: 8px;
  }
  .plog-bar { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .grow { flex: 1; }
  .plog-snap, .plog-live { font-size: var(--fs-xs); color: var(--text-dim); }
  .plog-empty { margin: 4px 0; font-size: var(--fs-xs); color: var(--text-dim); }
  .plog-pre {
    margin: 0; max-height: 240px; overflow: auto; font-family: var(--font-mono); font-size: var(--fs-xs);
    line-height: 1.45; white-space: pre-wrap; word-break: break-word; color: var(--text);
  }
  .plog-line.stderr { color: var(--danger); }
  .plog-ts, .plog-st { color: var(--text-dim); }
</style>
