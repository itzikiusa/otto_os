// DOM & markdown helpers for NoteView: scroll-ratio capture/restore, split scroll
// sync, search-hit highlight, interactive task checkboxes, reading stats,
// heading-anchor & code-block copy affordances, diagram hover actions, and
// byte-capped asset blob URL cache.
import { authedResponse } from '../../lib/api/client';
import { assetPath as vaultAssetPath, vaultNote } from '../../lib/api/vault';
import { copyWithToast } from '../../lib/clipboard';
import { scrollBehavior } from '../../lib/motion';
import { renderNote, resolverFrom, stripFrontmatter } from '../../lib/render/markdown';
import { computeScrollRatio, targetScrollTop } from './vaultNavigation';
import { vaultConflictKind } from './vault.svelte';

// -- Byte- & count-capped blob URL cache (32 MiB / 40 entries) ----------------
const ASSET_CACHE_MAX = 40;
const ASSET_BYTE_CAP = 32 * 1024 * 1024;
interface AssetEntry {
  promise: Promise<{ url: string; bytes: number }>;
  bytes: number;
  url: string | null;
}
const assetUrls = new Map<string, AssetEntry>();
let totalAssetBytes = 0;

function evictAssetEntries(): void {
  while (assetUrls.size > ASSET_CACHE_MAX || (totalAssetBytes > ASSET_BYTE_CAP && assetUrls.size > 1)) {
    const first = assetUrls.entries().next().value;
    if (!first) break;
    const [k, old] = first;
    assetUrls.delete(k);
    totalAssetBytes = Math.max(0, totalAssetBytes - old.bytes);
    if (old.url) URL.revokeObjectURL(old.url);
    else void old.promise.then((r) => URL.revokeObjectURL(r.url), () => {});
  }
}

export function assetBlobUrl(wsId: string, vaultId: number, path: string): Promise<string> {
  const key = `${wsId}:${vaultId}:${path}`;
  const hit = assetUrls.get(key);
  if (hit) {
    assetUrls.delete(key);
    assetUrls.set(key, hit);
    return hit.promise.then((r) => r.url);
  }
  const entry: AssetEntry = {
    bytes: 0,
    url: null,
    promise: authedResponse(vaultAssetPath(wsId, vaultId, path)).then(async (resp) => {
      const blob = await resp.blob();
      const url = URL.createObjectURL(blob);
      const bytes = blob.size || 0;
      if (assetUrls.get(key) === entry) {
        entry.bytes = bytes;
        entry.url = url;
        totalAssetBytes += bytes;
        evictAssetEntries();
      } else {
        URL.revokeObjectURL(url);
      }
      return { url, bytes };
    }),
  };
  entry.promise.catch(() => {
    if (assetUrls.get(key) === entry) {
      assetUrls.delete(key);
      totalAssetBytes = Math.max(0, totalAssetBytes - entry.bytes);
    }
  });
  assetUrls.set(key, entry);
  evictAssetEntries();
  return entry.promise.then((r) => r.url);
}

/** Revoke all cached vault attachment blob URLs (called when leaving Vault). */
export function clearVaultAssetCache(): void {
  for (const [, entry] of assetUrls) {
    if (entry.url) URL.revokeObjectURL(entry.url);
    else void entry.promise.then((r) => URL.revokeObjectURL(r.url), () => {});
  }
  assetUrls.clear();
  totalAssetBytes = 0;
}

// -- Live word count & reading time -------------------------------------------
export function readingStats(raw: string): { words: number; minutes: number; label: string } {
  const body = stripFrontmatter(raw).trim();
  if (!body) return { words: 0, minutes: 0, label: '0w' };
  const words = body.split(/\s+/).filter(Boolean).length;
  const minutes = Math.max(1, Math.round(words / 220));
  return { words, minutes, label: `~${minutes} min · ${words.toLocaleString()}w` };
}

// -- Toggle the Nth GFM task checkbox (`- [ ]` / `- [x]`) in markdown source --
export function toggleMarkdownTask(raw: string, taskIndex: number): string | null {
  if (taskIndex < 0) return null;
  const lines = raw.split('\n');
  let i = 0;
  // Skip YAML frontmatter if present.
  if (lines[0]?.trim() === '---') {
    i = 1;
    while (i < lines.length && lines[i].trim() !== '---' && lines[i].trim() !== '...') i++;
    if (i < lines.length) i++;
  }
  let inFence: { char: '`' | '~'; len: number; bqDepth: number } | null = null;
  let seen = 0;
  for (; i < lines.length; i++) {
    const line = lines[i].endsWith('\r') ? lines[i].slice(0, -1) : lines[i];
    // Strip leading blockquote markers (`>`) so fenced blocks inside quotes are tracked accurately.
    let bqDepth = 0;
    let rest = line;
    while (true) {
      const bq = /^\s{0,3}> ?/.exec(rest);
      if (!bq) break;
      bqDepth++;
      rest = rest.slice(bq[0].length);
    }
    if (inFence) {
      // Leaving the enclosing blockquote also closes any open fence inside it.
      if (bqDepth < inFence.bqDepth) {
        inFence = null;
      } else {
        const close = /^\s*(`{3,}|~{3,})\s*$/.exec(rest);
        if (close && close[1][0] === inFence.char && close[1].length >= inFence.len) {
          inFence = null;
        }
        continue;
      }
    }
    const open = /^\s*(`{3,}|~{3,})(.*)$/.exec(rest);
    if (open && (open[1][0] === '~' || !open[2].includes('`'))) {
      inFence = { char: open[1][0] as '`' | '~', len: open[1].length, bqDepth };
      continue;
    }
    const m = /^(\s*(?:>\s*)*(?:[-*+]|\d+[.)])\s+\[)([ xX])(\]\s)/.exec(lines[i]);
    if (m) {
      if (seen === taskIndex) {
        const nextMark = m[2] === ' ' ? 'x' : ' ';
        lines[i] = `${m[1]}${nextMark}${m[3]}${lines[i].slice(m[0].length)}`;
        return lines.join('\n');
      }
      seen++;
    }
  }
  return null;
}

/** Capture current scroll ratio (`[0, 1]`) from the active editor or reading pane. */
export function captureNoteScrollRatio(
  mode: 'read' | 'edit' | 'split',
  readEl: HTMLElement | undefined,
  editorHost: HTMLElement | undefined,
): number | null {
  const scroller = mode === 'read' ? readEl : editorHost?.querySelector<HTMLElement>('.cm-scroller') ?? readEl;
  if (!scroller || scroller.scrollHeight <= scroller.clientHeight) return null;
  return computeScrollRatio(scroller.scrollTop, scroller.scrollHeight, scroller.clientHeight);
}

/** Restore a previously captured scroll ratio on the destination pane once laid out. */
export function restoreNoteScrollRatio(
  ratio: number,
  mode: 'read' | 'edit' | 'split',
  readEl: HTMLElement | undefined,
  editorHost: HTMLElement | undefined,
): void {
  requestAnimationFrame(() => {
    const scroller = mode === 'read' ? readEl : editorHost?.querySelector<HTMLElement>('.cm-scroller') ?? readEl;
    if (!scroller) return;
    scroller.scrollTop = targetScrollTop(ratio, scroller.scrollHeight, scroller.clientHeight);
  });
}

/** Highlight and scroll to the first case-insensitive occurrence of `term` inside `root`. */
export function highlightAndScrollFirstMatch(root: HTMLElement, term: string): boolean {
  const needle = term.trim();
  if (!needle) return false;
  for (const prev of Array.from(root.querySelectorAll('mark.vault-search-hit'))) {
    const parent = prev.parentNode;
    if (!parent) continue;
    parent.replaceChild(document.createTextNode(prev.textContent ?? ''), prev);
    parent.normalize();
  }
  const lower = needle.toLowerCase();
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const text = node.textContent ?? '';
    const idx = text.toLowerCase().indexOf(lower);
    if (idx < 0) continue;
    const parent = node.parentElement;
    if (!parent || parent.closest('script, style')) continue;
    const range = document.createRange();
    range.setStart(node, idx);
    range.setEnd(node, idx + needle.length);
    const mark = document.createElement('mark');
    mark.className = 'vault-search-hit';
    try {
      range.surroundContents(mark);
    } catch {
      return false;
    }
    mark.scrollIntoView({ behavior: scrollBehavior(), block: 'center' });
    return true;
  }
  return false;
}

/** Enhance rendered note DOM: interactive task checkboxes (skip transclusions),
 *  heading anchor `[[Note#Heading]]` copy buttons, and code-block copy buttons. */
export function enhanceRenderedNoteDom(host: HTMLElement, notePath: string): void {
  const noteTarget = notePath.replace(/\.md$/i, '');

  // 1. Enable task checkboxes directly in Reading mode (skip transcluded embeds).
  let taskIdx = 0;
  for (const input of Array.from(host.querySelectorAll<HTMLInputElement>('input[type="checkbox"]'))) {
    if (input.closest('div.note-embed, pre, code')) continue;
    input.removeAttribute('disabled');
    input.dataset.vaultTaskIdx = String(taskIdx++);
    input.setAttribute('aria-label', 'Toggle task');
  }

  // 2. Heading anchor copy `[[Note#Heading]]` button on hover/focus.
  for (const heading of Array.from(host.querySelectorAll<HTMLElement>('h1[id], h2[id], h3[id], h4[id], h5[id], h6[id]'))) {
    if (heading.closest('div.note-embed') || heading.querySelector('.h-copy-btn')) continue;
    const headingText = (heading.textContent ?? '').trim();
    if (!headingText) continue;
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'h-copy-btn reveal-on-hover';
    btn.textContent = '#';
    const ref = `[[${noteTarget}#${headingText}]]`;
    btn.title = `Copy ${ref}`;
    btn.setAttribute('aria-label', `Copy link to ${headingText}`);
    btn.addEventListener('click', (e) => {
      e.preventDefault();
      e.stopPropagation();
      void copyWithToast(ref, 'heading link');
    });
    heading.appendChild(btn);
  }

  // 3. Code-block Copy button on hover/focus.
  for (const pre of Array.from(host.querySelectorAll<HTMLElement>('pre:not(.diagram-src):not(.note-plain)'))) {
    if (pre.closest('div.note-embed') || pre.querySelector('.code-copy-btn')) continue;
    const code = pre.querySelector('code');
    if (!code) continue;
    pre.classList.add('has-code-copy');
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'code-copy-btn reveal-on-hover';
    btn.textContent = 'Copy';
    btn.title = 'Copy code block';
    btn.setAttribute('aria-label', 'Copy code block');
    btn.addEventListener('click', (e) => {
      e.preventDefault();
      e.stopPropagation();
      void copyWithToast(code.textContent ?? '', 'code');
    });
    pre.appendChild(btn);
  }
}

/** Attach hover toolbar (`Zoom`, `Copy SVG`, `Source` toggle) to a rendered diagram block. */
export function attachDiagramToolbar(
  el: HTMLElement,
  svg: string,
  src: string,
  onZoom: (svgDataUrl: string, kind: string) => void,
): void {
  const kind = el.getAttribute('data-diagram') || 'diagram';
  el.innerHTML = '';
  const stage = document.createElement('div');
  stage.className = 'diagram-stage';
  stage.innerHTML = svg;

  const srcPre = document.createElement('pre');
  srcPre.className = 'diagram-src diagram-src-hidden';
  srcPre.textContent = src;

  const bar = document.createElement('div');
  bar.className = 'diagram-bar reveal-on-hover';

  const zoomBtn = document.createElement('button');
  zoomBtn.type = 'button';
  zoomBtn.className = 'diag-btn';
  zoomBtn.textContent = 'Zoom';
  zoomBtn.title = 'Open diagram full size';
  zoomBtn.setAttribute('aria-label', 'Zoom diagram');
  zoomBtn.addEventListener('click', (e) => {
    e.stopPropagation();
    const blob = new Blob([svg], { type: 'image/svg+xml;charset=utf-8' });
    onZoom(URL.createObjectURL(blob), kind);
  });

  const copyBtn = document.createElement('button');
  copyBtn.type = 'button';
  copyBtn.className = 'diag-btn';
  copyBtn.textContent = 'Copy SVG';
  copyBtn.title = 'Copy diagram SVG';
  copyBtn.setAttribute('aria-label', 'Copy diagram SVG');
  copyBtn.addEventListener('click', (e) => {
    e.stopPropagation();
    void copyWithToast(svg, 'SVG');
  });

  let showingSrc = false;
  const srcBtn = document.createElement('button');
  srcBtn.type = 'button';
  srcBtn.className = 'diag-btn';
  srcBtn.textContent = 'Source';
  srcBtn.title = 'Toggle diagram source';
  srcBtn.setAttribute('aria-label', 'Toggle diagram source');
  srcBtn.addEventListener('click', (e) => {
    e.stopPropagation();
    showingSrc = !showingSrc;
    stage.classList.toggle('diagram-src-hidden', showingSrc);
    srcPre.classList.toggle('diagram-src-hidden', !showingSrc);
    srcBtn.textContent = showingSrc ? 'Diagram' : 'Source';
  });

  bar.append(zoomBtn, copyBtn, srcBtn);
  el.append(bar, stage, srcPre);
  el.classList.add('diagram-ok');
}

/** Find the 1-based line number of a markdown heading matching `headingText`. */
export function findHeadingLine(raw: string, headingText: string): number | null {
  const target = headingText.trim().toLowerCase();
  if (!target) return null;
  const lines = raw.split('\n');
  for (let i = 0; i < lines.length; i++) {
    const m = /^#{1,6}\s+(.+?)\s*#*$/.exec(lines[i]);
    if (m && m[1].trim().toLowerCase() === target) return i + 1;
  }
  return null;
}

/** Bind proportional bidirectional scroll sync between CodeMirror and the reading pane. */
export function bindSplitScrollSync(editorHost: HTMLElement, readPane: HTMLElement): () => void {
  let lock: 'editor' | 'read' | null = null;
  let releaseTimer: ReturnType<typeof setTimeout> | null = null;
  const setLock = (who: 'editor' | 'read') => {
    lock = who;
    if (releaseTimer) clearTimeout(releaseTimer);
    releaseTimer = setTimeout(() => { lock = null; releaseTimer = null; }, 80);
  };
  let cmScroller: HTMLElement | null = null;
  const onEditorScroll = () => {
    if (lock === 'read' || !cmScroller) return;
    setLock('editor');
    const ratio = computeScrollRatio(cmScroller.scrollTop, cmScroller.scrollHeight, cmScroller.clientHeight);
    readPane.scrollTop = targetScrollTop(ratio, readPane.scrollHeight, readPane.clientHeight);
  };
  const onReadScroll = () => {
    if (lock === 'editor' || !cmScroller) return;
    setLock('read');
    const ratio = computeScrollRatio(readPane.scrollTop, readPane.scrollHeight, readPane.clientHeight);
    cmScroller.scrollTop = targetScrollTop(ratio, cmScroller.scrollHeight, cmScroller.clientHeight);
  };
  const bindScroller = () => {
    const sc = editorHost.querySelector<HTMLElement>('.cm-scroller');
    if (sc && sc !== cmScroller) {
      cmScroller?.removeEventListener('scroll', onEditorScroll);
      cmScroller = sc;
      cmScroller.addEventListener('scroll', onEditorScroll, { passive: true });
    }
  };
  bindScroller();
  const obs = new MutationObserver(bindScroller);
  obs.observe(editorHost, { childList: true, subtree: true });
  readPane.addEventListener('scroll', onReadScroll, { passive: true });
  return () => {
    obs.disconnect();
    if (releaseTimer) clearTimeout(releaseTimer);
    cmScroller?.removeEventListener('scroll', onEditorScroll);
    readPane.removeEventListener('scroll', onReadScroll);
  };
}

/** Hydrate `img[data-asset]` elements in-place using the byte-capped blob cache. */
export function hydrateNoteImages(root: ParentNode, wsId: string, vaultId: number): void {
  for (const el of Array.from(root.querySelectorAll<HTMLImageElement>('img[data-asset]:not([src])'))) {
    const path = el.getAttribute('data-asset')!;
    void assetBlobUrl(wsId, vaultId, path).then(
      (u) => { el.src = u; },
      () => el.classList.add('asset-error'),
    );
  }
}

/** Observe scroll in the reading pane and report the currently active heading ID. */
export function trackActiveHeading(host: HTMLElement, onChange: (id: string) => void): () => void {
  let last = '';
  let raf = 0;
  const run = () => {
    raf = 0;
    const heads = Array.from(host.querySelectorAll<HTMLElement>('h1[id], h2[id], h3[id], h4[id], h5[id], h6[id]'))
      .filter((h) => !h.closest('div.note-embed'));
    if (heads.length === 0) {
      if (last !== '') { last = ''; onChange(''); }
      return;
    }
    const top = host.getBoundingClientRect().top + 28;
    let currentId = heads[0].id;
    for (const h of heads) {
      if (h.getBoundingClientRect().top <= top) currentId = h.id;
      else break;
    }
    if (currentId !== last) { last = currentId; onChange(currentId); }
  };
  const schedule = () => { if (!raf) raf = requestAnimationFrame(run); };
  host.addEventListener('scroll', schedule, { passive: true });
  schedule();
  return () => {
    host.removeEventListener('scroll', schedule);
    if (raf) cancelAnimationFrame(raf);
  };
}

let _diagramSeq = 0;

/** Lazy-load mermaid or D2 only when `div.diagram-block` exists in the note. */
export function hydrateDiagrams(
  host: HTMLElement,
  dark: boolean,
  onZoom: (blobUrl: string, kind: string) => void,
  loadD2: () => Promise<{ renderD2: (id: string, src: string, opts: { dark: boolean; isStale: () => boolean }) => Promise<{ svg?: string; error?: string; stale?: boolean }> }>,
): void {
  const theme = dark ? 'dark' : 'light';
  const blocks = Array.from(host.querySelectorAll<HTMLElement>('div.diagram-block'));
  if (blocks.length === 0) return;
  for (const el of blocks) {
    if (el.dataset.renderedTheme === theme) continue;
    const src = el.dataset.diagramSrc ?? (el.querySelector('pre.diagram-src')?.textContent ?? '');
    el.dataset.diagramSrc = src;
    el.dataset.renderedTheme = theme;
    const kind = el.getAttribute('data-diagram');
    const seq = String(++_diagramSeq);
    el.dataset.renderSeq = seq;
    const id = `vault-diag-${seq}`;
    const isStale = () => !el.isConnected || el.dataset.renderSeq !== seq;
    const load = kind === 'd2'
      ? loadD2().then(({ renderD2 }) => renderD2(id, src, { dark, isStale }))
      : import('../../lib/render/mermaid').then(({ renderMermaid }) => renderMermaid(id, src, { dark, isStale }));
    void load.then(({ svg, error, stale }) => {
      if (stale || isStale()) return;
      if (svg) {
        attachDiagramToolbar(el, svg, src, onZoom);
      } else {
        el.querySelector('.diagram-error')?.remove();
        const err = document.createElement('div');
        err.className = 'diagram-error';
        err.textContent = `Diagram error: ${error ?? 'unknown'}`;
        el.prepend(err);
      }
    });
  }
}

const EMBED_WORKERS = 2;

async function readEmbedWithRetry(wsId: string, vaultId: number, path: string) {
  for (let attempt = 0; ; attempt++) {
    try {
      return await vaultNote(wsId, vaultId, path);
    } catch (e) {
      if (attempt >= 4 || vaultConflictKind(e) !== 'busy') throw e;
      await new Promise((r) => setTimeout(r, 250 * 2 ** attempt));
    }
  }
}

/** Hydrate depth-1 note embeds inside `host` with bounded concurrency. */
export function hydrateNoteEmbeds(
  host: HTMLElement,
  wsId: string,
  vaultId: number,
  currentNotePath: string,
): () => void {
  const seen = new Set<string>([currentNotePath]);
  const queue: [Element, string][] = [];
  for (const el of Array.from(host.querySelectorAll('div.note-embed[data-embed-path]'))) {
    const p = el.getAttribute('data-embed-path')!;
    if (el.getAttribute('data-hydrated') || seen.has(p)) continue;
    el.setAttribute('data-hydrated', '1');
    queue.push([el, p]);
  }
  let stopped = false;
  const worker = async (): Promise<void> => {
    for (let next = queue.shift(); next; next = queue.shift()) {
      const [el, p] = next;
      if (stopped || !el.isConnected) continue;
      try {
        const n = await readEmbedWithRetry(wsId, vaultId, p);
        if (stopped || !el.isConnected) continue;
        const html = renderNote(stripFrontmatter(n.raw), {
          resolve: resolverFrom(n.outgoing),
          assetUrl: () => null,
          lazyAssets: true,
        });
        const body = document.createElement('div');
        body.className = 'embed-body md-body';
        body.innerHTML = html;
        body.querySelectorAll('div.note-embed').forEach((x) => x.removeAttribute('data-embed-path'));
        el.appendChild(body);
        hydrateNoteImages(body, wsId, vaultId);
      } catch {
        if (!stopped && el.isConnected) el.classList.add('embed-error');
      }
    }
  };
  for (let i = 0; i < Math.min(EMBED_WORKERS, queue.length); i++) void worker();
  return () => { stopped = true; };
}
