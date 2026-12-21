<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';

  let { live, statusText, engineLabel, viewers, hasFrame, fps, latencyMs,
    inspectPicking, kbdFocused, showKeyboard, captureKeyboard }: {
    live: boolean;
    statusText: string;
    engineLabel: string;
    viewers: number;
    hasFrame: boolean;
    fps: number;
    latencyMs: number | null;
    inspectPicking?: boolean;
    kbdFocused: boolean;
    showKeyboard: boolean;
    captureKeyboard: () => void;
  } = $props();
</script>

<div class="live-status" class:warn={!live} data-testid="live-badge">
  <span class="dot" aria-hidden="true"></span>
  <span>{statusText}</span>
  {#if live && engineLabel}<span class="dim">· {engineLabel}</span>{/if}
  {#if live && viewers > 1}<span class="dim">· {viewers} watching</span>{/if}
  {#if live && hasFrame}
    <span class="dim meter" data-testid="live-meter" title="Frames per second · input-to-frame latency">
      · {fps > 0 ? `${fps} fps` : 'idle'}{#if latencyMs !== null}{' · '}{latencyMs} ms{/if}
    </span>
  {/if}
</div>

{#if inspectPicking}
  <div class="hint">Inspect mode · click any element · <kbd>Esc</kbd> cancels</div>
{:else if kbdFocused}
  <div class="hint">Typing goes to the page · <kbd>Esc</kbd> releases · <kbd>⇧Esc</kbd> sends Esc</div>
{/if}

{#if showKeyboard}
  <button class="icon-btn kbd-btn" onclick={captureKeyboard} aria-label="Show keyboard" title="Show keyboard">
    <Icon name="edit" size={14} />
  </button>
{/if}

<style>
  /* The HUD status line over the live frame (absolutely placed, several
     segments) — not a Badge. */
  .live-status {
    position: absolute;
    inset-inline-end: 10px;
    bottom: 10px;
    display: flex;
    align-items: center;
    gap: 6px;
    height: 22px;
    padding: 0 8px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--surface);
    color: var(--text);
    font-size: var(--fs-xs);
    pointer-events: none;
  }
  .live-status .dot { width: 7px; height: 7px; border-radius: 50%; background: var(--status-working); }
  .live-status.warn .dot { background: var(--status-warn); }
  .dim { color: var(--text-dim); }
  .meter { font-variant-numeric: tabular-nums; }
  .hint { position: absolute; inset-inline: 0; top: 10px; width: fit-content; max-width: calc(100% - 120px); margin-inline: auto; padding: 2px 10px; border-radius: 999px; border: 1px solid var(--border); background: var(--surface); color: var(--text-dim); font-size: var(--fs-xs); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; pointer-events: none; }
  kbd { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text); }
  .kbd-btn { position: absolute; inset-inline-end: 10px; top: 10px; width: 36px; height: 36px; background: var(--surface); border: 1px solid var(--border); }
</style>
