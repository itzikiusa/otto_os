<script lang="ts">
  // The bottom terminal drawer under the stage (T3): plain project shells in
  // the thread's folder, as tabs, with New, Split (two side by side) and Kill.
  // Its shells are ordinary shell sessions tagged `meta.threads_terminal`, so
  // they stay out of the thread lists. Lazy: loads when first opened.
  import { tick } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyTerminal from '../../lib/components/LazyTerminal.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { startMouseDrag } from '../../lib/dragCursor';
  import { focusOnMount } from '../../lib/focusOnMount';
  import { paneResizer, RESIZE_TITLE } from '../../lib/paneResizer';
  import { SCRATCH_WORKSPACE_ID, ws } from '../../lib/stores/workspace.svelte';
  import { toastError } from '../../lib/toastError';
  import { threadsChrome } from './threadsChrome.svelte';
  import { threads } from './threadsStore.svelte';
  import { runtimeThreads } from './runtime/runtimeThreads.svelte';
  import TerminalAddToChat from './TerminalAddToChat.svelte';
  import { projectNameFromCwd } from './threadsHelpers';

  interface Props {
    cwd: string | null;
  }
  let { cwd }: Props = $props();

  let busy = $state(false);
  let selection = $state('');
  /** "Add to chat" goes to the focused thread's draft (a runtime thread only). */
  const chatId = $derived(threads.focusedSessionId && runtimeThreads.get(threads.focusedSessionId) ? threads.focusedSessionId : null);
  let tall = $state(false);
  let customHeight = $state<number | null>(null);
  let renamingId = $state<string | null>(null);
  let renameDraft = $state('');
  const effectiveHeight = $derived(customHeight ?? (tall ? 420 : 240));
  const clampH = (px: number): number => Math.max(120, Math.min(560, Math.round(px)));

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

  function beginRenameTab(t: { id: string; title: string }, i: number): void {
    renamingId = t.id;
    renameDraft = t.title.startsWith('Terminal · ') ? `Terminal ${i + 1}` : t.title;
  }

  async function commitRenameTab(t: { id: string; title: string }): Promise<void> {
    if (renamingId !== t.id) return;
    renamingId = null;
    const next = renameDraft.trim();
    if (!next || next === t.title) return;
    try {
      await ws.renameSession(t.id, next);
    } catch (e) {
      toastError('Couldn’t rename terminal', e);
    }
  }

  function tabLabel(t: { title: string }, i: number): string {
    return t.title && !t.title.startsWith('Terminal · ') ? t.title : `Terminal ${i + 1}`;
  }

  const terms = $derived(
    threadsChrome.terminalIds
      .map((id) => ws.getSession(id))
      .filter((s): s is NonNullable<typeof s> => !!s && !s.archived),
  );
  const active = $derived(terms.find((t) => t.id === threadsChrome.terminalActive) ?? terms[0] ?? null);
  const second = $derived(
    threadsChrome.terminalSplit ? (terms.find((t) => t.id !== active?.id) ?? null) : null,
  );

  // A selection leaves with its terminal (switched, killed, removed elsewhere):
  // the unmounted xterm never reports its selection cleared.
  $effect(() => {
    void active?.id;
    void second?.id;
    selection = '';
  });

  // Drop ids whose sessions are gone (killed elsewhere, another machine).
  $effect(() => {
    if (!ws.listSettled) return;
    threadsChrome.pruneTerminals(new Set(ws.sessions.filter((s) => !s.archived).map((s) => s.id)));
  });

  async function newTerminal(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      const s = await ws.createSessionQuiet(
        {
          kind: 'agent',
          provider: 'shell',
          title: `Terminal · ${projectNameFromCwd(cwd)}`,
          cwd: cwd || null,
          meta: { surface: 'threads', threads_terminal: true },
        },
        { scratch: ws.current === null && ws.currentId !== SCRATCH_WORKSPACE_ID },
      );
      threadsChrome.addTerminal(s.id);
    } catch (e) {
      toastError('Couldn’t open a terminal', e);
    } finally {
      busy = false;
    }
  }

  async function kill(id: string): Promise<void> {
    const t = terms.find((x) => x.id === id);
    const label = t ? tabLabel(t, terms.indexOf(t)) : 'this terminal';
    const ok = await confirmer.ask(`Kill “${label}”? Any running shell process in it will terminate.`, {
      title: 'Kill terminal',
      confirmLabel: 'Kill',
      danger: true,
    });
    if (!ok) return;
    try {
      await ws.killSession(id);
      threadsChrome.dropTerminal(id);
    } catch (e) {
      toastError('Couldn’t kill the terminal', e);
    }
  }

  // Opening the drawer with no shell starts one — once (a failure shows its
  // toast and leaves New for a manual retry, never a loop).
  let autoTried = false;
  $effect(() => {
    if (!autoTried && ws.listSettled && terms.length === 0 && !busy) {
      autoTried = true;
      void newTerminal();
    }
  });
</script>

<section
  class="ttd otto-force-dark"
  class:tall
  style:block-size={customHeight !== null ? `${customHeight}px` : undefined}
  aria-label="Terminal"
  data-testid="threads-terminal-dock"
>
  <div
    class="ttd-resize"
    role="separator"
    aria-orientation="horizontal"
    aria-label="Resize terminal dock"
    title={RESIZE_TITLE}
    use:paneResizer={{
      value: effectiveHeight,
      min: 120,
      max: 560,
      step: 16,
      bigStep: 48,
      onChange: (v) => (customHeight = clampH(v)),
      onReset: () => { customHeight = null; tall = false; },
      onDragStart: startResize,
      text: (v) => `${Math.round(v)}px`,
    }}
  ></div>
  <header class="ttd-bar">
    <div class="ttd-tabs" role="group" aria-label="Terminals">
      {#each terms as t, i (t.id)}
        {#if renamingId === t.id}
          <input
            class="ttd-rename"
            dir="auto"
            aria-label="Terminal tab name"
            bind:value={renameDraft}
            use:focusOnMount
            onblur={() => void commitRenameTab(t)}
            onkeydown={(e) => {
              if (e.key === 'Enter') { e.preventDefault(); void commitRenameTab(t); }
              else if (e.key === 'Escape') { e.preventDefault(); renamingId = null; void tick(); }
            }}
          />
        {:else}
          <button
            type="button"
            class="ttd-tab"
            class:on={t.id === active?.id || t.id === second?.id}
            aria-pressed={t.id === active?.id}
            title="{t.cwd ?? t.title} — double-click to rename"
            onclick={() => (threadsChrome.terminalActive = t.id)}
            ondblclick={() => beginRenameTab(t, i)}
          >
            <Icon name="terminal" size={12} />
            <span class="ellipsis">{tabLabel(t, i)}</span>
          </button>
        {/if}
      {/each}
    </div>
    <span class="ttd-grow"></span>
    <button type="button" class="icon-btn" aria-label="New terminal" title="New terminal" disabled={busy} onclick={() => void newTerminal()}>
      <Icon name="plus" size={12} />
    </button>
    <button
      type="button"
      class="icon-btn"
      class:ttd-on={threadsChrome.terminalSplit}
      aria-pressed={threadsChrome.terminalSplit}
      aria-label="Split terminals side by side"
      title={terms.length > 1 ? 'Split' : 'Open a second terminal to split'}
      disabled={terms.length < 2}
      onclick={() => threadsChrome.toggleSplit()}
    >
      <Icon name="split" size={12} />
    </button>
    <button
      type="button"
      class="icon-btn"
      aria-label="Kill the active terminal"
      title="Kill terminal"
      disabled={!active}
      onclick={() => active && void kill(active.id)}
    >
      <Icon name="trash" size={12} />
    </button>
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
      aria-label="Hide terminal drawer"
      title="Hide terminal"
      onclick={() => threadsChrome.setTerminal(false)}
    >
      <Icon name="x" size={12} />
    </button>
  </header>
  <div class="ttd-body" class:split={!!second}>
    <TerminalAddToChat text={selection} threadId={chatId} />
    {#if active}
      {#key active.id}
        <div class="ttd-pane"><LazyTerminal sessionId={active.id} forceDark autoFocus resumeOnOpen onselection={(t) => (selection = t)} /></div>
      {/key}
    {/if}
    {#if second}
      {#key second.id}
        <div class="ttd-pane"><LazyTerminal sessionId={second.id} forceDark resumeOnOpen onselection={(t) => (selection = t)} /></div>
      {/key}
    {/if}
  </div>
</section>

<style>
  .ttd {
    display: flex;
    flex-direction: column;
    block-size: 240px;
    /* Never more than ~half a short column (a phone on its side: 380 px). */
    max-block-size: 45%;
    flex-shrink: 0;
    border-block-start: 1px solid var(--border);
    background: var(--term-bg);
  }
  .ttd.tall {
    block-size: 420px;
  }
  .ttd-resize {
    flex: none;
    block-size: 6px;
    margin-block-start: -2px;
    cursor: row-resize;
    touch-action: none;
    position: relative;
    z-index: var(--z-sticky);
  }
  .ttd-resize:hover,
  .ttd-resize:focus-visible {
    background: var(--accent-soft);
    outline: none;
  }
  .ttd-rename {
    inline-size: 120px;
    block-size: 24px;
    padding-inline: 6px;
    border: 1px solid var(--accent-line-strong);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    outline: none;
  }
  .ttd-rename:focus {
    border-color: var(--accent-line-strong);
    box-shadow: 0 0 0 2px var(--accent-soft);
  }
  .ttd-bar {
    display: flex;
    align-items: center;
    gap: 2px;
    block-size: 32px;
    padding-inline: 8px;
    background: var(--surface);
    border-block-end: 1px solid var(--border);
    flex-shrink: 0;
  }
  .ttd-tabs {
    display: flex;
    gap: 2px;
    min-width: 0;
    overflow-x: auto;
  }
  .ttd-tab {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    block-size: 24px;
    padding-inline: 8px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    white-space: nowrap;
    cursor: pointer;
  }
  .ttd-tab.on {
    background: var(--hover);
    color: var(--text);
  }
  .ttd-grow {
    flex: 1;
  }
  .ttd-on {
    color: var(--accent-text);
  }
  .ttd-body {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
  }
  .ttd-pane {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
  }
  .ttd-body.split .ttd-pane + .ttd-pane {
    border-inline-start: 1px solid var(--border);
  }
  @media (prefers-reduced-motion: no-preference) {
    .ttd {
      animation: otto-fade-in var(--dur-enter) var(--ease-out);
    }
  }
</style>
