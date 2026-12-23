<script lang="ts">
  // One role's agent, model and effort. "Default" is spelled out: which agent
  // and which model it is right now. A saved choice the catalog no longer
  // lists stays selectable. A person with named accounts of that agent also
  // picks which one pays; with none, that choice is not shown.
  import type { FlowRoleAssignment } from '../../../lib/api/types';
  import { modelsForProvider } from '../../../lib/providerModels';
  import { accountCatalog, providerAccounts } from '../../../lib/stores/providerAccounts.svelte';
  import { agentLabel, effortLabel, flowEfforts, flowModels, flowProviders, modelLabel } from '../flows/flowProviders';

  interface Props {
    label: string;
    value: FlowRoleAssignment | null | undefined;
    /** What an empty pick runs ("Claude · Opus"), or "Same as the flow". */
    fallback: string;
    disabled?: boolean;
    /** A choice everyone shares names no person's account; a saved one still shows. */
    shared?: boolean;
    testid?: string;
    onchange: (v: FlowRoleAssignment) => void;
  }
  let { label, value, fallback, disabled = false, shared = false, testid, onchange }: Props = $props();
  const a = $derived(value ?? { provider: null, model: null, effort: null });
  const prov = $derived(a.provider ?? '');
  const accounts = $derived(prov ? providerAccounts().filter((x) => x.provider === prov) : []);
  const account = $derived(a.account_id ?? '');
  // An account can have models the default login lacks.
  const catalog = accountCatalog(() => (prov === 'codex' && account) || null);
  const models = $derived(!prov ? [] : prov === 'codex' && catalog.rows?.length ? modelsForProvider(prov, catalog.meta) : flowModels(prov));
  const efforts = $derived(prov ? flowEfforts(prov, a.model) : []);

  function setModel(v: string): void {
    const model = v || null;
    // An effort the new model doesn't take goes back to its default.
    onchange({ ...a, model, effort: a.effort && a.provider && flowEfforts(a.provider, model).includes(a.effort) ? a.effort : null });
  }
</script>

<div class="mp" class:wide={!prov}>
  <select class="input" aria-label="{label}: agent" value={prov} {disabled} data-testid={testid ? `${testid}-provider` : undefined} onchange={(e) => onchange({ provider: e.currentTarget.value || null, model: null, effort: null, account_id: null })}>
    <option value="">Default ({fallback})</option>
    {#each flowProviders(prov || null) as p (p)}<option value={p}>{agentLabel(p)}</option>{/each}
  </select>
  {#if prov}
    <select class="input" aria-label="{label}: model" value={a.model ?? ''} {disabled} data-testid={testid ? `${testid}-model` : undefined} onchange={(e) => setModel(e.currentTarget.value)}>
      <option value="">Most capable{models[0] ? ` (${models[0].label})` : ''}</option>
      {#if a.model && !models.some((m) => m.id === a.model)}<option value={a.model}>{modelLabel(prov, a.model)} (saved)</option>{/if}
      {#each models as m (m.id)}<option value={m.id}>{m.label}</option>{/each}
    </select>
    <select class="input" aria-label="{label}: effort" value={a.effort ?? ''} disabled={disabled || (!efforts.length && !a.effort)} data-testid={testid ? `${testid}-effort` : undefined} onchange={(e) => onchange({ ...a, effort: e.currentTarget.value || null })}>
      <option value="">Default effort</option>
      {#if a.effort && !efforts.includes(a.effort)}<option value={a.effort}>{effortLabel(a.effort)} (saved)</option>{/if}
      {#each efforts as ef (ef)}<option value={ef}>{effortLabel(ef)}</option>{/each}
    </select>
    {#if (accounts.length && !shared) || account}
      <select class="input account" aria-label="{label}: account" value={account} {disabled} data-testid={testid ? `${testid}-account` : undefined} onchange={(e) => onchange({ ...a, account_id: e.currentTarget.value || null })}>
        <option value="">Default account</option>
        {#if account && !accounts.some((x) => x.id === account)}<option value={account}>An account that is not yours (saved)</option>{/if}
        {#each accounts as x (x.id)}<option value={x.id}>Account {x.label}</option>{/each}
      </select>
    {/if}
  {/if}
</div>

<style>
  .mp {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1.4fr) minmax(0, 0.9fr);
    gap: var(--sp-3);
    min-inline-size: 0;
  }
  .mp.wide {
    grid-template-columns: minmax(0, 1fr);
  }
  .mp .account {
    grid-column: 1 / -1;
  }
  .mp select {
    inline-size: 100%;
    min-inline-size: 0;
    text-overflow: ellipsis;
  }
  @container cfg (max-width: 560px) {
    .mp {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  @media (max-width: 1024px) {
    .mp select {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
