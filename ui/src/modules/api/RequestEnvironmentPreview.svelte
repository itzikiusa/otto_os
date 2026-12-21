<script lang="ts">
  import Modal from '../../lib/components/Modal.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { environmentLabel } from './environmentLabels.svelte';
  import { compareEnvironment } from './requestReview';

  let { onclose }: { onclose: () => void } = $props();
  const current = $derived(apiClient.activeEnv);
  const targets = $derived(apiClient.environments.filter(e => e.id !== current?.id));
  let selection = $state('');
  const target = $derived(targets.find(t => t.id === selection) ?? targets[0]);
  const draft = $derived(apiClient.draft);
  const diff = $derived(target && compareEnvironment(draft, apiClient.runtimeVars, current, target));
  let busy = $state(false);

  async function activate() {
    if (busy || !target) return;
    const id = target.id;
    busy = true;
    try {
      await apiClient.activateEnvironment(id);
      if (apiClient.activeEnv?.id === id) onclose();
    } finally { busy = false; }
  }
</script>

<Modal title="Compare environments" width={540} {onclose}>
  <div class="preview">
    <label>Switch from {current ? environmentLabel(current) : 'no environment'} to
      <select class="input" disabled={busy || !target} value={target?.id} onchange={e => selection = e.currentTarget.value}>
        {#each targets as env (env.id)}<option value={env.id}>{environmentLabel(env)}</option>{/each}
      </select>
    </label>
    {#if target && diff}
      <strong>{draft.name || 'Current request'} · {draft.method}</strong>
      <div class="origin mono" dir="ltr">{diff.from} → {diff.to}</div>
      {#if diff.changes.length}
        {#each diff.changes as change (change.field)}
          <div class="change"><span>{change.field}</span><code>{change.variables.map(n => '{{' + n + '}}').join(', ')}</code></div>
        {/each}
      {:else}
        <p>No request variables change source or value.</p>
      {/if}
      <p>Values stay hidden. Keychain entries may differ. Session overrides still win.{draft.pre_request_script?.trim() ? ' The pre-request script may change these fields when sent.' : ''}</p>
    {:else}
      <p>Add another environment to compare this request.</p>
    {/if}
  </div>
  {#snippet footer()}
    <button class="btn" onclick={onclose} disabled={busy}>Cancel</button>
    <button class="btn primary" onclick={activate} disabled={!target || busy || !apiClient.home.canEdit}>{busy ? 'Switching…' : 'Switch environment'}</button>
  {/snippet}
</Modal>

<style>
  .preview, label { display: grid; min-inline-size: 0; gap: 10px; overflow-wrap: anywhere; }
  .preview { grid-template-columns: minmax(0, 1fr); }
  select { min-inline-size: 0; max-inline-size: 100%; }
  .origin { font-size: var(--fs-s); }
  .change { display: flex; justify-content: space-between; gap: 10px; flex-wrap: wrap; padding-block-start: 8px; border-block-start: 1px solid var(--separator); }
  p { margin: 0; color: var(--text-dim); font-size: var(--fs-s); }
</style>
