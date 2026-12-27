<script lang="ts">
  import { keyAt, uniqueBy } from '../../lib/eachKeys';
  import { onDestroy, tick, untrack } from 'svelte';
  import { placeAnchored, type AnchorPlacement } from '../../lib/anchorPlace';
  import { createRafCoalescer } from '../../lib/rafCoalesce';
  import { awsApi } from '../../lib/api/aws';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { awsLoadText } from './loadText';
  import { awsErrorText } from './util';
  import type { AwsLogStream } from '../../lib/api/types';

  interface Props {
    accountId: string;
    group: string;
    region: string;
    value: string;
  }
  let { accountId, group, region, value = $bindable('') }: Props = $props();
  const pageActive = usePageActive();

  let streams = $state.raw<AwsLogStream[]>([]);
  let nextToken = $state<string | null>(null);
  let loading = $state(false);
  let error = $state('');
  let prefix = $state('');
  let open = $state(false);
  let seq = 0;
  let prefixTimer: ReturnType<typeof setTimeout> | null = null;
  let wrapEl = $state<HTMLDivElement | null>(null);
  let triggerEl = $state<HTMLButtonElement | null>(null);
  let popEl = $state<HTMLDivElement | null>(null);
  let popPos = $state.raw<AnchorPlacement>({ top: 8, left: 8, maxH: 340 });

  function updatePopPos(): void {
    if (!triggerEl || !popEl) return;
    const next = placeAnchored(triggerEl, popEl, { prefer: 'below', align: 'start', gap: 4 });
    if (next.top !== popPos.top || next.left !== popPos.left || next.maxH !== popPos.maxH) {
      popPos = next;
    }
  }

  $effect(() => {
    if (!open) return;
    void streams.length;
    void loading;
    void error;
    const schedule = createRafCoalescer(updatePopPos);
    void tick().then(updatePopPos);
    window.addEventListener('resize', schedule);
    window.addEventListener('scroll', schedule, { capture: true, passive: true });
    return () => {
      schedule.cancel();
      window.removeEventListener('resize', schedule);
      window.removeEventListener('scroll', schedule, { capture: true });
    };
  });

  async function loadStreams(more = false): Promise<void> {
    if (!group) return;
    const req = ++seq;
    const targetGroup = group;
    const targetRegion = region;
    const q = prefix.trim();
    loading = true;
    try {
      const r = await awsApi.logStreams(accountId, targetGroup, q, more ? nextToken : null, targetRegion);
      if (req !== seq || group !== targetGroup || region !== targetRegion) return;
      streams = more ? uniqueBy([...streams, ...r.streams], (s) => s.name) : r.streams;
      nextToken = r.next_token ?? null;
      error = '';
    } catch (e) {
      if (req !== seq || group !== targetGroup || region !== targetRegion) return;
      error = awsLoadText(e);
    } finally {
      if (req === seq) loading = false;
    }
  }

  $effect(() => {
    void group;
    void region;
    untrack(() => {
      seq++;
      value = '';
      prefix = '';
      streams = [];
      nextToken = null;
      error = '';
      open = false;
      if (prefixTimer) {
        clearTimeout(prefixTimer);
        prefixTimer = null;
      }
      if (group) void loadStreams(false);
    });
  });

  function onPrefixInput(e: Event): void {
    prefix = (e.currentTarget as HTMLInputElement).value;
    if (prefixTimer) clearTimeout(prefixTimer);
    // The old prefix's in-flight page and cursor expire on input, before
    // the debounce elapses. A failed first page must not revive either.
    seq++;
    streams = [];
    nextToken = null;
    loading = true;
    error = '';
    prefixTimer = setTimeout(() => {
      prefixTimer = null;
      void loadStreams(false);
    }, 300);
  }

  function pick(name: string): void {
    value = name;
    open = false;
  }

  function onWindowPointerDown(e: MouseEvent): void {
    if (pageActive() && open && wrapEl && !wrapEl.contains(e.target as Node)) open = false;
  }

  function onKeydown(e: KeyboardEvent): void {
    if (pageActive() && e.key === 'Escape' && open) {
      e.stopPropagation();
      open = false;
    }
  }

  onDestroy(() => {
    seq++;
    if (prefixTimer) clearTimeout(prefixTimer);
  });
</script>

<svelte:window onmousedown={onWindowPointerDown} onkeydown={onKeydown} />

<div class="sp" bind:this={wrapEl}>
  <span class="lbl">Stream</span>
  <button
    bind:this={triggerEl}
    type="button"
    class="btn small sp-trigger"
    aria-haspopup="listbox"
    aria-expanded={open}
    aria-label="Log stream"
    title={value || 'All streams'}
    onclick={() => (open = !open)}
  >
    <span class="sp-val mono">{value || 'All streams'}</span>
    {#if error}
      <Icon name="warning" size={12} />
    {/if}
    <Icon name="chevronDown" size={12} />
  </button>

  {#if open}
    <div
      bind:this={popEl}
      class="sp-pop"
      role="dialog"
      aria-label="Choose log stream"
      style:top="{popPos.top}px"
      style:left="{popPos.left}px"
      style:max-block-size="{Math.min(340, popPos.maxH)}px"
    >
      <div class="sp-search">
        <Icon name="search" size={12} />
        <input
          dir="ltr"
          type="search"
          value={prefix}
          oninput={onPrefixInput}
          placeholder="Filter stream prefix…"
          aria-label="Filter log stream prefix"
        />
      </div>

      {#if error}
        <div class="sp-err">
          <LoadState variant="compact" what="log streams" error={awsErrorText(error)} empty={false} onretry={() => void loadStreams(!!nextToken)} />
        </div>
      {/if}

      <div class="sp-list" role="listbox" aria-label="Log streams">
        <button
          type="button"
          class="sp-opt"
          class:sel={value === ''}
          role="option"
          aria-selected={value === ''}
          onclick={() => pick('')}
        >All streams</button>
        {#each streams as s, si (keyAt(s.name, si))}
          <button
            type="button"
            class="sp-opt mono"
            class:sel={value === s.name}
            role="option"
            aria-selected={value === s.name}
            title={s.name}
            onclick={() => pick(s.name)}
          >{s.name}</button>
        {/each}
        {#if !loading && !error && streams.length === 0}
          <div class="sp-empty">{prefix.trim() ? `No streams start with “${prefix.trim()}”.` : 'No streams found.'}</div>
        {/if}
      </div>

      {#if !error && (nextToken || loading)}
        <div class="sp-foot">
          {#if nextToken}
            <button type="button" class="btn small" disabled={loading} onclick={() => void loadStreams(true)}>
              {loading ? 'Loading more streams…' : 'Load more streams'}
            </button>
          {:else if loading}
            <Skeleton rows={2} label="log streams" />
          {/if}
        </div>
      {/if}
    </div>
  {/if}
</div>

<style>
  .sp { position: relative; display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-s); }
  .lbl { color: var(--text-dim); }
  .sp-trigger { max-inline-size: 220px; display: inline-flex; align-items: center; gap: 6px; }
  .sp-val { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sp-pop {
    position: fixed;
    inline-size: min(320px, calc(100vw - 16px));
    max-block-size: min(340px, calc(100vh - 16px));
    display: flex;
    flex-direction: column;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    box-shadow: var(--shadow-card);
    z-index: var(--z-popover);
    overflow: hidden;
  }
  .sp-search {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-block: 6px;
    padding-inline: 8px;
    border-block-end: 1px solid var(--border);
    color: var(--text-dim);
  }
  .sp-search input {
    flex: 1;
    min-inline-size: 0;
    border: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
  }
  .sp-err {
    padding-block: 6px;
    padding-inline: 8px;
    border-block-end: 1px solid var(--border);
  }
  .sp-list {
    flex: 1;
    min-block-size: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    padding: 4px;
  }
  .sp-opt {
    border: 0;
    background: transparent;
    color: var(--text);
    text-align: start;
    padding-block: 6px;
    padding-inline: 8px;
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
    cursor: pointer;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sp-opt:hover { background: var(--hover); }
  .sp-opt.sel { background: var(--accent-soft); color: var(--accent-text); font-weight: 600; }
  .sp-empty { padding: 8px; color: var(--text-dim); font-size: var(--fs-s); }
  .sp-foot {
    padding: 6px 8px;
    border-block-start: 1px solid var(--border);
    display: flex;
    justify-content: center;
    font-size: var(--fs-xs);
  }
</style>
