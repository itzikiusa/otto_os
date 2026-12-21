<script lang="ts">
  import ReportHistory from './ReportHistory.svelte';
  import { onDestroy } from 'svelte';
  import { latestOnly } from '../../lib/latest';
  import { authedText } from '../../lib/api/client';
  import { scheduledTasksApi } from '../../lib/api/scheduledTasks';
  import { copyWithToast } from '../../lib/clipboard';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { loadErrorText } from '../../lib/loadError';

  interface Props {
    taskId: string;
    runId: string;
    taskName: string;
    onclose: () => void;
  }
  let { taskId, runId, taskName, onclose }: Props = $props();

  let reportText = $state('');
  let reportLoading = $state(true);
  let reportError = $state('');
  /** Reports are markdown (an agent's write-up, or the daemon's Command /
   *  stdout / stderr wrapper for a shell task) — rendered by default, with a
   *  Plain text toggle for the raw file. */
  let reportRaw = $state(false);
  /** Markdown stays out of the page chunk until a formatted report is open. */
  let reportHtml = $state('');
  let reportRenderError = $state<string | null>(null);
  let reportRenderRetry = $state(0);
  $effect(() => {
    const text = reportText, raw = reportRaw;
    void reportRenderRetry;
    reportHtml = ''; reportRenderError = null;
    if (raw || !text.trim()) return;
    let canceled = false;
    void import('../../lib/md').then(({ renderMarkdownGfm }) => { if (!canceled) reportHtml = renderMarkdownGfm(text); })
      .catch((error: unknown) => { if (!canceled) reportRenderError = loadErrorText(error); });
    return () => { canceled = true; };
  });

  const reportSeq = latestOnly();
  onDestroy(() => reportSeq.cancel());
  $effect(() => { void loadReport(runId); });

  async function loadReport(id: string): Promise<void> {
    reportLoading = true;
    reportText = '';
    reportError = '';
    const t = reportSeq.begin();
    try {
      const text = await authedText(scheduledTasksApi.reportPath(id));
      if (t.current) reportText = text;
    } catch (e) {
      if (t.current) reportError = loadErrorText(e);
    } finally {
      if (t.current) reportLoading = false;
    }
  }
</script>

<Modal title={taskName ? `Report — ${taskName}` : 'Report'} width={760} {onclose}>
  {#if !reportLoading && !reportError}<ReportHistory {taskId} {runId} text={reportText} />{/if}
  {#if reportLoading || reportError}
    <LoadState
      what="the report"
      loading={reportLoading}
      error={reportError}
      empty
      onretry={() => void loadReport(runId)}
    />
  {:else if !reportText.trim()}
    <EmptyState variant="panel" icon="file" title="This run wrote an empty report" />
  {:else if reportRaw}
    <pre class="report">{reportText}</pre>
  {:else if reportRenderError}
    <LoadState what="formatted report" error={reportRenderError} empty onretry={() => reportRenderRetry++} />
  {:else if !reportHtml}
    <LoadState what="formatted report" loading empty />
  {:else}
    <!-- renderMarkdownGfm output goes through the allowlist sanitizer. -->
    <div class="md-body report-md">{@html reportHtml}</div>
  {/if}
  {#snippet footer()}
    {#if reportText.trim() && !reportLoading && !reportError}
      <div class="segmented" role="group" aria-label="Report view">
        <button type="button" class:active={!reportRaw} aria-pressed={!reportRaw} onclick={() => (reportRaw = false)}>Formatted</button>
        <button type="button" class:active={reportRaw} aria-pressed={reportRaw} onclick={() => (reportRaw = true)}>Plain text</button>
      </div>
      <button class="btn" onclick={() => void copyWithToast(reportText, 'the report')}>
        <Icon name="copy" size={12} /> Copy
      </button>
      <span class="grow"></span>
    {/if}
    <button class="btn" onclick={onclose}>Close</button>
  {/snippet}
</Modal>

<style>
  .grow { flex: 1; }
  .report-md { color: var(--text); overflow-wrap: anywhere; }
  .report-md :global(h1), .report-md :global(h2), .report-md :global(h3) { font-size: var(--fs-m); font-weight: 600; margin: 16px 0 6px; }
  .report-md :global(h1:first-child), .report-md :global(h2:first-child), .report-md :global(h3:first-child) { margin-block-start: 0; }
  .report-md :global(ul), .report-md :global(ol) { padding-inline: 22px 0; }
  .report-md :global(table) { border-collapse: collapse; display: block; overflow-x: auto; font-size: var(--fs-s); margin: 8px 0; }
  .report-md :global(th), .report-md :global(td) { border: 1px solid var(--border); padding: 4px 8px; text-align: start; }
  .report-md :global(a) { color: var(--accent-text); }
  .report-md :global(hr) { border: none; border-block-start: 1px solid var(--border); margin: 12px 0; }
  .report { margin: 0; white-space: pre-wrap; word-break: break-word; font-family: var(--font-mono); font-size: var(--fs-s); line-height: 1.5; color: var(--text); }
</style>
