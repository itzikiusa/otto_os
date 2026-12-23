<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import LazyTerminal from '../../lib/components/LazyTerminal.svelte'; // xterm stays out of page:threads until a terminal shows
  import { startMouseDrag } from '../../lib/dragCursor';
  import { paneResizer, RESIZE_TITLE } from '../../lib/paneResizer';
  import TerminalAddToChat from './TerminalAddToChat.svelte';
  import TerminalSwitch from './TerminalSwitch.svelte';

  interface Props {
    sessionId: string;
    title: string;
    onclose: () => void;
    /** The runtime thread a selection can be added to ("Add to chat"). */
    threadId?: string | null;
    /** The pane this shell belongs to (a transcript thread is its own shell). */
    paneId: string;
  }
  let { sessionId, title, onclose, threadId = null, paneId }: Props = $props();
  let selection = $state('');

  let tall = $state(false);
  let customHeight = $state<number | null>(null);
  const effectiveHeight = $derived(customHeight ?? (tall ? 360 : 220));
  const clampH = (px: number): number => Math.max(120, Math.min(520, Math.round(px)));

  function startResize(e: MouseEvent): void {
    if (e.button !== 0) return;
    const startY = e.clientY;
    const startH = effectiveHeight;
    let raf = 0;
    let next = startH;
    startMouseDrag(e, {
      cursor: 'row-resize',
      onMove: (ev) => {
        next = clampH(startH + (startY - ev.clientY));
        if (!raf) {
          raf = requestAnimationFrame(() => {
            raf = 0;
            customHeight = next;
          });
        }
      },
      onEnd: () => {
        if (raf) cancelAnimationFrame(raf);
        customHeight = next;
      },
    });
  }
</script>

<section
  class="tt-drawer otto-force-dark"
  class:tall
  style:block-size={customHeight !== null ? `${customHeight}px` : undefined}
  aria-label="Terminal for {title}"
  data-testid="thread-terminal-drawer-{sessionId}"
>
  <div
    class="tt-resize"
    role="separator"
    aria-orientation="horizontal"
    aria-label="Resize terminal"
    title={RESIZE_TITLE}
    use:paneResizer={{
      value: effectiveHeight,
      min: 120,
      max: 520,
      step: 16,
      bigStep: 48,
      onChange: (v) => (customHeight = clampH(v)),
      onReset: () => { customHeight = null; tall = false; },
      onDragStart: startResize,
      text: (v) => `${Math.round(v)}px`,
    }}
  ></div>
  <header class="tt-bar">
    <div class="tt-title">
      <Icon name="terminal" size={12} />
      <span>Terminal</span>
      <span class="tt-sub ellipsis" dir="auto">{title}</span>
    </div>
    <TerminalSwitch threadId={paneId} shows="thread" />
    <div class="tt-actions">
      <button
        type="button"
        class="icon-btn"
        aria-label={tall ? 'Restore terminal height' : 'Expand terminal height'}
        title={tall ? 'Restore height' : 'Expand height'}
        onclick={() => { customHeight = null; tall = !tall; }}
      >
        <Icon name={tall ? 'minimize' : 'maximize'} size={12} />
      </button>
      <button
        type="button"
        class="icon-btn"
        aria-label="Hide terminal"
        title="Hide terminal"
        onclick={onclose}
      >
        <Icon name="x" size={12} />
      </button>
    </div>
  </header>
  <div class="tt-body">
    <TerminalAddToChat text={selection} {threadId} />
    <LazyTerminal {sessionId} forceDark autoFocus resumeOnOpen onselection={(t) => (selection = t)} />
  </div>
</section>

<style>
  .tt-drawer {
    display: flex;
    flex-direction: column;
    block-size: 220px;
    /* Never more than ~half a short column (a phone on its side: 380 px). */
    max-block-size: 45%;
    flex-shrink: 0;
    border-block-start: 1px solid var(--border);
    background: var(--term-bg);
  }
  .tt-drawer.tall {
    block-size: 360px;
  }
  .tt-resize {
    flex: none;
    block-size: 6px;
    margin-block-start: -2px;
    cursor: row-resize;
    touch-action: none;
    position: relative;
    z-index: var(--z-sticky);
  }
  .tt-resize:hover,
  .tt-resize:focus-visible {
    background: var(--accent-soft);
    outline: none;
  }
  .tt-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    block-size: 30px;
    padding-inline: 10px;
    background: var(--surface);
    border-block-end: 1px solid var(--border);
    flex-shrink: 0;
  }
  .tt-title {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text);
  }
  .tt-sub {
    color: var(--text-dim);
    font-weight: 400;
  }
  .tt-actions {
    display: flex;
    align-items: center;
    gap: 2px;
    flex-shrink: 0;
  }
  .tt-body {
    position: relative;
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
  }
</style>
