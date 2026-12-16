<script lang="ts">
  import { tick } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { focusAfterRowRemoval } from '../../lib/rowFocus';
  import type { ApiKeyVal } from '../../lib/api/types';
  import { COMMON_HEADERS, headerValues } from './builderHelpers';

  interface Props {
    which: 'headers' | 'query';
    rows: ApiKeyVal[];
    onchange: (rows: ApiKeyVal[]) => void;
  }
  let { which, rows, onchange }: Props = $props();
  const uid = $props.id();
  const header = $derived(which === 'headers');
  const noun = $derived(header ? 'Header' : 'Parameter');
  const empty = { enabled: true, key: '', value: '' };
  // Until typing starts, the first line is only a visual affordance. It
  // must never dirty the tab, participate in a send, or enter persistence.
  const shown = $derived(rows.length ? rows : [empty]);
  let focusedKey = $state('');
  let list: HTMLDivElement;

  function edit(i: number, patch: Partial<ApiKeyVal>): void {
    onchange(shown.map((row, index) => index === i ? { ...row, ...patch } : row));
  }
  function remove(i: number): void {
    onchange(rows.filter((_, index) => index !== i));
    void focusAfterRowRemoval(list, i, '.kv-key');
  }
  async function add(): Promise<void> {
    const index = rows.length;
    if (index) onchange([...rows, { ...empty }]);
    await tick();
    list?.querySelectorAll<HTMLInputElement>('.kv-key')[index]?.focus();
  }
</script>

<div class="kv-list" bind:this={list}>
  {#if header}
    <datalist id="{uid}-keys">{#each COMMON_HEADERS as h (h)}<option value={h}></option>{/each}</datalist>
    <datalist id="{uid}-values">{#each headerValues(focusedKey) as v (v)}<option value={v}></option>{/each}</datalist>
  {/if}
  <div class="kv-head" aria-hidden="true"><span>{noun}</span><span>Value</span></div>
  {#each shown as row, i (i)}
    {@const preview = !rows.length}
    <div class="kv-row" class:off={row.enabled === false}>
      <label class="enabled" title={row.enabled === false ? 'Include when sending' : 'Exclude when sending'}>
        <input type="checkbox" disabled={preview} checked={!preview && row.enabled !== false}
          aria-label="Send {row.key || 'this row'}" onchange={e => edit(i, { enabled: e.currentTarget.checked })} />
      </label>
      <input dir="ltr" class="kv-key mono" placeholder={header ? 'Accept' : 'page'} aria-label="{noun} name" value={row.key}
        list={header ? uid + '-keys' : undefined} autocomplete="off" spellcheck="false"
        oninput={e => edit(i, { key: e.currentTarget.value })} />
      <input dir="ltr" class="kv-val mono" placeholder={header ? 'application/json' : '2'} aria-label="Value" value={row.value}
        list={header ? uid + '-values' : undefined} autocomplete="off" spellcheck="false"
        onfocus={() => { if (header) focusedKey = row.key; }}
        oninput={e => edit(i, { value: e.currentTarget.value })} />
      {#if !preview}
        {@const label = 'Remove ' + noun.toLowerCase() + ' ' + (row.key || i + 1)}
        <button class="icon-btn" data-remove-row title={label} aria-label={label} onclick={() => remove(i)}><Icon name="x" size={13} /></button>
      {/if}
    </div>
  {/each}
</div>
<button class="btn small ghost add-row" onclick={add}><Icon name="plus" size={12} />Add {header ? 'header' : 'param'}</button>

<style>
  .kv-list { --control: 32px; border: 1px solid var(--border); border-radius: var(--radius-m); overflow: hidden; }
  .kv-head, .kv-row { display: grid; grid-template-columns: var(--control) minmax(0, 2fr) minmax(0, 3fr) var(--control); align-items: center; }
  .kv-head { background: var(--surface-2); font-size: var(--fs-s); font-weight: 500; color: var(--text-dim); padding-block: var(--sp-2); }
  .kv-head span { padding-inline-start: 8px; }
  .kv-head span:first-child { grid-column: 2; }
  .kv-row { border-block-start: 1px solid var(--separator); }
  .enabled { display: grid; place-content: center; block-size: 100%; accent-color: var(--accent); cursor: pointer; }
  .kv-key, .kv-val { padding-inline: 8px; font-size: var(--fs-s); border: 0; min-inline-size: 0; inline-size: 100%; block-size: var(--control); background: transparent; color: var(--text); }
  .kv-row input::placeholder { color: var(--text-dim); opacity: 1; }
  .kv-key { border-inline-end: 1px solid var(--separator); }
  .kv-row.off :is(.kv-key, .kv-val) { text-decoration: line-through; color: var(--text-dim); }
  .kv-row :is(.kv-key, .kv-val, button):focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .kv-row button { inline-size: var(--control); block-size: var(--control); }
  .add-row { align-self: flex-start; }
  @media (pointer: coarse), (max-width: 640px) {
    .kv-list { --control: 44px; }
    .add-row { min-block-size: 44px; }
  }
</style>
