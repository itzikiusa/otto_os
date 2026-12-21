<script lang="ts">
  import { onDestroy } from 'svelte';
  import { ghaApi } from '../../../lib/api/gha';
  import { jenkinsApi } from '../../../lib/api/jenkins';
  import { logApi, logApiAt, type LogApi } from '../jenkins/log/logApi';
  import { loadErrorText } from '../../../lib/loadError';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import type { Artifact } from './deployment';
  import { hasPush, runIdentity } from './buildEvidence';

  let { build }: {build:Artifact} = $props();
  const github = $derived(build.provider === 'github-actions');
  const id = $derived(runIdentity(build));
  let busy = $state(false);
  let connections = $state.raw<{id:string; name:string}[]>();
  let selected = $state('');
  let result = $state('');
  let error = $state('');
  const controller = new AbortController();
  const signal = controller.signal;
  onDestroy(() => controller.abort());

  async function pushed(log:LogApi) {
    await log.outline(signal);
    const matches = await log.search(build.digest, true, 0, 5, signal);
    for (const block of new Set(matches.hits.map(h => h.block))) {
      if (hasPush((await log.block(block,false,signal)).parts,build)) return true;
    }
    return false;
  }

  async function check() {
    if (!id || busy) return;
    busy = true;
    result = error = '';
    try {
      if (!connections) {
        connections = github ? (await ghaApi.listConnections()).filter(c => c.repos.includes(id.path)) : await jenkinsApi.listControllers();
        return;
      }
      if (!selected) return;
      let logs:LogApi[];
      let commit: string | undefined;
      if (github) {
        const view = await ghaApi.run(selected, id.path, id.number, undefined, signal);
        commit = view.run.head_sha;
        logs = view.jobs.filter(j=>j.log==='available').slice(0,4).map(j => logApiAt(ghaApi.logBase(selected), {job:id!.path,number:j.id}));
      } else {
        commit = (await jenkinsApi.build(selected,id.path,id.number)).detail.revision;
        logs = [logApi(selected,id.path,id.number)];
      }
      if (commit?.toLowerCase() !== build.commit.toLowerCase()) {
        result = commit ? 'Source revision differs · ' + commit : 'Checkout unknown';
        return;
      }
      for (const log of logs) {
        if (await pushed(log)) {
          result = 'Checkout and pushed digest match';
          return;
        }
      }
      result = 'Checkout matches · push unverified in sampled logs';
    } catch (e) {
      error = loadErrorText(e);
    } finally { busy = false; }
  }
</script>
<div class="build">
  <span>{github ? 'GitHub Actions' : 'Jenkins'} · {build.run} · {build.commit}</span>
  {#if id}
    {#if connections?.length}
      <select class="input" aria-label="Connection for {build.run}" disabled={busy} bind:value={selected} onchange={() => {result = error = '';}}>
        <option value="">Choose a connection</option>
        {#each connections as c (c.id)}<option value={c.id}>{c.name}</option>{/each}
      </select>
    {/if}
    {#if error}
      <LoadState variant="compact" empty what="CI evidence" {error} onretry={check} />
    {:else if connections?.length === 0}
      <span>No compatible connection.</span>
    {:else}
      <button type="button" class="btn small" disabled={busy || (!!connections && !selected)} onclick={check}>
        {busy ? 'Reading…' : connections ? 'Check build and push logs' : 'Compare with CI…'}
      </button>
    {/if}
  {/if}
  <span aria-live="polite">{result}</span>
</div>
<style>
  .build { display:flex; align-items:center; flex-wrap:wrap; gap:6px; }
  span,select { min-inline-size:0; max-inline-size:100%; }
</style>
