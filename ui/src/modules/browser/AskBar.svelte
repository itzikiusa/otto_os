<script lang="ts">
  import { plural } from '../../lib/plural';
  // Ask bar: one line of input that submits a `/browser/ask` turn into an
  // agent session — the page the user is on, the marks on it (fenced
  // server-side, same as send-to-session), and the question. The Browser
  // page hosts it under its embedded agent dock (AgentDock); the agent-mode
  // right panel's v2 Browser tab hosts it standalone, targeting the active
  // session. Marks are included by default so "what does the element I
  // marked do?" resolves without the agent guessing which element is meant.

  import { browser } from '../../lib/stores/browser.svelte';
  import { toastError } from '../../lib/toastError';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { livePageText } from './livePageText';

  interface Props {
    /** The session the question goes to; null disables the bar with a hint. */
    sessionId: string | null;
    /** Hint shown when no session is bound (differs per host). */
    unboundHint?: string;
    /** The bound session's terminal is on screen right above the bar (no
     *  "sent" toast needed — the answer is visibly arriving). */
    terminalVisible?: boolean;
  }
  let { sessionId, unboundHint = 'Attach an agent session to ask about this page.', terminalVisible = false }: Props = $props();

  let text = $state('');
  let includeMarks = $state(true);
  let sending = $state(false);
  let inputEl = $state<HTMLTextAreaElement | null>(null);
  // Set right after a mark lands so the placeholder nudges toward it.
  let justMarked = $state(false);

  const url = $derived(browser.activeTab?.url ?? '');
  const marks = $derived(browser.annotations.filter((a) => a.url === url));
  const session = $derived(sessionId ? (ws.getSession(sessionId) ?? null) : null);
  const status = $derived(sessionId ? (ws.statusMap[sessionId] ?? session?.status ?? null) : null);
  const live = $derived(status === 'running' || status === 'working' || status === 'idle');
  /** Otto keeps a private tab from agents: its address never leaves the window. */
  const isPrivate = $derived(!!browser.activeTab?.private);
  const canSend = $derived(!!sessionId && live && !!url && !isPrivate && text.trim() !== '' && !sending);

  // A mark just landed from this device — focus the bar and hint at it, so
  // the natural next step ("what is this?") is one keystroke away.
  let lastTick = browser.markTick;
  $effect(() => {
    const tick = browser.markTick;
    if (tick === lastTick) return;
    lastTick = tick;
    if (!sessionId) return;
    justMarked = true;
    inputEl?.focus();
  });
  // Clear the hint once the user starts typing or moves to another page.
  let lastUrl: string | undefined;
  $effect(() => {
    if (lastUrl !== undefined && url !== lastUrl) justMarked = false;
    lastUrl = url;
    if (text !== '') justMarked = false;
  });

  const placeholder = $derived(
    !sessionId
      ? unboundHint
      : isPrivate
        ? 'Private tabs aren’t shared with agents.'
      : !url
        ? 'Open a page first.'
        : !live
          ? 'The attached session is not live — resume it to ask.'
          : justMarked
            ? 'Ask about the element you just marked… (⏎ to send)'
            : 'Ask the agent about this page… (⏎ to send, ⇧⏎ for a new line)',
  );

  async function send(): Promise<void> {
    if (!canSend || !sessionId) return;
    const targetSessionId = sessionId;
    const targetSessionTitle = session?.title ?? undefined;
    const targetTab = browser.activeTab;
    const targetUrl = url;
    const q = text.trim();
    const ids = includeMarks ? marks.slice(-20).map((a) => a.id) : [];
    sending = true;
    try {
      // A live tab's visible text rides along (the agent can't fetch a logged-in page).
      const page_text = await livePageText(targetTab);
      await browser.ask({ session_id: targetSessionId, url: targetUrl, text: q, annotation_ids: ids, page_text });
      if (text.trim() === q) {
        text = '';
        if (inputEl) inputEl.style.height = 'auto';
      }
      justMarked = false;
      // The answer streams into the agent's terminal; when that isn't on
      // screen (collapsed dock, or the embedded bar) say where it went.
      if (!terminalVisible) toasts.success('Sent to the agent', targetSessionTitle);
    } catch (e) {
      toastError('Couldn’t ask the question', e);
    } finally {
      sending = false;
    }
  }

  function onkeydown(e: KeyboardEvent): void {
    // Enter while an IME composes confirms the candidate, never sends (keyCode 229: WebKit).
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.keyCode !== 229) {
      e.preventDefault();
      void send();
    }
  }

  // Grow with content up to a few lines; the terminal above keeps the rest.
  function autosize(): void {
    if (!inputEl) return;
    inputEl.style.height = 'auto';
    inputEl.style.height = `${Math.min(inputEl.scrollHeight, 120)}px`;
  }
</script>

<div class="askbar" class:disabled={!sessionId}>
  <textarea dir="auto"
    bind:this={inputEl}
    bind:value={text}
    rows="1"
    {placeholder}
    disabled={!sessionId || !url || isPrivate}
    onkeydown={onkeydown}
    oninput={autosize}
    aria-label="Ask the agent about this page"
  ></textarea>
  {#if url && !isPrivate}
  <label class="marks-chip" class:off={!includeMarks || marks.length === 0} title={marks.length === 0 ? 'No marks on this page yet — use Mark passage to add one' : "Include this page's marks in the question so the agent knows which elements you mean"}>
    <input type="checkbox" bind:checked={includeMarks} disabled={marks.length === 0} />
    <Icon name="target" size={12} />
    <span>{plural(marks.length, 'mark')}</span>
  </label>
  {/if}
  <button class="send" onclick={send} disabled={!canSend} title="Send to the agent (⏎)" aria-label="Send">
    <Icon name="send" size={13} />
  </button>
</div>

<style>
  .askbar {
    display: flex;
    align-items: flex-end;
    gap: 6px;
    padding: 6px 12px;
    border-top: 1px solid var(--border);
    background: var(--surface);
  }
  textarea {
    flex: 1;
    min-height: 30px;
    max-height: 120px;
    resize: none;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    padding: 4px 10px;
    font: inherit;
    font-size: var(--fs-m);
    line-height: 1.35;
  }
  textarea:focus {
    outline: none;
    border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong)
  }
  textarea:disabled {
    opacity: var(--disabled-opacity);
  }
  .marks-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 30px;
    padding: 0 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
    color: var(--accent-text);
    background: var(--accent-soft);
    cursor: pointer;
    white-space: nowrap;
    user-select: none;
  }
  .marks-chip.off {
    color: var(--text-dim);
    background: transparent;
  }
  /* The checkbox is visually hidden, so the chip carries its focus ring. */
  .marks-chip:focus-within {
    outline: 2px solid var(--accent-text);
    outline-offset: 1px;
  }
  .marks-chip input {
    position: absolute;
    opacity: 0;
    width: 0;
    height: 0;
  }
  .send {
    display: flex;
    align-items: center;
    justify-content: center;
    width: 30px;
    height: 30px;
    border-radius: var(--radius-s);
    border: 1px solid var(--accent-solid);
    background: var(--accent-solid);
    color: var(--accent-contrast);
    cursor: pointer;
  }
  .send:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }
  .send:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
  @media (pointer: coarse), (max-width: 640px) {
    .send { min-width: 36px; min-height: 36px; }
  }
</style>
