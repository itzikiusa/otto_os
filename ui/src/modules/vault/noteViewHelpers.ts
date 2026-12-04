// Extracted render cache, wikilink/tag completion, and history menu helpers for NoteView.
import type { Completion, CompletionContext, CompletionResult } from '@codemirror/autocomplete';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import type { VaultSwitchHit, VaultTagCount } from '../../lib/api/types';

const renderCache = new Map<string, string>();
const RENDER_CACHE_MAX = 8;
const RENDER_CHAR_CAP = 8 * 1024 * 1024;
let renderCacheChars = 0;

export function getCachedNoteHtml(key: string): string | undefined {
  const hit = renderCache.get(key);
  if (hit !== undefined) {
    renderCache.delete(key);
    renderCache.set(key, hit);
  }
  return hit;
}

export function hasCachedNoteHtml(key: string): boolean {
  return renderCache.has(key);
}

export function cacheNoteHtml(key: string, html: string): void {
  const prev = renderCache.get(key);
  if (prev !== undefined) {
    renderCacheChars -= prev.length;
    renderCache.delete(key);
  }
  renderCache.set(key, html);
  renderCacheChars += html.length;
  while (renderCache.size > RENDER_CACHE_MAX || (renderCacheChars > RENDER_CHAR_CAP && renderCache.size > 1)) {
    const first = renderCache.entries().next().value;
    if (!first) break;
    renderCache.delete(first[0]);
    renderCacheChars = Math.max(0, renderCacheChars - first[1].length);
  }
}

export function buildHistoryMenuItems(
  stack: readonly string[],
  onPick: (index: number) => void,
): MenuItem[] {
  const items: MenuItem[] = [];
  for (let i = stack.length - 1; i >= Math.max(0, stack.length - 15); i--) {
    const p = stack[i];
    const name = (p.split('/').pop() ?? p).replace(/\.md$/i, '');
    items.push({
      label: name,
      hint: p.includes('/') ? p.slice(0, p.lastIndexOf('/')) : undefined,
      action: () => onPick(i),
    });
  }
  return items;
}

export async function runVaultCompletions(
  cx: CompletionContext,
  opts: {
    querySwitcher: (q: string, signal?: AbortSignal) => Promise<VaultSwitchHit[]>;
    getTags: () => readonly VaultTagCount[];
    setPending: (ac: AbortController | null, timer: ReturnType<typeof setTimeout> | null) => void;
    clearPending: () => void;
  },
): Promise<CompletionResult | null> {
  const wiki = cx.matchBefore(/\[\[([^\]\n]*)$/);
  if (wiki) {
    const q = wiki.text.slice(2);
    opts.clearPending();
    const ac = typeof AbortController !== 'undefined' ? new AbortController() : null;
    let timer: ReturnType<typeof setTimeout> | null = null;
    opts.setPending(ac, null);
    const cancel = () => {
      if (timer) { clearTimeout(timer); timer = null; }
      ac?.abort();
    };
    cx.addEventListener('abort', cancel);
    if (q.length > 0 && !cx.explicit) {
      const waited = await new Promise<boolean>((resolve) => {
        timer = setTimeout(() => { timer = null; resolve(true); }, 90);
        opts.setPending(ac, timer);
        ac?.signal.addEventListener('abort', () => resolve(false), { once: true });
      });
      if (!waited || cx.aborted || ac?.signal.aborted) return null;
    }
    if (cx.aborted || ac?.signal.aborted) return null;
    const hits = await opts.querySwitcher(q, ac?.signal).catch(() => []);
    if (cx.aborted || ac?.signal.aborted) return null;
    const options: Completion[] = hits.slice(0, 30).map((h) => {
      const target = h.path.replace(/\.md$/i, '');
      const insert = h.alias ? `${target}|${h.alias}]]` : `${target}]]`;
      return { label: h.alias ?? h.title, detail: h.path, apply: insert, type: 'text' };
    });
    return { from: wiki.from + 2, options, filter: false };
  }
  const tag = cx.matchBefore(/(?:^|\s)#([\p{L}\p{N}_\-/]*)$/u);
  if (tag && cx.explicit !== false) {
    const start = tag.text.indexOf('#');
    const q = tag.text.slice(start + 1).toLowerCase();
    const options: Completion[] = opts.getTags()
      .filter((t) => t.tag.toLowerCase().startsWith(q))
      .slice(0, 20)
      .map((t) => ({ label: `#${t.tag}`, apply: t.tag, detail: `${t.count}`, type: 'keyword' }));
    if (!options.length) return null;
    return { from: tag.from + start + 1, options, filter: false };
  }
  return null;
}
