<script lang="ts">
  // One setting of a flow: its name and one-line meaning, its control, and
  // Otto's default. A value that differs from `base` is marked in words and
  // has its own Reset. The range is on screen, and a number outside it is said
  // here and stops Save: it is never changed behind the person's back.
  import Switch from '../../../lib/components/Switch.svelte';
  import type { FlowPresetConfig } from '../../../lib/api/types';
  import { announceShown } from '../../../lib/announce.svelte';
  import { defaultWords, emptyWords, fieldProblem, fieldWords, getPath, rangeWords, sameValue, type FieldMeta } from '../flowFields';

  interface Props {
    field: FieldMeta;
    config: FlowPresetConfig;
    /** What Reset goes back to (the flow's own value, or the saved one). */
    base: FlowPresetConfig;
    disabled?: boolean;
    onchange: (path: string, value: unknown) => void;
  }
  let { field: f, config, base, disabled = false, onchange }: Props = $props();
  const uid = $props.id();

  const value = $derived(getPath(config, f.key));
  const changed = $derived(!sameValue(value, getPath(base, f.key)));
  const depth = $derived(config.depth ?? 'standard');
  const scale = $derived(f.kind === 'minutes' ? 60 : 1);
  const plain = $derived(value == null || Number.isNaN(value) ? '' : String(Math.round((Number(value) / scale) * 100) / 100));
  const placeholder = $derived(f.nullable ? emptyWords(f, depth) : '');
  const unit = $derived(f.kind === 'minutes' ? 'min' : f.kind === 'tokens' ? 'tokens' : (f.unit ?? ''));

  /** null = left empty, NaN = not a number. */
  function parse(raw: string): number | null {
    const t = raw.trim().replace(/[,_\s]/g, '');
    if (!t) return f.nullable ? null : NaN;
    // 5M / 200k: long token counts are typed the short way.
    const m = /^(-?\d+(?:\.\d+)?)([km])?$/i.exec(t);
    if (!m) return NaN;
    const n = Number(m[1]) * (m[2]?.toLowerCase() === 'm' ? 1e6 : m[2] ? 1e3 : 1) * scale;
    return f.kind === 'minutes' ? Math.round(n) : n; // Budgets are whole seconds.
  }
  /** What is in the box, as typed, while it still says the value ("5M", "12x"). */
  let typed = $state<string | null>(null);
  let focused = $state(false);
  const shown = $derived(typed !== null && sameValue(parse(typed), value) ? typed : plain);
  const problem = $derived(fieldProblem(f, value));
  // Half a number is not an error yet; one already too large is.
  const said = $derived(problem && (!focused || Number(value) / scale > (f.max ?? Infinity)) ? problem : null);
  const range = $derived(rangeWords(f));
  function edit(raw: string): void {
    typed = raw;
    onchange(f.key, parse(raw));
  }
  function leave(): void {
    focused = false;
    if (!problem) typed = null;
  }
</script>

<div class="fr" class:changed data-field={f.key}>
  <div class="fr-text">
    <label class="fr-label" for="{uid}-c">{f.label}</label>
    <p class="fr-hint" id="{uid}-h">{f.hint}</p>
  </div>
  <div class="fr-control">
    {#if f.kind === 'toggle'}
      <Switch checked={value === true} label={f.label} {disabled} onchange={(v) => onchange(f.key, v)} />
    {:else if f.kind === 'choice'}
      <select id="{uid}-c" class="input" value={String(value ?? f.def ?? '')} {disabled} aria-describedby="{uid}-h" data-testid="field-{f.key}" onchange={(e) => onchange(f.key, e.currentTarget.value)}>
        {#each f.choices ?? [] as c (c.value)}<option value={c.value}>{c.label}</option>{/each}
      </select>
    {:else}
      <span class="fr-num">
        <input id="{uid}-c" class="input" inputmode="decimal" dir="ltr" autocomplete="off" value={shown} {placeholder} {disabled} aria-describedby="{uid}-h {uid}-d{said ? ` ${uid}-p` : ''}" aria-invalid={!!said} data-testid="field-{f.key}" oninput={(e) => edit(e.currentTarget.value)} onfocus={() => (focused = true)} onblur={leave} />
        {#if unit && (shown || !f.nullable)}<span class="fr-unit">{unit}</span>{/if}
      </span>
    {/if}
    {#if said}<p class="field-error fr-problem" id="{uid}-p" use:announceShown={{ text: `${f.label}: ${said}`, assertive: true }} data-testid="problem-{f.key}">{said}</p>{/if}
    <p class="fr-default" id="{uid}-d">
      {#if changed}
        <span class="fr-changed">Changed from {fieldWords(f, base)}</span>{range ? `. ${range}.` : ''}
        <button type="button" class="fr-reset" {disabled} aria-label="Reset {f.label}" data-testid="reset-{f.key}" onclick={() => onchange(f.key, getPath(base, f.key) ?? null)}>Reset</button>
      {:else}
        {range ? `${range}. ` : ''}Default: {defaultWords(f, depth)}{#if f.zeroWord && f.kind !== 'toggle' && f.min === 0 && defaultWords(f, depth).toLowerCase() !== f.zeroWord.toLowerCase()}. 0 means {f.zeroWord}.{/if}
      {/if}
    </p>
  </div>
</div>

<style>
  .fr {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(190px, 260px);
    gap: var(--sp-2) var(--sp-7);
    align-items: start;
    padding-block: var(--sp-5);
    border-block-start: 1px solid var(--separator);
  }
  .fr-label {
    font-size: var(--fs-m);
    font-weight: 500;
    color: var(--text);
  }
  .fr-hint,
  .fr-default {
    margin: var(--sp-1) 0 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .fr-problem {
    font-size: var(--fs-s);
    color: var(--danger);
    margin: var(--sp-1) 0 0;
  }
  .fr-num {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
  }
  .fr-num :global(.input) {
    flex: 1;
    min-inline-size: 0;
    font-variant-numeric: tabular-nums;
  }
  .fr-control :global(select.input) {
    inline-size: 100%;
  }
  .fr-unit {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .fr-changed {
    color: var(--accent-text);
  }
  .fr-reset {
    border: 0;
    padding: 0 var(--sp-2);
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    text-decoration: underline;
    cursor: pointer;
  }
  @container cfg (max-width: 560px) {
    .fr {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  @media (max-width: 1024px) {
    .fr :global(.input) {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
