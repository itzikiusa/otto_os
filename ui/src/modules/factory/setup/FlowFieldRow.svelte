<script lang="ts">
  // One setting of a flow: its name and one-line meaning, its control, and
  // Otto's default. A value that differs from `base` is marked in words and
  // has its own Reset. In-range typing applies at once; leaving a box clamps.
  import Switch from '../../../lib/components/Switch.svelte';
  import type { FlowPresetConfig } from '../../../lib/api/types';
  import { defaultWords, emptyWords, fieldWords, getPath, sameValue, type FieldMeta } from '../flowFields';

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
  const whole = $derived(f.kind === 'count' || f.kind === 'tokens');
  const shown = $derived(value == null ? '' : String(Math.round((Number(value) / scale) * 100) / 100));
  const placeholder = $derived(f.nullable ? emptyWords(f, depth) : '');
  const unit = $derived(f.kind === 'minutes' ? 'min' : f.kind === 'tokens' ? 'tokens' : (f.unit ?? ''));

  function parse(raw: string): number | null | undefined {
    const t = raw.trim().replace(/[,_\s]/g, '');
    if (!t) return f.nullable ? null : undefined;
    // 5M / 200k: long token counts are typed the short way.
    const m = /^(\d+(?:\.\d+)?)([km])?$/i.exec(t);
    if (!m) return undefined;
    const n = Number(m[1]) * (m[2]?.toLowerCase() === 'm' ? 1e6 : m[2] ? 1e3 : 1);
    if (whole && !Number.isInteger(n)) return undefined;
    return n;
  }
  function edit(e: Event & { currentTarget: HTMLInputElement }): void {
    const box = e.currentTarget;
    const n = parse(box.value);
    const inRange = n == null || (n >= (f.min ?? 0) && n <= (f.max ?? 1e12));
    if (n !== undefined && inRange) onchange(f.key, n === null ? null : Math.round(n * scale * 1000) / 1000);
    if (e.type !== 'blur') return;
    if (n !== undefined && n !== null && !inRange) {
      onchange(f.key, Math.min(f.max ?? 1e12, Math.max(f.min ?? 0, n)) * scale);
    }
    queueMicrotask(() => (box.value = shown));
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
        <input id="{uid}-c" class="input" inputmode="decimal" dir="ltr" autocomplete="off" value={shown} {placeholder} {disabled} aria-describedby="{uid}-h {uid}-d" data-testid="field-{f.key}" oninput={edit} onblur={edit} />
        {#if unit && (shown || !f.nullable)}<span class="fr-unit">{unit}</span>{/if}
      </span>
    {/if}
    <p class="fr-default" id="{uid}-d">
      {#if changed}
        <span class="fr-changed">Changed from {fieldWords(f, base)}</span>
        <button type="button" class="fr-reset" {disabled} aria-label="Reset {f.label}" data-testid="reset-{f.key}" onclick={() => onchange(f.key, getPath(base, f.key) ?? null)}>Reset</button>
      {:else}
        Default: {defaultWords(f, depth)}{#if f.zeroWord && f.kind !== 'toggle' && f.min === 0 && defaultWords(f, depth).toLowerCase() !== f.zeroWord.toLowerCase()}. 0 means {f.zeroWord}.{/if}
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
