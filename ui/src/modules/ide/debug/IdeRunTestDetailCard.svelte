<script lang="ts">
  // Selected test detail card shown when tapping a test on phone (`viewport.navDrawer`).
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { formatSeconds } from '../../../lib/metric-format';
  import { ideBasename, type IdeTestResult } from '../ideStore.svelte';

  interface Props {
    test: IdeTestResult;
    cleanMsg: string;
    canRunActions: boolean;
    isRunning: boolean;
    hasDebugPlan: boolean;
    debugging: boolean;
    onopenfile: () => void;
    onrerun: () => void;
    ondebug: () => void;
    onfixagent: () => void;
  }

  let {
    test, cleanMsg, canRunActions, isRunning, hasDebugPlan, debugging,
    onopenfile, onrerun, ondebug, onfixagent,
  }: Props = $props();

  const tone = $derived(test.status === 'passed' ? 'ok' : test.status === 'failed' ? 'bad' : test.status === 'running' ? 'info' : 'neutral');
</script>

<div class="rtd-card" data-testid="ide-run-test-detail">
  <div class="rtd-head">
    <span class="rtd-name mono" dir="ltr">{test.name}</span>
    <Badge {tone} label={test.status} />
    {#if test.duration_ms != null}<span class="rtd-dur dim">{formatSeconds(test.duration_ms / 1000)}</span>{/if}
  </div>
  {#if test.suite || test.file}
    <div class="rtd-meta dim mono" dir="ltr">
      {#if test.suite}<span>{test.suite}</span>{/if}
      {#if test.file}<span>{ideBasename(test.file)}{test.line ? `:${test.line}` : ''}</span>{/if}
    </div>
  {/if}
  <div class="rtd-actions">
    {#if test.file}
      <button type="button" class="btn small ghost" onclick={onopenfile} data-testid="ide-run-test-open-source">
        <Icon name="file" size={12} /><span>Open source</span>
      </button>
    {/if}
    {#if canRunActions}
      <button type="button" class="btn small ghost" disabled={isRunning} onclick={onrerun}>
        <Icon name="play" size={12} /><span>Re-run</span>
      </button>
    {/if}
    {#if test.status === 'failed' && hasDebugPlan}
      <button type="button" class="btn small ghost" disabled={debugging} onclick={ondebug}>
        <Icon name="bug" size={12} /><span>Debug</span>
      </button>
    {/if}
    {#if test.status === 'failed'}
      <button type="button" class="btn small ghost" onclick={onfixagent}>
        <Icon name="assistant" size={12} /><span>Fix with Agent</span>
      </button>
    {/if}
    {#if cleanMsg}
      <button type="button" class="btn small ghost" onclick={() => void copyWithToast(cleanMsg, 'failure output')}>
        <Icon name="copy" size={12} /><span>Copy output</span>
      </button>
    {/if}
  </div>
  {#if cleanMsg}
    <pre class="rtd-msg mono" dir="ltr">{cleanMsg}</pre>
  {/if}
</div>

<style>
  .rtd-card { display: flex; flex-direction: column; gap: 6px; padding: 8px 10px; border-block-end: 1px solid var(--border); background: var(--surface-2); flex-shrink: 0; }
  .rtd-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .rtd-name { font-size: var(--fs-s); font-weight: 600; color: var(--text); word-break: break-word; }
  .rtd-dur { font-size: var(--fs-xs); font-variant-numeric: tabular-nums; }
  .rtd-meta { display: flex; gap: 8px; flex-wrap: wrap; font-size: var(--fs-xs); }
  .rtd-actions { display: flex; gap: 6px; flex-wrap: wrap; }
  .rtd-msg { margin: 0; padding: 6px 8px; max-block-size: 160px; overflow: auto; border-radius: var(--radius-s); background: var(--danger-soft); color: var(--danger); font-size: var(--fs-xs); white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
