<script lang="ts">
  // Compare two refs (G-162) in History's Detail pane: the files `rev` changed
  // since it forked from `base` (`base...rev`) are listed first; each file's
  // hunks load only when it is opened (the shared DiffViewer + file loader).
  import type { DiffResp } from '../../../lib/api/types';
  import { api } from '../../../lib/api/client';
  import { loadErrorText } from '../../../lib/loadError';
  import { repoDiffFileLoader } from '../../../lib/diff/diff-load';
  import { gitBridge } from '../../../lib/diff/gitBridge.svelte';
  import DiffViewer from '../../../lib/diff/DiffViewer.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';

  let { repoId, base, rev }: { repoId: string; base: string; rev: string } = $props();

  const target = $derived(`range:${base}...${rev}`);
  let diff = $state.raw<DiffResp | null>(null);
  let error = $state<string | null>(null);
  let retry = $state(0);
  $effect(() => {
    const url = `/repos/${repoId}/diff?target=${encodeURIComponent(target)}&summary=true`;
    void retry;
    const ctl = new AbortController();
    diff = null;
    error = null;
    api.get<DiffResp>(url, ctl.signal).then(
      (d) => (diff = d),
      (e) => { if (!ctl.signal.aborted) error = loadErrorText(e); },
    );
    return () => ctl.abort();
  });
</script>

<div class="cmp">
  <div class="cmp-head">
    <span class="mono cmp-refs" title="What {rev} changed since it forked from {base}">{base} … {rev}</span>
    <button class="icon-btn" title="Swap sides" aria-label="Swap sides"
      onclick={() => gitBridge.openFileTool({ kind: 'compare', repoId, path: '', base: rev, rev: base })}><Icon name="swap" size={12} /></button>
  </div>
  {#if !diff || diff.files.length === 0}
    <LoadState what="the comparison" variant="panel" loading={!diff && !error} {error} empty={!!diff} onretry={() => retry++} />
  {:else}
    <DiffViewer {diff} {repoId} loadFile={repoDiffFileLoader(repoId, target)} stateKey="compare:{repoId}:{target}" />
  {/if}
</div>

<style>
  .cmp { display: flex; flex-direction: column; min-height: 0; flex: 1; }
  .cmp-head { display: flex; align-items: center; gap: 8px; padding: 6px 10px; border-bottom: 1px solid var(--border); }
  .cmp-refs { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-s); }
</style>
