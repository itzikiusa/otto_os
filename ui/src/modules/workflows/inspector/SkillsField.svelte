<script lang="ts">
  // An agent step's skills: chips, and "Add skill…" — a filterable list of the
  // skills installed for the step's provider in the shared menu (clamped into
  // the viewport, its own scroll). A skill that isn't installed is a danger
  // chip that says so; saving and importing check the same (no silent skip).
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import type { InspectorOptions } from './options.svelte';
  import { providerName } from '../editor/nodeSummary';
  import { missingSkills } from '../editor/stepRules';

  interface Props {
    skills: string[];
    provider: string;
    pickers: InspectorOptions;
    onchange: (skills: string[] | undefined) => void;
  }
  let { skills, provider, pickers, onchange }: Props = $props();
  let addButton = $state<HTMLButtonElement>();

  $effect(() => pickers.skills.ensure(provider));
  const installed = $derived(pickers.skills.rows(provider));
  const missing = $derived(new Set(missingSkills(skills, installed ? new Set(installed.map((s) => s.name)) : null)));

  function add(e: MouseEvent): void {
    const skillSet = new Set(skills);
    const rows = (installed ?? []).filter((s) => !skillSet.has(s.name));
    ctxMenu.showAt(e.currentTarget as HTMLElement, rows.length
      ? rows.map((s) => ({ label: s.name, hint: s.category || undefined, title: s.description, action: () => onchange([...skills, s.name]) }))
      : [{ label: pickers.skills.loading(provider) ? 'Loading skills…' : `No other skills installed for ${providerName(provider)}`, disabled: true }],
      { filter: rows.length > 8, filterPlaceholder: 'Find a skill…' });
  }

  function remove(name: string): void {
    const remaining = skills.filter((skill) => skill !== name);
    onchange(remaining.length ? remaining : undefined);
    addButton?.focus({ preventScroll: true });
  }
</script>

<div class="sk">
  {#each skills as s (s)}
    <span class="sk-item">
      <Badge tone={missing.has(s) ? 'bad' : 'neutral'} label={s} title={missing.has(s) ? `Not installed for ${providerName(provider)}` : s} />
      <button type="button" class="icon-btn" aria-label="Remove {s}" title="Remove {s}" onclick={() => remove(s)}>
        <Icon name="x" size={12} />
      </button>
    </span>
  {/each}
  <button bind:this={addButton} type="button" class="btn small" aria-haspopup="menu" onclick={add}><Icon name="plus" size={12} />Add skill…</button>
</div>
{#each [...missing] as s (s)}
  <p class="sk-err">{s} isn’t installed for {providerName(provider)} — install it in Settings → Skills, or remove it.</p>
{/each}

<style>
  .sk {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
  }
  .sk-item {
    display: inline-grid;
    grid-template-columns: minmax(0, 1fr) auto;
    align-items: center;
    max-inline-size: 100%;
  }
  .sk-err {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
</style>
