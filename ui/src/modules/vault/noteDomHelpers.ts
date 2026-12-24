import { formatNumber } from '../../lib/intlCache.ts';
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
const MAX_INFLIGHT_ASSETS = 4;
const MAX_INFLIGHT_BYTES = 24 * 1024 * 1024;
const MAX_SINGLE_ASSET_BYTES = 16 * 1024 * 1024;
interface AssetEntry {
  promise: Promise<{ url: string; bytes: number }>;
  bytes: number;
  url: string | null;
  consumers: number;
  controller: AbortController | null;
}
const assetUrls = new Map<string, AssetEntry>();
let totalAssetBytes = 0;
let inFlightAssetBytes = 0;
let activeAssetFetches = 0;
const assetWaiters: Array<() => void> = [];

function pumpAssetQueue(): void {
  while (activeAssetFetches < MAX_INFLIGHT_ASSETS && inFlightAssetBytes < MAX_INFLIGHT_BYTES && assetWaiters.length > 0) {
    const next = assetWaiters.shift();
    next?.();
  }
}

function evictAssetEntries(): void {
  while (assetUrls.size > ASSET_CACHE_MAX || (totalAssetBytes > ASSET_BYTE_CAP && assetUrls.size > 1)) {
    const first = assetUrls.entries().next().value;
    if (!first) break;
    const [k, old] = first;
    assetUrls.delete(k);
    totalAssetBytes = Math.max(0, totalAssetBytes - old.bytes);
    if (old.url) URL.revokeObjectURL(old.url);
    else {
      old.controller?.abort();
      void old.promise.then((r) => URL.revokeObjectURL(r.url), () => {});
    }
  }
}

export function assetBlobUrl(wsId: string, vaultId: number, path: string, signal?: AbortSignal): Promise<string> {
  const key = `${wsId}:${vaultId}:${path}`;
  const hit = assetUrls.get(key);
  if (hit) {
    assetUrls.delete(key);
    assetUrls.set(key, hit);
    hit.consumers += 1;
    return hit.promise.then((r) => r.url);
  }
  const controller = typeof AbortController !== 'undefined' ? new AbortController() : null;
  let declaredBytes = 0;
  let acquired = false;
  const entry: AssetEntry = {
    bytes: 0,
    url: null,
    consumers: 1,
    controller,
    promise: Promise.resolve({ url: '', bytes: 0 }),
  };
  entry.promise = (async () => {
      if (signal?.aborted) throw new DOMException('Aborted', 'AbortError');
      if (activeAssetFetches >= MAX_INFLIGHT_ASSETS || inFlightAssetBytes >= MAX_INFLIGHT_BYTES) {
        await new Promise<void>((resolve, reject) => {
          const onAbort = () => reject(new DOMException('Aborted', 'AbortError'));
          signal?.addEventListener('abort', onAbort, { once: true });
          controller?.signal.addEventListener('abort', onAbort, { once: true });
          assetWaiters.push(() => {
            signal?.removeEventListener('abort', onAbort);
            controller?.signal.removeEventListener('abort', onAbort);
            resolve();
          });
        });
      }
      activeAssetFetches += 1;
      acquired = true;
      try {
        const resp = await authedResponse(vaultAssetPath(wsId, vaultId, path), { signal: controller?.signal });
        const len = Number(resp.headers.get('content-length') ?? 0);
        if (Number.isFinite(len) && len > 0) {
          if (len > MAX_SINGLE_ASSET_BYTES) {
            void resp.body?.cancel();
            throw new Error(`Image exceeds ${MAX_SINGLE_ASSET_BYTES / (1024 * 1024)} MiB preview limit`);
          }
          declaredBytes = len;
          inFlightAssetBytes += declaredBytes;
        }
        const blob = await resp.blob();
        const bytes = blob.size || 0;
        if (bytes > MAX_SINGLE_ASSET_BYTES) throw new Error('Image exceeds preview size limit');
        const url = URL.createObjectURL(blob);
        if (assetUrls.get(key) === entry) {
          entry.bytes = bytes;
          entry.url = url;
          totalAssetBytes += bytes;
          evictAssetEntries();
        } else {
          URL.revokeObjectURL(url);
        }
        return { url, bytes };
      } finally {
        if (acquired) {
          activeAssetFetches = Math.max(0, activeAssetFetches - 1);
          inFlightAssetBytes = Math.max(0, inFlightAssetBytes - declaredBytes);
          pumpAssetQueue();
        }
      }
    })();
  const onCallerAbort = () => {
    entry.consumers = Math.max(0, entry.consumers - 1);
    if (entry.consumers === 0 && !entry.url) {
      entry.controller?.abort();
      if (assetUrls.get(key) === entry) assetUrls.delete(key);
    }
  };
  signal?.addEventListener('abort', onCallerAbort, { once: true });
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
    else {
      entry.controller?.abort();
      void entry.promise.then((r) => URL.revokeObjectURL(r.url), () => {});
    }
  }
  assetUrls.clear();
  totalAssetBytes = 0;
  inFlightAssetBytes = 0;
}

// -- Live word count & reading time -------------------------------------------
export function readingStats(raw: string): { words: number; minutes: number; label: string } {
  const body = stripFrontmatter(raw).trim();
  if (!body) return { words: 0, minutes: 0, label: '0w' };
  const words = body.split(/\s+/).filter(Boolean).length;
  const minutes = Math.max(1, Math.round(words / 220));
  return { words, minutes, label: `~${minutes} min · ${formatNumber(words)}w` };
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

/** Called after Svelte binds the destination panes. The first edit can still
 * be downloading CodeMirror, so observe its mount instead of guessing a delay. */
export function restoreNoteScrollRatio(
  ratio: number,
  mode: 'read' | 'edit' | 'split',
  readEl: HTMLElement | undefined,
  editorHost: HTMLElement | undefined,
  done: () => void,
): (() => void) | undefined {
  if ((mode !== 'edit' && !readEl) || (mode !== 'read' && !editorHost)) return;
  let frame = 0;
  let observer: MutationObserver | undefined;
  const input = new AbortController();
  const finish = () => {
    input.abort();
    observer?.disconnect();
    cancelAnimationFrame(frame);
    done();
  };
  const restore = () => {
    const cm = mode === 'read' ? null : editorHost?.querySelector<HTMLElement>('.cm-scroller');
    if (mode !== 'read' && !cm) return;
    // CodeMirror first estimates line heights, then adjusts scrollTop when
    // its virtual window is measured. Wait for two settled frames before
    // mirroring this scroll back onto the reading pane. Input always wins.
    let stable = 0, measurements = 0;
    const apply = () => {
      if (cm) {
        const next = targetScrollTop(ratio, cm.scrollHeight, cm.clientHeight);
        if (Math.abs(cm.scrollTop - next) < 1) stable++;
        else { stable = 0; cm.scrollTop = next; }
      }
      if (mode !== 'edit' && readEl) readEl.scrollTop = targetScrollTop(ratio, readEl.scrollHeight, readEl.clientHeight);
      if (cm && observer && stable < 2 && ++measurements < 8) frame = requestAnimationFrame(apply);
      else finish();
    };
    if (!observer) return apply();
    observer.disconnect();
    frame = requestAnimationFrame(apply);
  };
  if (editorHost && mode !== 'read' && !editorHost.querySelector('.cm-scroller')) {
    for (const target of [editorHost, readEl]) {
      for (const type of ['wheel', 'touchstart', 'pointerdown', 'keydown']) {
        target?.addEventListener(type, finish, { signal: input.signal, passive: true });
      }
    }
    observer = new MutationObserver(restore);
    observer.observe(editorHost, { childList: true, subtree: true });
  } else restore();
  return () => {
    input.abort();
    observer?.disconnect();
    cancelAnimationFrame(frame);
  };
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
    // The page's own words around the note (facts line, links) are not the note.
    if (!parent || parent.closest('script, style, [data-note-chrome]')) continue;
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

  // 2. Deduplicate repeated heading IDs (`h-foo`, `h-foo--2`, …) and add copy button.
  const seenHeadingIds = new Map<string, number>();
  for (const heading of Array.from(host.querySelectorAll<HTMLElement>('h1[id], h2[id], h3[id], h4[id], h5[id], h6[id]'))) {
    if (heading.closest('div.note-embed')) continue;
    if (heading.querySelector('.h-copy-btn')) {
      // Kept from the last render (the title is its own block): still an occurrence.
      seenHeadingIds.set(heading.id, (seenHeadingIds.get(heading.id) ?? 0) + 1);
      continue;
    }
    const baseId = heading.id;
    const occ = seenHeadingIds.get(baseId) ?? 0;
    seenHeadingIds.set(baseId, occ + 1);
    if (occ > 0) heading.id = `${baseId}--${occ + 1}`;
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

  // 3. Make non-linked images keyboard-zoomable via a real labeled button.
  for (const img of Array.from(host.querySelectorAll<HTMLImageElement>('img'))) {
    if (img.closest('a, button.img-zoom-btn, div.note-embed, div.diagram-block')) continue;
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'img-zoom-btn';
    const alt = img.alt?.trim();
    btn.setAttribute('aria-label', alt ? `Zoom image: ${alt}` : 'Zoom image');
    btn.title = 'Zoom image';
    img.parentNode?.insertBefore(btn, img);
    btn.appendChild(img);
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
  let lastZoomUrl: string | null = null;
  zoomBtn.addEventListener('click', (e) => {
    e.stopPropagation();
    if (lastZoomUrl) URL.revokeObjectURL(lastZoomUrl);
    const blob = new Blob([svg], { type: 'image/svg+xml;charset=utf-8' });
    const nextUrl = URL.createObjectURL(blob);
    lastZoomUrl = nextUrl;
    onZoom(nextUrl, kind);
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

/** Find the 1-based line number of the `occurrence`-th markdown heading matching `headingText`. */
export function findHeadingLine(raw: string, headingText: string, occurrence = 0): number | null {
  const target = headingText.trim().toLowerCase();
  if (!target) return null;
  const lines = raw.split('\n');
  let i = 0;
  if (lines[0]?.trim() === '---') {
    i = 1;
    while (i < lines.length && lines[i].trim() !== '---' && lines[i].trim() !== '...') i++;
    if (i < lines.length) i++;
  }
  let inFence: { char: '`' | '~'; len: number } | null = null;
  let seen = 0;
  for (; i < lines.length; i++) {
    const line = lines[i].endsWith('\r') ? lines[i].slice(0, -1) : lines[i];
    if (inFence) {
      const close = /^\s*(`{3,}|~{3,})\s*$/.exec(line);
      if (close && close[1][0] === inFence.char && close[1].length >= inFence.len) inFence = null;
      continue;
    }
    const open = /^\s*(`{3,}|~{3,})(.*)$/.exec(line);
    if (open && (open[1][0] === '~' || !open[2].includes('`'))) {
      inFence = { char: open[1][0] as '`' | '~', len: open[1].length };
      continue;
    }
    const m = /^#{1,6}\s+(.+?)\s*#*$/.exec(line);
    if (m && m[1].trim().toLowerCase() === target) {
      if (seen === occurrence) return i + 1;
      seen++;
    }
  }
  return null;
}

/** Bind proportional bidirectional scroll sync between CodeMirror and the reading pane. */
export function bindSplitScrollSync(editorHost: HTMLElement, readPane: HTMLElement): () => void {
  // Ignore only the resulting programmatic event. A timed lock also drops
  // real scrolls when the user changes panes or reverses direction quickly.
  const expected = new WeakMap<HTMLElement, number>();
  let cmScroller: HTMLElement | null = null;
  const sync = (source: HTMLElement, target: HTMLElement) => {
    const top = expected.get(source);
    expected.delete(source);
    if (top !== undefined && Math.abs(top - source.scrollTop) < 1) return;
    const ratio = computeScrollRatio(source.scrollTop, source.scrollHeight, source.clientHeight);
    const next = targetScrollTop(ratio, target.scrollHeight, target.clientHeight);
    if (Math.abs(target.scrollTop - next) < 1) return;
    expected.set(target, next);
    target.scrollTop = next;
  };
  const onEditorScroll = () => { if (cmScroller) sync(cmScroller, readPane); };
  const onReadScroll = () => { if (cmScroller) sync(readPane, cmScroller); };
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
    cmScroller?.removeEventListener('scroll', onEditorScroll);
    readPane.removeEventListener('scroll', onReadScroll);
  };
}

/** Hydrate `img[data-asset]` elements near the viewport and abort pending loads on cleanup. */
export function hydrateNoteImages(root: ParentNode, wsId: string, vaultId: number): () => void {
  const imgs = Array.from(root.querySelectorAll<HTMLImageElement>('img[data-asset]:not([src])'));
  if (imgs.length === 0) return () => {};
  const controllers = new Map<HTMLImageElement, AbortController>();
  let disposed = false;

  const loadOne = (el: HTMLImageElement) => {
    if (disposed || el.src || el.dataset.assetLoading === '1' || !el.isConnected) return;
    const path = el.getAttribute('data-asset');
    if (!path) return;
    el.dataset.assetLoading = '1';
    const ac = typeof AbortController !== 'undefined' ? new AbortController() : null;
    if (ac) controllers.set(el, ac);
    void assetBlobUrl(wsId, vaultId, path, ac?.signal).then(
      (u) => {
        controllers.delete(el);
        if (!disposed && el.isConnected) el.src = u;
      },
      () => {
        controllers.delete(el);
        if (!disposed && el.isConnected) el.classList.add('asset-error');
      },
    );
  };

  let io: IntersectionObserver | null = null;
  if (typeof IntersectionObserver !== 'undefined') {
    const scrollRoot = root instanceof Element ? root.closest('.read') : null;
    io = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (!entry.isIntersecting) continue;
          const img = entry.target as HTMLImageElement;
          io?.unobserve(img);
          loadOne(img);
        }
      },
      { root: scrollRoot, rootMargin: '400px 0px' },
    );
    for (const img of imgs) io.observe(img);
  } else {
    for (const img of imgs) loadOne(img);
  }

  return () => {
    disposed = true;
    io?.disconnect();
    for (const [, ac] of controllers) ac.abort();
    controllers.clear();
  };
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

/** Hydrate depth-1 note embeds inside `host`, coalescing duplicate targets and prioritizing visible ones. */
export function hydrateNoteEmbeds(
  host: HTMLElement,
  wsId: string,
  vaultId: number,
  currentNotePath: string,
): () => void {
  const byPath = new Map<string, Element[]>();
  for (const el of Array.from(host.querySelectorAll('div.note-embed[data-embed-path]'))) {
    const p = el.getAttribute('data-embed-path')!;
    if (el.getAttribute('data-hydrated') || p === currentNotePath) continue;
    el.setAttribute('data-hydrated', '1');
    const list = byPath.get(p);
    if (list) list.push(el);
    else byPath.set(p, [el]);
  }
  const vh = typeof window !== 'undefined' ? window.innerHeight : 900;
  const isNearViewport = (el: Element): boolean => {
    const r = el.getBoundingClientRect?.();
    return r ? r.bottom >= -200 && r.top <= vh + 300 : true;
  };
  const paths = Array.from(byPath.keys()).sort((a, b) => {
    const aVis = byPath.get(a)!.some(isNearViewport) ? 0 : 1;
    const bVis = byPath.get(b)!.some(isNearViewport) ? 0 : 1;
    return aVis - bVis;
  });
  let stopped = false;
  const imgDisposers: Array<() => void> = [];

  const hydratePath = async (p: string): Promise<void> => {
    const targets = byPath.get(p) ?? [];
    if (stopped || targets.every((el) => !el.isConnected)) return;
    for (const el of targets) {
      el.classList.remove('embed-error');
      el.querySelector('.embed-error-row')?.remove();
    }
    try {
      const n = await readEmbedWithRetry(wsId, vaultId, p);
      if (stopped) return;
      const html = renderNote(stripFrontmatter(n.raw), {
        resolve: resolverFrom(n.outgoing),
        assetUrl: () => null,
        lazyAssets: true,
      });
      const template = document.createElement('div');
      template.className = 'embed-body md-body';
      template.innerHTML = html;
      template.querySelectorAll('div.note-embed').forEach((x) => x.removeAttribute('data-embed-path'));
      for (const el of targets) {
        if (!el.isConnected) continue;
        el.querySelector('.embed-body')?.remove();
        const body = template.cloneNode(true) as HTMLElement;
        el.appendChild(body);
        imgDisposers.push(hydrateNoteImages(body, wsId, vaultId));
      }
    } catch {
      if (stopped) return;
      for (const el of targets) {
        if (!el.isConnected) continue;
        el.classList.add('embed-error');
        const row = document.createElement('div');
        row.className = 'embed-error-row';
        const msgEl = document.createElement('span');
        msgEl.textContent = 'Couldn’t load embed';
        const retry = document.createElement('button');
        retry.type = 'button';
        retry.className = 'embed-retry';
        retry.textContent = 'Retry';
        retry.addEventListener('click', (e) => {
          e.preventDefault();
          e.stopPropagation();
          void hydratePath(p);
        });
        row.append(msgEl, retry);
        el.appendChild(row);
      }
    }
  };

  const worker = async (): Promise<void> => {
    for (let p = paths.shift(); p !== undefined; p = paths.shift()) {
      await hydratePath(p);
    }
  };
  for (let i = 0; i < Math.min(EMBED_WORKERS, paths.length); i++) void worker();
  return () => {
    stopped = true;
    for (const dispose of imgDisposers) dispose();
  };
}
