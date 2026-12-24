<script lang="ts">
  import type { WorkflowThreadOptions } from '../../../lib/api/types';
  let { params, onchange }: { params: unknown; onchange: (mode: string) => void } = $props();
  const options = $derived(params as (WorkflowThreadOptions & { continue_from?: string; same_thread?: boolean }) | null);
  const access = $derived(options?.access_mode ?? 'full-access');
</script>

<label class="np-sec ta">
  <span class="np-label">New thread access</span>
  <select aria-label="New thread access" value={access} onchange={(e) => onchange(e.currentTarget.value)}>
    <option value="full-access">Full access</option>
    <option value="auto-accept-edits">Auto-accept edits</option>
    <option value="approval-required">Asks before acting</option>
  </select>
</label>
<p class="node-hint">{access === 'full-access' ? 'The agent can run commands and edit files without asking.' : access === 'auto-accept-edits' ? 'The agent can edit files and may ask before running commands.' : 'The agent asks before actions that need approval.'}
  {#if options?.continue_from || options?.same_thread} A continued thread keeps its original access.{/if}
</p>

<style>
  .ta {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
  }
</style>
