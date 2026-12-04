<script lang="ts">
  // A successful run's deliverable (`final-output.md`) in a sandboxed,
  // token-themed iframe, or its failed read inline with Retry. Shown in the
  // inspector's run view on phone/tablet and in the Context sidebar on desktop.
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { downloadBlob } from '../../lib/downloadBlob';
  import type { WorkflowRun } from '../../lib/api/types';
  import type { RunSync } from './runSync.svelte';

  let { mon, run }: { mon: RunSync; run: WorkflowRun } = $props();
  let expanded = $state(false);

  function downloadMd(): void {
    downloadBlob(new Blob([mon.finalOutputRaw], { type: 'text/markdown;charset=utf-8' }), `${run.id}-final-output.md`);
  }
</script>

{#if mon.hasFinalOutput(run)}
  <section class="final-output" aria-label="Final output">
    <div class="fo-head">
      <Icon name="check" size={13} />
      <span>Final output</span>
      <span class="fo-actions">
        {#if mon.finalOutputRaw}
          <button type="button" class="icon-btn" aria-label="Copy final output" title="Copy final output" onclick={() => void copyWithToast(mon.finalOutputRaw, 'Final output')}>
            <Icon name="copy" size={12} />
          </button>
          <button type="button" class="icon-btn" aria-label="Download final output (.md)" title="Download final output (.md)" onclick={downloadMd}>
            <Icon name="download" size={12} />
          </button>
        {/if}
        <button
          type="button"
          class="icon-btn"
          aria-label={expanded ? 'Compact height' : 'Expand height'}
          title={expanded ? 'Compact height' : 'Expand height'}
          aria-pressed={expanded}
          onclick={() => (expanded = !expanded)}
        >
          <Icon name={expanded ? 'minimize' : 'maximize'} size={12} />
        </button>
      </span>
    </div>
    <iframe class="final-output-frame" class:tall={expanded} title="Final output" sandbox="" srcdoc={mon.finalOutputSrcdoc}></iframe>
  </section>
{:else if mon.finalOutputError?.runId === run.id}
  {@const runId = run.id}
  <LoadState what="the final output" variant="compact" error={mon.finalOutputError.text} empty onretry={() => void mon.loadFinalOutput(runId)} />
{/if}

<style>
  /* Final-output panel: the run's deliverable, shown above the context-file
     tree (both the mobile inline block and the desktop sidebar). Same shell
     as .ctx-files; content is a sandboxed iframe like FileTree's own markdown
     preview (see renderFinalOutputSrcdoc). */
  .final-output {
    margin: 8px 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    flex-shrink: 0;
  }
  .fo-head {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 10px;
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .fo-actions {
    margin-inline-start: auto;
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
  }
  .final-output-frame {
    display: block;
    inline-size: 100%;
    block-size: 320px;
    border: none;
    border-block-start: 1px solid var(--border);
    background: var(--surface); /* the srcdoc body is transparent + token-themed */
  }
  .final-output-frame.tall {
    block-size: 70dvh;
  }
</style>
