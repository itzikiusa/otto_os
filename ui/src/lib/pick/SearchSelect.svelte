<script lang="ts" module>
  export interface SelectOption {
    value: string;
    label: string;
    /** Dim trailing words on the menu row (a branch, an owner); also searched. */
    hint?: string;
    title?: string;
    disabled?: boolean;
    /** Stays in the menu whatever is typed ("Custom path…"). */
    pinned?: boolean;
  }
  /** Past this many choices, a plain list is slower to scan than to filter. */
  export const SEARCH_FROM = 12;
  /** A list index or a ULID: typing "1" must not match every row's id. */
  const OPAQUE = /^(\d+|[0-9A-HJKMNP-TV-Z]{26})$/;
</script>

<script lang="ts">
  // One choice out of a data-driven list (repositories, projects, workflows).
  // A short list is the native <select>; a long one opens the shared, clamped
  // menu with a filter. A stored value that left the list stays shown.
  import Icon from '../components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../contextmenu.svelte';

  interface Props {
    value: string;
    options: readonly SelectOption[];
    onchange: (value: string) => void;
    /** The row for "nothing chosen" ('' value). Omit when one must be chosen. */
    empty?: string;
    /** What the choices are, for the filter: "Filter repositories…". */
    noun?: string;
    /** What a value missing from the list is called ("(not in this workspace)"). */
    missing?: string;
    id?: string;
    disabled?: boolean;
    title?: string;
    ariaLabel?: string;
    testid?: string;
    invalid?: boolean;
    describedby?: string;
    class?: string;
  }
  let { value, options, onchange, empty, noun = 'choices', missing = 'not in the list', id, disabled = false, title, ariaLabel, testid, invalid, describedby, class: klass = '' }: Props = $props();

  const rows = $derived.by<SelectOption[]>(() => {
    const all = empty === undefined ? [...options] : [{ value: '', label: empty }, ...options];
    if (value && !all.some((o) => o.value === value)) all.push({ value, label: `${value} (${missing})` });
    return all;
  });
  const current = $derived(rows.find((o) => o.value === value));
  const long = $derived(options.length > SEARCH_FROM);
  // The button stands in for a <select>, so it carries a select's error state.
  // Spread, because Svelte's check knows aria-invalid only on form controls.
  const errorState = $derived(invalid ? { 'aria-invalid': true } : {});
  let seq = $state(-1);
  const expanded = $derived(ctxMenu.open && seq === ctxMenu.seq);

  function open(e: MouseEvent): void {
    const items: MenuItem[] = rows.map((o) => ({
      label: o.label, hint: o.hint, searchText: `${OPAQUE.test(o.value) ? '' : o.value} ${o.hint ?? ''}`, title: o.title, disabled: o.disabled,
      checked: o.value === value, pinned: o.pinned || o.value === '',
      action: () => { if (o.value !== value) onchange(o.value); },
    }));
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { filter: true, filterPlaceholder: `Filter ${noun}…`, maxVisible: 200, wide: true });
    seq = ctxMenu.seq;
  }
</script>

{#if long}
  <button type="button" {id} class="input ss {klass}" {disabled} title={title ?? current?.label} aria-label={ariaLabel ? `${ariaLabel}: ${current?.label ?? 'none'}` : undefined}
    aria-haspopup="menu" aria-expanded={expanded} aria-describedby={describedby} {...errorState} data-testid={testid} data-value={value} onclick={open}>
    <span class="ss-label" class:dim={!value} dir="auto">{current?.label ?? 'Choose…'}</span><Icon name="chevronDown" size={12} />
  </button>
{:else}
  <select {id} class="input ss {klass}" {value} {disabled} {title} aria-label={ariaLabel} data-testid={testid} aria-invalid={invalid} aria-describedby={describedby}
    onchange={(e) => onchange(e.currentTarget.value)}>
    {#if !current}<option value={value} disabled>{options.length ? 'Choose…' : `No ${noun} found`}</option>{/if}
    {#each rows as o (o.value)}<option value={o.value} disabled={o.disabled} title={o.title}>{o.label}{o.hint ? ` · ${o.hint}` : ''}</option>{/each}
  </select>
{/if}

<style>
  .ss {
    inline-size: 100%;
    min-inline-size: 0;
  }
  button.ss {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    font: inherit;
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  button.ss:disabled {
    cursor: default;
  }
  .ss-label {
    flex: 1;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dim {
    color: var(--text-dim);
  }
</style>
