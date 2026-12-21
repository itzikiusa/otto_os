<script lang="ts">
  import { plural } from '../../../lib/plural';
  import BuildEvidence from './BuildEvidence.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { onDestroy } from 'svelte';
  import { argocdApi, type ArgoAppRef } from '../../../lib/api/argocd';
  import type { ArgoCdRollout, ArgoCdTree } from '../../../lib/api/types';
  import { replicas } from './deployment';
  import { loadErrorText } from '../../../lib/loadError';
  let { r, revision, rollouts }: { r: ArgoAppRef; revision?: string; rollouts: readonly ArgoCdRollout[] } = $props();
  let data = $state.raw<{ tree: ArgoCdTree; manifests: string[]; revision?: string; at: number }>();
  let error = $state('');
  let loading = $state(false);
  let abort: AbortController | undefined;
  onDestroy(() => abort?.abort());
  async function inspect() {
    abort = new AbortController();
    error = '';
    loading = true;
    data = undefined;
    try {
      const [tree, git] = await Promise.all([argocdApi.inspect(r,abort.signal), argocdApi.manifests(r,revision)]);
      data = {tree, manifests:git.manifests, revision:git.revision, at:Date.now()};
    } catch (e) { error = loadErrorText(e); }
    finally { loading = false; }
  }
  const groups = $derived(data ? replicas(data.tree, data.manifests) : []);
  const missing = $derived(data?.tree.nodes.filter(n => ['Pod','AnalysisRun'].includes(n.kind) && !data?.tree.observations?.some(o => o.uid === n.uid && o.available && (n.kind !== 'Pod' || o.containers.length))).length);
</script>
<details class="inspection" ontoggle={e => { if (e.currentTarget.open && !data && !loading) void inspect(); }}>
  <summary>Pod versions and analysis</summary>
  {#if error}
    <LoadState variant="compact" what="deployment evidence" {error} empty onretry={inspect} />
  {:else}
    <button type="button" class="btn small" onclick={inspect} disabled={loading}>{loading ? 'Inspecting…' : 'Reload'}</button>
  {/if}
  {#if data}
    <p>Snapshot {new Date(data.at).toLocaleTimeString()} · Git {data.revision ?? 'unknown'} · up to 40 resources</p>
    {#if revision && revision !== data.revision}<p class="warn">The snapshot revision differs from the selection or is unknown. Reload to compare.</p>{/if}
    {#if missing}<p class="warn">{plural(missing, 'resource')} unavailable or outside the sample</p>{/if}
    {#each groups as g}
      <div class="group">
        <strong>{g.image} · {g.ready.size}/{plural(g.pods.size, 'pod')} ready for this image</strong>
        <code dir="ltr">{g.digest ?? 'Runtime digest unknown'}</code>
        <span>{g.pinned ? 'Digest pinned in Git' : 'Git digest link unknown'}</span>
        {#each g.builds as b}
          <BuildEvidence build={b} />
        {:else}<span>Build unknown · no digest match</span>{/each}
      </div>
    {:else}<p>No container status available.</p>{/each}
    <p>Build links use the digest and CI records declared in Git. Tags alone cannot identify a build.</p>
    {#each rollouts as ro}
      {@const run = data.tree.nodes.find(n => n.kind === 'AnalysisRun' && n.namespace === ro.namespace && n.name === ro.analysis)}
      {@const metrics = data.tree.observations?.find(o => o.uid === run?.uid)?.metrics}
      <strong>{ro.name} · {ro.paused ? 'Paused' : 'Analysis'} · {ro.analysis ?? 'no linked run'}</strong>
      {#each metrics ?? [] as m}
        <p class:warn={m.value === null || m.phase !== 'Successful'}>{m.name} · {m.phase} · {m.value ?? 'measurement missing or nonnumeric'} {m.measured_at ?? ''}</p>
      {:else}<p class="warn">Metrics unavailable. Analysis unverified.</p>{/each}
    {/each}
  {/if}
</details>
<style>
  .inspection { margin: 6px 16px; font-size:var(--fs-s); overflow-wrap:anywhere; }
  summary { cursor:pointer; color:var(--accent-text); padding-block:6px; }
  p { margin-block:6px; color:var(--text-dim); }
  .group { display:grid; gap:4px; padding-block:8px; border-block-start:1px solid var(--border); }
  .warn { color:var(--warning); }
</style>
