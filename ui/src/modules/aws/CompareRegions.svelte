<script lang="ts">
  import type { AwsAccount, AwsPermissions } from '../../lib/api/types';
  import { awsApi } from '../../lib/api/aws';
  import { aws, AWS_SERVICES } from '../../lib/stores/aws.svelte';
  import { awsLoadText } from './loadText';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';

  let { account, onclose }: { account: AwsAccount; onclose: () => void } = $props();
  let region = $state(''), loading = $state(false), error = $state('');
  let pair = $state.raw<[AwsPermissions, AwsPermissions] | null>(null);
  $effect(() => { void aws.loadRegions(); });
  async function compare() {
    loading = true;
    pair = null;
    error = '';
    try {
      const result = await Promise.all([
        awsApi.permissionsIn(account.id, account.region),
        awsApi.permissionsIn(account.id, region),
      ]);
      if (result.some(p => p.login_required)) error = 'Sign in to this account, then retry.';
      else pair = result;
    } catch (e) { error = awsLoadText(e); }
    finally { loading = false; }
  }
</script>

<Modal title={`Compare regions · ${account.name}`} width={520} {onclose}>
  <p>Compare read access in {account.region} (account default) with another region. This checks permissions and reachability. A denial does not mean AWS lacks the service.</p>
  <div class="controls">
    <label>Region
      <select bind:value={region} disabled={loading} onchange={() => { pair = null; error = ''; }}>
        <option value="">Choose a region</option>
        {#each aws.regions.filter(r => r.code !== account.region) as r (r.code)}
          <option value={r.code}>{r.code}</option>
        {/each}
      </select>
    </label>
    <button class="btn small primary" onclick={() => void compare()} disabled={loading || !region}>{loading ? 'Checking…' : 'Compare'}</button>
  </div>
  {#if error}
    <LoadState variant="compact" what="regional access" {error} empty onretry={() => void compare()} />
  {:else if pair}
    <table>
      <thead><tr><th>Service</th><th>{account.region}</th><th>{region}</th></tr></thead>
      <tbody>
        {#each AWS_SERVICES as s (s.id)}
          <tr><th>{s.label}</th><td>{pair[0].services[s.id]}</td><td>{pair[1].services[s.id]}</td></tr>
        {/each}
      </tbody>
    </table>
    <p>S3 bucket discovery is global. Unknown means the probe was inconclusive.</p>
  {/if}
</Modal>

<style>
  .controls { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  select { padding: 4px 8px; color: var(--text); font: inherit; background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-m); }
  table { width: 100%; border-collapse: collapse; }
  th, td { padding-block: 8px; text-align: start; border-block-end: 1px solid var(--border); overflow-wrap: anywhere; }
  p { color: var(--text-dim); font-size: var(--fs-s); }
</style>
