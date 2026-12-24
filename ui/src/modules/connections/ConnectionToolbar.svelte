<script lang="ts">
  import type { Environment } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import { radioKey } from '../../lib/radioKey';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { filterLabel } from './connectionView';
  import type { ListItem } from './connectionRows';

  let {
    query = $bindable(), environment = $bindable(), input = $bindable(),
    kind, section, current, label, env, matches,
    oninput, onkeydown, onfilter, onclearKind, onclearSection, ondetails, onopen,
  }: {
    query: string;
    environment: Environment | '';
    input?: HTMLInputElement;
    kind: string;
    section: string | null;
    current: ListItem | null;
    label: string;
    env: string;
    matches: number;
    oninput(value: string): void;
    onkeydown(e: KeyboardEvent): void;
    onfilter(e: MouseEvent): void;
    onclearKind(): void;
    onclearSection(): void;
    ondetails(item: ListItem): void;
    onopen(item: ListItem): void;
  } = $props();

  const environments = [['', 'Any'], ['dev', 'Development'], ['staging', 'Staging'], ['prod', 'Production']] as const;
  let filterButton = $state<HTMLButtonElement>();
  const searching = $derived(!!query.trim());
</script>

<div class="controls">
  <div class="conn-find" role="search">
    <div class="input-group conn-search-field">
      <Icon name="search" size={16} />
      <input type="search" role="combobox" aria-autocomplete="list" aria-haspopup="grid"
        aria-expanded={searching && matches > 0}
        aria-controls={searching && matches ? 'conn-search-grid' : undefined}
        aria-activedescendant={current ? 'conn-search-opt-' + current.id : undefined}
        bind:this={input} bind:value={query} oninput={e => oninput(e.currentTarget.value)} {onkeydown}
        placeholder={viewport.isPhone ? 'Name or host' : 'Name, host, engine or environment'}
        enterkeyhint="go" aria-label="Search connections" spellcheck="false" dir="auto" />
      {#if viewport.isDesktop && !query}<kbd>/</kbd>{/if}
      {#if current}
        <button class="btn small ghost" aria-label="Details for {label}" aria-haspopup="dialog"
          onclick={() => { input?.focus(); if (current) ondetails(current); }}>Details</button>
      {/if}
    </div>
    <div class="segmented" role="radiogroup" aria-label="Environment">
      {#each environments as [id, name] (id)}
        <button role="radio" aria-checked={environment === id} tabindex={environment === id ? 0 : -1}
          onkeydown={radioKey} onclick={() => environment = id}>{viewport.isPhone && id === 'dev' ? 'Dev' : name}</button>
      {/each}
    </div>
    <button class="icon-btn" bind:this={filterButton} aria-haspopup="menu" aria-label="More filters"
      title="Filter by kind, engine or section, and sort" onclick={onfilter} data-testid="conn-filter">
      <Icon name="filter" size={16} />
    </button>
  </div>
  {#if kind !== 'all' || section !== null}
    <div class="filters">
      {#if kind !== 'all'}
        <button class="chip" onclick={() => { onclearKind(); filterButton?.focus(); }} aria-label="Clear the {filterLabel(kind)} filter">
          {filterLabel(kind)} <Icon name="x" size={12} />
        </button>
      {/if}
      {#if section !== null}
        <button class="chip" onclick={() => { onclearSection(); filterButton?.focus(); }} aria-label="Clear the section filter" title={section}>
          <span class="ellipsis">{section}</span><Icon name="x" size={12} />
        </button>
      {/if}
    </div>
  {/if}
  <span role="status" class="sr-only">{searching ? matches + ' matching connections' : ''}</span>
  {#if current}
    <div class="conn-search-hint">
      <span>{matches} {matches === 1 ? 'match' : 'matches'}</span>
      {#if viewport.isDesktop}<kbd>↑↓ ↵</kbd>{/if}
      <button class="btn ghost small" onclick={() => current && onopen(current)}>
        <span class="ellipsis">Open <strong>{current.name}</strong>{#if label.endsWith(' · ' + current.id.slice(-6)) || label.endsWith(' · ' + current.id)} #{label.split(' · ').at(-1)}{/if}{#if env}{' · '}<span class:prod={current.environment === 'prod'}>{env}</span>{/if}{#if current.destination}{' · '}{current.destination}{/if}{#if current.database}{' · '}{current.database}{/if}</span>
      </button>
    </div>
  {/if}
</div>

<style>
  .controls { display: grid; gap: var(--sp-4); min-inline-size: 0; }
  .conn-find, .filters, .conn-search-hint { display: flex; min-inline-size: 0; align-items: center; gap: var(--sp-4); }
  .conn-find { flex-wrap: wrap; gap: var(--sp-4); }
  .conn-search-field { flex: 16 1 300px; min-inline-size: 0; min-block-size: 34px; padding-inline: var(--sp-5) var(--sp-4); gap: var(--sp-4); }
  .conn-search-field input { font-size: var(--fs-m); }
  .segmented { flex: 0 1 auto; }
  .segmented button { flex: 1 1 auto; min-block-size: 28px; }
  .conn-search-hint button { color: var(--accent-text); }
  .conn-search-hint { color: var(--text-dim); font-size: var(--fs-s); }
  .conn-search-hint { white-space: nowrap; }
  .conn-search-hint button, .filters button { min-inline-size: 0; text-align: start; }
  .prod { color: var(--danger); font-weight: 600; }
  @media (max-width: 1024px), (pointer: coarse) {
    .conn-search-field { min-block-size: 46px; }
    /* The text is 16px on touch through app.css, as in every field (iOS focus zoom). */
    .conn-search-field input { min-block-size: 44px; }
    .controls button { min-inline-size: 44px; min-block-size: 44px; }
    .controls .segmented button { padding-inline: var(--sp-2); }
    .conn-find { gap: var(--sp-3); }
  }
  @media (max-width: 640px) {
    .controls { gap: var(--sp-2); }
    .segmented { flex: 1 1 0; min-inline-size: 0; }
    .conn-search-field { flex-basis: 100%; }
  }
</style>
