<script lang="ts">
  // ZIPs restored on startup (or opened through a search result) reach the
  // editor without a tree click. Never hand their binary bytes to CodeMirror.
  import { api } from '../../../lib/api/client';
  import type { ScratchMockup } from '../../../lib/api/types';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { router } from '../../../lib/router.svelte';
  import { base, html, readMember } from '../../../lib/scratches/mockupFiles';
  import { reviewRoute } from './openMockup';
  import MockupFrame from './MockupFrame.svelte';
  import type { Destination } from './mockupPaths';

  let { path }: { path: string } = $props();
  let item = $state.raw<ScratchMockup | null>(null);
  let address = $state<Destination>({ entry: '', fragment: '' });
  const entry = $derived(address.entry);
  let source = $state('');
  let error = $state('');
  let attempt = $state(0);
  let note = $state('');
  $effect(() => {
    void attempt;
    const file = path;
    const c = new AbortController();
    item = null;
    error = note = '';
    void api.get<ScratchMockup>(base + '/manifest?' + new URLSearchParams({ path: file }), c.signal)
      .then(m => {
        if (c.signal.aborted) return;
        item = m;
        address = { entry: m.entry, fragment: '' };
      }).catch(e => { if (!c.signal.aborted) error = loadErrorText(e); });
    return () => c.abort();
  });
  $effect(() => {
    if (!item) return;
    const c = new AbortController();
    source = '';
    void readMember(path, entry, c.signal).then(r => r.text()).then(text => {
      if (!c.signal.aborted) source = text;
    }).catch(e => { if (!c.signal.aborted) error = loadErrorText(e); });
    return () => c.abort();
  });
  function go(to: Destination) {
    if (html(to.entry)) address = to;
    else router.go(reviewRoute(path, to.entry, to.fragment));
  }
</script>

<div class="archive-preview" data-testid="mockup-tab">
  {#if error}
    <EmptyState tone="error" title="Couldn’t preview this ZIP" body={error} actionLabel="Retry" onaction={() => attempt++} />
  {:else if item}
    <div class="bar">
      <select class="input" aria-label="Page inside ZIP" value={entry} onchange={e => go({ entry: e.currentTarget.value, fragment: '' })}>
        {#each item.pages as page (page)}<option value={page}>{page}</option>{/each}
      </select>
      <button type="button" class="btn small" onclick={() => router.go(reviewRoute(path, entry, address.fragment))}>
        <Icon name="maximize" size={13} /> Full preview
      </button>
    </div>
    {#if note}<p>{note}</p>{/if}
    <div class="preview-body">
      {#if source}
        <MockupFrame {item} {entry} {source} fragment={address.fragment} scripts={false} placing={false} locate={null}
          onlink={go} onpin={() => {}} onescape={() => {}}
          onready={interactive => note = interactive ? 'Scripts are off. Open Full preview for interactive controls.' : ''}
          onblocked={() => note = 'This link is outside the ZIP or the file is missing.'}
          onerror={msg => error = msg} />
      {/if}
    </div>
  {:else}
    <Skeleton label="ZIP preview" />
  {/if}
</div>

<style>
  .archive-preview { display: flex; flex-direction: column; flex: 1; block-size: 100%; min-inline-size: 0; min-block-size: 0; }
  .bar { display: flex; align-items: center; gap: var(--sp-4); padding: var(--sp-3); border-block-end: 1px solid var(--border); }
  select { flex: 1; min-inline-size: 0; }
  .preview-body { min-block-size: 0; flex: 1; position: relative; }
  p { margin: var(--sp-3); font-size: var(--fs-s); color: var(--text-dim); }
</style>
