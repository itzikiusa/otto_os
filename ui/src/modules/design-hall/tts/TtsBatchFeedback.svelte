<script lang="ts">
  // Paused / failed batch synthesis banners extracted from TtsStudioPage.svelte.
  import { announceShown } from '../../../lib/announce.svelte';
  import { plural } from '../../../lib/plural';
  import Icon from '../../../lib/components/Icon.svelte';
  import type { DialogueLine, FailedBatchLine } from './ttsStudioHelpers';

  interface Props {
    stoppedLines: DialogueLine[];
    failedLines: FailedBatchLine[];
    batchSummary: { ok: number; failed: number } | null;
    generating: boolean;
    onResume: () => void;
    onRetryFailed: () => void;
  }
  let { stoppedLines, failedLines, batchSummary, generating, onResume, onRetryFailed }: Props = $props();
</script>

{#if stoppedLines.length > 0}
  <div class="tts-batch-err" data-testid="tts-batch-paused">
    <div class="tts-batch-err-head">
      <span>
        <Icon name="pause" size={12} />
        {batchSummary && batchSummary.ok > 0 ? `${plural(batchSummary.ok, 'clip')} saved · ` : ''}{plural(stoppedLines.length, 'line')} remaining
      </span>
      <button type="button" class="btn small primary" onclick={onResume} disabled={generating} data-testid="tts-resume-remaining">
        Resume remaining ({stoppedLines.length})
      </button>
    </div>
  </div>
{/if}
{#if failedLines.length > 0}
  <div class="tts-batch-err" use:announceShown={{ text: `${plural(failedLines.length, 'line')} failed: ${failedLines[0].error}`, assertive: true }} data-testid="tts-batch-failed">
    <div class="tts-batch-err-head">
      <span>
        <Icon name="warning" size={12} />
        {batchSummary && batchSummary.ok > 0 ? `${plural(batchSummary.ok, 'line')} succeeded · ` : ''}{plural(failedLines.length, 'line')} failed: {failedLines[0].error}
      </span>
      <button type="button" class="btn small" onclick={onRetryFailed} disabled={generating} data-testid="tts-retry-remaining"><!-- ui-guards: allow — retries failed synthesis lines, not a list load -->Retry remaining ({failedLines.length})</button>
    </div>
  </div>
{/if}

<style>
  .tts-batch-err {
    padding: 8px 10px;
    border-radius: var(--radius-s);
    background: var(--danger-soft);
    color: var(--danger);
    font-size: var(--fs-xs);
  }
  .tts-batch-err-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }
</style>
