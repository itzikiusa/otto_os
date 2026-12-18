<script lang="ts">
  // A JavaScript dialog (alert / confirm / prompt / beforeunload) the remote
  // page opened. The page is blocked until it's answered (the daemon
  // auto-dismisses after 60 s). Drawn in the live pane, attributed to the
  // page's host — it is the SITE talking, never Otto, so it is not an Otto
  // Modal and its buttons don't use Otto's action verbs for Otto things.
  interface Props {
    kind: 'alert' | 'confirm' | 'prompt' | 'beforeunload';
    message: string;
    defaultPrompt: string;
    url: string;
    onanswer: (accept: boolean, promptText?: string) => void;
    /** Watch-only viewers can see it but not answer. */
    canAnswer: boolean;
  }
  let { kind, message, defaultPrompt, url, onanswer, canAnswer }: Props = $props();

  let text = $state('');
  $effect(() => {
    text = defaultPrompt;
  });

  const host = $derived.by(() => {
    try {
      return new URL(url).host || 'This page';
    } catch {
      return 'This page';
    }
  });
  let cardEl = $state<HTMLElement | null>(null);
  let inputEl = $state<HTMLInputElement | null>(null);
  let primaryBtnEl = $state<HTMLButtonElement | null>(null);
  let stayBtnEl = $state<HTMLButtonElement | null>(null);
  const msgId = $props.id();
  $effect(() => {
    const _m = message;
    const _k = kind;
    const _c = canAnswer;
    void _m;
    if (_c && _k === 'prompt' && inputEl) {
      inputEl.focus({ preventScroll: true });
      inputEl.select();
    } else if (_c && _k === 'beforeunload' && stayBtnEl) {
      // Leaving discards the page's work: the safe answer takes focus.
      stayBtnEl.focus({ preventScroll: true });
    } else if (_c && primaryBtnEl) {
      primaryBtnEl.focus({ preventScroll: true });
    } else {
      cardEl?.focus({ preventScroll: true });
    }
  });

  function onkeydown(e: KeyboardEvent): void {
    if (!canAnswer || e.isComposing || e.keyCode === 229) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      onanswer(kind === 'alert');
    } else if (e.key === 'Enter' && kind === 'prompt') {
      e.preventDefault();
      onanswer(true, text);
    }
  }
</script>

<div
  class="dialog"
  role="alertdialog"
  aria-modal="false"
  aria-label={`${host} says`}
  aria-describedby={msgId}
  tabindex="-1"
  bind:this={cardEl}
  {onkeydown}
  data-testid="live-page-dialog"
>
  <p class="from"><span dir="ltr">{host}</span> says</p>
  {#if kind === 'beforeunload'}
    <p class="msg" id={msgId}>Leave this page? Changes you made may not be saved.</p>
  {:else}
    <p class="msg" id={msgId}>{message}</p>
  {/if}
  {#if kind === 'prompt'}
    <input dir="auto" class="input answer" bind:this={inputEl} bind:value={text} aria-label="Answer to the page" disabled={!canAnswer} />
  {/if}
  <div class="actions">
    {#if !canAnswer}
      <span class="dim">Waiting for the person driving this page.</span>
    {:else if kind === 'alert'}
      <button class="btn primary" bind:this={primaryBtnEl} onclick={() => onanswer(true)}>Close</button>
    {:else if kind === 'beforeunload'}
      <button class="btn" bind:this={stayBtnEl} onclick={() => onanswer(false)}>Stay</button>
      <button class="btn primary" bind:this={primaryBtnEl} onclick={() => onanswer(true)}>Leave</button>
    {:else if kind === 'prompt'}
      <button class="btn" onclick={() => onanswer(false)}>Cancel</button>
      <button class="btn primary" bind:this={primaryBtnEl} onclick={() => onanswer(true, text)}>Send answer</button>
    {:else}
      <button class="btn" onclick={() => onanswer(false)}>Cancel</button>
      <button class="btn primary" bind:this={primaryBtnEl} onclick={() => onanswer(true)}>Continue</button>
    {/if}
  </div>
</div>

<style>
  .dialog {
    width: min(400px, 100%);
    max-height: 100%;
    overflow-y: auto;
    padding: 14px 16px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    box-shadow: var(--glass-shadow);
    color: var(--text);
    font-size: var(--fs-m);
  }
  .dialog:focus {
    outline: none;
  }
  .dialog:focus-visible {
    outline: 2px solid color-mix(in srgb, var(--accent-text) 70%, transparent);
    outline-offset: 1px;
  }
  .from {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .msg {
    margin: 6px 0 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .answer {
    inline-size: 100%;
    margin-block-start: 10px;
  }
  .actions {
    display: flex;
    justify-content: flex-end;
    align-items: center;
    gap: 6px;
    margin-top: 12px;
  }
  .dim {
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
</style>
