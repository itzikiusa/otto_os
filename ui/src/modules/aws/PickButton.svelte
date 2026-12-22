<script lang="ts" module>
  export interface PickOption {
    value: string;
    label?: string;
    /** Dim trailing words: a region's name, why a workgroup is off. */
    hint?: string;
    disabled?: boolean;
  }
</script>

<script lang="ts">
  // A dropdown for lists too long to scan (regions, workgroups, databases):
  // shows the current value and opens the shared, searchable menu.
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';

  interface Props {
    label: string;
    value: string;
    options: PickOption[];
    onpick: (value: string) => void;
    /** Shown while nothing is chosen. */
    placeholder?: string;
    /** Fill the form column instead of hugging the value. */
    block?: boolean;
    disabled?: boolean;
    title?: string;
  }
  let { label, value, options, onpick, placeholder = 'Choose…', block = false, disabled = false, title }: Props = $props();

  const current = $derived(options.find((o) => o.value === value));
  const text = $derived(current ? (current.label ?? current.value) : value || placeholder);

  let seq = $state(-1);
  const expanded = $derived(ctxMenu.open && seq === ctxMenu.seq);

  function open(e: MouseEvent): void {
    ctxMenu.showAt(
      e.currentTarget as HTMLElement,
      options.map((o) => ({
        label: o.label ?? o.value,
        hint: o.hint,
        searchText: `${o.value} ${o.hint ?? ''}`,
        checked: o.value === value,
        disabled: o.disabled,
        action: () => { if (o.value !== value) onpick(o.value); },
      })),
      { filter: options.length > 8, filterPlaceholder: `Find a ${label.toLowerCase()}…`, wide: true },
    );
    seq = ctxMenu.seq;
  }
</script>

<button
  type="button"
  class="pick"
  class:block
  disabled={disabled || !options.length}
  aria-haspopup="menu"
  aria-expanded={expanded}
  aria-label="{label}: {text}"
  title={title ?? (options.length ? `${label}: ${text}` : `No ${label.toLowerCase()} to choose`)}
  onclick={open}
>
  <span class="text">{text}{#if block && current?.hint}<span class="hint">{` — ${current.hint}`}</span>{/if}</span>
  <Icon name="chevronDown" size={12} />
</button>

<style>
  .pick {
    display: inline-flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    min-width: 0;
    max-width: 240px;
    height: 26px;
    padding: 0 8px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-m);
    background: var(--bg);
    color: var(--text);
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .pick.block {
    width: 100%;
    max-width: none;
    height: 30px;
    font-size: var(--fs-m);
  }
  .pick:hover:not(:disabled) {
    background: var(--hover);
  }
  .pick:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .text {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .hint {
    color: var(--text-dim);
  }
</style>
