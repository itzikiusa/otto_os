<script lang="ts">
  // The name/value pairs of a message: headers, attributes or properties,
  // whatever the broker calls them. Only SQS gives each one a type.
  import { tick } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import type { MessageField } from '../../../lib/api/types';
  import { focusAfterRowRemoval } from '../../../lib/rowFocus';

  interface Props { noun: string; typed: boolean; rows: MessageField[]; onchange: (rows: MessageField[]) => void }
  let { noun, typed, rows, onchange }: Props = $props();
  let list: HTMLDivElement;
  // An empty list still shows where to type: one row, sent once it holds text.
  const shown = $derived(rows.length ? rows : [{ key: '', value: '', enabled: true } as MessageField]);

  function edit(i: number, patch: Partial<MessageField>): void {
    onchange(shown.map((row, at) => (at === i ? { ...row, ...patch } : row)));
  }
  function remove(i: number): void {
    onchange(rows.filter((_, at) => at !== i));
    void focusAfterRowRemoval(list, i, '.field-name');
  }
  async function add(): Promise<void> {
    const at = rows.length;
    onchange([...rows, { key: '', value: '', enabled: true }]);
    await tick();
    list?.querySelectorAll<HTMLInputElement>('.field-name')[at]?.focus();
  }
</script>

<div class="fields" class:typed bind:this={list}>
  <div class="head" aria-hidden="true"><span>{noun}</span>{#if typed}<span>Type</span>{/if}<span>Value</span></div>
  {#each shown as row, i (i)}
    {@const preview = !rows.length}
    {@const named = row.key || `${noun.toLowerCase()} ${i + 1}`}
    <div class="one" class:off={!row.enabled}>
      <label class="on" title={row.enabled ? 'Exclude when sending' : 'Include when sending'}>
        <input type="checkbox" disabled={preview} checked={!preview && row.enabled} aria-label="Send {named}" onchange={(e) => edit(i, { enabled: e.currentTarget.checked })} />
      </label>
      <input class="field-name mono" dir="ltr" aria-label="{noun} name" placeholder="name" value={row.key} spellcheck="false" autocomplete="off"
        oninput={(e) => edit(i, { key: e.currentTarget.value })} />
      {#if typed}
        <select aria-label="Type of {named}" value={row.type || 'String'} onchange={(e) => edit(i, { type: e.currentTarget.value })}>
          <option value="String">String</option><option value="Number">Number</option><option value="Binary">Binary (base64)</option>
        </select>
      {/if}
      <input class="mono" dir="ltr" aria-label="Value of {named}" placeholder="value" value={row.value} spellcheck="false" autocomplete="off"
        oninput={(e) => edit(i, { value: e.currentTarget.value })} />
      {#if !preview}<button type="button" class="icon-btn" data-remove-row title="Remove {named}" aria-label="Remove {named}" onclick={() => remove(i)}><Icon name="x" size={13} /></button>{/if}
    </div>
  {/each}
</div>
<button type="button" class="btn small ghost add" onclick={add}><Icon name="plus" size={12} />Add {noun.toLowerCase()}</button>

<style>
  .fields { --control: 32px; border: 1px solid var(--border); border-radius: var(--radius-m); overflow: hidden; }
  .head, .one { display: grid; grid-template-columns: var(--control) minmax(0, 2fr) minmax(0, 3fr) var(--control); align-items: center; }
  .typed :is(.head, .one) { grid-template-columns: var(--control) minmax(0, 2fr) minmax(84px, 1fr) minmax(0, 3fr) var(--control); }
  .head { padding-block: var(--sp-2); background: var(--surface-2); font-size: var(--fs-s); font-weight: 500; color: var(--text-dim); }
  .head span { padding-inline-start: 8px; }
  .head span:first-child { grid-column: 2; }
  .one { border-block-start: 1px solid var(--separator); }
  .on { display: grid; place-content: center; block-size: 100%; accent-color: var(--accent); cursor: pointer; }
  .one > :is(input, select) { padding-inline: 8px; font-size: var(--fs-s); border: 0; min-inline-size: 0; inline-size: 100%; block-size: var(--control); background: transparent; color: var(--text); }
  .one > :is(.field-name, select) { border-inline-end: 1px solid var(--separator); }
  .one > input::placeholder { color: var(--text-dim); opacity: 1; }
  .one.off > input { text-decoration: line-through; color: var(--text-dim); }
  .one > :is(input, select, button):focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .one button { inline-size: var(--control); block-size: var(--control); }
  .add { align-self: flex-start; }
  @media (max-width: 640px), (pointer: coarse) {
    .fields { --control: 44px; }
    .add { min-block-size: 44px; }
  }
</style>
