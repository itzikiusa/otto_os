<script lang="ts">
  // "Message this step": a message to the running step's agent (unlike
  // "Note for the next step", which waits for the next agent step). Shown
  // under the live conversation, only for a step the daemon lists in
  // `overview.can_steer`. The message joins the running turn ("Delivered")
  // or waits for the step's next turn ("Queued for the step's next turn");
  // either way it lands in the step's human log as a `steer` entry.
  import { announce } from '../../../lib/announce.svelte';
  import { toastError } from '../../../lib/toastError';
  import { steerWorkflowStep } from '../../../lib/api/workflows';

  let { runId, nodeId, step }: { runId: string; nodeId: string; step: string } = $props();
  let text = $state('');
  let busy = $state(false);
  let result = $state('');

  async function send(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    const message = text.trim();
    if (!message || busy) return;
    busy = true;
    result = '';
    try {
      const r = await steerWorkflowStep(runId, nodeId, { message });
      text = '';
      result = steerResultWords(r.delivered);
      announce(result);
    } catch (err) {
      toastError('Couldn’t send the message', err);
    } finally {
      busy = false;
    }
  }
</script>

<script lang="ts" module>
  /** What became of a steer, in words. */
  export function steerResultWords(delivered: 'now' | 'queued'): string {
    return delivered === 'queued' ? 'Queued for the step’s next turn' : 'Delivered';
  }
</script>

<form class="steer" onsubmit={send} data-testid="wf-step-steer">
  <textarea class="grow input" style:--min-rows={1} dir="auto" aria-label="Message {step}" placeholder="Message this step…" disabled={busy} bind:value={text}
    oninput={() => (result = '')}
    onkeydown={(e) => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) (e.currentTarget.form as HTMLFormElement).requestSubmit(); }}></textarea>
  <button type="submit" class="btn" disabled={busy || !text.trim()}>{busy ? 'Sending…' : 'Send'}</button>
</form>
{#if result}<p class="sent" data-testid="wf-step-steer-result">{result}</p>{/if}

<style>
  .steer { display: flex; align-items: flex-end; gap: var(--sp-3); flex: none; }
  textarea { flex: 1; min-inline-size: 0; resize: vertical; }
  .sent { margin: var(--sp-1) 0 0; font-size: var(--fs-s); color: var(--text-dim); flex: none; }
</style>
