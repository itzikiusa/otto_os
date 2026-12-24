<script lang="ts" module>
  // Chat Markdown uses the vault's allowlist sanitizer, plus file references,
  // PR / issue chips and code blocks with whole-block syntax highlighting.
  import { ensureHljs, onHljsLanguageLoaded } from '../../../lib/hl';
  import { createMdCache } from './mdCache';
  import { renderChatMarkdown } from './chatMarkdown';
  import { streamingBlocksRenderer, type StreamingBlocksRenderer } from './streamingMd';
  import { assetUrls } from './assetUrls';

  // Single shared LRU across plain and emoji-enabled renders (keyed `${emoji ? 1 : 0}\0${src}`)
  // so prose isn't duplicated across two 4M-char caches.
  const CACHE_OPTS = {
    maxEntries: 600,
    maxChars: 2_000_000,
    maxEntryChars: 512 * 1024,
  };
  const cache = createMdCache((key) => {
    const withEmoji = key.charCodeAt(0) === 49; // '1'
    return renderChatMarkdown(key.slice(2), withEmoji);
  }, CACHE_OPTS);
  onHljsLanguageLoaded(() => cache.clear());
  // Perf-spec probe (formerly e2e/desktop-conversation-perf.spec.ts): opt-in via a
  // `window.__ottoMdProbe` object installed before load; nothing otherwise.
  if (typeof window !== 'undefined') {
    const probe = (window as unknown as { __ottoMdProbe?: { cache?: unknown } }).__ottoMdProbe;
    if (probe) probe.cache = cache;
  }
  // hljs loads lazily; until it lands, fenced code renders escaped. Such
  // output is not cached, and the block re-renders once when hljs arrives.
  let hlLoaded = false;
  // Drawn diagrams by kind + scheme + source, bounded by both count and total SVG bytes (4 MiB).
  const MAX_SVG_ENTRIES = 64;
  const MAX_SVG_BYTES = 4 * 1024 * 1024;
  const svgs = new Map<string, string>();
  let svgBytes = 0;
  function getSvg(key: string): string | undefined {
    const hit = svgs.get(key);
    if (hit !== undefined) {
      svgs.delete(key);
      svgs.set(key, hit);
    }
    return hit;
  }
  function putSvg(key: string, svg: string): void {
    const prev = svgs.get(key);
    if (prev !== undefined) {
      svgBytes -= prev.length * 2;
      svgs.delete(key);
    }
    const cost = svg.length * 2;
    if (cost > MAX_SVG_BYTES) return;
    svgs.set(key, svg);
    svgBytes += cost;
    while (svgs.size > MAX_SVG_ENTRIES || (svgs.size > 1 && svgBytes > MAX_SVG_BYTES)) {
      const oldest = svgs.keys().next().value;
      if (oldest === undefined) break;
      const dropped = svgs.get(oldest);
      if (dropped !== undefined) svgBytes = Math.max(0, svgBytes - dropped.length * 2);
      svgs.delete(oldest);
    }
  }
  const FENCE = /```|~~~/;
  let diagramSeq = 0;
</script>

<script lang="ts">
  import { getContext } from 'svelte';
  import { authedBlobUrl } from '../../../lib/api/client';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { announce } from '../../../lib/announce.svelte';
  import { copyText } from '../../../lib/clipboard';
  import { openExternal } from '../../../lib/external';
  import { codeReader } from './codeReader.svelte';
  import { runCodeAction, type CodeActionHost } from './codeBlocks';
  import { splitLocation, renderQuotedPaths } from './chatMarkdown';
  import { resolvePath } from './format';
  import { activatePathLink, linkPoint, pathLinkTitle, resolvePathLinksBatch, showPathLinkMenu, PATH_LINK_CTX, type PathLinkTarget } from '../../../lib/pathLinks/open';
  import Lightbox from '../../../lib/components/Lightbox.svelte';
  import { CONV_CTX, conversationLinkOptions, type ConvContext } from './context';
  import { ui } from '../../../lib/stores/ui.svelte';
  import { agentEmojiFor } from '../../../lib/agentEmojiRender.svelte';

  interface Props {
    md: string;
    literalPaths?: boolean;
    /** Compact variant for tool-result text / notes. */
    small?: boolean;
    /** Active streaming turn: cache completed paragraphs/fences without polluting `mdCache` on tail deltas. */
    streaming?: boolean;
    /** Agent text: `:shortcode:`s show as emoji ("Show emoji in agent replies").
     *  Pass false for the person's own messages. */
    emoji?: boolean;
  }
  let { md, literalPaths = false, small = false, streaming = false, emoji = true }: Props = $props();
  const ctx = getContext<(Partial<ConvContext> & { issueUrl?: (n: number, kind?: 'pr' | 'issue') => string | null }) | undefined>(CONV_CTX);
  // File references resolve against the session's folders (lib/pathLinks): the
  // conversation view's session, or the Threads runtime thread hosting us.
  const linkHost = getContext<(() => PathLinkTarget) | undefined>(PATH_LINK_CTX);
  const linkTarget = (): PathLinkTarget => linkHost?.() ?? { sessionId: ctx?.sessionId, workspaceId: ctx?.workspaceId, cwd: ctx?.cwd };
  const linkOpts = conversationLinkOptions(ctx);
  const fileRef = (a: HTMLAnchorElement) => {
    const loc = a.dataset.anchor ? splitLocation(`x:${a.dataset.anchor}`) : null;
    return {
      path: a.dataset.path ?? '',
      resolvedPath: a.dataset.resolvedPath || undefined,
      isDir: a.dataset.isDir === '1',
      line: loc?.line ?? undefined,
      endLine: loc?.endLine,
      col: loc?.col ?? undefined,
    };
  };
  /** Hosts without the conversation view's link handling still open links. */
  const openUrl = (url: string, inApp = false): void => {
    if (ctx?.openUrl) ctx.openUrl(url, inApp);
    else void openExternal(url);
  };

  let hlReady = $state(hlLoaded);
  let hlExtraGen = $state(0);
  if (!hlLoaded) void ensureHljs().then(() => { hlLoaded = true; hlReady = true; }).catch(() => {});
  $effect(() => onHljsLanguageLoaded(() => (hlExtraGen += 1)));
  let streamRender: StreamingBlocksRenderer | null = null;
  let streamKey = '';
  const rendered = $derived.by((): { blocks: string[]; openFence: { lang: string; code: string } | null } => {
    if (literalPaths) return { blocks: [renderQuotedPaths(md)], openFence: null };
    const fenced = FENCE.test(md);
    const cacheable = !fenced || hlReady;
    const withEmoji = emoji && agentEmojiFor(md);
    const key = `${withEmoji} ${cacheable} ${fenced ? hlExtraGen : 0}`;
    if (streaming) {
      if (!streamRender || key !== streamKey) {
        streamKey = key;
        streamRender = streamingBlocksRenderer((b) => renderChatMarkdown(b, withEmoji));
      }
      return streamRender.parts(md);
    }
    if (fenced) void hlExtraGen;
    const whole = cache.get(`${withEmoji ? 1 : 0}\0${md}`, cacheable);
    const done = streamRender && key === streamKey ? streamRender.finish(md, whole) : [whole];
    streamRender = null;
    return { blocks: done, openFence: null };
  });
  const parts = $derived(rendered.blocks);
  const openFence = $derived(rendered.openFence);
  /** Append-only DOM text node for a streaming code fence: avoids replacing or
   *  re-escaping the whole accumulated code buffer on every delta. */
  function streamCodeText(node: HTMLElement, code: string) {
    let prev = code;
    const textNode = document.createTextNode(code);
    node.textContent = '';
    node.appendChild(textNode);
    return {
      update(next: string) {
        if (next === prev) return;
        if (next.length > prev.length && next.startsWith(prev)) textNode.appendData(next.slice(prev.length));
        else textNode.data = next;
        prev = next;
      },
    };
  }

  // Mermaid / D2 fences render as diagrams (lazy libs, like the vault's reading
  // view); a bad diagram keeps its source with the parse error. Only blocks
  // whose html has one pay for the DOM query.
  let rootEl = $state<HTMLDivElement | null>(null);
  $effect(() => {
    const host = rootEl;
    if (!host || !parts.some((p) => p.includes('diagram-block'))) return;
    const scheme = ui.resolvedScheme;
    const dark = scheme === 'dark';
    for (const el of Array.from(host.querySelectorAll<HTMLElement>('div.diagram-block'))) {
      if (el.dataset.renderedScheme === scheme) continue;
      if (el.dataset.diagramSrc === undefined) {
        el.dataset.diagramSrc = el.querySelector('pre.diagram-src')?.textContent ?? '';
      }
      const src = el.dataset.diagramSrc;
      const kind = el.dataset.diagram;
      const svgKey = `${kind} ${scheme} ${src}`;
      const drawn = getSvg(svgKey);
      el.dataset.renderedScheme = scheme;
      if (drawn) {
        el.innerHTML = drawn;
        el.classList.add('diagram-ok');
        continue;
      }
      const gen = String(++diagramSeq);
      el.dataset.renderGen = gen;
      const id = `chat-diag-${gen}`;
      const isStale = () => !el.isConnected || el.dataset.renderGen !== gen;
      void (kind === 'd2'
        ? import('../../canvas/d2').then((m) => m.renderD2(id, src, { dark, isStale }))
        : import('../../../lib/render/mermaid').then((m) => m.renderMermaid(id, src, { dark, isStale }))
      ).then(({ svg, error, stale }: { svg?: string; error?: string; stale?: boolean }) => {
        if (svg) putSvg(svgKey, svg);
        if (isStale() || stale) return;
        if (svg) {
          el.innerHTML = svg;
          el.classList.add('diagram-ok');
        } else {
          el.querySelector('.diagram-error')?.remove();
          const err = document.createElement('div');
          err.className = 'diagram-error';
          err.textContent = `Diagram error: ${error ?? 'unknown'}`;
          el.prepend(err);
        }
      });
    }
  });

  let lightboxImg = $state.raw<{ src: string; alt: string; path: string | null } | null>(null);

  // Hydrate inline `file://` / local workspace `<img data-asset="...">` thumbnails via `/fs/raw`:
  // one fetch and one Blob URL per path for the block's lifetime (assetUrls.ts).
  const assets = assetUrls((path) => authedBlobUrl(`/fs/raw?path=${encodeURIComponent(path)}`));
  $effect(() => () => assets.revokeAll());
  $effect(() => {
    const host = rootEl;
    if (!host || !parts.some((p) => p.includes('data-asset'))) return;
    for (const img of Array.from(host.querySelectorAll<HTMLImageElement>('img[data-asset]:not([data-hydrated])'))) {
      img.setAttribute('data-hydrated', '1');
      const raw = img.getAttribute('data-asset') ?? '';
      const resolved = resolvePath(raw, ctx?.cwd ?? null);
      if (!resolved) continue;
      img.dataset.resolvedPath = resolved;
      void assets
        .get(resolved)
        .then((u) => {
          if (img.isConnected) img.src = u;
        })
        .catch(() => {
          if (img.isConnected) img.classList.add('asset-missing');
        });
    }
  });

  // Batch /fs/resolve once the block settles and demote misses.
  let verifyGen = 0;
  $effect(() => {
    const host = rootEl;
    const isStreaming = streaming;
    const hasAuto = parts.some((p) => p.includes('data-auto="1"'));
    if (!host || isStreaming || !hasAuto) return;
    const target = linkTarget();
    const anchors = Array.from(host.querySelectorAll<HTMLAnchorElement>('a.file-ref[data-auto="1"][data-path]'));
    if (anchors.length === 0) return;
    const candidates = anchors.map((a) => a.dataset.path ?? '').filter(Boolean);
    const gen = ++verifyGen;
    void resolvePathLinksBatch(candidates, target).then((map) => {
      if (gen !== verifyGen || !host.isConnected) return;
      for (const a of anchors) {
        if (!a.isConnected) continue;
        const raw = a.dataset.path ?? '';
        const res = map.get(raw);
        if (res?.exists && res.path) {
          const several = res.matches && res.matches.length > 1; // the click asks which one
          if (several) delete a.dataset.resolvedPath; else a.dataset.resolvedPath = res.path;
          a.dataset.isDir = res.is_dir ? '1' : '0';
          a.classList.remove('file-ref-missing');
          a.title = several ? pathLinkTitle(res.path, res.is_dir, res.matches) : `${res.path}${a.dataset.anchor ? `:${a.dataset.anchor}` : ''}`;
        } else {
          if (literalPaths) { // Keep the DOM node owned by Svelte, strip all interaction.
            for (const attr of a.getAttributeNames()) a.removeAttribute(attr);
            continue;
          }
          a.classList.add('file-ref-missing');
          delete a.dataset.resolvedPath;
          delete a.dataset.isDir;
          a.title = `${raw} — check again or copy path`;
        }
      }
    });
  });

  const host: CodeActionHost = {
    ...codeReader(() => rootEl, () => parts, linkTarget),
    onCopied: () => announce('Copied code'),
    openCode: ({ text, lang, file }) =>
      ctx?.openPreview?.({ kind: 'code', title: file ?? (lang ? `${lang} snippet` : 'Snippet'), text, lang, file }),
    openFile: (path) => void activatePathLink({ path }, linkTarget(), linkOpts()),
  };

  /** Copy a path / link from a menu row. Through lib/clipboard so an origin
   *  without `navigator.clipboard` (LAN http, the self-signed listener) still
   *  copies, or at least says so — never a silent no-op. */
  async function copy(text: string, what: string): Promise<void> {
    if (await copyText(text)) toasts.info('Copied', what);
    else toasts.error('Couldn’t copy', `The clipboard isn’t available here. Select the text and copy it manually: ${what}`);
  }

  function issueHref(a: HTMLAnchorElement): string | null {
    if (!a.dataset.raw) return null;
    return ctx?.issueUrl?.(Number(a.dataset.raw), a.classList.contains('pr') ? 'pr' : 'issue') ?? null;
  }

  /** A file reference, an issue chip or an external link — what it opens. */
  function activate(a: HTMLAnchorElement, e: MouseEvent | KeyboardEvent, alt = e.altKey): boolean {
    if (a.classList.contains('file-ref')) {
      if (a.dataset.path) void activatePathLink(fileRef(a), linkTarget(), { ...linkOpts(), at: linkPoint(e, a) });
      return true;
    }
    if (a.classList.contains('ref-chip') && a.dataset.raw) {
      const n = Number(a.dataset.raw);
      const url = issueHref(a);
      if (url) openUrl(url, alt);
      else toasts.info(`#${n}`, 'No GitHub remote is known for this session’s repository');
      return true;
    }
    const href = a.getAttribute('href') ?? '';
    if (/^https?:/i.test(href)) {
      openUrl(href, alt);
      return true;
    }
    if (href.startsWith('#')) {
      // An in-note heading link: scroll this block, never the app's hash router.
      let id = href.slice(1);
      try { id = decodeURIComponent(id); } catch { /* malformed % — use raw fragment */ }
      (a.closest('.md')?.querySelector(`[id="${CSS.escape(id)}"]`) as HTMLElement | null)?.scrollIntoView({ block: 'start' });
      return true;
    }
    return false;
  }

  function onClick(e: MouseEvent): void {
    if (runCodeAction(e.target, host)) return;
    if (e.target instanceof HTMLImageElement && e.target.src) {
      e.preventDefault();
      lightboxImg = {
        src: e.target.src,
        alt: e.target.alt || 'Image',
        path: e.target.dataset.resolvedPath ?? e.target.getAttribute('data-asset') ?? null,
      };
      return;
    }
    const a = e.target instanceof Element ? e.target.closest('a') : null;
    if (a && activate(a, e)) e.preventDefault();
  }
  function onKey(e: KeyboardEvent): void {
    if (e.isComposing || e.defaultPrevented || (e.key !== 'Enter' && e.key !== ' ')) return;
    // Anchors WITH an href already turn ⏎ into a click.
    const a = e.target instanceof HTMLAnchorElement && !e.target.hasAttribute('href') ? e.target : null;
    if (a && activate(a, e)) e.preventDefault();
  }

  function onContext(e: MouseEvent): void {
    const a = e.target instanceof Element ? e.target.closest('a') : null;
    if (!a) return;
    if (a.classList.contains('file-ref')) {
      showPathLinkMenu(e, fileRef(a), linkTarget(), linkOpts(), a);
      return;
    }
    const href = a.getAttribute('href') ?? issueHref(a) ?? '';
    if (!/^https?:/i.test(href)) return;
    e.preventDefault();
    ctxMenu.show(e, [
      { label: 'Open in browser', icon: 'external', action: () => openUrl(href, false) },
      { label: 'Open in Otto’s browser', icon: 'globe', hint: '⌥-click', action: () => openUrl(href, true) },
      { separator: true },
      { label: 'Copy link', icon: 'link', action: () => copy(href, href) },
    ]);
  }
  function bindMdSurface(node: HTMLElement): { destroy(): void } {
    node.addEventListener('click', onClick);
    node.addEventListener('keydown', onKey);
    node.addEventListener('contextmenu', onContext);
    return {
      destroy: () => {
        node.removeEventListener('click', onClick);
        node.removeEventListener('keydown', onKey);
        node.removeEventListener('contextmenu', onContext);
      },
    };
  }
</script>

<!-- Code-block buttons are real <button>s inside the html; one delegated
     handler drives them (keyboard activation bubbles as a click too). File
     references / issue chips are `a[tabindex][role=link]` (⏎ opens them). -->
<div class="md md-body" class:small data-no-preview={!ctx?.openPreview ? '' : undefined} bind:this={rootEl} use:bindMdSurface>{#each parts as part, i (i)}{@html part}{/each}{#if openFence}{#if openFence.lang}<div class="code-block streaming-fence"><div class="code-head"><span class="code-lang">{openFence.lang}</span></div><pre><code use:streamCodeText={openFence.code}></code></pre></div>{:else}<pre class="streaming-fence"><code use:streamCodeText={openFence.code}></code></pre>{/if}{/if}</div>
{#if lightboxImg}
  <Lightbox src={lightboxImg.src} alt={lightboxImg.alt} path={lightboxImg.path} onclose={() => (lightboxImg = null)} />
{/if}

<style>
  .md {
    font-size: var(--fs-m);
    line-height: 1.6;
    color: var(--text);
    overflow-wrap: anywhere;
    min-width: 0;
  }
  .md.small {
    font-size: var(--fs-s);
  }
  /* Prose keeps a readable measure; code, tables and diagrams use the width.
     Each block gets an explicit dir="rtl" or dir="ltr" from applyHtmlBlockDirections,
     so text-align: start aligns RTL paragraphs right and LTR paragraphs left. */
  .md :global(:is(p, ul, ol, blockquote, h1, h2, h3, h4, h5, h6)) {
    max-width: var(--prose-measure, none);
    text-align: start;
  }
  .md :global(:is(ul, ol)) {
    padding-inline-start: 1.5em;
  }
  .md :global(blockquote) {
    margin: 0.4em 0 0.7em;
    padding-inline-start: 12px;
    border-inline-start: 3px solid var(--border-strong);
    color: var(--text-dim);
  }
  .md :global(code) {
    direction: ltr;
    unicode-bidi: isolate;
  }
  .md :global(p) {
    margin: 0 0 0.65em;
  }
  .md :global(p:last-child) {
    margin-bottom: 0;
  }
  .md :global(strong) {
    font-weight: 600;
  }
  .md :global(pre) {
    background: var(--code-bg, var(--surface-2));
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 8px 10px;
    overflow-x: auto;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    line-height: 1.55;
    direction: ltr;
    text-align: start;
    margin: 0 0 0.6em;
  }
  /* ── Code blocks (codeBlocks.ts): an editor-like frame — a header strip
     (language · file · line count · Wrap · Open · Copy), a line-number gutter,
     a fold for long blocks. */
  .md :global(.code-block) {
    position: relative;
    margin: 0.5em 0 0.85em;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--code-bg, var(--surface-2));
    overflow: hidden;
    direction: ltr;
  }
  .md :global(.code-block pre) {
    margin: 0;
    border: 0;
    border-radius: 0;
    background: none;
    padding: 8px 0 10px;
  }
  .md :global(.code-block.streaming-fence pre) {
    padding: 8px 12px 10px;
  }
  .md :global(.streaming-fence code) {
    white-space: pre;
  }
  .md :global(.code-block code) {
    display: block;
    min-width: max-content;
  }
  .md :global(.code-block.wrap code) {
    min-width: 0;
  }
  /* One block span per line: numbers from a counter (never copied or
     selected), wrapped lines hang under their own text. */
  .md :global(.code-block .cl) {
    display: block;
    min-height: 1.55em;
    padding-inline: 12px 14px;
    white-space: pre;
  }
  .md :global(.code-block.numbered code) {
    counter-reset: cl;
  }
  .md :global(.code-block.numbered .cl) {
    counter-increment: cl;
    padding-inline-start: calc(var(--gut, 3ch) + 22px);
    text-indent: calc(-1 * (var(--gut, 3ch) + 12px));
  }
  .md :global(.code-block.numbered .cl::before) {
    content: counter(cl);
    display: inline-block;
    width: var(--gut, 3ch);
    margin-inline-end: 12px;
    text-align: end;
    text-indent: 0;
    color: var(--text-dim);
    opacity: 0.65;
    user-select: none;
    -webkit-user-select: none;
  }
  .md :global(.code-block .cl:hover) {
    background: var(--hover);
  }
  .md :global(.code-block.wrap .cl) {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .md :global(.code-head) {
    display: flex;
    align-items: center;
    gap: 2px;
    min-height: 28px;
    padding-inline: 12px 4px;
    border-bottom: 1px solid var(--border);
    background: color-mix(in srgb, var(--text) 3%, transparent);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    min-width: 0;
  }
  .md :global(.code-lang) {
    flex-shrink: 0;
    font-weight: 600;
    color: var(--text);
    letter-spacing: .06em;
  }
  .md :global(.code-file) {
    min-width: 0;
    margin-inline-start: 8px;
    padding: 1px 6px;
    border: 0;
    border-radius: var(--radius-s);
    background: none;
    color: var(--accent-text);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    cursor: pointer;
  }
  .md :global(.code-file:hover) {
    background: var(--hover);
    text-decoration: underline;
  }
  .md :global(.code-sp) {
    flex: 1;
  }
  .md :global(.code-n) {
    flex-shrink: 0;
    margin-inline-end: 6px;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .md :global(.code-btn),
  .md :global(.code-more) {
    background: none;
    border: 0;
    border-radius: var(--radius-s);
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    padding: 2px 6px;
    cursor: pointer;
    flex-shrink: 0;
  }
  .md :global(.code-btn:hover),
  .md :global(.code-more:hover) {
    color: var(--text);
    background: var(--hover);
  }
  .md :global(.code-btn[aria-pressed='true']) {
    color: var(--accent-text);
  }
  .md :global(.code-btn:focus-visible),
  .md :global(.code-more:focus-visible),
  .md :global(.code-file:focus-visible) {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .md[data-no-preview] :global([data-code-act='open']) {
    display: none;
  }
  .md :global(.code-block:not(.expanded) .code-collapse) {
    display: none;
  }
  .md :global(.code-block.expanded) {
    overflow: visible;
  }
  .md :global(.code-block.expanded .code-head) {
    position: sticky;
    top: 0;
    z-index: 1;
    background: var(--surface-2);
    border-start-start-radius: var(--radius-m);
    border-start-end-radius: var(--radius-m);
  }
  /* ~18 lines + padding; the rest behind "Show all N lines". */
  .md :global(.code-block.capped:not(.expanded) pre) {
    max-height: calc(18 * 1.55em + 18px);
    overflow-y: hidden;
    -webkit-mask-image: linear-gradient(to bottom, rgba(0, 0, 0, 1) 78%, rgba(0, 0, 0, 0));
    mask-image: linear-gradient(to bottom, rgba(0, 0, 0, 1) 78%, rgba(0, 0, 0, 0));
  }
  .md :global(.code-more) {
    display: block;
    width: 100%;
    border-top: 1px solid var(--border);
    border-radius: 0;
    padding: 4px 10px;
    text-align: center;
  }
  /* A narrow pane drops the line count and the file name first. */
  @container (max-width: 420px) {
    .md :global(.code-n),
    .md :global(.code-file) {
      display: none;
    }
  }
  /* File references: accent, mono, open the side panel. */
  .md :global(a.file-ref) {
    color: var(--accent-text);
    cursor: pointer;
    text-decoration: none;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    border-bottom: 1px dotted var(--accent-line-strong);
    direction: ltr;
    unicode-bidi: isolate;
  }
  .md :global(a.file-ref.code) {
    border-bottom: 0;
    font-size: inherit;
  }
  .md :global(a.file-ref.code code) {
    color: var(--accent-text);
    background: var(--accent-soft);
    border-color: var(--accent-soft-strong);
  }
  .md :global(a.file-ref:hover),
  .md :global(a.file-ref:hover code) {
    text-decoration: underline;
  }
  .md :global(a.file-ref.file-ref-missing) {
    color: inherit;
    font-family: inherit;
    font-size: inherit;
    border-bottom: 0;
    cursor: pointer;
  }
  .md :global(a.file-ref.code.file-ref-missing code) {
    color: inherit;
    background: var(--surface-2);
    border-color: var(--border);
  }
  /* PR / issue references as chips. */
  .md :global(a.ref-chip) {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 0 6px;
    border-radius: 999px;
    border: 1px solid color-mix(in srgb, var(--accent) 30%, var(--border));
    background: var(--accent-soft);
    color: var(--accent-text);
    font-size: var(--fs-s);
    font-weight: 600;
    line-height: 1.45;
    text-decoration: none;
    cursor: pointer;
    vertical-align: baseline;
  }
  .md :global(a.ref-chip.pr::before) {
    content: '';
    width: 7px;
    height: 7px;
    border-radius: 50%;
    border: 1.5px solid currentColor;
  }
  .md :global(a.ref-chip:hover) {
    background: var(--accent-soft-strong);
  }
  .md :global(a:focus-visible) {
    outline: 2px solid var(--accent-text);
    outline-offset: 1px;
    border-radius: var(--radius-s);
  }
  .md :global(.tag) {
    color: var(--accent-text);
  }
  .md :global(blockquote.callout) {
    padding: 6px 12px;
    border-radius: var(--radius-s);
    background: var(--info-soft);
    color: var(--text);
  }
  .md :global(.callout-title) {
    font-weight: 600;
    text-transform: capitalize;
  }
  /* `> [!note]` + a line break: the break after the marker is not content. */
  .md :global(.callout-title + p > br:first-child) {
    display: none;
  }
  .md :global(table) {
    border-collapse: separate;
    border-spacing: 0;
    display: block;
    max-width: 100%;
    width: max-content;
    overflow-x: auto;
    font-size: var(--fs-s);
    margin: 0.5em 0 0.8em;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
  }
  .md :global(th),
  .md :global(td) {
    border-bottom: 1px solid var(--border);
    border-inline-end: 1px solid var(--border);
    padding: 4px 10px;
    text-align: start;
    vertical-align: top;
    /* Not the prose's `anywhere`: it makes every column's minimum one letter,
       so on a phone a short column broke letter by letter while a long one
       took the width. Cells wrap between words; a table wider than the
       message scrolls inside itself (display: block + overflow-x above). */
    overflow-wrap: normal;
    word-break: normal;
  }
  .md :global(tr > :last-child) {
    border-inline-end: 0;
  }
  .md :global(tbody tr:last-child > *) {
    border-bottom: 0;
  }
  .md :global(tbody tr:nth-child(even)) {
    background: color-mix(in srgb, var(--text) 3%, transparent);
  }
  .md :global(th) {
    background: var(--surface-2);
    font-weight: 600;
  }
  .md :global(a[href^='http']:not(.ref-chip)) {
    text-decoration-color: var(--accent-line);
    text-underline-offset: 2px;
  }
  .md :global(a[href^='http']:not(.ref-chip)::after) {
    content: '↗';
    font-size: var(--fs-xs);
    margin-inline-start: 1px;
    opacity: 0.7;
  }
  .md :global(img) {
    max-width: 100%;
    border-radius: var(--radius-s);
    cursor: zoom-in;
  }
  .md :global(img.chat-local-img) {
    display: block;
    max-width: min(100%, 360px);
    max-height: 240px;
    object-fit: contain;
    margin: 6px 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
  }
  .md :global(img.asset-missing) {
    display: none;
  }
  .md :global(input[type='checkbox']) {
    margin-inline-end: 6px;
    vertical-align: middle;
  }
  .md :global(.diagram-block) {
    margin: 0.5em 0 0.85em;
    padding: 14px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--code-bg, var(--surface-2));
    overflow-x: auto;
  }
  .md :global(.diagram-block.diagram-ok) {
    display: flex;
    justify-content: center;
  }
  .md :global(.diagram-block svg) {
    max-width: 100%;
    height: auto;
  }
  .md :global(.diagram-block pre) {
    margin: 0;
    border: 0;
    padding: 0;
    background: none;
    white-space: pre;
  }
  .md :global(.diagram-error) {
    color: var(--danger);
    font-size: var(--fs-s);
    margin-bottom: 8px;
  }
</style>
