<script lang="ts">
  // Deliberate press-and-hold button for high-impact mobile touch actions
  // (OT-36.13) with current machine name bound beside the action (OT-36.04).
  import { onDestroy } from 'svelte';
  import Icon, { type IconName } from '../components/Icon.svelte';
  import Badge from '../components/Badge.svelte';
  import { announce } from '../announce.svelte';
  import { createHoldActionController } from './mobileUx';

  interface Props {
    label: string;
    machineName: string;
    shortFingerprint?: string | null;
    idempotencyKey: string;
    holdMs?: number;
    danger?: boolean;
    disabled?: boolean;
    icon?: IconName;
    /** Increment whenever the transport reconnects to cancel any incomplete hold (OT-36.13). */
    reconnectEpoch?: number;
    oncommit: (idempotencyKey: string) => void;
    oncancel?: (reason: string) => void;
  }

  let {
    label,
    machineName,
    shortFingerprint = null,
    idempotencyKey,
    holdMs = 800,
    danger = false,
    disabled = false,
    icon = 'check',
    reconnectEpoch = 0,
    oncommit,
    oncancel,
  }: Props = $props();

  let phase = $state<'idle' | 'holding' | 'committed' | 'cancelled' | 'blocked_reconnect'>('idle');
  let progress = $state(0);
  let statusNote = $state('');
  let raf: number | null = null;
  let activePointerId: number | null = null;

  let controller: ReturnType<typeof createHoldActionController>;
  $effect(() => {
    controller = createHoldActionController({
      holdMs,
      idempotencyKey,
      onCommit: (key) => {
        stopLoop();
        phase = 'committed';
        progress = 1;
        // Only the caller knows whether the server accepted the answer.
        statusNote = '';
        announce(`Hold complete for ${machineName}.`);
        oncommit(key);
      },
      onCancel: (reason) => {
        stopLoop();
        statusNote = reason;
        announce(reason);
        oncancel?.(reason);
      },
    });
    phase = 'idle';
    progress = 0;
    statusNote = '';
    return stopLoop;
  });

  function stopLoop(): void {
    if (raf !== null) {
      cancelAnimationFrame(raf);
      raf = null;
    }
    activePointerId = null;
  }

  function step(): void {
    const st = controller.tick(Date.now());
    phase = st.phase;
    progress = st.progress;
    if (st.phase === 'holding') {
      raf = requestAnimationFrame(step);
    } else {
      stopLoop();
    }
  }

  function startHold(x: number, y: number, pointerId: number | null): void {
    if (disabled || phase === 'committed' || phase === 'holding') return;
    if (!controller.start({ x, y, nowMs: Date.now() })) return;
    activePointerId = pointerId;
    phase = 'holding';
    progress = 0;
    statusNote = `Keep holding to ${label.toLowerCase()} on ${machineName}…`;
    raf = requestAnimationFrame(step);
  }

  function onPointerDown(e: PointerEvent): void {
    if (e.button !== 0 && e.pointerType === 'mouse') return;
    e.currentTarget && (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
    startHold(e.clientX, e.clientY, e.pointerId);
  }

  function onPointerMove(e: PointerEvent): void {
    if (activePointerId !== e.pointerId) return;
    const st = controller.move({ x: e.clientX, y: e.clientY, nowMs: Date.now() });
    phase = st.phase;
    progress = st.progress;
    if (st.phase !== 'holding') stopLoop();
  }

  function onPointerEnd(e: PointerEvent): void {
    if (activePointerId !== e.pointerId) return;
    if (e.type === 'pointercancel') {
      abortOnReconnect('Hold canceled.');
      return;
    }
    const st = controller.release(Date.now());
    phase = st.phase;
    progress = st.progress;
    stopLoop();
  }

  function onKeyDown(e: KeyboardEvent): void {
    if (e.repeat || disabled) return;
    if (e.key === ' ' || e.key === 'Enter') {
      e.preventDefault();
      startHold(0, 0, null);
    }
  }

  function onKeyUp(e: KeyboardEvent): void {
    if (e.key === ' ' || e.key === 'Enter') {
      e.preventDefault();
      const st = controller.release(Date.now());
      phase = st.phase;
      progress = st.progress;
      stopLoop();
    }
  }

  export function abortOnReconnect(reason?: string): void {
    const st = controller.abortOnReconnect(reason);
    phase = st.phase;
    progress = st.progress;
    stopLoop();
  }

  let lastReconnectEpoch = $state(0);
  $effect(() => {
    if (reconnectEpoch > lastReconnectEpoch) {
      lastReconnectEpoch = reconnectEpoch;
      if (phase === 'holding') {
        abortOnReconnect();
      }
    }
  });

  onDestroy(stopLoop);
</script>

<div class="hold-wrap">
  <div class="hold-target">
    <Badge tone={danger ? 'warn' : 'info'} label={machineName} />
    {#if shortFingerprint}
      <span class="mono hold-fp" dir="ltr">SHA-256 {shortFingerprint}</span>
    {/if}
  </div>
  <button
    type="button"
    class="btn hold-btn"
    class:danger
    class:primary={!danger}
    disabled={disabled || phase === 'committed'}
    aria-label={phase === 'committed' ? `Hold complete for ${machineName}` : `Hold to ${label} on ${machineName}`}
    aria-describedby={statusNote ? `hold-note-${idempotencyKey}` : undefined}
    onpointerdown={onPointerDown}
    onpointermove={onPointerMove}
    onpointerup={onPointerEnd}
    onpointercancel={onPointerEnd}
    onblur={() => { if (phase === 'holding') abortOnReconnect('Hold canceled.'); }}
    onkeydown={onKeyDown}
    onkeyup={onKeyUp}
  >
    <span class="hold-fill" style:inline-size={`${Math.round(progress * 100)}%`} aria-hidden="true"></span>
    <span class="hold-content">
      {#if phase !== 'committed'}<Icon name={icon} size={14} />{/if}
      <span>
        {#if phase === 'committed'}
          Hold complete
        {:else if phase === 'holding'}
          Hold… ({Math.round(progress * 100)}%)
        {:else}
          Hold to {label}
        {/if}
      </span>
    </span>
  </button>
  {#if statusNote}
    <p class="hold-note" id={`hold-note-${idempotencyKey}`}>{statusNote}</p>
  {/if}
</div>

<style>
  .hold-wrap {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    inline-size: 100%;
    min-inline-size: 0;
  }
  .hold-target {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    flex-wrap: wrap;
  }
  .hold-fp {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .hold-btn {
    position: relative;
    overflow: hidden;
    inline-size: 100%;
    min-block-size: max(44px, var(--hit-min));
    justify-content: center;
    touch-action: none;
    user-select: none;
  }
  .hold-fill {
    position: absolute;
    inset-block: 0;
    inset-inline-start: 0;
    background: var(--accent-soft-strong);
    pointer-events: none;
  }
  .hold-content {
    position: relative;
    z-index: 1;
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
  }
  .hold-note {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    text-align: start;
  }
</style>
