<script lang="ts">
  // Who runs each role: an installed agent and one of its live models.
  // "Default" = the configured default agent on its most capable model.
  import type { FlowPresetConfig, FlowRole } from '../../../lib/api/types';
  import { FLOW_ROLES } from './flowModel';
  import { flowModels, flowProviders, harnessLabel, roleLabel } from './flowProviders';

  let { roles = $bindable() }: { roles: FlowPresetConfig['roles'] } = $props();

  function setProvider(role: FlowRole, v: string): void {
    roles[role] = { provider: v || null, model: null, effort: roles[role]?.effort ?? null };
  }
  function setModel(role: FlowRole, v: string): void {
    roles[role] = { ...(roles[role] ?? { provider: null, effort: null }), model: v || null };
  }
</script>

<fieldset class="fpr">
  <legend>Models per role</legend>
  <div class="fpr-grid" data-testid="flow-edit-roles">
    {#each FLOW_ROLES as r (r.role)}
      {@const a = roles[r.role]}
      {@const prov = a?.provider ?? ''}
      <span class="fpr-role">{r.label}</span>
      <select class="input" aria-label="{r.label} agent" value={prov} onchange={(e) => setProvider(r.role, e.currentTarget.value)} data-testid="flow-role-{r.role}-provider">
        <option value="">Default · {roleLabel(null)}</option>
        {#each flowProviders(prov || null) as p (p)}<option value={p}>{harnessLabel(p)}</option>{/each}
      </select>
      <select class="input" aria-label="{r.label} model" value={a?.model ?? ''} disabled={!prov} onchange={(e) => setModel(r.role, e.currentTarget.value)}>
        <option value="">{prov ? `Most capable (${flowModels(prov)[0]?.label ?? 'default'})` : 'Default model'}</option>
        {#each prov ? flowModels(prov) : [] as m (m.id)}<option value={m.id}>{m.label}</option>{/each}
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
    grid-template-columns: minmax(100px, auto) 1fr 1fr;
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
</style>
