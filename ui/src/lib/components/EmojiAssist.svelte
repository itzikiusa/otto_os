<!--
  Composer emoji for any chat textarea (lib/emojiInput.ts): Slack-style
  emoticons (`:) ` → 🙂, Backspace on it restores `:)`) and the `:shortcode`
  completion list. Mount it inside the composer's positioned box and call
  `onKey(e)` first from the textarea's keydown; `true` means it took the key.
  Edits go through `insertText`, so the textarea's own undo and `bind:value`
  see them as typing.
-->
<script lang="ts">
  import { createRafCoalescer } from '../rafCoalesce';
  import { effectiveCssZoom } from '../anchorPlace';
  import { isImeComposing } from '../safeNum';
  import { EmoticonConverter, shortcodeQuery, type EmojiEdit } from '../emojiInput';
  import { emojiPickerRows, emojiTableLoaded, loadEmojiTable, searchEmojiShortcodes, type EmojiSuggestion } from '../emojiShortcodes';
  import { ctxMenu } from '../contextmenu.svelte';

  interface Props {
    textareaEl: HTMLTextAreaElement | null | undefined;
    onaria?: (state: { listId: string | null; activeId: string | null }) => void;
  }
  let { textareaEl, onaria }: Props = $props();

  const id = $props.id();
  const converter = new EmoticonConverter();
  let query = $state.raw<{ start: number; query: string } | null>(null);
  let dismissedAt = $state(-1);
  let active = $state(0);
  let tableReady = $state(emojiTableLoaded());
  let composing = false;
  const items = $derived.by((): EmojiSuggestion[] => {
    if (!query || query.start === dismissedAt || !tableReady) return [];
    return searchEmojiShortcodes(query.query, 8);
  });

  function sync(): void {
    const el = textareaEl;
    const q = el && !composing && el.selectionStart === el.selectionEnd && document.activeElement === el ? shortcodeQuery(el.value, el.selectionStart) : null;
    if (q && !tableReady) void loadEmojiTable().then(() => (tableReady = true), () => {});
    if (!q || q.start !== query?.start) dismissedAt = -1;
    if (q?.start !== query?.start || q?.query !== query?.query) active = 0;
    query = q;
  }

  $effect(() => {
    onaria?.({
      listId: items.length ? `${id}-list` : null,
      activeId: items[active] ? `${id}-opt-${active}` : null,
    });
  });

  // A long composer can consume most of the visual viewport on a phone.
  function clamp(pop: HTMLElement) {
    const anchor = pop.parentElement!;
    const view = window.visualViewport;
    let lastMax = -1;
    let lastAfter: boolean | null = null;
    const fit = () => {
      const z = effectiveCssZoom(pop);
      const rect = anchor.getBoundingClientRect();
      const top = (view?.offsetTop ?? 0) / z;
      const above = rect.top / z - top - 12;
      const below = top + (view?.height ?? window.innerHeight) / z - rect.bottom / z - 12;
      const after = above < 100 && below > above;
      const nextMax = Math.floor(Math.max(0, Math.min(220, after ? below : above)));
      if (after !== lastAfter) {
        lastAfter = after;
        pop.classList.toggle('ea-below', after);
      }
      if (nextMax !== lastMax) {
        lastMax = nextMax;
        pop.style.maxBlockSize = `${nextMax}px`;
      }
    };
    const schedule = createRafCoalescer(fit);
    const resize = new ResizeObserver(schedule);
    resize.observe(anchor);
    fit();
    window.addEventListener('resize', schedule);
    view?.addEventListener('resize', schedule);
    view?.addEventListener('scroll', schedule);
    return { destroy() {
      schedule.cancel();
      resize.disconnect();
      window.removeEventListener('resize', schedule);
      view?.removeEventListener('resize', schedule);
      view?.removeEventListener('scroll', schedule);
    } };
  }

  $effect(() => {
    const el = textareaEl;
    if (!el) return;
    // Deferred: Chromium fires blur while the focused composer is being
    // removed, inside the block effect's teardown, where a state write throws
    // (state_unsafe_mutation).
    const close = (): void => queueMicrotask(() => { if (document.activeElement !== el) query = null; });
    const start = (): void => { composing = true; query = null; };
    const end = (): void => { composing = false; sync(); };
    el.addEventListener('compositionstart', start);
    el.addEventListener('compositionend', end);
    for (const t of ['input', 'keyup', 'click'] as const) el.addEventListener(t, sync);
    el.addEventListener('blur', close);
    return () => {
      for (const t of ['input', 'keyup', 'click'] as const) el.removeEventListener(t, sync);
      el.removeEventListener('blur', close);
      el.removeEventListener('compositionstart', start);
      el.removeEventListener('compositionend', end);
    };
  });

  function apply(el: HTMLTextAreaElement, e: EmojiEdit): void {
    el.setSelectionRange(e.from, e.to);
    if (!document.execCommand('insertText', false, e.insert)) {
      el.setRangeText(e.insert, e.from, e.to, 'end');
      el.dispatchEvent(new Event('input', { bubbles: true }));
    }
  }

  export async function openPicker(): Promise<void> {
    const el = textareaEl;
    if (!el || composing) return;
    const route = location.hash;
    const seq = ctxMenu.seq;
    const current = () => el.isConnected && textareaEl === el && route === location.hash && seq === ctxMenu.seq;
    try {
      await loadEmojiTable();
    } catch {
      if (current()) ctxMenu.showAt(el, [{ label: 'Couldn’t load emoji. Retry', action: () => void openPicker() }]);
      return;
    }
    if (!current()) return;
    tableReady = true;
    ctxMenu.showAt(el, emojiPickerRows().map(({ emoji, shortcode }) => ({
      label: `${emoji}  ${shortcode}`,
      action: () => {
        if (!el.isConnected || textareaEl !== el || el.disabled || el.readOnly) return;
        el.focus({ preventScroll: true });
        apply(el, { from: el.selectionStart, to: el.selectionEnd, insert: emoji });
      },
    })), { filter: true, filterPlaceholder: 'Search emoji', maxVisible: 24 });
  }

  function accept(s: EmojiSuggestion): void {
    const el = textareaEl;
    if (!el || !query) return;
    const spaced = /\s/.test(el.value[el.selectionStart] ?? '');
    el.focus();
    apply(el, { from: query.start, to: el.selectionStart, insert: spaced ? s.emoji : `${s.emoji} ` });
    query = null;
  }

  export function onKey(e: KeyboardEvent): boolean {
    const el = textareaEl;
    if (!el) return false;
    // Let the IME own the event, including candidate confirmation on platforms
    // that omit isComposing on Enter. The composer must not treat it as Send.
    if (e.isComposing || composing || e.keyCode === 229) return true;
    if (items.length > 0) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        active = (active + (e.key === 'ArrowDown' ? 1 : items.length - 1)) % items.length;
        document.getElementById(`${id}-opt-${active}`)?.scrollIntoView({ block: 'nearest' });
        return true;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        dismissedAt = query?.start ?? -1;
        return true;
      }
      if ((e.key === 'Tab' && !e.shiftKey) || (e.key === 'Enter' && !isImeComposing(e) && !e.shiftKey && !e.metaKey && !e.ctrlKey)) {
        e.preventDefault();
        accept(items[active]);
        return true;
      }
    }
    if (e.metaKey || e.ctrlKey || e.altKey) return false;
    const edit = converter.key(e.key, el.value, el.selectionStart, el.selectionEnd);
    if (!edit) return false;
    e.preventDefault();
    apply(el, edit);
    return true;
  }
</script>

{#if items.length > 0}
  <div class="ea-pop" use:clamp id="{id}-list" role="listbox" aria-label="Emoji" data-testid="emoji-pop">
    {#each items as s, i (s.shortcode)}
      <div
        id="{id}-opt-{i}"
        class="ea-row"
        class:active={i === active}
        role="option"
        tabindex="-1"
        aria-selected={i === active}
        onmousedown={(ev) => {
          ev.preventDefault();
          accept(s);
        }}
        onmouseenter={() => (active = i)}
      >
        <span class="ea-emoji" aria-hidden="true">{s.emoji}</span>
        <span class="ea-name mono" dir="ltr">:{s.shortcode}:</span>
      </div>
    {/each}
  </div>
{/if}

<style>
  .ea-pop {
    position: absolute;
    inset-inline: 0;
    inset-block-end: calc(100% + 4px);
    z-index: var(--z-popover);
    display: flex;
    flex-direction: column;
    gap: 2px;
    max-block-size: min(220px, 35dvh);
    overflow-y: auto;
    padding: 4px;
    border-radius: var(--radius-m);
    border: 1px solid var(--border);
    background: var(--surface-2);
  }
  .ea-pop:global(.ea-below) {
    inset-block-end: auto;
    inset-block-start: calc(100% + 4px);
  }
  .ea-row {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 8px;
    border-radius: var(--radius-s);
    cursor: pointer;
    font-size: var(--fs-s);
    min-width: 0;
  }
  @media (pointer: coarse) {
    .ea-row { min-block-size: var(--hit-min); }
  }
  .ea-row.active {
    background: var(--accent-soft);
  }
  .ea-emoji {
    font-size: var(--fs-l);
  }
  .ea-name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-dim);
  }
</style>
