<script lang="ts">
  import { createRafCoalescer } from '../rafCoalesce';
  import { tick } from 'svelte';
  import type { Terminal } from '@xterm/xterm';
  import type { Grid } from './termGridSync';
  import { readingRuns, terminalText } from './terminalReading';
  import { inspectPasteSafety } from './termFlow';
  import { confirmer } from '../confirm.svelte';
  import { ui } from '../stores/ui.svelte';
  import { ws } from '../stores/workspace.svelte';
  import { viewport } from '../stores/viewport.svelte';
  import { toasts } from '../toast.svelte';
  import Icon from './Icon.svelte';

  interface Props {
    sessionId: string;
    terminal: () => Terminal | null;
    connection: () => WebSocket | null;
    foreignGrid: Grid | null;
    exactGrid: boolean;
    localView: boolean;
    fontSize: number;
    claimOnAttach: boolean;
    connected: boolean;
    ended: boolean;
    relay: boolean;
    readOnly: boolean;
    hasMarks: boolean;
    jump: (kind: 'A' | 'D') => boolean;
    takeOver: () => void;
    enter: () => void;
    keybarVisible: boolean;
    phoneView: 'terminal' | 'read' | 'draft';
  }
  let { exactGrid = $bindable(), localView, fontSize, sessionId, terminal, connection, foreignGrid, claimOnAttach, connected, ended,
    relay, readOnly, hasMarks, jump, takeOver, enter, keybarVisible = $bindable(),
    phoneView = $bindable() }: Props = $props();

  // The terminal keeps parsing control sequences at their source grid. Read
  // only the visible tail during bursts, and freeze while selecting or reading
  // older lines. The exact view retains xterm search, colors and scrollback.
  function localOutput(el: HTMLElement) {
    const t = terminal();
    if (!t) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let following = true;
    let dirty = true;
    function paint() {
      timer = undefined;
      if (!dirty || !following || document.hidden || !t) return;
      const sel = document.getSelection();
      if (sel && !sel.isCollapsed && el.contains(sel.anchorNode)) return;
      dirty = false;
      const runs = readingRuns(t, Math.max(300, t.rows * 3));
      // Keep stable nodes across repaints, including the common case of
      // the same prompt with one new character at the end.
      for (let i = 0; i < runs.length; i++) {
        const span = el.children[i] ?? el.appendChild(document.createElement('span'));
        const { style, text } = runs[i];
        if (span.getAttribute('style') !== style) span.setAttribute('style', style);
        if (span.textContent !== text) span.textContent = text;
      }
      while (el.children.length > runs.length) el.lastElementChild?.remove();
      el.tabIndex = el.scrollHeight > el.clientHeight ? 0 : -1;
      el.scrollTop = el.scrollHeight;
    }
    function schedule() {
      if (dirty && following && timer === undefined) timer = setTimeout(paint, 80);
    }
    const changed = () => { dirty = true; schedule(); };
    const parsed = t.onWriteParsed(changed);
    const resized = t.onResize(changed);
    const scheduleResize = createRafCoalescer(() => {
      el.tabIndex = el.scrollHeight > el.clientHeight ? 0 : -1;
      if (following) el.scrollTop = el.scrollHeight;
    });
    const resize = new ResizeObserver(scheduleResize);
    resize.observe(el);
    el.onscroll = () => {
      following = el.scrollTop + el.clientHeight >= el.scrollHeight - 2;
      schedule();
    };
    el.onclick = () => {
      if (document.getSelection()?.isCollapsed) t.focus();
    };
    document.addEventListener('selectionchange', schedule);
    document.addEventListener('visibilitychange', schedule);
    paint();
    return { destroy() {
      clearTimeout(timer);
      parsed.dispose();
      resized.dispose();
      scheduleResize.cancel();
      resize.disconnect();
      document.removeEventListener('selectionchange', schedule);
      document.removeEventListener('visibilitychange', schedule);
    } };
  }

  // Local-only phone views. A draft never enters the terminal's input
  // stream until the named session and live socket are checked at submit.
  let readerText = $state('');
  let draftBySession = $state<Record<string, string>>({});
  let phonePanel: HTMLElement | undefined = $state();
  let submittingDraft = $state(false);

  // The phone and landscape media queries can fire in separate frames.
  // Keep both text and the open draft through that transient mode switch.
  $effect(() => {
    if (readOnly && phoneView === 'draft') phoneView = 'terminal';
    if (phoneView !== 'read') readerText = '';
  });

  function jumpCommand(kind: 'A' | 'D'): void {
    if (!jump(kind)) toasts.info(kind === 'A' ? 'No earlier command in scrollback' : 'No later result in scrollback');
  }

  async function openPhoneView(view: 'read' | 'draft'): Promise<void> {
    const term = terminal();
    if (!term) return;
    term.blur();
    keybarVisible = false;
    if (view === 'read') readerText = terminalText(term);
    else draftBySession[sessionId] ??= '';
    phoneView = view;
    await tick();
    if (!phonePanel) return;
    if (view === 'read') phonePanel.scrollTop = phonePanel.scrollHeight;
    else phonePanel.querySelector('textarea')?.focus();
  }

  async function submitDraft(): Promise<void> {
    const id = sessionId, target = terminal(), socket = connection(), text = draftBySession[id];
    if (!text?.trim() || !target || !socket || submittingDraft || relay || readOnly) return;
    const check = inspectPasteSafety(text);
    submittingDraft = true;
    try {
      if (check.needsConfirm && !await confirmer.ask(check.preview, {
        title: check.dangerous ? 'Send potentially destructive command?' : 'Send multiple lines to the terminal?',
        confirmLabel: 'Send', danger: check.dangerous,
      })) return;
      if (id !== sessionId || target !== terminal() || socket !== connection() || !connected || readOnly ||
          socket.readyState !== WebSocket.OPEN || ended || phoneView !== 'draft' || draftBySession[id] !== text) return;
      target.paste(text);
      enter();
      delete draftBySession[id];
      phoneView = 'terminal';
    } finally { submittingDraft = false; }
  }

</script>

{#if foreignGrid && connected && !ended}
  <div class="term-overlay remote-header" data-foreign-grid="{foreignGrid.cols}x{foreignGrid.rows}">
    <span class="remote-label" title="Another screen controls the terminal size">
      {#if localView}Live · Local size{:else}{viewport.navDrawer ? 'Viewing' : 'Exact grid'} · {foreignGrid.cols}×{foreignGrid.rows}{/if}
    </span>
    {#if !viewport.navDrawer}
      <button class="btn" aria-pressed={exactGrid} title="Show the original terminal grid, colors and full scrollback"
        onclick={() => exactGrid = !exactGrid}>Exact grid</button>
    {/if}
    <button class="btn" onclick={() => { phoneView = 'terminal'; takeOver(); terminal()?.focus(); }}
      title="Resize the session to this pane">Use this pane</button>
  </div>
{/if}

{#if localView}
  <div class="local-output" role="region" aria-label="Live terminal output"
    style:font-family={ui.termFontStack} style:font-size={fontSize + 'px'} use:localOutput></div>
{/if}

{#if viewport.navDrawer && phoneView !== 'terminal' && claimOnAttach}
  <section class="phone-panel" aria-label={phoneView === 'read' ? 'Terminal transcript' : 'Terminal draft'}>
    <div class="panel-tools">
      <button class="btn" onclick={() => { phoneView = 'terminal'; }}>Switch to terminal</button>
      {#if phoneView === 'read'}
        <button class="btn" onclick={() => openPhoneView('read')}>Refresh</button>
      {:else}
        <button class="btn primary" disabled={!draftBySession[sessionId]?.trim() || submittingDraft || !connected || ended}
          onclick={submitDraft}>{foreignGrid ? 'Take over and send' : 'Send'}</button>
      {/if}
    </div>
    {#if phoneView === 'read'}
      <div class="reader" role="region" aria-label="Terminal output" bind:this={phonePanel}>{readerText || 'No output yet'}</div>
    {:else}
      <div class="draft" bind:this={phonePanel}>
        <span>Send to <strong>{ws.getSession(sessionId)?.title || sessionId}</strong></span>
        <textarea dir="ltr" aria-label="Terminal draft" bind:value={draftBySession[sessionId]} placeholder="Write here without sending keystrokes"></textarea>
        <span>Send types this text and presses Enter.</span>
      </div>
    {/if}
  </section>
{/if}

{#if viewport.navDrawer && phoneView === 'terminal'}
  <div class="phone-controls" class:paired={!!foreignGrid} class:strip={claimOnAttach}>
    {#if claimOnAttach}
      <button class="phone-btn action" onclick={() => openPhoneView('read')} aria-label="Read transcript" title="Read transcript">Read</button>
      {#if !readOnly && !relay}
        <button class="phone-btn action" onclick={() => openPhoneView('draft')} title="Write without sending keystrokes">Draft</button>
      {/if}
      {#if hasMarks}
        <button class="phone-btn" onclick={() => jumpCommand('A')} title="Previous command" aria-label="Previous command"><Icon name="arrowUp" size={14} /></button>
        <button class="phone-btn" onclick={() => jumpCommand('D')} title="Next result" aria-label="Next result"><Icon name="arrowDown" size={14} /></button>
      {/if}
    {/if}
    {#if !foreignGrid}
    <!-- Task 5.3: on-screen zoom buttons (fontSize-based — no CSS zoom) -->
    <button
      class="phone-btn"
      onclick={() => ui.termZoomOut()}
      aria-label="Zoom out terminal"
      title="Zoom out terminal"
    ><Icon name="minus" size={14} /></button>
    <button
      class="phone-btn"
      onclick={() => ui.termZoomIn()}
      aria-label="Zoom in terminal"
      title="Zoom in terminal"
    ><Icon name="plus" size={14} /></button>
    <!-- Task 5.1: keyboard toggle — focuses term.textarea (real user gesture) -->
    <button
      class="phone-btn"
      class:active={keybarVisible}
      onclick={() => {
        keybarVisible = !keybarVisible;
        // iOS/Android: focus MUST happen inside the onclick to count as a
        // user gesture; the soft keyboard only appears for that gesture.
        if (keybarVisible) {
          terminal()?.focus();
        }
      }}
      aria-label="Toggle keyboard"
      title="Show/hide keyboard"
    >⌨</button>
    {/if}
  </div>
{/if}

<style>
  .term-overlay.remote-header {
    position: absolute;
    z-index: 6;
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    inset: 0 0 auto;
    height: 36px;
    padding-inline: 10px;
    box-sizing: border-box;
    border: 0;
    border-block-end: 1px solid var(--border);
    border-radius: 0;
    opacity: 1;
    background: var(--surface);
  }
  .local-output {
    position: absolute;
    inset-block: 42px 4px;
    inset-inline: 8px 0;
    direction: ltr;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    overflow-y: auto;
    overscroll-behavior: contain;
    line-height: 1.35;
    color: var(--text);
    background: var(--term-bg);
    user-select: text;
    -webkit-user-select: text;
    unicode-bidi: plaintext;
  }
  .remote-header [aria-pressed="true"] { background: var(--accent-soft); color: var(--accent-text); }
  .remote-label { min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .remote-header button { flex: none; white-space: nowrap; }
  .remote-header { overflow-x: auto; }
  :global(.phone) .remote-header { height: 46px; padding-inline: 6px 120px; }
  :global(.phone) .remote-header button { min-height: 40px; }
  .phone-panel {
    position: absolute;
    inset: 0;
    z-index: 9;
    display: flex;
    flex-direction: column;
    min-height: 0;
    background: var(--surface);
  }
  .panel-tools { display: flex; flex-wrap: wrap; justify-content: space-between; padding: 4px 8px; border-block-end: 1px solid var(--border); }
  .panel-tools button { min-height: 40px; }
  .reader {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    padding: 14px;
    font: var(--fs-m)/1.6 var(--font-mono);
    user-select: text;
    -webkit-user-select: text;
  }
  .draft { display: flex; flex-direction: column; gap: 10px; padding: 12px; flex: 1; min-height: 0; overflow: auto; }
  .draft span { color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .draft textarea { flex: 1; font-size: max(16px, var(--fs-m)); min-height: 64px; resize: none; }
  .phone-controls {
    position: absolute;
    bottom: 8px;
    inset-inline-end: 8px;
    z-index: 7;
    display: flex;
    flex-direction: row;
    gap: 6px;
    align-items: center;
  }
  .phone-controls.strip {
    inset: 0 0 auto;
    height: 46px;
    gap: 2px;
    background: var(--surface);
    border-block-end: 1px solid var(--border);
    justify-content: safe flex-end;
    overflow-x: auto;
  }
  .phone-controls.strip.paired { inset-inline-start: auto; max-width: 119px; justify-content: flex-start; }
  .phone-controls.strip { overflow-y: hidden; scrollbar-width: none; }
  .phone-controls.strip .phone-btn { border: none; }
  .phone-controls .action { font-size: var(--fs-s); }
  .phone-btn {
    /* ≥44×44px tap target (WCAG 2.5.5 / iOS HIG) */
    min-width: 44px;
    min-height: 44px;
    padding: 0 8px;
    display: flex;
    align-items: center;
    justify-content: center;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    /* Opaque: no glass over the terminal (foundations §7). */
    background: var(--surface);
    color: var(--text);
    font-size: var(--fs-xl);
    cursor: pointer;
    touch-action: manipulation;
    -webkit-tap-highlight-color: transparent;
    transition: background var(--dur-fast);
  }
  .phone-btn:active {
    background: var(--accent-solid);
    color: var(--accent-contrast);
  }
  .phone-btn.active {
    background: var(--accent-solid);
    color: var(--accent-contrast);
    border-color: var(--accent-solid);
  }

</style>
