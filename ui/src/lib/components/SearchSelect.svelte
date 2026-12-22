<script lang="ts">
  // A select for lists that grow with the user's data (branches, repositories).
  // Up to NATIVE_MAX options it is a plain <select>; past that a native list
  // can't be searched and runs off the screen, so it is a button of the same
  // size that opens the shared filterable menu.
  import { ctxMenu } from '../contextmenu.svelte';
  import Icon from './Icon.svelte';

  const NATIVE_MAX = 20;
  const MENU_ROWS = 200;

  interface Option { value: string; label: string }
  interface Props {
    id: string;
    value: string;
    options: readonly Option[];
    onchange: (value: string) => void;
    /** What one option is, for the search field: "Filter branches…". */
    noun: string;
    /** Shown while nothing (or an option that is gone) is selected. */
    placeholder?: string;
    disabled?: boolean;
    title?: string;
    class?: string;
  }
  let { id, value, options, onchange, noun, placeholder = 'Choose…', disabled = false, title, class: klass = 'input' }: Props = $props();
  const current = $derived(options.find((o) => o.value === value)?.label ?? '');

  function openMenu(e: MouseEvent): void {
    ctxMenu.show(e, options.map((o) => ({ label: o.label, checked: o.value === value, action: () => onchange(o.value) })), {
      filter: true,
      filterPlaceholder: `Filter ${noun}…`,
      maxVisible: MENU_ROWS,
    });
  }
</script>

{#if options.length <= NATIVE_MAX}
  <select {id} class={klass} {value} {disabled} {title} onchange={(e) => onchange(e.currentTarget.value)}>
    {#if !current}<option {value} disabled>{options.length ? placeholder : `No ${noun} found`}</option>{/if}
    {#each options as o (o.value)}<option value={o.value}>{o.label}</option>{/each}
  </select>
{:else}
  <button type="button" {id} class="ss-button {klass}" {disabled} title={title ?? current} aria-haspopup="menu" onclick={openMenu}>
    <span class="ss-value" class:empty={!current} dir="auto">{current || placeholder}</span>
    <Icon name="chevronDown" size={12} />
  </button>
{/if}

<style>
  .ss-button {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    inline-size: 100%;
    min-inline-size: 0;
    text-align: start;
    cursor: pointer;
  }
  .ss-button:disabled { cursor: default; }
  .ss-value { flex: 1; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .ss-value.empty { color: var(--text-dim); }
</style>
