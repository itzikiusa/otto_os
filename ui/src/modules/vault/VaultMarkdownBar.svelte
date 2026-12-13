<script lang="ts">
  // Compact Markdown formatting bar for Vault Edit & Split modes.
  // Drives the CodeMirror EditorView via cm-md-assist commands (the editor's
  // own `.is-md-assist` shortcuts and `/` block menu use the exact same commands).
  import { EditorSelection } from '@codemirror/state';
  import { EditorView } from '@codemirror/view';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import {
    BLOCKS,
    formatTableAtCursor,
    insertBlock,
    insertLink,
    setHeading,
    toggleLinePrefix,
    toggleWrap,
  } from '../../lib/components/cm-md-assist';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { toasts } from '../../lib/toast.svelte';

  interface Props {
    editorHost: HTMLElement | undefined;
    splitMode?: boolean;
    scrollSync?: boolean;
    ontogglesync?: () => void;
  }
  let { editorHost, splitMode = false, scrollSync = true, ontogglesync }: Props = $props();

  function view(): EditorView | null {
    const el = editorHost?.querySelector<HTMLElement>('.cm-editor');
    return el ? EditorView.findFromDOM(el) : null;
  }

  function run(cmd: (v: EditorView) => boolean): void {
    const v = view();
    if (!v) return;
    cmd(v);
    v.focus();
  }

  const block = (label: string) => (v: EditorView) => {
    const found = BLOCKS.find((b) => b.label === label);
    if (found) insertBlock(v, found);
    return true;
  };

  function insertWikilink(v: EditorView): boolean {
    const { state } = v;
    const tr = state.changeByRange((r) => {
      const text = state.sliceDoc(r.from, r.to);
      const insert = `[[${text || 'Note'}]]`;
      const sel = text
        ? EditorSelection.cursor(r.from + insert.length)
        : EditorSelection.range(r.from + 2, r.from + 6);
      return { changes: { from: r.from, to: r.to, insert }, range: sel };
    });
    v.dispatch(state.update(tr, { scrollIntoView: true, userEvent: 'input' }));
    return true;
  }

  interface Btn { id: string; label: string; keys?: string; icon?: IconName; glyph?: string; cmd: (v: EditorView) => boolean }
  const BUTTONS: Btn[] = [
    { id: 'bold', label: 'Bold', keys: '⌘B', glyph: 'B', cmd: toggleWrap('**') },
    { id: 'italic', label: 'Italic', glyph: 'I', cmd: toggleWrap('*') },
    { id: 'code', label: 'Inline code', icon: 'code', cmd: toggleWrap('`') },
    { id: 'link', label: 'Link', keys: 'paste URL over selection', icon: 'link', cmd: insertLink },
    { id: 'wikilink', label: 'Wikilink', glyph: '[[]]', cmd: insertWikilink },
    { id: 'bullet', label: 'Bulleted list', icon: 'listBullet', cmd: toggleLinePrefix('bullet') },
    { id: 'number', label: 'Numbered list', icon: 'listNumbered', cmd: toggleLinePrefix('number') },
    { id: 'check', label: 'Checklist', icon: 'listCheck', cmd: toggleLinePrefix('check') },
    { id: 'quote', label: 'Quote', icon: 'quote', cmd: toggleLinePrefix('quote') },
    { id: 'callout', label: 'Callout', icon: 'info', cmd: block('Callout') },
    { id: 'codeblock', label: 'Code block', glyph: '```', cmd: block('Code block') },
    { id: 'table', label: 'Table', keys: 'Tab moves cells', icon: 'grid', cmd: block('Table') },
  ];
  const tip = (b: Btn): string => (b.keys ? `${b.label} (${b.keys})` : b.label);

  function headingMenu(e: MouseEvent): void {
    const items: MenuItem[] = [1, 2, 3, 4].map((n) => ({
      label: `Heading ${n}`,
      hint: '#'.repeat(n),
      action: () => run(setHeading(n)),
    }));
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'start' });
  }

  let width = $state(0);
  // Reserve space for Heading, More and the entire Sync scroll control,
  // including the larger touch targets used on tablets.
  const visible = $derived(Math.max(0, Math.floor((width - (splitMode ? 222 : 122)) / 48)));

  function moreMenu(e: MouseEvent): void {
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      ...BUTTONS.slice(visible).map(b => ({ label: b.label, icon: b.icon, hint: b.keys, action: () => run(b.cmd) })),
      {
        label: 'Format table',
        icon: 'format',
        action: () => run((v) => formatTableAtCursor(v) || (toasts.info('Put the cursor in a table first'), true)),
      },
      { label: 'Divider', action: () => run(block('Divider')) },
      { separator: true },
      { label: 'Type / on an empty line for blocks', disabled: true },
    ], { align: 'end' });
  }

  const keepFocus = (e: Event): void => e.preventDefault();
</script>

<div class="vmd-row" bind:clientWidth={width} role="toolbar" aria-label="Markdown formatting" data-testid="vault-md-toolbar">
  <button
    type="button"
    class="vmd-btn"
    title="Heading"
    aria-label="Heading"
    aria-haspopup="menu"
    onmousedown={keepFocus}
    onclick={headingMenu}
  >
    <span class="vmd-glyph">H</span><Icon name="chevronDown" size={12} />
  </button>
  {#each BUTTONS.slice(0, visible) as b (b.id)}
    <button
      type="button"
      class="vmd-btn"
      title={tip(b)}
      aria-label={tip(b)}
      onmousedown={keepFocus}
      onclick={() => run(b.cmd)}
    >
      {#if b.icon}
        <Icon name={b.icon} size={14} />
      {:else}
        <span class="vmd-glyph" class:italic={b.id === 'italic'} class:mono={b.id === 'wikilink' || b.id === 'codeblock'}>{b.glyph}</span>
      {/if}
    </button>
  {/each}
  <button
    type="button"
    class="vmd-btn"
    title="More formatting options"
    aria-label="More formatting options"
    aria-haspopup="menu"
    onmousedown={keepFocus}
    onclick={moreMenu}
  >
    <Icon name="more" size={14} />
  </button>
  {#if splitMode && ontogglesync}
    <span class="vmd-spacer"></span>
    <button
      type="button"
      class="vmd-btn vmd-sync"
      class:on={scrollSync}
      aria-pressed={scrollSync}
      title={scrollSync ? 'Scroll sync on — click to unlock panes' : 'Scroll sync off — click to sync editor and preview'}
      onclick={ontogglesync}
    >
      <Icon name="swap" size={12} />
      <span>Sync scroll</span>
    </button>
  {/if}
</div>

<style>
  .vmd-row {
    display: flex;
    align-items: center;
    gap: 2px;
    padding-block: 4px;
    padding-inline: 10px;
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    flex-shrink: 0;
    min-inline-size: 0;
    overflow-x: auto;
    scrollbar-width: none;
  }
  .vmd-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 4px;
    min-inline-size: 26px;
    block-size: 26px;
    padding-inline: 6px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
    flex-shrink: 0;
  }
  @media (hover: hover) {
    .vmd-btn:hover {
      background: var(--hover);
      color: var(--text);
    }
  }
  .vmd-btn:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .vmd-glyph {
    font-weight: 600;
    font-size: var(--fs-s);
    line-height: 1;
  }
  .vmd-glyph.italic {
    font-style: italic;
  }
  .vmd-glyph.mono {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
  .vmd-spacer {
    flex: 1;
  }
  .vmd-sync.on {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  @media (pointer: coarse) {
    .vmd-btn {
      min-inline-size: var(--hit-min);
      block-size: var(--hit-min);
    }
  }
</style>
