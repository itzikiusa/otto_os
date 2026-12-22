<script lang="ts" generics="T extends string">
  // One choice of a few, with a line under it that says what the chosen one means.
  interface Props {
    label: string;
    options: readonly { id: T; label: string; hint?: string }[];
    value: T;
    disabled?: boolean;
    testid?: string;
    /** After the hint: "(workspace default)". */
    note?: string;
    onchange: (v: T) => void;
  }
  let { label, options, value, disabled = false, testid, note = '', onchange }: Props = $props();
  const uid = $props.id();
  const hint = $derived(options.find((o) => o.id === value)?.hint ?? '');
</script>

<div class="field sg">
  <span class="field-label" id="{uid}-l">{label}</span>
  <div class="segmented" role="group" aria-labelledby="{uid}-l" data-testid={testid}>
    {#each options as o (o.id)}
      <button type="button" class:active={o.id === value} aria-pressed={o.id === value} {disabled} onclick={() => onchange(o.id)}>{o.label}</button>
    {/each}
  </div>
  {#if hint || note}<span class="hint">{hint} {note}</span>{/if}
</div>

<style>
  .sg .segmented {
    align-self: flex-start;
    max-inline-size: 100%;
    flex-wrap: wrap;
  }
  .sg .segmented > button {
    block-size: 26px;
    font-size: var(--fs-m);
  }
  .sg .hint {
    font-size: var(--fs-s);
  }
  @media (max-width: 640px) {
    .sg .segmented {
      align-self: stretch;
    }
    .sg .segmented > button {
      flex: 1 1 auto;
      min-block-size: 44px;
    }
  }
</style>
