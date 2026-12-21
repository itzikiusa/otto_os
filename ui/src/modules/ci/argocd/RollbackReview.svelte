<script lang="ts">
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { onMount } from 'svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { argocdApi, type ArgoAppRef } from '../../../lib/api/argocd';
  import type { ArgoCdApp, ArgoCdHistoryEntry } from '../../../lib/api/types';
  import { decisionRefs, rollbackRisks } from './deployment';
  import { appKey, shortRev } from './argoModel';
  import { loadErrorText } from '../../../lib/loadError';

  let { current, entry, r, apps, onclose, onreview }: {
    apps: ArgoCdApp[];
    current: ArgoCdHistoryEntry; entry: ArgoCdHistoryEntry; r: ArgoAppRef;
    onclose: () => void; onreview: (sequence: string) => void;
  } = $props();
  let loading = $state(true);
  let risks = $state.raw<string[]>([]);
  let error = $state('');
  let sequence = $state('');
  let reviewed = $state(false);
  let refs = $state.raw<string[]>([]);
  let peers = $state<string[]>([]);
  const available = $derived(apps.filter(a => a.name !== r.app || (a.app_namespace ?? '') !== (r.ns ?? '')));
  function selectPeer(key:string) {
    peers = peers.includes(key) ? peers.filter(k => k !== key) : [...peers, key];
    void compare();
  }
  async function compare() {
    loading = true;
    error = '';
    reviewed = false;
    try {
      refs = [];
      const [live, target] = await Promise.all([current, entry].map(h => argocdApi.manifests(r, h.revision)));
      refs = decisionRefs(target.manifests);
      const related = await Promise.all(peers.map(async key => {
        const peer = available.find(a => appKey(a) === key);
        if (!peer || !peer.revision || peer.sync !== 'Synced') throw new Error('Related application unavailable or out of sync · ' + key);
        const manifests = await argocdApi.manifests({connection:r.connection, app:peer.name, ns:peer.app_namespace}, peer.revision);
        return manifests.manifests;
      }));
      risks = rollbackRisks(live.manifests, target.manifests, related.flat());
    } catch (e) {
      error = loadErrorText(e);
      risks = ['Dependencies unavailable. Review migrations and clients independently.'];
    } finally { loading = false; }
  }
  onMount(() => { void compare(); });
</script>
<Modal title="Review rollback order" width={520} bottom {onclose}>
  <div class="review">
    <strong>{r.app} · #{current.id} {shortRev(current.revision)} → #{entry.id} {shortRev(entry.revision)}</strong>
    <p>Reapply the deployment promoted {entry.deployed_at ? new Date(entry.deployed_at).toLocaleString() : 'at an unknown time'} by {entry.initiated_by?.automated ? 'auto-sync' : entry.initiated_by?.username ?? 'an unknown initiator'}.</p>
    {#if refs.length}<p>Promotion decision · {refs.join(', ')}</p>{/if}
    {#if available.length}
      <details>
        <summary>Related applications · {peers.length} of 4 selected</summary>
        <div class="peers">
          {#each available as a (appKey(a))}
            <label><input type="checkbox" checked={peers.includes(appKey(a))}
              disabled={loading || (!peers.includes(appKey(a)) && peers.length >= 4)}
              onchange={() => selectPeer(appKey(a))} /> {appKey(a)} · {shortRev(a.revision) || 'unknown revision'}</label>
          {/each}
        </div>
      </details>
    {/if}
    {#if loading}
      <p use:announceShown={'Comparing manifests'}>Comparing manifests…</p>
    {:else}
      {#if error}<LoadState variant="compact" what="manifest compatibility" {error} empty onretry={compare} />{/if}
      <p>The comparison covers declared dependencies in the selected applications. Check the actual database and dependent services separately.</p>
      {#each risks as risk (risk)}<p class="risk">{risk}</p>{/each}
      <label for="rollback-order">Recovery sequence · one step per line</label>
      <textarea dir="auto" id="rollback-order" class="input" rows="4" bind:value={sequence} oninput={() => reviewed = false} placeholder="Restore compatibility for older clients&#10;Roll back the service and verify readiness"></textarea>
      <label><input type="checkbox" bind:checked={reviewed} /> I reviewed the sequence and resolved the compatibility risks.</label>
    {/if}
  </div>
  {#snippet footer()}
    <button type="button" class="btn" onclick={onclose}>Cancel</button>
    <button type="button" class="btn primary" disabled={loading || !reviewed || sequence.split('\n').filter(x => x.trim()).length < 2} onclick={() => onreview(sequence.trim())}>Continue to confirmation…</button>
  {/snippet}
</Modal>
<style>
  .review { display:grid; gap:10px; font-size:var(--fs-s); overflow-wrap:anywhere; }
  .peers { display:grid; gap:6px; max-block-size:20vh; overflow:auto; padding-block:6px; }
  p { margin:0; }
  .risk { color:var(--warning); }
  textarea { min-block-size:88px; resize:vertical; }
</style>
