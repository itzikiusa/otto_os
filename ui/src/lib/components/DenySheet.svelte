<script lang="ts">
  import { isImeComposing } from '../safeNum';
  // Deny with an optional reason (patterns §5). The reason goes back to the
  // agent so it can adjust; leaving it empty is fine. A skipped question uses
  // the same sheet with its own title / verb / hint.
  import Modal from './Modal.svelte';

  interface Props {
    action: string;
    onclose: () => void;
    ondeny: (reason: string | null) => void;
    title?: string;
    /** The confirm button's verb. */
    confirmLabel?: string;
    /** Overrides the "Otto won't {action}" line under the reason. */
    hint?: string;
  }
  let { action, onclose, ondeny, title = 'Deny request', confirmLabel = 'Deny', hint }: Props = $props();
  let reason = $state('');

  function submit(): void {
    const r = reason.trim();
    ondeny(r ? r : null);
  }
</script>

<Modal {title} width={440} {onclose}>
  <div class="field">
    <label for="deny-reason">Reason (optional)</label>
    <textarea dir="auto"
      id="deny-reason"
      class="input deny-reason"
      rows="3"
      bind:value={reason}
      placeholder="Not now — ask me again after lunch"
      onkeydown={(e) => {
        if (e.key === 'Enter' && !isImeComposing(e) && (e.metaKey || e.ctrlKey)) {
          e.preventDefault();
          submit();
        }
      }}
    ></textarea>
    <span class="hint">{hint ?? `Otto won’t ${action.toLowerCase()}. It sees your reason and can suggest something else.`}</span>
  </div>
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Cancel</button>
    <button class="btn primary" onclick={submit}>{confirmLabel}</button>
  {/snippet}
</Modal>

<style>
  .deny-reason {
    height: auto;
    min-height: 72px;
    resize: vertical;
    padding: 6px 8px;
    font: inherit;
  }
</style>
