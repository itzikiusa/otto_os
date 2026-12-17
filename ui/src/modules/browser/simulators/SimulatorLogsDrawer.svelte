<script lang="ts">
  // Collapsible live device log tail drawer for Browser's embedded SimulatorView.
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { ListWindow } from '../../../lib/listWindow.svelte';
  import type { SimLogServerMsg } from '../../../lib/api/types';
  import { followTail } from '../live/liveHelpers';

  export type SimLogEntry = Extract<SimLogServerMsg, { type: 'log' }> & { id: number };
  export type SimLogStatus = 'idle' | 'connecting' | 'live' | 'disconnected' | 'error';

  interface Props {
    deviceName: string;
    logs: readonly SimLogEntry[];
    status?: SimLogStatus;
    error?: string;
    onretry?: () => void;
    onclear: () => void;
  }
  let { deviceName, logs, status = 'live', error = '', onretry, onclear }: Props = $props();
  let bodyEl = $state<HTMLDivElement | null>(null);
  const lw = new ListWindow('.simv-logline', { min: 100, overscan: 20, rowH: 20, selfScroll: true });
  const win = $derived(lw.range(logs.length));
  $effect(() => {
    void win;
    lw.measure(bodyEl);
  });

  const statusLabel = $derived.by(() => {
    switch (status) {
      case 'connecting':
        return 'Connecting…';
      case 'live':
        return 'Live';
      case 'disconnected':
        return 'Disconnected';
      case 'error':
        return 'Error';
      default:
        return 'Idle';
    }
  });
</script>

<div class="simv-logs">
  <div class="simv-logs-head">
    <div class="simv-logs-title">
      <span>Device logs ({logs.length})</span>
      <span
        class="simv-logs-status"
        class:live={status === 'live'}
        class:warn={status === 'disconnected' || status === 'connecting'}
        class:err={status === 'error'}
      >
        {statusLabel}
      </span>
    </div>
    <div class="simv-logs-acts">
      <button class="icon-btn simv-icon" onclick={onclear} aria-label="Clear device logs" title="Clear logs">
        <Icon name="trash" size={12} />
      </button>
    </div>
  </div>
  <div class="simv-logs-body scroll-thin" dir="ltr" bind:this={bodyEl} bind:clientHeight={lw.viewH} onscroll={lw.onscroll} use:followTail={logs}>
    {#if logs.length === 0 && (status === 'error' || status === 'disconnected')}
      <LoadState
        what="device logs"
        error={error || (status === 'disconnected' ? `Log stream from ${deviceName} disconnected.` : `Couldn’t stream logs from ${deviceName}.`)}
        onretry={onretry}
      />
    {:else if logs.length === 0}
      <p class="simv-logs-empty">
        {status === 'connecting' ? `Connecting to ${deviceName} logs…` : `Streaming logs from ${deviceName}…`}
      </p>
    {:else}
      {#if status === 'error' || status === 'disconnected'}
        <div class="simv-logs-note" use:announceShown={error || `Log stream from ${deviceName} disconnected.`}>
          <LoadState
            what="device logs"
            variant="compact"
            error={error || `Log stream from ${deviceName} disconnected.`}
            empty={false}
            onretry={onretry}
          />
        </div>
      {/if}
      {#if win.top}<div style:height="{win.top}px" aria-hidden="true"></div>{/if}
      {#each logs.slice(win.start, win.end) as line (line.id)}
        <div class="simv-logline" class:err={line.level === 'error' || line.level === 'fatal'} class:warn={line.level === 'warn'}>
          <span class="simv-ltag">{line.tag || line.level}</span>
          <span class="simv-lmsg">{line.message}</span>
        </div>
      {/each}
      {#if win.bottom}<div style:height="{win.bottom}px" aria-hidden="true"></div>{/if}
    {/if}
  </div>
</div>

<style>
  .simv-icon {
    width: 26px;
    height: 26px;
  }
  @media (pointer: coarse) {
    .simv-icon {
      min-width: var(--hit-min);
      min-height: var(--hit-min);
    }
  }
  .simv-logs {
    display: flex;
    flex-direction: column;
    height: 170px;
    max-height: 40%;
    border-top: 1px solid var(--border);
    background: var(--surface);
    flex: none;
  }
  .simv-logs-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 4px 10px;
    border-bottom: 1px solid var(--border);
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .simv-logs-title,
  .simv-logs-acts {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .simv-logs-status {
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
    font-weight: 500;
  }
  .simv-logs-status.live {
    background: var(--success-soft);
    color: var(--success);
  }
  .simv-logs-status.warn {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .simv-logs-status.err {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .simv-logs-note {
    padding: 4px 6px;
    margin-bottom: 4px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
  }
  .simv-logs-body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 4px 8px;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
  .simv-logs-empty {
    margin: 8px 2px;
    color: var(--text-dim);
  }
  .simv-logline {
    display: flex;
    gap: 8px;
    padding: 2px 4px;
    min-width: 0;
  }
  .simv-logline.err { color: var(--danger); }
  .simv-logline.warn { color: var(--warning); }
  .simv-ltag {
    flex-shrink: 0;
    color: var(--text-dim);
    max-width: 110px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .simv-lmsg {
    flex: 1;
    min-width: 0;
    word-break: break-word;
  }
</style>
