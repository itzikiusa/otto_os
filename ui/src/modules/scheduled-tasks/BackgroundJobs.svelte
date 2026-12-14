<script lang="ts">
  import Switch from '../../lib/components/Switch.svelte';
  let { checked = $bindable(false) }: { checked: boolean } = $props();
  const label = 'Keep background jobs running after success';
</script>

<div class="choice">
  <Switch {checked} {label} onchange={(value) => (checked = value)} />
  <span>{label}</span>
</div>
<p>{checked
  ? 'Otto reports when the shell exits. Background jobs can overlap the next run. Use separate logs for their output.'
  : 'Otto stops background jobs when the shell exits. A failed, stopped or timed-out run always stops them.'}</p>

<style>
  .choice { display: flex; align-items: center; gap: var(--sp-4); font-size: var(--fs-s); }
  p { font-size: var(--fs-s); color: var(--text-dim); margin: 0 0 4px; }
</style>
