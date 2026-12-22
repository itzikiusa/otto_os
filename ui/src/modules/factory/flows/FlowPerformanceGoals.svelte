<script lang="ts">
  import type { FlowPresetConfig } from '../../../lib/api/types';
  import { clampInt } from './flowModel';

  type Goals = Pick<FlowPresetConfig, 'discovery_passes' | 'finding_target' | 'speedup_target' | 'verify_fix_rounds'>;
  interface Props { values: Goals; replay: boolean; attempts?: boolean; /** Take each edit instead of writing into `values`. */ onedit?: (key: keyof Goals, value: number | null) => void }
  let { values = $bindable(), replay, attempts = false, onedit }: Props = $props();

  function edit(box: HTMLInputElement, key: keyof Goals): void {
    let next: number | null;
    if (key === 'speedup_target') {
      const n = Number(box.value);
      next = !box.value ? null : n > 1 && n <= 10000 ? n : (values.speedup_target ?? null);
    } else {
      const count = key === 'finding_target';
      next = clampInt(box.value, count ? 0 : 1, count ? 500 : 10, values[key] ?? (count ? 0 : 1));
    }
    if (onedit) onedit(key, next);
    else (values as Record<string, number | null | undefined>)[key] = next;
    box.value = String(next ?? '');
  }
</script>

<div class="targets">
  <label>Discovery passes
    <input class="input" type="number" min="1" max="10" data-testid="flow-passes" value={values.discovery_passes ?? 1} onchange={(e) => edit(e.currentTarget, 'discovery_passes')} />
  </label>
  <label>Candidate target
    <input class="input" type="number" min="0" max="500" data-testid="flow-target" value={values.finding_target ?? 0} onchange={(e) => edit(e.currentTarget, 'finding_target')} />
  </label>
  {#if replay}
    <label>Speedup goal (×)
      <input class="input" type="number" min="1.01" max="10000" step="any" placeholder="Auto" data-testid="flow-speedup" value={values.speedup_target ?? ''} onchange={(e) => edit(e.currentTarget, 'speedup_target')} />
    </label>
  {/if}
  {#if attempts}
    <label>Verify attempts
      <input class="input" type="number" min="1" max="10" data-testid="flow-verify-attempts" value={values.verify_fix_rounds} onchange={(e) => edit(e.currentTarget, 'verify_fix_rounds')} />
    </label>
  {/if}
</div>
<p>Each pass searches for source evidence. With Blueprint and Review, independent reviewers challenge every pass. Refuted leads never count as confirmed. Set 0 for no count target.{attempts ? ' Passing checks stop early.' : ''}{replay ? ' Speedup requires a recorded replay. Leave blank to use the request.' : ''}</p>

<style>
  .targets { display: grid; gap: 8px; grid-template-columns: repeat(auto-fit, minmax(min(136px, 100%), 1fr)); }
  label { display: grid; gap: 4px; min-inline-size: 0; font-size: var(--fs-s); }
  input { inline-size: 100%; min-inline-size: 0; }
  p { font-size: var(--fs-xs); color: var(--text-dim); margin: 0; }
  @media (max-width: 1024px) {
    input { font-size: 16px; /* ui-guards: allow — prevent zoom when editing on iOS */ }
  }
</style>
