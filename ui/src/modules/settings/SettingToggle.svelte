<script lang="ts">
  import type { Snippet } from 'svelte';
  import Switch from '../../lib/components/Switch.svelte';

  interface Props {
    label: string;
    /** One dim line under the label (or pass `children` for rich text). */
    hint?: string;
    checked: boolean;
    disabled?: boolean;
    /** Tooltip — say WHY when disabled. */
    title?: string;
    onchange: (checked: boolean) => void | Promise<void>;
    testid?: string;
    id?: string;
    accessibleLabel?: string;
    children?: Snippet;
    actions?: Snippet;
  }
  let { label, hint, checked, disabled = false, title, onchange, testid, id, accessibleLabel, children, actions }: Props = $props();
  const uid = $props.id();
  const controlId = $derived(id ?? `${uid}-switch`);
  const hintId = `${uid}-hint`;

  // Switch owns the button. Keep Settings labels, descriptions and test hooks
  // attached to the control itself.
  function describeSwitch(host: HTMLElement): void {
    const button = host.querySelector('button');
    if (!button) return;
    $effect(() => {
      button.id = controlId;
      if (children || hint) button.setAttribute('aria-describedby', hintId);
      else button.removeAttribute('aria-describedby');
      if (testid) button.dataset.testid = testid;
      else delete button.dataset.testid;
    });
  }
</script>

<div class="st" class:disabled {title}>
  <div class="st-text">
    <label class="st-label" for={controlId}>{label}</label>
    {#if children}
      <span class="st-hint" id={hintId}>{@render children()}</span>
    {:else if hint}
      <span class="st-hint" id={hintId}>{hint}</span>
    {/if}
  </div>
  {@render actions?.()}
  <span class="st-switch" {@attach describeSwitch}>
    <Switch {checked} {disabled} {title} label={accessibleLabel ?? label} {onchange} />
  </span>
</div>

<style>
  .st {
    display: flex;
    align-items: center;
    gap: 12px;
    padding-block: 8px;
  }
  .st-text {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .st-label {
    font-size: var(--fs-m);
    color: var(--text);
    line-height: 1.35;
    cursor: pointer;
  }
  .st.disabled .st-label {
    color: var(--text-dim);
    cursor: default;
  }
  .st-hint {
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .st-hint :global(code) {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
  .st-switch {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: flex-end;
  }
  @media (pointer: coarse) {
    .st {
      min-block-size: var(--hit-min);
    }
    .st-switch {
      min-inline-size: var(--hit-min);
      min-block-size: var(--hit-min);
    }
    .st-switch :global(button::before) {
      content: '';
      position: absolute;
      inset-block: calc((17px - var(--hit-min)) / 2);
      inset-inline: calc((30px - var(--hit-min)) / 2);
    }
  }
</style>
