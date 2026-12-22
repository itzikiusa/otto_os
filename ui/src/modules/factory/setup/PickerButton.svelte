<script lang="ts">
  // The closed state of a searchable picker: what is chosen, its dim second
  // line, and a chevron. Looks and focuses like an input.
  import Icon, { type IconName } from '../../../lib/components/Icon.svelte';
  interface Props {
    /** Read before the value: "Repository: app". */
    label: string;
    title: string;
    detail?: string | null;
    path?: boolean;
    icon?: IconName;
    placeholder?: boolean;
    open: boolean;
    disabled?: boolean;
    testid?: string;
    /** The id of what is wrong with the choice; the button is then marked. */
    describedby?: string;
    el?: HTMLButtonElement;
    onclick: () => void;
  }
  let { label, title, detail = null, path = false, icon, placeholder = false, open, disabled = false, testid, describedby, el = $bindable(), onclick }: Props = $props();
</script>

<button bind:this={el} type="button" class="pb" class:two={!!detail} class:bad={!!describedby} aria-describedby={describedby} aria-haspopup="dialog" aria-expanded={open} title={detail ?? title} {disabled} data-testid={testid} {onclick}
  onkeydown={(e) => { if (e.key === 'ArrowDown' && !open) { e.preventDefault(); onclick(); } }}>
  {#if icon}<Icon name={icon} size={16} />{/if}
  <span class="pb-text">
    <span class="sr-only">{label}: </span>
    <span class="ellipsis" class:dim={placeholder} dir="auto">{title}</span>
    {#if detail}<span class="pb-detail ellipsis" class:path dir={path ? 'rtl' : 'auto'}>{#if path}<bdi dir="ltr">{detail}</bdi>{:else}{detail}{/if}</span>{/if}
  </span>
  <Icon name="chevronDown" size={14} />
</button>

<style>
  .pb {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    flex: 1;
    inline-size: 100%;
    min-inline-size: 0;
    min-block-size: 32px;
    padding: var(--sp-2) var(--sp-4);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
    transition: border-color var(--dur-fast) ease-out, box-shadow var(--dur-fast) ease-out;
  }
  .pb.two {
    min-block-size: 44px;
  }
  .pb:hover:not(:disabled) {
    background: color-mix(in srgb, var(--surface-2), var(--text) 4%);
  }
  .pb:focus-visible,
  .pb[aria-expanded='true'] {
    outline: none;
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .pb.bad {
    border-color: var(--danger);
  }
  .pb:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .pb :global(svg) {
    flex: none;
    color: var(--text-dim);
  }
  .pb-text {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    flex-direction: column;
  }
  .pb-detail {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  /* A long path keeps its end (the part that tells folders apart): the line
     runs right to left, so the … falls on its start. */
  .pb-detail.path {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    text-align: end;
  }
  :global([dir='rtl']) .pb-detail.path {
    text-align: start;
  }
  .dim {
    color: var(--text-dim);
  }
  @media (max-width: 640px) {
    .pb {
      min-block-size: 44px;
    }
  }
</style>
