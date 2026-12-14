<script lang="ts">
  // The draft's save state, shown only when it failed (with Retry): "Saved" /
  // "Saving…" on every keystroke was noise beside the composer's controls.
  // Also why an attachment was not added (size / count, runtimeComposer.ts),
  // until it is dismissed or an attachment is removed.
  // The live region stays mounted so the failure is announced.
  import { tick, untrack } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import type { RuntimeComposerDraft } from '../../../lib/stores/runtimeDrafts.svelte';
  let { draft, onrefocus }: { draft: RuntimeComposerDraft; onrefocus?: () => void } = $props();

  // Removing an attachment answers the refusal: the next one may fit now.
  let count = -1;
  let countedDraft: RuntimeComposerDraft | null = null;
  $effect(() => {
    const n = draft.images.length;
    if (countedDraft !== draft) {
      countedDraft = draft;
      count = n;
      return;
    }
    if (count >= 0 && n < count && draft.attachError) draft.attachError = null;
    count = n;
  });

  // Retry unmounts the error view the moment the save starts, and with it the
  // button that held focus, so focus fell to <body> and the person had to click
  // back into the composer. Once the save the person retried settles, a LOST
  // focus goes back: to the composer (saved) or the new Retry (failed again).
  // Any interaction outside this status region while in flight, a draft swap,
  // or unmount disarms refocus so a stale resolution never steals focus.
  let statusEl = $state<HTMLDivElement | null>(null);
  /** Armed retry state; null = not armed. */
  let pendingRetry = $state<{ draft: RuntimeComposerDraft; from: Element | null; leftError: boolean } | null>(null);
  function disarmRetry(): void {
    pendingRetry = null;
  }
  function retry(): void {
    pendingRetry = { draft, from: document.activeElement, leftError: false };
    draft.retrySave();
  }
  /** Focus fell with the error view: to <body>, or it still sits on the pane a
   *  WebKit pointer Retry focuses (buttons take no mouse focus there). */
  function focusLost(from: Element | null): boolean {
    const a = document.activeElement;
    if (!a || a === document.body || a === document.documentElement || !a.isConnected) return true;
    return !!statusEl && (statusEl.contains(a) || (a === from && a.contains(statusEl)));
  }

  $effect(() => {
    const armed = pendingRetry;
    if (!armed) return;
    if (armed.draft !== draft) {
      pendingRetry = null;
      return;
    }
    const onPointerDown = (e: PointerEvent): void => {
      const target = e.target;
      if (!(target instanceof Node) || !statusEl?.contains(target)) disarmRetry();
    };
    const onFocusIn = (e: FocusEvent): void => {
      const target = e.target;
      if (target instanceof Node && statusEl?.contains(target)) return;
      if (target instanceof Element && target === armed.from && statusEl && target.contains(statusEl)) return;
      disarmRetry();
    };
    const onKeyDown = (e: KeyboardEvent): void => {
      const target = e.target;
      if (!(target instanceof Node) || !statusEl?.contains(target)) disarmRetry();
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('focusin', onFocusIn, true);
    document.addEventListener('keydown', onKeyDown, true);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('focusin', onFocusIn, true);
      document.removeEventListener('keydown', onKeyDown, true);
    };
  });

  $effect(() => {
    const currentDraft = draft;
    const s = currentDraft.saveStatus;
    const armed = untrack(() => pendingRetry);
    if (!armed || armed.draft !== currentDraft) return;
    if (s === 'saving' || s === 'loading') {
      armed.leftError = true;
      return;
    }
    if (s !== 'saved' && !(s === 'error' && armed.leftError)) return;
    pendingRetry = null;
    let canceled = false;
    void tick().then(() => {
      if (canceled || !statusEl?.isConnected || draft !== currentDraft || !focusLost(armed.from)) return;
      if (s === 'saved') onrefocus?.();
      else statusEl?.querySelector<HTMLButtonElement>('[data-testid="load-error"] button:not([disabled])')?.focus({ preventScroll: true });
    });
    return () => {
      canceled = true;
    };
  });
</script>
<div class="draft-status" bind:this={statusEl} aria-live="polite" data-state={draft.saveStatus} data-testid="runtime-draft-status">
  {#if draft.attachError}
    <span class="attach-error" data-testid="runtime-attach-error">
      <Icon name="warning" size={12} />
      <span class="attach-text">{draft.attachError}</span>
      <button type="button" class="icon-btn" aria-label="Dismiss" title="Dismiss" onclick={() => (draft.attachError = null)}>
        <Icon name="x" size={12} />
      </button>
    </span>
  {/if}
  {#if draft.saveStatus === 'error'}
    <LoadState what="draft" errorTitle="Draft not saved" variant="compact" empty error={draft.saveError ?? 'Retry to save your draft.'} onretry={retry} />
  {/if}
</div>
<style>
  .draft-status { font-size: var(--fs-xs); color: var(--text-dim); min-width: 0; }
  .draft-status:empty { display: none; }
  .attach-error { display: inline-flex; align-items: center; gap: 4px; min-width: 0; color: var(--warning); }
  .attach-text { min-width: 0; overflow-wrap: anywhere; }
</style>
