<script lang="ts">
  // Native CLI launch is explicit and local to this one new thread. The
  // structured composer's access chip cannot describe the CLI's settings.
  import Modal from '../../../lib/components/Modal.svelte';
  import { harnessLabel, terminalTakesEffort } from '../../../lib/providerRegistry';
  import { formatEffortShort, supportsEffortSelection, type EffortLevel } from '../../../lib/providerModels';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { providerAccounts } from '../../../lib/stores/providerAccounts.svelte';
  import { threadAccessDefault } from '../threadAccessDefault.svelte';

  let { provider, cwd, model, effort, accountId, message, problem, onclose, onstart }: {
    provider: string;
    cwd: string;
    model: string | null;
    effort: EffortLevel | null;
    accountId: string;
    message: string;
    problem: string | null;
    onclose: () => void;
    onstart: (message: string, effort: EffortLevel | null) => void;
  } = $props();
  const account = $derived(accountId ? providerAccounts().find(a => a.id === accountId)?.label ?? 'Named account' : 'Default login');
  const acceptsEffort = $derived(terminalTakesEffort(provider, auth.meta, supportsEffortSelection(provider, auth.meta)));
  const name = $derived(harnessLabel(provider));
</script>

<Modal title="Start a terminal thread" width={520} {onclose}>
  <div class="review" data-testid="stage-terminal-review">
    <p>Run {name} in its interactive terminal. Answer requests and follow progress there.</p>
    <dl>
      <dt>Folder</dt><dd dir="auto">{cwd || 'Home folder'}</dd>
      <dt>Login</dt><dd dir="auto">{account}</dd>
      <dt>Model</dt><dd dir="auto">{model ?? 'CLI default'}</dd>
      {#if effort}<dt>Effort</dt><dd>{acceptsEffort ? formatEffortShort(effort) : 'CLI default (no effort option)'}</dd>{/if}
    </dl>
    {#if message}
      <details>
        <summary>Opening message</summary>
        <pre dir="auto">{message}</pre>
      </details>
    {:else}
      <p class="note">The terminal opens with an empty prompt.</p>
    {/if}
    {#if problem}
      <p class="caution">{problem}</p>
    {:else}
      <p class="caution">{threadAccessDefault.skipPermissions === false
        ? 'The CLI controls permissions in this thread. Check its prompts before allowing changes.'
        : 'The CLI can run commands and edit files without asking. The chat access setting applies only to structured conversations.'}</p>
    {/if}
  </div>
  {#snippet footer()}
    <button type="button" class="btn" onclick={onclose}>Cancel</button>
    <button type="button" class="btn primary" disabled={!!problem} onclick={() => onstart(message, acceptsEffort ? effort : null)}>Start terminal</button>
  {/snippet}
</Modal>

<style>
  .review { display: grid; gap: var(--sp-4); line-height: 1.5; }
  p, dl, dd, pre { margin: 0; overflow-wrap: anywhere; }
  dl { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: var(--sp-1) var(--sp-4); }
  dt, .note { color: var(--text-dim); }
  details { min-inline-size: 0; }
  summary { cursor: pointer; }
  pre { margin-block-start: var(--sp-2); padding: var(--sp-3); max-block-size: 25dvh; overflow: auto; white-space: pre-wrap; border-radius: var(--radius-m); background: var(--bg); font-size: var(--fs-s); }
  .caution { padding: var(--sp-3); border-radius: var(--radius-m); background: var(--warning-soft); color: var(--text); font-size: var(--fs-s); }
</style>
