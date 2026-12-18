<script lang="ts">
  // A Markdown file rendered with the vault reading-view renderer
  // (lib/render/markdown.ts: marked GFM — tables, task lists — the app's fence
  // highlighting, heading ids, the allowlist sanitizer), so a README reads like
  // a vault note. GitHub semantics on top: single newlines don't break lines,
  // front matter is hidden, ```mermaid fences render as diagrams, and links and
  // images resolve against the file's own folder:
  //   • a relative link to another file → `onOpenLink(absPath, anchor)`;
  //   • `#anchor` → scrolls this preview; http(s)/mailto → the system browser;
  //   • a relative image → `mediaUrl(absPath)` (the host's authenticated file
  //     route); blob: URLs it returns are revoked on re-render and unmount.
  import { onDestroy, onMount, untrack } from 'svelte';
  import { ensureHljs } from '../../hl';
  import { openExternal } from '../../external';
  import { hydrateDiagramBlocks } from '../../render/diagramBlocks';
  import { renderNote, slugifyHeading, stripFrontmatter } from '../../render/markdown';
  import { ui } from '../../stores/ui.svelte';
  import { resolvePreviewHref } from '../filePreviewKind';

  interface Props {
    path: string;
    content: string;
    root?: string | null;
    mediaUrl?: ((absPath: string) => string | Promise<string>) | null;
    onOpenLink?: ((absPath: string, anchor: string | null) => void) | null;
    /** Split view: keep this heading (0-based, -1 = top) at the top of the pane. */
    headingOrdinal?: number | null;
  }
  let { path, content, root = null, mediaUrl = null, onOpenLink = null, headingOrdinal = null }: Props = $props();

  let host: HTMLDivElement | undefined = $state();
  let hlReady = $state(false);
  onMount(() => void ensureHljs().then(() => (hlReady = true)));

  const hasCodeFence = $derived(/(^|\n)[ \t]{0,3}(`{3,}|~{3,})/.test(content));
  const html = $derived.by(() => {
    // Only re-render when highlight.js finishes loading if the document actually has fenced code.
    if (hasCodeFence) void hlReady;
    return renderNote(stripFrontmatter(content), {
      resolve: (raw) => resolvePreviewHref(path, raw, root)?.path ?? null,
      assetUrl: () => null,
      lazyAssets: true,
      use: [{ breaks: false }],
    });
  });

  // Cache resolved asset URLs across edits and theme switches so unchanged images
  // aren't revoked and re-fetched on every keystroke or light/dark toggle.
  const assetCache = new Map<string, string>();
  const assetPending = new Map<string, Promise<string>>();
  let cachedLoadFn: Props['mediaUrl'] = null;
  let disposed = false;

  function revokeCache(): void {
    for (const u of assetCache.values()) {
      if (u.startsWith('blob:')) URL.revokeObjectURL(u);
    }
    assetCache.clear();
    assetPending.clear();
  }
  onDestroy(() => {
    disposed = true;
    revokeCache();
  });

  function hydrateImage(img: HTMLImageElement, ref: string, load: NonNullable<Props['mediaUrl']>, isCurrent: () => boolean): void {
    const cached = assetCache.get(ref);
    if (cached) {
      img.src = cached;
      return;
    }
    let req = assetPending.get(ref);
    if (!req) {
      req = Promise.resolve()
        .then(() => load(ref))
        .then((url) => {
          assetPending.delete(ref);
          if (disposed || cachedLoadFn !== load) {
            if (url.startsWith('blob:')) URL.revokeObjectURL(url);
            throw new Error('stale');
          }
          assetCache.set(ref, url);
          return url;
        })
        .catch((err) => {
          assetPending.delete(ref);
          throw err;
        });
      assetPending.set(ref, req);
    }
    void req.then(
      (url) => {
        if (isCurrent() && img.isConnected) img.src = url;
      },
      () => {
        if (isCurrent() && img.isConnected) img.alt = `${img.alt || 'image'} (couldn’t load)`;
      },
    );
  }

  // Image hydration effect: decoupled from theme changes; loads near viewport via
  // IntersectionObserver and prunes only blob URLs whose asset ref left the document.
  $effect(() => {
    void html;
    const el = host;
    const load = mediaUrl;
    if (!el) return;
    let active = true;
    let io: IntersectionObserver | null = null;
    untrack(() => {
      if (cachedLoadFn !== load) {
        revokeCache();
        cachedLoadFn = load;
      }
      const imgs = Array.from(el.querySelectorAll<HTMLImageElement>('img[data-asset]'));
      const liveRefs = new Set<string>();
      const pendingEls: Array<{ img: HTMLImageElement; ref: string }> = [];
      for (const img of imgs) {
        const ref = img.getAttribute('data-asset') ?? '';
        if (/^data:image\//i.test(ref)) {
          img.src = ref;
          continue;
        }
        if (!ref.startsWith('/') || !load) {
          img.alt = `${img.alt || 'image'} (not available here)`;
          continue;
        }
        liveRefs.add(ref);
        const cached = assetCache.get(ref);
        if (cached) img.src = cached;
        else pendingEls.push({ img, ref });
      }
      // Revoke cached blob URLs that are no longer referenced anywhere in this render.
      for (const [ref, url] of assetCache) {
        if (!liveRefs.has(ref)) {
          if (url.startsWith('blob:')) URL.revokeObjectURL(url);
          assetCache.delete(ref);
        }
      }
      if (pendingEls.length > 0 && load) {
        if (typeof IntersectionObserver !== 'undefined') {
          const refByImg = new Map<Element, string>();
          io = new IntersectionObserver(
            (entries) => {
              for (const entry of entries) {
                if (!entry.isIntersecting) continue;
                const target = entry.target as HTMLImageElement;
                const ref = refByImg.get(target);
                io?.unobserve(target);
                refByImg.delete(target);
                if (ref) hydrateImage(target, ref, load, () => active);
              }
            },
            { root: scroller(), rootMargin: '200px 0px' },
          );
          for (const { img, ref } of pendingEls) {
            refByImg.set(img, ref);
            io.observe(img);
          }
        } else {
          for (const { img, ref } of pendingEls) hydrateImage(img, ref, load, () => active);
        }
      }
    });
    return () => {
      active = false;
      io?.disconnect();
    };
  });

  // Diagram hydration effect: theme changes re-render diagrams ONLY, never images.
  $effect(() => {
    void html;
    const el = host;
    const dark = ui.resolvedScheme === 'dark';
    if (!el) return;
    untrack(() => hydrateDiagramBlocks(el, { dark, idPrefix: 'fp-md-diag' }));
  });

  /** The scroll container this preview sits in (FilePreview's body). */
  function scroller(): HTMLElement | null {
    return host?.closest<HTMLElement>('[data-preview-scroll]') ?? null;
  }
  function scrollToEl(target: Element | null): void {
    const sc = scroller();
    if (!sc) return;
    if (!target) {
      sc.scrollTop = 0;
      return;
    }
    sc.scrollTop += target.getBoundingClientRect().top - sc.getBoundingClientRect().top - 8;
  }
  function scrollToAnchor(anchor: string): void {
    const id = `h-${slugifyHeading(anchor)}`;
    const t = host?.querySelector(`[id="${CSS.escape(id)}"]`) ?? host?.querySelector(`[id="${CSS.escape(anchor)}"]`) ?? null;
    if (t) scrollToEl(t);
  }

  $effect(() => {
    const n = headingOrdinal;
    void html;
    if (n === null || !host) return;
    const el = host;
    // After the DOM for this html is in place.
    const raf = requestAnimationFrame(() => scrollToEl(n < 0 ? null : (el.querySelectorAll('h1,h2,h3,h4,h5,h6')[n] ?? null)));
    return () => cancelAnimationFrame(raf);
  });

  $effect(() => {
    const el = host;
    if (!el) return;
    const onClick = (e: MouseEvent): void => {
      const a = (e.target as Element | null)?.closest?.('a');
      if (!a || !el.contains(a)) return;
      e.preventDefault();
      const dst = a.getAttribute('data-path');
      const anchor = a.getAttribute('data-anchor');
      if (dst) {
        if (dst === path && anchor) scrollToAnchor(anchor);
        else onOpenLink?.(dst, anchor);
        return;
      }
      if (a.hasAttribute('data-unresolved')) return;
      const href = a.getAttribute('href') ?? '';
      if (href.startsWith('#')) {
        let anchorText = href.slice(1);
        try {
          anchorText = decodeURIComponent(anchorText);
        } catch {
          /* a stray % — use it as written */
        }
        if (anchorText) scrollToAnchor(anchorText);
        return;
      }
      if (/^(https?:|mailto:)/i.test(href)) void openExternal(href);
    };
    el.addEventListener('click', onClick);
    return () => el.removeEventListener('click', onClick);
  });
</script>

<!-- html is sanitised by renderNote (allowlist sanitizer). -->
<div class="fp-md" dir="auto" bind:this={host} data-testid="file-preview-markdown">{@html html}</div>

<style>
  .fp-md {
    padding: 16px 20px;
    font-size: var(--fs-m);
    line-height: 1.6;
    color: var(--text);
    max-inline-size: 900px;
    overflow-wrap: anywhere;
  }
  .fp-md :global(h1) { font-size: var(--fs-2xl); margin: 0.6em 0 0.4em; padding-block-end: 0.2em; border-block-end: 1px solid var(--border); }
  .fp-md :global(h2) { font-size: var(--fs-xl); margin: 0.9em 0 0.4em; padding-block-end: 0.2em; border-block-end: 1px solid var(--border); }
  .fp-md :global(h3) { font-size: var(--fs-l); margin: 0.8em 0 0.3em; }
  .fp-md :global(h4), .fp-md :global(h5), .fp-md :global(h6) { font-size: var(--fs-m); margin: 0.8em 0 0.3em; }
  .fp-md :global(p) { margin: 0.5em 0; }
  .fp-md :global(a) { color: var(--accent-text); }
  .fp-md :global(a.unresolved) { color: var(--text-dim); }
  .fp-md :global(code) {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    background: var(--surface-2);
    padding: 2px 4px;
    border-radius: var(--radius-s);
  }
  .fp-md :global(pre) {
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 10px 12px;
    overflow-x: auto;
  }
  .fp-md :global(pre code) { background: none; padding: 0; }
  .fp-md :global(blockquote) {
    margin: 0.6em 0;
    padding-inline-start: 12px;
    border-inline-start: 3px solid var(--border-strong);
    color: var(--text-dim);
  }
  .fp-md :global(table) { border-collapse: collapse; display: block; overflow-x: auto; max-inline-size: 100%; }
  .fp-md :global(th), .fp-md :global(td) {
    border: 1px solid var(--border);
    padding: 4px 8px;
    text-align: start;
  }
  .fp-md :global(th) { background: var(--surface-2); }
  .fp-md :global(ul:has(> li > input[type='checkbox'])) { padding-inline-start: 4px; }
  .fp-md :global(li:has(> input[type='checkbox'])) { list-style: none; }
  .fp-md :global(input[type='checkbox']) { margin-inline-end: 6px; }
  .fp-md :global(img) { max-inline-size: 100%; height: auto; }
  .fp-md :global(hr) { border: 0; border-block-start: 1px solid var(--border); margin: 1em 0; }
  .fp-md :global(div.diagram-block) {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 14px;
    margin: 10px 0;
    background: var(--surface-2);
    overflow-x: auto;
  }
  .fp-md :global(div.diagram-block.diagram-ok) { display: flex; justify-content: center; }
  .fp-md :global(div.diagram-block svg) { max-width: 100%; height: auto; }
  .fp-md :global(div.diagram-error) { color: var(--danger); font-size: var(--fs-s); margin-block-end: 8px; }
  .fp-md :global(pre.diagram-src) { margin: 0; font-size: var(--fs-s); }
</style>
