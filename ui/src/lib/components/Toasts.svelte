<script lang="ts">
  import { toasts, type Toast } from '../toast.svelte';
  import { copyText } from '../clipboard';
  import Icon, { type IconName } from './Icon.svelte';

  // The stripe carries the tone, and the glyph repeats it (colour is never
  // the only signal).
  const ICON: Record<Toast['level'], IconName> = {
    info: 'info',
    success: 'check',
    warn: 'warning',
    error: 'warning',
  };

  let copiedId = $state<number | null>(null);
  let copiedTimer: ReturnType<typeof setTimeout> | null = null;

  async function copyToast(t: Toast): Promise<void> {
    const text = t.body ? `${t.title}\n${t.body}` : t.title;
    const ok = await copyText(text);
    if (!ok) return;
    copiedId = t.id;
    if (copiedTimer) clearTimeout(copiedTimer);
    copiedTimer = setTimeout(() => {
      copiedTimer = null;
      if (copiedId === t.id) copiedId = null;
    }, 1500);
  }

  $effect(() => () => {
    if (copiedTimer) clearTimeout(copiedTimer);
  });
</script>

<!-- The container is the live region, and it is ALWAYS mounted (empty or
     not): WebKit/VoiceOver only speak CHANGES to a region that already
     exists, so a toast carrying its own role="status" — inserted together
     with its text — was often never announced. Toasts are additions to this
     polite region; an error toast is its own role="alert" (assertive), which
     as the nearest live region speaks it once, interrupting. aria-atomic on
     each toast re-reads the whole toast when its ×N count bumps. No role on
     the container, so it isn't a second "status" landmark.
     The lift is set HERE, not on :root — see FloatingBar's toast-lift effect. -->
<div class="toasts" aria-live="polite" aria-relevant="additions text" style:--toast-lift="{toasts.lift}px" style:--toast-lift-page="{toasts.pageLift}px" style:--toast-lift-phone="{toasts.phoneLift}px">
  {#if toasts.toasts.length >= 3}
    <div class="toasts-bar">
      <button
        type="button"
        class="clear-all-pill"
        onclick={() => toasts.dismissAll()}
        aria-label="Clear all {toasts.toasts.length} notifications"
        title="Clear all notifications"
      >
        Clear all ({toasts.toasts.length})
      </button>
    </div>
  {/if}
  {#each toasts.toasts as t (t.id)}
    <!-- An error interrupts (assertive); everything else waits its turn in
         the container's polite region. The timer holds while the pointer or
         focus is on the toast. -->
    <div
      class="toast {t.level}"
      role={t.level === 'error' ? 'alert' : undefined}
      aria-atomic="true"
      onmouseenter={() => toasts.pause(t.id, 'hover')}
      onmouseleave={() => toasts.resume(t.id, 'hover')}
      onfocusin={() => toasts.pause(t.id, 'focus')}
      onfocusout={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) toasts.resume(t.id, 'focus');
      }}
    >
      <div class="toast-stripe"></div>
      <span class="toast-icon" aria-hidden="true"><Icon name={ICON[t.level]} size={14} /></span>
      <div class="toast-content">
        <div class="toast-title">
          {t.title}
          {#if t.count > 1}<span class="toast-count" title={`Happened ${t.count} times`}>×{t.count}</span>{/if}
        </div>
        {#if t.body}<div class="toast-body">{t.body}</div>{/if}
        {#if t.action}
          <button class="btn small toast-action" onclick={() => void toasts.runAction(t.id)}>{t.action.label}</button>
        {/if}
      </div>
      <div class="toast-controls">
        {#if t.level === 'error' || (t.level === 'warn' && t.body)}
          <button
            type="button"
            class="icon-btn"
            onclick={() => void copyToast(t)}
            aria-label={copiedId === t.id ? 'Copied' : 'Copy error'}
            title={copiedId === t.id ? 'Copied' : 'Copy error'}
          >
            <Icon name={copiedId === t.id ? 'check' : 'copy'} size={12} />
          </button>
        {/if}
        <button type="button" class="icon-btn" onclick={() => toasts.dismiss(t.id)} aria-label="Dismiss" title="Dismiss">
          <Icon name="x" size={12} />
        </button>
      </div>
    </div>
  {/each}
</div>

<style>
  .toasts {
    position: fixed;
    inset-inline-end: 16px;
    /* --toast-lift: the floating command bar raises the stack while its pill
       floats over the content column, so a toast never covers it. GPU-composited
       via translateY instead of animating layout `bottom`. */
    bottom: 38px;
    transform: translateY(calc(-1 * (var(--toast-lift) + var(--toast-lift-page))));
    z-index: var(--z-toast);
    display: flex;
    flex-direction: column;
    gap: 8px;
    width: 320px;
    /* A burst of toasts must never stack past the top edge: cap the column and
       let it scroll (newest stay visible at the bottom anchor). A % of this
       fixed box's containing block is the WINDOW height; 100vh in the
       WKWebView is the screen's and let the stack run off the top. */
    max-height: calc(100% - 54px - var(--toast-lift));
    overflow-y: auto;
    overscroll-behavior: contain;
    transition: transform var(--dur-enter) var(--ease-out);
  }
  .toasts-bar {
    display: flex;
    justify-content: flex-end;
  }
  .clear-all-pill {
    padding: 4px 10px;
    border-radius: 999px;
    border: 1px solid var(--glass-border);
    background: var(--surface);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 500;
    cursor: pointer;
    box-shadow: var(--shadow-card);
  }
  .clear-all-pill:hover {
    background: var(--surface-2);
    color: var(--text);
  }
  .toast-controls {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    flex-shrink: 0;
  }
  .toast {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding-block: 12px;
    padding-inline: 0 12px;
    /* Opaque, but the same edge + elevation as every floating layer. */
    background: var(--surface);
    border: 1px solid var(--glass-border);
    border-radius: var(--radius-m);
    box-shadow: var(--glass-shadow);
    animation: otto-pop-in var(--dur-enter) var(--ease-out);
    overflow: hidden;
    flex-shrink: 0;
  }
  .toast-stripe {
    align-self: stretch;
    width: 3px;
    border-radius: 2px;
    margin-inline-start: 0;
    background: var(--accent);
  }
  .toast.success .toast-stripe {
    background: var(--success);
  }
  .toast.warn .toast-stripe {
    background: var(--warning);
  }
  .toast.error .toast-stripe {
    background: var(--danger);
  }
  .toast-icon {
    display: grid;
    place-items: center;
    height: 18px;
    flex-shrink: 0;
    color: var(--accent-text);
  }
  .toast.success .toast-icon {
    color: var(--success);
  }
  .toast.warn .toast-icon {
    color: var(--warning);
  }
  .toast.error .toast-icon {
    color: var(--danger);
  }
  .toast-content {
    flex: 1;
    min-width: 0;
  }
  .toast-title {
    font-size: var(--fs-m);
    font-weight: 600;
    line-height: 18px;
    overflow-wrap: anywhere;
  }
  .toast-count {
    margin-inline-start: 6px;
    padding: 0 6px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .toast-body {
    font-size: var(--fs-s);
    color: var(--text-dim);
    margin-top: 2px;
    /* Multi-line causes (git's "your changes remain stashed — …") keep their
       line breaks; long paths still wrap. */
    white-space: pre-line;
    overflow-wrap: anywhere;
  }
  .toast-action {
    margin-top: 8px;
  }
  /* Touch: Undo was a 46 × 22 px target under a finger. */
  @media (pointer: coarse) {
    .toast-action {
      min-block-size: var(--hit-min);
      min-inline-size: calc(2 * var(--hit-min));
    }
  }
  /* Phone: the bottom nav owns the window's bottom edge (the status bar is
     usually gone there), so the stack sits above it and spans the width. */
  @media (max-width: 640px) {
    .toasts {
      /* --toast-lift-phone: a page with a composer at the bottom (an agent
         chat) raises the stack above it. */
      bottom: calc(var(--mobile-bottomnav-h) + env(safe-area-inset-bottom, 0px) + 8px);
      transform: translateY(calc(-1 * var(--toast-lift-phone, 0px)));
      inset-inline: 12px;
      width: auto;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .toast {
      animation: none;
    }
    .toasts {
      transition: none;
    }
  }
</style>
