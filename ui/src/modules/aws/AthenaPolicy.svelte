<script lang="ts">
  import type { AwsAccount, AthenaWorkgroup } from '../../lib/api/types';
  import { aws } from '../../lib/stores/aws.svelte';
  import { api } from '../../lib/api/client';
  import { fmtBytes } from './util';
  import { expiryWarning } from './operations';
  import { awsLoadText } from './loadText';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';

  let { account, region, group, detail, limit = $bindable() }: {
    account: AwsAccount; region: string; group: string;
    detail?: AthenaWorkgroup; limit?: number;
  } = $props();
  let open = $state(false), other = $state(''), retry = $state(0);
  let compare = $state.raw<AthenaWorkgroup | null>(null);
  let error = $state('');
  let duration = $state(15);
  const targetGroup = $derived(group || 'primary');
  const warning = $derived(expiryWarning(account, duration));
  const peer = $derived(aws.accounts.find(a => a.id === other));

  $effect(() => {
    const ctrl = new AbortController();
    void retry;
    compare = null;
    error = '';
    if (open && peer) {
      const path = `/aws/accounts/${encodeURIComponent(peer.id)}/athena/workgroups/${encodeURIComponent(targetGroup)}?region=${encodeURIComponent(peer.region)}`;
      api.get<AthenaWorkgroup>(path, ctrl.signal).then(r => {
        if (!ctrl.signal.aborted) compare = r;
      }).catch(e => { if (!ctrl.signal.aborted) error = awsLoadText(e); });
    }
    return () => ctrl.abort();
  });
</script>

<button class="btn small" onclick={() => open = true} title="Set a scan limit and compare workgroups">
  {limit != null ? `Limit · ${limit} MiB` : detail?.cutoff_bytes ? `Cutoff · ${fmtBytes(detail.cutoff_bytes)}` : 'Scan limits…'}
</button>
{#if warning}<span class="warning">{warning}</span>{/if}
{#if open}
  <Modal title={`Workgroup · ${targetGroup}`} width={560} onclose={() => open = false}>
    <div class="policy">
      <label>Require a cutoff of at most (MiB)
        <input type="number" min="1" max="8589934591" step="1" placeholder="Optional" bind:value={limit} disabled={!account.target_revision} />
      </label>
      <p>Otto checks the live workgroup before launch and refuses missing or higher cutoffs. Athena cancels after crossing the threshold. Actual bytes billed can exceed it.</p>
      {#if !account.target_revision}<p>Update the daemon to require a cutoff.</p>{/if}
      <label>Expected duration (minutes)<input type="number" min="1" step="1" bind:value={duration} /></label>
      {#if warning}<p class="warning">{warning}</p>{/if}
      {@render settings(account, region, detail)}
      <label>Compare the same workgroup with
        <select bind:value={other}>
          <option value="">Choose an account</option>
          {#each aws.accounts.filter(a => a.id !== account.id) as a (a.id)}
            <option value={a.id}>{a.name} · {a.environment} · {a.region}</option>
          {/each}
        </select>
      </label>
      {#if peer && error}
        <LoadState variant="compact" what="workgroup" {error} empty onretry={() => retry++} />
      {:else if peer && compare}
        {@render settings(peer, peer.region, compare)}
      {:else if peer}<p>Checking workgroup…</p>{/if}
    </div>
  </Modal>
{/if}

{#snippet settings(a: AwsAccount, rg: string, d?: AthenaWorkgroup)}
  <div>
    <strong>{a.name} · {a.environment} · {rg}</strong>
    {#if d}
      <p>{d.state} · {d.cutoff_bytes ? `Cutoff ${fmtBytes(d.cutoff_bytes)}` : 'No cutoff'} · {d.enforce_configuration == null ? 'Override policy unavailable' : d.enforce_configuration ? 'Workgroup overrides client' : 'Client settings allowed'}</p>
      <code>{d.output_location || 'No output location'}</code>
    {:else}<p>Settings unavailable</p>{/if}
  </div>
{/snippet}

<style>
  .policy { display: grid; gap: 12px; overflow-wrap: anywhere; font-size: var(--fs-m); }
  label { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  input, select { min-width: 0; max-width: 100%; padding: 4px 8px; color: var(--text); font: inherit; background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-m); }
  .warning { color: var(--warning); font-size: var(--fs-s); }
  p { margin: 4px 0; }
</style>
