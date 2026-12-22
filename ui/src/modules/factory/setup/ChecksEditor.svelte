<script lang="ts">
  // A flow's standing checks: every run starts with them; the plan links
  // them to tasks and may set one aside with a reason. One inline form adds
  // or edits; an API check may carry its requests instead of a command.
  import type { FlowCheckKind, FlowCheckMethod, FlowCheckPriority, FlowCheckRequest, FlowPresetCheck } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import { safeJsonParse } from '../../../lib/safeJson';
  import { METHOD, presetCheckProblem } from '../flows/flowModel';

  interface Props {
    checks: readonly FlowPresetCheck[];
    base: readonly FlowPresetCheck[];
    disabled?: boolean;
    onchange: (next: FlowPresetCheck[]) => void;
  }
  let { checks, disabled = false, onchange }: Props = $props();

  const MAX = 100;
  const KINDS: Record<FlowCheckKind, { label: string; hint: string }> = {
    command: { label: 'Command', hint: 'Passes when the command exits with 0.' },
    api: { label: 'API', hint: 'Calls your service and checks the answers.' },
    ui: { label: 'Screen', hint: 'An agent opens the page and keeps a screenshot.' },
    metric: { label: 'Measurement', hint: 'A number from a command must reach the target.' },
    inspect: { label: 'Reading the code', hint: 'An agent reads the code and says why it holds.' },
    human: { label: 'You decide', hint: 'The run asks you.' },
  };
  const PRIORITY: Record<FlowCheckPriority, string> = { high: 'High', medium: 'Medium', low: 'Low' };
  const usesCommand = (k: FlowCheckKind): boolean => k === 'command' || k === 'api' || k === 'metric';
  const REQUEST_EXAMPLE = '[{"name": "Health", "method": "GET", "url": "{{base_url}}/health",\n  "assertions": [{"kind": "status", "op": "eq", "value": 200}]}]';
  const id = $props.id();

  interface Draft { title: string; detail: string; kind: FlowCheckKind; priority: FlowCheckPriority; command: string; how: string; expect: string; metricName: string; target: string; unit: string; direction: 'lower' | 'higher'; method: FlowCheckMethod | ''; requests: string }
  let form = $state<{ at: number | null; d: Draft } | null>(null);

  function start(at: number | null): void {
    const c = at === null ? null : checks[at];
    form = {
      at,
      d: {
        title: c?.title ?? '', detail: c?.detail ?? '', kind: c?.kind ?? 'command', priority: c?.priority ?? 'medium', command: c?.command ?? '', how: c?.how ?? '', expect: c?.expect ?? '',
        metricName: c?.metric?.name ?? '', target: c?.metric ? String(c.metric.target) : '', unit: c?.metric?.unit ?? '', direction: c?.metric?.direction ?? 'lower',
        method: c?.method ?? '', requests: c?.requests?.length ? JSON.stringify(c.requests, null, 2) : '',
      },
    };
  }
  const requestsOf = (d: Draft): FlowCheckRequest[] | null => {
    if (d.kind !== 'api' || !d.requests.trim()) return [];
    const v = safeJsonParse<unknown>(d.requests, null);
    return Array.isArray(v) && v.every((r) => r && typeof r === 'object' && typeof (r as FlowCheckRequest).url === 'string' && typeof (r as FlowCheckRequest).name === 'string') ? (v as FlowCheckRequest[]) : null;
  };
  const built = (d: Draft, before: FlowPresetCheck | null): FlowPresetCheck => ({
    ...before,
    title: d.title.trim(),
    detail: d.detail.trim(),
    kind: d.kind,
    priority: d.priority,
    command: usesCommand(d.kind) ? d.command.trim() || null : null,
    how: d.how.trim(),
    expect: d.expect.trim(),
    metric: d.kind === 'metric' ? { ...(before?.metric ?? { baseline: null, best: null }), name: d.metricName.trim(), target: d.target.trim() ? Number(d.target) : NaN, unit: d.unit.trim(), direction: d.direction } : null,
    requests: requestsOf(d) ?? [],
    method: d.method || null,
  });
  const problem = $derived.by(() => {
    if (!form) return null;
    if (requestsOf(form.d) === null) return 'The requests must be a JSON list, each with a name and a url.';
    return presetCheckProblem(built(form.d, null));
  });
  function save(): void {
    if (!form || problem) return;
    const { at, d } = form;
    const c = built(d, at === null ? null : checks[at]);
    onchange(at === null ? [...checks, c] : checks.map((x, i) => (i === at ? c : x)));
    form = null;
  }
  function remove(at: number): void {
    onchange(checks.filter((_, i) => i !== at));
    form = null;
  }
</script>

{#snippet editor()}
  {#if form}
    {@const f = form}
    <div class="ce-form" role="group" aria-label={f.at === null ? 'Add check' : 'Edit check'}>
      <div class="field"><label for="{id}-t">What must be true</label><input id="{id}-t" class="input" dir="auto" maxlength="200" placeholder="All tests pass" bind:value={f.d.title} data-testid="flow-check-title" /></div>
      <div class="ce-grid">
        <div class="field"><label for="{id}-k">Kind</label>
          <select id="{id}-k" class="input" bind:value={f.d.kind}>{#each Object.entries(KINDS) as [k, l] (k)}<option value={k}>{l.label}</option>{/each}</select>
          <span class="hint">{KINDS[f.d.kind].hint}</span></div>
        <div class="field"><label for="{id}-p">Priority</label>
          <select id="{id}-p" class="input" bind:value={f.d.priority}>{#each Object.entries(PRIORITY) as [k, l] (k)}<option value={k}>{l}</option>{/each}</select></div>
        <div class="field"><label for="{id}-m">Proof</label>
          <select id="{id}-m" class="input" bind:value={f.d.method}><option value="">Follows the kind</option>{#each Object.entries(METHOD) as [k, l] (k)}<option value={k}>{l.label}</option>{/each}</select></div>
      </div>
      {#if usesCommand(f.d.kind)}
        <div class="field"><label for="{id}-c">Command</label><input id="{id}-c" class="input mono" dir="ltr" placeholder={f.d.kind === 'metric' ? './bench.sh --json' : 'npm test'} bind:value={f.d.command} data-testid="flow-check-command" /></div>
      {/if}
      {#if f.d.kind === 'metric'}
        <div class="ce-grid">
          <div class="field"><label for="{id}-n">Measurement name</label><input id="{id}-n" class="input mono" dir="ltr" placeholder="p95_ms" bind:value={f.d.metricName} /></div>
          <div class="field"><label for="{id}-g">Target</label><input id="{id}-g" class="input" dir="ltr" inputmode="decimal" placeholder="200" bind:value={f.d.target} /></div>
          <div class="field"><label for="{id}-u">Unit</label><input id="{id}-u" class="input" dir="ltr" placeholder="ms" bind:value={f.d.unit} /></div>
          <div class="field"><label for="{id}-b">Better is</label><select id="{id}-b" class="input" bind:value={f.d.direction}><option value="lower">Lower</option><option value="higher">Higher</option></select></div>
        </div>
      {/if}
      {#if f.d.kind === 'api'}
        <div class="field"><label for="{id}-r">Requests (JSON), instead of a command</label><textarea id="{id}-r" class="input mono grow" style:--min-rows={4} dir="ltr" spellcheck="false" placeholder={REQUEST_EXAMPLE} bind:value={f.d.requests}></textarea>
          <span class="hint">Otto sends them itself, on the port the run started your service on.</span></div>
      {/if}
      <div class="field"><label for="{id}-h">How to judge it</label><textarea id="{id}-h" class="input grow" style:--min-rows={2} dir="auto" bind:value={f.d.how}></textarea></div>
      <div class="field"><label for="{id}-e">Expected result</label><input id="{id}-e" class="input" dir="auto" bind:value={f.d.expect} /></div>
      <div class="field"><label for="{id}-d">Detail</label><textarea id="{id}-d" class="input grow" style:--min-rows={2} dir="auto" bind:value={f.d.detail}></textarea></div>
      <div class="ce-actions">
        <span class="ce-problem" role="status">{problem ?? ''}</span>
        <button type="button" class="btn small" onclick={() => (form = null)}>Cancel</button>
        <button type="button" class="btn small" disabled={!!problem} data-testid="flow-check-save" onclick={save}>{f.at === null ? 'Add check' : 'Done'}</button>
      </div>
    </div>
  {/if}
{/snippet}

<div class="ce" data-testid="flow-edit-checks">
  {#if checks.length}
    <ul>
      {#each checks as c, i (i)}
        <li>
          {#if form?.at === i}{@render editor()}{:else}
            <div class="ce-row">
              <span class="ce-text">
                <span class="ellipsis" dir="auto" title={c.title}>{c.title}</span>
                <span class="ce-meta ellipsis">{KINDS[c.kind]?.label ?? c.kind} · {PRIORITY[c.priority]} priority{#if c.command} · <code dir="ltr">{c.command}</code>{/if}</span>
              </span>
              <button type="button" class="icon-btn" {disabled} aria-label="Edit “{c.title}”" title="Edit" onclick={() => start(i)}><Icon name="edit" size={14} /></button>
              <button type="button" class="icon-btn" {disabled} aria-label="Remove “{c.title}”" title="Remove" onclick={() => remove(i)}><Icon name="trash" size={14} /></button>
            </div>
          {/if}
        </li>
      {/each}
    </ul>
  {:else if !form}
    <p class="ce-empty">No standing checks. The plan still writes its own checks for every run.</p>
  {/if}
  {#if form && form.at === null}
    {@render editor()}
  {:else if !form}
    <button type="button" class="btn small ce-add" disabled={disabled || checks.length >= MAX} title={checks.length >= MAX ? `A flow holds at most ${MAX} checks` : undefined} data-testid="flow-check-add" onclick={() => start(null)}><Icon name="plus" size={12} />Add check</button>
  {/if}
</div>

<style>
  .ce {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .ce-row {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    min-block-size: 44px;
    border-block-end: 1px solid var(--separator);
  }
  .ce-text {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    flex-direction: column;
    font-size: var(--fs-m);
  }
  .ce-meta,
  .ce-empty {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .ce-form {
    padding: var(--sp-5);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .ce-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(150px, 1fr));
    gap: 0 var(--sp-5);
  }
  .ce-actions {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
  }
  .ce-problem {
    flex: 1;
    font-size: var(--fs-s);
    color: var(--warning);
  }
  .ce-add {
    align-self: flex-start;
  }
  .mono {
    font-family: var(--font-mono);
  }
  @media (max-width: 1024px) {
    .ce :global(.input) {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
