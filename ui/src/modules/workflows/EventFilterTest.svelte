<script lang="ts">
  import { exampleEvent, testEventFilter } from './triggerDelivery';
  let { kind, filter, workspace }: { kind: string; filter: string; workspace: string | null | undefined } = $props();
  let sample = $state<string>();
  const value = $derived(sample ?? exampleEvent(kind));
</script>

<details>
  <summary>Test with a sample event</summary>
  <label>Sample JSON
    <textarea dir="ltr" rows="6" spellcheck="false" {value} oninput={(e) => sample = e.currentTarget.value}></textarea>
  </label>
  <span role="status">{testEventFilter(kind, filter, value, workspace)}</span>
  <p>Checked locally. Nothing is saved or run.</p>
</details>

<style>
  details { font-size: var(--fs-s); overflow-wrap: anywhere; }
  summary { cursor: pointer; color: var(--accent-text); }
  label { display: grid; gap: 4px; margin-block: 6px; }
  textarea {
    min-inline-size: 0;
    resize: vertical;
    padding: 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font: var(--fs-s) var(--font-mono);
    background: var(--surface-2);
    color: var(--text);
  }
  p { margin: 2px 0; color: var(--text-dim); font-size: var(--fs-xs); }
</style>
