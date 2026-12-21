<script lang="ts" module>
  import * as workflowsApi from '../../../lib/api/workflows';
  type SteerFn = (runId: string, nodeId: string, body: { message: string }) => Promise<unknown>;
  /** The live-steer client (`POST /workflow-runs/{run}/nodes/{node}/steer`),
   *  when this build has it; the composer stays hidden otherwise. */
  export const steerStep: SteerFn | null = (() => {
    const fn = (workflowsApi as Record<string, unknown>).steerWorkflowStep;
    return typeof fn === 'function' ? (fn as SteerFn) : null;
  })();
</script>

<script lang="ts">
  // "Message this step": a message to the running step's agent, delivered
  // into its current turn (unlike "Note for the next step", which waits for
  // the next agent step). Shown under the live conversation only.
  import { announce } from '../../../lib/announce.svelte';
  import { toastError } from '../../../lib/toastError';

  let { runId, nodeId, step }: { runId: string; nodeId: string; step: string } = $props();
  let text = $state('');
  let busy = $state(false);

  async function send(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    const message = text.trim();
    if (!message || busy || !steerStep) return;
    busy = true;
    try {
      await steerStep(runId, nodeId, { message });
      text = '';
      announce('Message sent to the step');
    } catch (err) {
      toastError('Couldn’t send the message', err);
    } finally {
      busy = false;
    }
  }
</script>

{#if steerStep}
  <form class="steer" onsubmit={send} data-testid="wf-step-steer">
    <textarea class="input" rows="1" dir="auto" aria-label="Message {step}" placeholder="Message this step…" disabled={busy} bind:value={text}
      onkeydown={(e) => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) (e.currentTarget.form as HTMLFormElement).requestSubmit(); }}></textarea>
    <button type="submit" class="btn" disabled={busy || !text.trim()}>{busy ? 'Sending…' : 'Send'}</button>
  </form>
{/if}

<style>
  .steer { display: flex; align-items: flex-end; gap: var(--sp-3); flex: none; }
  textarea { flex: 1; min-inline-size: 0; resize: vertical; }
</style>
