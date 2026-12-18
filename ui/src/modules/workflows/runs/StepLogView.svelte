<script lang="ts">
  // Step log viewer with a compact toolbar: bounded count summary, live line
  // filter, line-wrap toggle, auto-tail Follow (live steps), and one Copy.
  import Icon from '../../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../../lib/clipboard';

  interface Props {
    logs: readonly string[];
    live?: boolean;
  }
  let { logs, live = false }: Props = $props();

  const WINDOW = 500;
  let query = $state('');
  let activeQuery = $state('');
  let wrap = $state(true);
  let follow = $state(true);
  let preEl = $state<HTMLElement | null>(null);

  $effect(() => {
    const q = query;
    if (!q.trim()) {
      activeQuery = '';
      return;
    }
    const t = setTimeout(() => { activeQuery = q; }, 120);
    return () => clearTimeout(t);
  });

  let cachedLogsRef: readonly string[] | null = null;
  let cachedLower: string[] = [];
  function lowerLines(arr: readonly string[]): string[] {
    if (cachedLogsRef === arr && cachedLower.length === arr.length) return cachedLower;
    cachedLogsRef = arr;
    cachedLower = arr.map((line) => line.toLowerCase());
    return cachedLower;
  }

  const recent = $derived(logs.length > WINDOW ? logs.slice(-WINDOW) : logs);
  // Filter across the FULL log when searching so earlier errors aren't hidden by
  // the tail window; cap displayed matches to WINDOW to keep the <pre> bounded.
  const matchInfo = $derived.by(() => {
    const q = activeQuery.trim().toLowerCase();
    if (!q) return { lines: recent, totalMatches: recent.length, active: false };
    const lower = lowerLines(logs);
    const matched: string[] = [];
    for (let i = 0; i < logs.length; i++) {
      if (lower[i].includes(q)) matched.push(logs[i]);
    }
    return {
      lines: matched.length > WINDOW ? matched.slice(-WINDOW) : matched,
      totalMatches: matched.length,
      active: true,
    };
  });
  const filtered = $derived(matchInfo.lines);
  const text = $derived(filtered.join('\n'));
  const summary = $derived.by(() => {
    if (matchInfo.active) {
      if (matchInfo.totalMatches > WINDOW) {
        return `Showing last ${WINDOW} of ${matchInfo.totalMatches} matches (${logs.length} lines)`;
      }
      return `${matchInfo.totalMatches} matching of ${logs.length}`;
    }
    if (logs.length > WINDOW) return `Showing last ${WINDOW} of ${logs.length}`;
    return `${logs.length} ${logs.length === 1 ? 'line' : 'lines'}`;
  });

  $effect(() => {
    void text;
    if (!follow || !preEl) return;
    preEl.scrollTop = preEl.scrollHeight;
  });

  /** The whole log, or every matching line while filtering (not just the shown window). */
  function copyLog(): void {
    const q = query.trim().toLowerCase();
    if (!q) {
      void copyWithToast(logs.join('\n'), 'Step log');
      return;
    }
    const lower = lowerLines(logs);
    const lines: string[] = [];
    for (let i = 0; i < logs.length; i++) {
      if (lower[i].includes(q)) lines.push(logs[i]);
    }
    void copyWithToast(lines.join('\n'), 'Matching log lines');
  }

  function onScroll(): void {
    if (!preEl || !live) return;
    const atBottom = preEl.scrollHeight - preEl.scrollTop - preEl.clientHeight < 28;
    if (!atBottom && follow) follow = false;
  }
</script>

{#if logs.length}
  <div class="log-wrap">
    <div class="log-bar">
      <span class="log-count">{summary}</span>
      <input
        type="search"
        dir="ltr"
        class="log-filter"
        placeholder="Filter log…"
        aria-label="Filter log lines"
        bind:value={query}
        onkeydown={(e) => { if (e.key === 'Escape' && query) { e.stopPropagation(); query = ''; } }}
      />
      <button type="button" class="btn small" aria-pressed={wrap} onclick={() => (wrap = !wrap)}>Wrap</button>
      {#if live}<button type="button" class="btn small" aria-pressed={follow} onclick={() => (follow = !follow)}>Follow</button>{/if}
      <button type="button" class="btn small" disabled={filtered.length === 0} title={matchInfo.active ? 'Copy every matching line' : 'Copy the whole log'} onclick={copyLog}>
        <Icon name="copy" size={12} />Copy
      </button>
    </div>
    {#if filtered.length}
      <pre class="log-pre" class:nowrap={!wrap} bind:this={preEl} onscroll={onScroll}>{text}</pre>
    {:else}
      <p class="none">No log lines match “{activeQuery}”.</p>
    {/if}
  </div>
{:else}
  <p class="none">No log lines.</p>
{/if}

<style>
  .log-wrap {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .log-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
  }
  .log-count {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
    margin-inline-end: auto;
  }
  .log-filter {
    inline-size: 160px;
    max-inline-size: 100%;
    padding: 4px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
  }
  .log-filter:focus {
    outline: none;
    border-color: var(--accent-text);
  }
  .log-pre {
    margin: 0;
    padding: var(--sp-5);
    max-block-size: 520px;
    overflow: auto;
    border-radius: var(--radius-m);
    background: var(--surface-2);
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .log-pre.nowrap {
    white-space: pre;
    overflow-wrap: normal;
  }
  .none {
    margin: 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
  }
</style>
