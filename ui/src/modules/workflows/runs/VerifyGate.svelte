<script lang="ts">
  // A criterion a person checks, in the "Needs you" stack: what you checked
  // and what you saw, then Record (met) or Not met… (asks for the reason the
  // next iteration reads).
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import type { WorkflowRun } from '../../../lib/api/types';
  import GateCard from './GateCard.svelte';
  import { verifyCriterion } from './runActions';
  import type { RunWait } from './runWaits';

  let { run, wait, aside = '' }: { run: WorkflowRun; wait: RunWait; aside?: string } = $props();
  let evidence = $state('');
  let busy = $state(false);

  async function record(met: boolean): Promise<void> {
    const criterionId = wait.ref?.criterion_id;
    if (!criterionId || !wait.nodeId || busy) return;
    // The criterion asked about, fixed before the prompt: another client may answer it meanwhile.
    const runId = run.id, nodeId = wait.nodeId;
    const note = evidence.trim() || (met ? '' : ((await confirmer.promptText('The next iteration reads your note as the reason.', { title: 'Not met', confirmLabel: 'Record as not met', placeholder: 'What is still wrong' })) ?? '').trim());
    if (!note || busy) return;
    if (run.id !== runId || wait.ref?.criterion_id !== criterionId) {
      toasts.info('Not recorded', 'That check was already answered.');
      return;
    }
    busy = true;
    try {
      if (await verifyCriterion(runId, nodeId, criterionId, met, note)) evidence = '';
    } finally {
      busy = false;
    }
  }
</script>

<GateCard kind="verify" icon="userCheck" title="Check that {wait.ref?.text ?? ''} — record what you verified" {aside}>
  <textarea class="grow input" style:--min-rows={3} dir="auto" aria-label="What you verified" placeholder="What you checked and what you saw" disabled={busy} bind:value={evidence}></textarea>
  <div class="g-actions">
    <button type="button" class="btn" data-testid="wf-verify-not-met" disabled={busy} onclick={() => void record(false)}>Not met…</button>
    <button type="button" class="btn primary" data-testid="wf-verify-record" disabled={busy || !evidence.trim()} onclick={() => void record(true)}>{busy ? 'Recording…' : 'Record'}</button>
  </div>
</GateCard>

<style>
  textarea { inline-size: 100%; resize: vertical; }
</style>
