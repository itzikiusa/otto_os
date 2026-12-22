<script lang="ts">
  // A preset's standing checks: every run of the preset starts with them
  // (source `preset`); the plan links them to tasks and may set one aside as
  // not relevant. Collapsed with a count; one small inline form adds or edits.
  // (The run Checklist's form lives inside FlowChecklistView, so it is not shared.)
  import type { FlowCheckKind, FlowCheckPriority, FlowPresetCheck } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import { presetCheckProblem } from './flowModel';

  let { checks = $bindable() }: { checks: FlowPresetCheck[] } = $props();

  const MAX = 100;
  const KINDS: Record<FlowCheckKind, string> = { command: 'Command', api: 'API', ui: 'UI', metric: 'Metric', inspect: 'Code reading', human: 'You judge' };
  const usesCommand = (k: FlowCheckKind): boolean => k === 'command' || k === 'api' || k === 'metric';
  const id = $props.id();

  interface Draft { title: string; detail: string; kind: FlowCheckKind; priority: FlowCheckPriority; command: string; how: string; expect: string; metricName: string; target: string; unit: string; direction: 'lower' | 'higher' }
  /** The check being added (`at` null) or edited. */
  let form = $state<{ at: number | null; d: Draft } | null>(null);
  let open = $state(false);

  function start(at: number | null): void {
    const c = at === null ? null : checks[at];
    form = {
      at,
      d: { title: c?.title ?? '', detail: c?.detail ?? '', kind: c?.kind ?? 'command', priority: c?.priority ?? 'medium', command: c?.command ?? '', how: c?.how ?? '', expect: c?.expect ?? '', metricName: c?.metric?.name ?? '', target: c?.metric ? String(c.metric.target) : '', unit: c?.metric?.unit ?? '', direction: c?.metric?.direction ?? 'lower' },
    };
  }
  function built(at: number | null, d: Draft): FlowPresetCheck {
    const before = at === null ? null : checks[at];
    return {
      title: d.title.trim(),
      detail: d.detail.trim(),
      kind: d.kind,
      priority: d.priority,
      command: usesCommand(d.kind) ? d.command.trim() || null : null,
      how: d.how.trim(),
      expect: d.expect.trim(),
      metric: d.kind === 'metric' ? { name: d.metricName.trim(), target: d.target.trim() ? Number(d.target) : NaN, unit: d.unit.trim(), direction: d.direction, baseline: null, best: null } : null,
      // Not edited here; an edit of the kind lets the daemon derive it again.
      method: before && before.kind === d.kind ? (before.method ?? null) : null,
    };
  }
  const problem = $derived(form ? presetCheckProblem(built(form.at, form.d)) : null);

  function save(): void {
    if (!form || problem) return;
    const c = built(form.at, form.d);
    checks = form.at === null ? [...checks, c] : checks.map((x, i) => (i === form?.at ? c : x));
    form = null;
  }
  function remove(at: number): void {
    checks = checks.filter((_, i) => i !== at);
    if (form?.at === at) form = null;
  }
</script>

<details class="fpc" bind:open data-testid="flow-edit-checks">
  <summary>Checks <span>{checks.length ? plural(checks.length, 'standing check') : 'none'} · every run starts with them</span></summary>
  <div class="fpc-body">
    <p class="fpc-hint">The plan links each to its tasks, and may set one aside as not relevant to a run, with its reason. You can reopen it on the run.</p>
    {#if checks.length > 0}
      <ul class="fpc-list">
        {#each checks as c, i (i)}
          <li class="fpc-row" class:on={form?.at === i}>
            <span class="fpc-kind">{KINDS[c.kind]}</span>
            <span class="fpc-text">
              <span class="ellipsis" dir="auto" title={c.title}>{c.title}</span>
              {#if c.command}<code class="ellipsis" dir="ltr" title={c.command}>{c.command}</code>{/if}
            </span>
            <button type="button" class="icon-btn" aria-label="Edit “{c.title}”" title="Edit" data-testid="flow-preset-check-edit-{i}" onclick={() => start(i)}><Icon name="edit" size={13} /></button>
            <button type="button" class="icon-btn" aria-label="Remove “{c.title}”" title="Remove" data-testid="flow-preset-check-remove-{i}" onclick={() => remove(i)}><Icon name="trash" size={13} /></button>
          </li>
        {/each}
      </ul>
    {/if}
    {#if form}
      {@const f = form}
      <form class="fpc-form" aria-label={f.at === null ? 'Add check' : 'Edit check'} onsubmit={(e) => { e.preventDefault(); save(); }}>
        <label class="fpc-field"><span>What must be true</span><input class="input" dir="auto" maxlength="200" bind:value={f.d.title} data-testid="flow-preset-check-title" /></label>
        <div class="fpc-grid">
          <label class="fpc-field"><span>Kind</span>
            <select class="input" bind:value={f.d.kind}>{#each Object.entries(KINDS) as [k, l] (k)}<option value={k}>{l}</option>{/each}</select>
          </label>
          <label class="fpc-field"><span>Priority</span>
            <select class="input" bind:value={f.d.priority}><option value="high">High</option><option value="medium">Medium</option><option value="low">Low</option></select>
          </label>
        </div>
        {#if usesCommand(f.d.kind)}
          <label class="fpc-field"><span>Command (its exit code is the verdict)</span><input class="input mono" dir="ltr" bind:value={f.d.command} data-testid="flow-preset-check-command" /></label>
        {/if}
        {#if f.d.kind === 'metric'}
          <div class="fpc-grid">
            <label class="fpc-field"><span>Metric name</span><input class="input mono" dir="ltr" placeholder="p95_ms" bind:value={f.d.metricName} /></label>
            <label class="fpc-field"><span>Target</span><input class="input" dir="ltr" inputmode="decimal" bind:value={f.d.target} /></label>
            <label class="fpc-field"><span>Unit</span><input class="input" dir="ltr" placeholder="ms" bind:value={f.d.unit} /></label>
            <label class="fpc-field"><span>Better is</span>
              <select class="input" bind:value={f.d.direction}><option value="lower">Lower</option><option value="higher">Higher</option></select>
            </label>
          </div>
        {/if}
        <label class="fpc-field" for="{id}-how"><span>How to judge it</span><textarea id="{id}-how" class="input" rows="2" dir="auto" bind:value={f.d.how}></textarea></label>
        <label class="fpc-field"><span>Expected result</span><input class="input" dir="auto" bind:value={f.d.expect} /></label>
        <label class="fpc-field" for="{id}-detail"><span>Detail</span><textarea id="{id}-detail" class="input" rows="2" dir="auto" bind:value={f.d.detail}></textarea></label>
        <div class="fpc-actions">
          <span class="fpc-problem" role="status">{problem ?? ''}</span>
          <button type="button" class="btn small ghost" onclick={() => (form = null)}>Cancel</button>
          <button type="submit" class="btn small primary" disabled={!!problem} data-testid="flow-preset-check-save">{f.at === null ? 'Add check' : 'Done'}</button>
        </div>
      </form>
    {:else}
      <button type="button" class="btn small fpc-add" disabled={checks.length >= MAX} title={checks.length >= MAX ? `A preset holds at most ${MAX} checks` : undefined} data-testid="flow-preset-check-add" onclick={() => start(null)}>
        <Icon name="plus" size={12} />Add check
      </button>
    {/if}
  </div>
</details>

<style>
  .fpc {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
  }
  .fpc summary {
    padding: 8px 10px;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
    cursor: pointer;
  }
  .fpc summary span {
    font-weight: 400;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fpc-body {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 0 10px 10px;
  }
  .fpc-hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fpc-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
    max-block-size: 280px;
    overflow-y: auto;
  }
  .fpc-row {
    display: flex;
    align-items: center;
    gap: 8px;
    min-block-size: 30px;
    padding-inline: 4px;
    border-radius: var(--radius-s);
  }
  .fpc-row:hover,
  .fpc-row.on {
    background: var(--hover);
  }
  .fpc-kind {
    flex: none;
    inline-size: 84px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fpc-text {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-inline-size: 0;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .fpc-text code {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fpc-form {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
  }
  .fpc-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(140px, 1fr));
    gap: 8px;
  }
  .fpc-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fpc-actions {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .fpc-problem {
    flex: 1;
    font-size: var(--fs-xs);
    color: var(--warning);
  }
  .fpc-add {
    align-self: flex-start;
  }
  .mono {
    font-family: var(--font-mono);
  }
  @media (max-width: 640px) {
    .fpc-kind {
      display: none;
    }
  }
  @media (max-width: 1024px) {
    .fpc :global(.input) {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
