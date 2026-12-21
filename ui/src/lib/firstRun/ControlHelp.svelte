<script lang="ts">
  import { tick } from 'svelte';
  let { label, text, control }: { label: string; text: string; control: string } = $props();
  let open = $state(false);
  async function resume() {
    open = false;
    await tick();
    document.getElementById(control)?.focus();
  }
</script>

<button type="button" class="btn small ghost" aria-expanded={open} onclick={() => (open = !open)}>Help with {label}</button>
{#if open}
  <div>{text} <button type="button" class="btn small" onclick={resume}>Return to {label}</button></div>
{/if}
<style>
  div { line-height: 1.5; margin-block: 8px; font-size: var(--fs-s); overflow-wrap: anywhere; }
</style>
