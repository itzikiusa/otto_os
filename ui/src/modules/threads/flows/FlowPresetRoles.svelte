<script lang="ts">
  // Who runs each role: an installed agent, one of its live models and an
  // effort. "Default" = the default agent on its most capable model. A saved
  // model or effort the catalog no longer lists stays selectable (and saved).
  import type { FlowPresetConfig, FlowRole } from '../../../lib/api/types';
  import { FLOW_ROLES } from './flowModel';
  import { effortLabel, flowEfforts, flowModels, flowProviders, harnessLabel, modelLabel, roleLabel } from './flowProviders';

  let { roles = $bindable() }: { roles: FlowPresetConfig['roles'] } = $props();

  function setProvider(role: FlowRole, v: string): void {
    roles[role] = { provider: v || null, model: null, effort: null };
  }
  function setModel(role: FlowRole, v: string): void {
    const a = roles[role] ?? { provider: null, model: null, effort: null };
    const model = v || null;
    // An effort the new model doesn't take goes back to its default.
    const effort = a.effort && a.provider && flowEfforts(a.provider, model).includes(a.effort) ? a.effort : null;
    roles[role] = { ...a, model, effort };
  }
  function setEffort(role: FlowRole, v: string): void {
    roles[role] = { ...(roles[role] ?? { provider: null, model: null }), effort: v || null };
  }
</script>

<fieldset class="fpr">
  <legend>Models per role</legend>
  <div class="fpr-grid" data-testid="flow-edit-roles">
    {#each FLOW_ROLES as r (r.role)}
      {@const a = roles[r.role]}
      {@const prov = a?.provider ?? ''}
      {@const models = prov ? flowModels(prov) : []}
      {@const efforts = prov ? flowEfforts(prov, a?.model ?? null) : []}
      <span class="fpr-role">{r.label}</span>
      <select class="input" aria-label="{r.label} agent" value={prov} onchange={(e) => setProvider(r.role, e.currentTarget.value)} data-testid="flow-role-{r.role}-provider">
        <option value="">Default · {roleLabel(null)}</option>
        {#each flowProviders(prov || null) as p (p)}<option value={p}>{harnessLabel(p)}</option>{/each}
      </select>
      <select class="input" aria-label="{r.label} model" value={a?.model ?? ''} disabled={!prov} onchange={(e) => setModel(r.role, e.currentTarget.value)} data-testid="flow-role-{r.role}-model">
        <option value="">{prov ? `Most capable (${models[0]?.label ?? 'default'})` : 'Default model'}</option>
        {#if a?.model && !models.some((m) => m.id === a.model)}<option value={a.model}>{modelLabel(prov, a.model)} (saved)</option>{/if}
        {#each models as m (m.id)}<option value={m.id}>{m.label}</option>{/each}
      </select>
      <select class="input" aria-label="{r.label} effort" value={a?.effort ?? ''} disabled={!prov || (efforts.length === 0 && !a?.effort)} onchange={(e) => setEffort(r.role, e.currentTarget.value)} data-testid="flow-role-{r.role}-effort">
        <option value="">Default effort</option>
        {#if a?.effort && !efforts.includes(a.effort)}<option value={a.effort}>{effortLabel(a.effort)} (saved)</option>{/if}
        {#each efforts as ef (ef)}<option value={ef}>{effortLabel(ef)}</option>{/each}
      </select>
    {/each}
  </div>
</fieldset>

<style>
  .fpr {
    margin: 0;
    padding: 8px 10px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
  }
  .fpr legend {
    padding-inline: 4px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .fpr-grid {
    display: grid;
    grid-template-columns: minmax(100px, auto) 1fr 1fr minmax(90px, auto);
    align-items: center;
    gap: 6px 8px;
  }
  .fpr-role {
    font-size: var(--fs-s);
    color: var(--text);
  }
  @media (max-width: 640px) {
    .fpr-grid {
      grid-template-columns: 1fr 1fr;
    }
    .fpr-role {
      grid-column: 1 / -1;
    }
  }
  @media (max-width: 1024px) {
    .fpr-grid select {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
