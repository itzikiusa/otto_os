<script module lang="ts">
  import { scrollBehavior } from '../../lib/motion';
  import { authedBlobUrl as fetchBlobUrl } from '../../lib/api/client';
  import { assetPath as vaultAssetPath } from '../../lib/api/vault';

  /** Rendered reading-view HTML per (vault, path, hash, resolved links). */
  const renderCache = new Map<string, string>();
  const RENDER_CACHE_MAX = 8;

  /** Attachment blob URLs, shared across note switches (LRU; the evicted URL
   *  is revoked — an <img> that already decoded it keeps showing). */
  const assetUrls = new Map<string, Promise<string>>();
  const ASSET_CACHE_MAX = 200;

  function assetBlobUrl(wsId: string, vaultId: number, path: string): Promise<string> {
    const key = `${wsId}:${vaultId}:${path}`;
    const hit = assetUrls.get(key);
    if (hit) {
      assetUrls.delete(key);
      assetUrls.set(key, hit);
      return hit;
    }
    const p = fetchBlobUrl(vaultAssetPath(wsId, vaultId, path));
    p.catch(() => assetUrls.delete(key)); // a failed load retries next render
    assetUrls.set(key, p);
    while (assetUrls.size > ASSET_CACHE_MAX) {
      const [k, old] = assetUrls.entries().next().value!;
      assetUrls.delete(k);
      void old.then((u) => URL.revokeObjectURL(u), () => {});
    }
    return p;
  }
</script>

<script lang="ts">
  // The note pane: breadcrumb + edit⇄read toggle, CodeMirror markdown editor
  // (autosave + wikilink completion) or the sanitized reading view (wikilink
  // nav, note embeds hydrated one level deep, image attachments, tag chips).
  import { onDestroy, untrack } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import type { Completion, CompletionContext, CompletionResult } from '@codemirror/autocomplete';
  import LazyCodeEditor from '../../lib/components/LazyCodeEditor.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { vaultNote } from '../../lib/api/vault';
  import { router } from '../../lib/router.svelte';
  import { canvas } from '../../lib/stores/canvas.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { renderMermaid } from '../../lib/render/mermaid';
  import { renderD2 } from '../canvas/d2';
  import { renderNote, resolverFrom, slugifyHeading, stripFrontmatter } from '../../lib/render/markdown';
  import { plainPreview, rendersOffThread } from './noteRenderPlan';
  import { renderNoteOffThread } from './noteRenderAsync';
  import StructuredNote from './StructuredNote.svelte';
  import LinkPreview from './LinkPreview.svelte';
  import AttachmentBar from './AttachmentBar.svelte';
  import { fileTarget } from './attachmentUpload';
  import { linkPreview } from './previewStore.svelte';
  import { structuredModel } from './structuredNote';
  import { vault, vaultConflictKind, type VaultNoteViewMode } from './vault.svelte';
  import { captureNoteScrollRatio, highlightAndScrollFirstMatch, restoreNoteScrollRatio } from './noteDomHelpers';
  import { findMatchLine } from './vaultNavigation';
  import { shouldIgnoreVaultShortcut } from './vaultShortcuts';
  import { ottoRefMarkedExtension, parseOttoRef, upgradeOttoRefsInDom } from './ottoRefs';
  import { hydrateOttoTransclusions } from './ottoTransclusions';
  import CreateStoryFromNoteButton from './CreateStoryFromNoteButton.svelte';
  import './ottoRefs.css';
  const ottoRefExt = ottoRefMarkedExtension();

  // "Refine with Otto" is a view of the page's Detail pane (VaultPage): the
  // toolbar button shows / hides it there.
  interface Props {
    refineShown: boolean;
    ontogglerefine: () => void;
  }
  let { refineShown, ontogglerefine }: Props = $props();

  // -- attachments: authed blob URLs, patched into the live <img> -------------
  // The renderer emits `<img data-asset="path">` with no src (lazyAssets); an
  // effect fills `src` in place once the blob lands. Images used to be a
  // dependency of the whole render: N images = N+1 full re-renders, embed
  // re-fetches and diagram re-renders (and blob: srcs never passed the
  // sanitizer anyway).
  const noAssetUrl = (): null => null;

  function hydrateImages(root: ParentNode): void {
    const v = vault.current;
    if (!v) return;
    const wsId = vault.wsId, vaultId = v.id;
    for (const el of Array.from(root.querySelectorAll<HTMLImageElement>('img[data-asset]:not([src])'))) {
      const path = el.getAttribute('data-asset')!;
      void assetBlobUrl(wsId, vaultId, path).then(
        (u) => { el.src = u; },
        () => el.classList.add('asset-error'),
      );
    }
  }

  // -- reading view ------------------------------------------------------------
  /** Parse + highlight + sanitize once per note content: toggling Edit⇄Read or
   *  an equal poll refresh reuses the HTML instead of re-rendering 300 KB.
   *  Notes over 64 KB (F10) parse in a worker: the pane shows the escaped
   *  plain body at once, and `offThreadDone` re-runs this when the html lands
   *  in the cache. */
  let offThreadDone = $state(0);
  /** renderKey of a large note whose worker render timed out (Retry shown). */
  let renderTimedOut = $state<string | null>(null);
  let renderRetry = $state(0);
  function retryRender(): void {
    renderTimedOut = null;
    renderRetry++;
  }
  const offThreadInFlight = new Set<string>();
  let splitDraft = $state('');
  let splitTimer: ReturnType<typeof setTimeout> | null = null;
  let splitWorkerHtml = $state<string | null>(null);
  let splitWorkerKey = $state('');
  let splitRenderSeq = 0;
  $effect(() => {
    const mode = vault.viewMode;
    const text = vault.draft;
    if (mode !== 'split') return;
    if (splitTimer) clearTimeout(splitTimer);
    if (!splitDraft || untrack(() => splitDraft) === text) { splitDraft = text; return; }
    splitTimer = setTimeout(() => { splitDraft = text; splitTimer = null; }, 150);
  });
  onDestroy(() => {
    splitRenderSeq++;
    if (splitTimer) clearTimeout(splitTimer);
  });

  const renderSource = $derived(vault.viewMode === 'split' ? splitDraft : (vault.note?.raw ?? ''));
  const renderKey = $derived.by(() => {
    const n = vault.note;
    if (!n || vault.viewMode === 'edit') return '';
    const ver = vault.viewMode === 'split' ? `split:${splitDraft.length}:${splitDraft.slice(0, 64)}` : n.meta.hash;
    return `${vault.current?.id}:${n.meta.path}:${ver}:${n.outgoing.map((o) => o.dst_path ?? '').join('|')}`;
  });
  function cacheHtml(key: string, html: string): void {
    renderCache.set(key, html);
    while (renderCache.size > RENDER_CACHE_MAX) renderCache.delete(renderCache.keys().next().value!);
  }
  const rendered = $derived.by(() => {
    void offThreadDone;
    const n = vault.note;
    const key = renderKey;
    if (!n || !key) return '';
    if (vault.viewMode === 'split') {
      if (rendersOffThread(renderSource)) {
        if (splitWorkerKey === key && splitWorkerHtml !== null) return splitWorkerHtml;
        const notePrefix = `${vault.current?.id}:${n.meta.path}:`;
        if (splitWorkerHtml !== null && splitWorkerKey.startsWith(notePrefix)) return splitWorkerHtml;
        return plainPreview(stripFrontmatter(renderSource));
      }
      return renderNote(stripFrontmatter(renderSource), {
        resolve: resolverFrom(n.outgoing),
        assetUrl: noAssetUrl,
        lazyAssets: true,
        use: [ottoRefExt],
      });
    }
    const hit = renderCache.get(key);
    if (hit !== undefined) {
      renderCache.delete(key);
      renderCache.set(key, hit); // LRU touch
      return hit;
    }
    if (rendersOffThread(n.raw)) return plainPreview(stripFrontmatter(n.raw));
    const html = renderNote(stripFrontmatter(n.raw), {
      resolve: resolverFrom(n.outgoing),
      assetUrl: noAssetUrl,
      lazyAssets: true,
      use: [ottoRefExt],
    });
    cacheHtml(key, html);
    return html;
  });

  // Large note in split mode: render via the off-thread worker with sequence
  // cancellation so editing never blocks the main thread every 150ms.
  $effect(() => {
    if (vault.viewMode !== 'split') return;
    const key = renderKey;
    const n = vault.note;
    const src = renderSource;
    void renderRetry;
    if (!key || !n || !rendersOffThread(src)) return;
    if (untrack(() => splitWorkerKey === key && splitWorkerHtml !== null)) return;
    if (untrack(() => renderTimedOut) === key) return;
    const seq = ++splitRenderSeq;
    const outgoing = n.outgoing;
    untrack(() => {
      void renderNoteOffThread(src, outgoing).then(({ html, timedOut }) => {
        if (seq !== splitRenderSeq) return;
        if (timedOut) {
          if (renderKey === key) renderTimedOut = key;
          return;
        }
        splitWorkerKey = key;
        splitWorkerHtml = html;
      });
    });
  });

  // Large note, not cached: render it in the worker; a superseded result
  // (the note changed or was left meanwhile) is still cached, never shown.
  $effect(() => {
    if (vault.viewMode === 'split') return;
    const key = renderKey;
    const n = vault.note;
    void renderRetry;
    if (!key || !n || !rendersOffThread(n.raw) || renderCache.has(key) || offThreadInFlight.has(key)) return;
    if (untrack(() => renderTimedOut) === key) return;
    const raw = n.raw, outgoing = n.outgoing;
    offThreadInFlight.add(key);
    untrack(() => {
      void renderNoteOffThread(raw, outgoing).then(({ html, timedOut }) => {
        offThreadInFlight.delete(key);
        if (timedOut) {
          // The note hung the worker (S18-305): stay on the plain preview,
          // never cache it, and offer Retry instead of re-parsing on the
          // main thread (which would freeze the whole UI the same way).
          if (renderKey === key) renderTimedOut = key;
          return;
        }
        cacheHtml(key, html);
        if (renderKey === key) offThreadDone++;
      });
    });
  });

  $effect(() => {
    void rendered;
    const host = readEl;
    if (!host) return;
    let disposeCards: (() => void) | undefined;
    untrack(() => { upgradeOttoRefsInDom(host); hydrateImages(host); disposeCards = hydrateOttoTransclusions(host); });
    return () => disposeCards?.();
  });

  let readEl = $state<HTMLElement | undefined>();
  let editorWrapEl = $state<HTMLElement | undefined>();

  // Scroll to and highlight the first match when opened from Full-Text Search.
  $effect(() => {
    const match = vault.pendingMatch;
    void rendered;
    const mode = vault.viewMode;
    if (!match || match.path !== vault.notePath) return;
    if (mode !== 'edit' && readEl) {
      const el = readEl;
      requestAnimationFrame(() => {
        highlightAndScrollFirstMatch(el, match.text);
        if (vault.pendingMatch?.seq === match.seq) vault.pendingMatch = null;
      });
    } else if (mode === 'edit' && editor) {
      const ln = findMatchLine(vault.draft, match.text);
      if (ln) requestAnimationFrame(() => editor?.goToLine?.(ln, 1));
      vault.pendingMatch = null;
    }
  });

  function onReadClick(e: MouseEvent): void {
    const t = (e.target as HTMLElement).closest('a.otto-ref, a.internal-link, a.embed-title, span.tag, div.note-embed');
    if (!t) return;
    if (t.classList.contains('otto-ref')) {
      const ref = parseOttoRef(t.getAttribute('data-raw') ?? '');
      if (ref) { e.preventDefault(); if (ref.kind === 'canvas') canvas.pendingOpenId = ref.id; router.go(ref.route); }
      return;
    }
    if (t.classList.contains('tag')) {
      const tag = t.getAttribute('data-tag');
      if (tag) vault.searchTag(tag);
      return;
    }
    const path = t.getAttribute('data-path') ?? t.getAttribute('data-embed-path');
    if (path) {
      e.preventDefault();
      if (/\.md$/i.test(path)) {
        const anchor = t.getAttribute('data-anchor');
        void vault.open(path).then(() => {
          if (anchor && !anchor.startsWith('^')) scrollToHeading(anchor);
        });
      }
      return;
    }
    // Unresolved → offer to create the note.
    const raw = t.getAttribute('data-raw');
    if (raw && t.getAttribute('data-unresolved')) {
      e.preventDefault();
      const p = raw.endsWith('.md') ? raw : `${raw}.md`;
      void confirmer.ask(`Create “${p}”?`, { title: 'Create note', confirmLabel: 'Create', danger: false }).then((ok) => {
        if (ok) void vault.createNote(p, `# ${raw}\n\n`);
      });
    }
  }

  function onReadKeydown(e: KeyboardEvent): void {
    if (e.key !== 'Enter' && e.key !== ' ') return;
    const t = (e.target as HTMLElement).closest('span.tag, a.internal-link');
    if (!t) return;
    if (t.classList.contains('tag') || e.key === ' ') {
      e.preventDefault();
      (t as HTMLElement).click();
    }
  }

  // Page previews on inline wikilinks (delegated; same popover as the
  // structured panel’s chips). Leaving the link, scrolling or switching
  // notes closes it.
  function onReadOver(e: Event): void {
    const a = (e.target as HTMLElement).closest?.('a.internal-link[data-path]');
    if (a) linkPreview.show(a, a.getAttribute('data-path'));
  }
  function onReadOut(e: Event): void {
    const a = (e.target as HTMLElement).closest?.('a.internal-link[data-path]');
    if (a && !a.contains((e as MouseEvent).relatedTarget as Node | null)) linkPreview.hide();
  }
  function attachReadSurface(el: HTMLElement): () => void {
    const hide = () => linkPreview.hide();
    el.addEventListener('click', onReadClick);
    el.addEventListener('keydown', onReadKeydown);
    el.addEventListener('mouseover', onReadOver);
    el.addEventListener('mouseout', onReadOut);
    el.addEventListener('focusin', onReadOver);
    el.addEventListener('focusout', hide);
    el.addEventListener('scroll', hide, { passive: true });
    return () => {
      el.removeEventListener('click', onReadClick);
      el.removeEventListener('keydown', onReadKeydown);
      el.removeEventListener('mouseover', onReadOver);
      el.removeEventListener('mouseout', onReadOut);
      el.removeEventListener('focusin', onReadOver);
      el.removeEventListener('focusout', hide);
      el.removeEventListener('scroll', hide);
    };
  }
  $effect(() => {
    void vault.notePath;
    void vault.editing;
    linkPreview.hide();
  });

  function scrollToHeading(anchor: string): void {
    requestAnimationFrame(() => {
      readEl?.querySelector(`#h-${CSS.escape(slugifyHeading(anchor))}`)?.scrollIntoView({
        behavior: scrollBehavior(),
        block: 'start',
      });
    });
  }

  // Hydrate note embeds (depth 1, no recursion — embedded bodies render plain).
  // At most EMBED_WORKERS reads in flight: the daemon admits only a handful of
  // concurrent note preparations and answers the rest "busy" (409), which
  // used to mark every embed past the 4th as broken. A busy answer is
  // retried with a short backoff instead of failing the embed.
  const EMBED_WORKERS = 2;

  async function readEmbed(wsId: string, vaultId: number, path: string) {
    for (let attempt = 0; ; attempt++) {
      try {
        return await vaultNote(wsId, vaultId, path);
      } catch (e) {
        if (attempt >= 4 || vaultConflictKind(e) !== 'busy') throw e;
        await new Promise((r) => setTimeout(r, 250 * 2 ** attempt));
      }
    }
  }

  $effect(() => {
    void rendered;
    const host = readEl;
    if (!host || !vault.current) return;
    const wsId = vault.wsId, vaultId = vault.current.id;
    const seen = new Set<string>([vault.notePath ?? '']);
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
          const n = await readEmbed(wsId, vaultId, p);
          if (stopped || !el.isConnected) continue;
          const html = renderNote(stripFrontmatter(n.raw), {
            resolve: resolverFrom(n.outgoing),
            assetUrl: noAssetUrl,
            lazyAssets: true,
          });
          const body = document.createElement('div');
          body.className = 'embed-body md-body';
          body.innerHTML = html;
          body.querySelectorAll('div.note-embed').forEach((x) => x.removeAttribute('data-embed-path'));
          el.appendChild(body);
          hydrateImages(body);
        } catch {
          if (!stopped && el.isConnected) el.classList.add('embed-error');
        }
      }
    };
    untrack(() => {
      for (let i = 0; i < Math.min(EMBED_WORKERS, queue.length); i++) void worker();
    });
    return () => { stopped = true; };
  });

  // -- diagram blocks: render mermaid / D2 fences to inline SVG (re-themes on scheme flip) --
  let diagramSeq = 0;
  $effect(() => {
    void rendered;
    const dark = ui.resolvedScheme === 'dark';
    const theme = dark ? 'dark' : 'light';
    const host = readEl;
    if (!host) return;
    for (const el of Array.from(host.querySelectorAll<HTMLElement>('div.diagram-block'))) {
      if (el.dataset.renderedTheme === theme) continue;
      const src = el.dataset.diagramSrc ?? (el.querySelector('pre.diagram-src')?.textContent ?? '');
      el.dataset.diagramSrc = src;
      el.dataset.renderedTheme = theme;
      const kind = el.getAttribute('data-diagram');
      const seq = String(++diagramSeq);
      el.dataset.renderSeq = seq;
      const id = `vault-diag-${seq}`;
      untrack(() => {
        const isStale = () => !el.isConnected || el.dataset.renderSeq !== seq;
        const render = kind === 'd2' ? renderD2(id, src, { dark, isStale }) : renderMermaid(id, src, { dark, isStale });
        void render.then(({ svg, error, stale }) => {
          if (stale || isStale()) return;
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
      });
    }
  });


  // -- editor: paste / drop files → vault attachment + embed at the cursor --------
  let editor = $state<ReturnType<typeof LazyCodeEditor> | null>(null);
  let attach = $state<ReturnType<typeof AttachmentBar> | null>(null);
  function insertAttachment(text: string, forNote: string | null): boolean {
    if (!vault.editing || !editor || vault.notePath !== forNote) return false;
    editor.insertText(text);
    return true;
  }

  // -- editor: [[wikilink]] + #tag completion -----------------------------------
  async function vaultCompletions(cx: CompletionContext): Promise<CompletionResult | null> {
    const wiki = cx.matchBefore(/\[\[([^\]\n]*)$/);
    if (wiki) {
      const q = wiki.text.slice(2);
      const hits = await vault.switcherQuery(q);
      const options: Completion[] = hits.slice(0, 30).map((h) => {
        const target = h.path.replace(/\.md$/i, '');
        const insert = h.alias ? `${target}|${h.alias}]]` : `${target}]]`;
        return {
          label: h.alias ?? h.title,
          detail: h.path,
          apply: insert,
          type: 'text',
        };
      });
      return { from: wiki.from + 2, options, filter: false };
    }
    const tag = cx.matchBefore(/(?:^|\s)#([\p{L}\p{N}_\-/]*)$/u);
    if (tag && cx.explicit !== false) {
      const start = tag.text.indexOf('#');
      const q = tag.text.slice(start + 1).toLowerCase();
      const options: Completion[] = vault.tags
        .filter((t) => t.tag.toLowerCase().startsWith(q))
        .slice(0, 20)
        .map((t) => ({ label: `#${t.tag}`, apply: t.tag, detail: `${t.count}`, type: 'keyword' }));
      if (!options.length) return null;
      return { from: tag.from + start + 1, options, filter: false };
    }
    return null;
  }

  function switchMode(next: VaultNoteViewMode): void {
    const prev = vault.viewMode;
    if (prev === next) return;
    const ratio = captureNoteScrollRatio(prev, readEl, editorWrapEl);
    vault.setViewMode(next);
    if (ratio !== null) restoreNoteScrollRatio(ratio, next, readEl, editorWrapEl);
  }

  function onKeydown(e: KeyboardEvent): void {
    if (!e.metaKey && !e.ctrlKey) return;
    const key = e.key.toLowerCase();
    if (key === 's' && !shouldIgnoreVaultShortcut(e, { allowInEditor: true })) {
      e.preventDefault();
      void vault.saveNow();
    } else if (key === 'e' && !shouldIgnoreVaultShortcut(e)) {
      e.preventDefault();
      switchMode(vault.viewMode === 'read' ? 'edit' : 'read');
    }
  }

  const crumb = $derived((vault.notePath ?? '').split('/'));

  const STRUCTURED_KEY = 'otto.vault.structuredView';
  let structuredOn = $state((() => { try { return localStorage.getItem(STRUCTURED_KEY) !== 'off'; } catch { return true; } })());
  const structured = $derived(vault.note && vault.viewMode === 'read' ? structuredModel(vault.note) : null);
  function toggleStructured(): void {
    structuredOn = !structuredOn;
    try { localStorage.setItem(STRUCTURED_KEY, structuredOn ? 'on' : 'off'); } catch { /* private window */ }
  }
</script>

<svelte:window onkeydown={onKeydown} />

{#if vault.note}
  <div class="note-view">
    <header>
      <div class="nav-group">
        <button type="button" class="mode-btn" aria-label="Back" title="Back (⌘[)" disabled={!vault.canGoBack} onclick={() => void vault.navigateBack()} data-testid="vault-nav-back"><Icon name="chevronLeft" size={13} /></button>
        <button type="button" class="mode-btn" aria-label="Forward" title="Forward (⌘])" disabled={!vault.canGoForward} onclick={() => void vault.navigateForward()} data-testid="vault-nav-forward"><Icon name="chevronRight" size={13} /></button>
      </div>
      <nav class="crumbs" aria-label="Note path" title={vault.notePath ?? ''}>
        {#each crumb as part, i (i)}
          {#if i < crumb.length - 1}
            <button type="button" class="c dim crumb-btn" title="Reveal folder in files" onclick={() => void vault.revealInTree(crumb.slice(0, i + 1).join('/'))}>{part}</button><span class="sep">/</span>
          {:else}
            <button type="button" class="c crumb-btn" title="Reveal note in files" onclick={() => vault.notePath && void vault.revealInTree(vault.notePath)}>{part.replace(/\.md$/i, '')}</button>
          {/if}
        {/each}
      </nav>
      <div class="actions">
        {#if vault.saving}
          <span class="save-state" use:announceShown={'Saving…'}>Saving…</span>
        {:else if vault.dirty}
          <span class="save-state" title="Autosaves in a moment">Unsaved</span>
        {/if}
        {#if structured}
          <button class="mode-btn" class:refine-on={structuredOn} title={structuredOn ? 'Hide structured panels' : 'Show structured panels'} aria-label="Structured view" aria-pressed={structuredOn} onclick={toggleStructured}><Icon name="layout" size={14} /></button>
        {/if}
        {#if vault.current && vault.notePath}<CreateStoryFromNoteButton vaultId={vault.current.id} notePath={vault.notePath} raw={vault.draft} metaTitle={vault.note.meta.title} />{/if}
        <button class="mode-btn" title="Note edit history" aria-label="Note edit history" onclick={() => void vault.openHistory(vault.notePath ?? '')}><Icon name="clock" size={14} /></button>
        <button class="mode-btn" class:refine-on={refineShown} title="Refine with Otto" aria-label="Refine with Otto" aria-pressed={refineShown} onclick={ontogglerefine}><Icon name="sparkle" size={14} /></button>
        <div class="segmented view-seg" role="group" aria-label="Note view mode" data-testid="vault-view-mode">
          <button type="button" class:active={vault.viewMode === 'edit'} aria-pressed={vault.viewMode === 'edit'} title="Edit (⌘E)" onclick={() => switchMode('edit')}>Edit</button>
          <button type="button" class:active={vault.viewMode === 'split'} aria-pressed={vault.viewMode === 'split'} title="Split edit and preview" onclick={() => switchMode('split')}>Split</button>
          <button type="button" class:active={vault.viewMode === 'read'} aria-pressed={vault.viewMode === 'read'} title="Read (⌘E)" onclick={() => switchMode('read')}>Read</button>
        </div>
      </div>
    </header>

    {#if vault.conflict}
      <div class="conflict" use:announceShown={{ text: 'This note changed on disk while you were editing. Your edits are kept until you choose.', assertive: true }}>
        This note changed on disk while you were editing. Your edits are kept until you choose.
        <button class="btn small" onclick={() => void vault.conflictOverwrite()} title="Save your version; the disk version stays in History">Keep my edits</button>
        <button class="btn small danger" onclick={() => void vault.conflictReload()}>Discard my edits…</button>
      </div>
    {/if}

    {#if vault.viewMode === 'edit' || vault.viewMode === 'split'}
      <AttachmentBar bind:this={attach} note={vault.notePath} insert={insertAttachment} />
    {/if}
    <div class="note-body" class:split={vault.viewMode === 'split'}>
      {#if vault.viewMode === 'edit' || vault.viewMode === 'split'}
        <div class="editor-wrap" bind:this={editorWrapEl} use:fileTarget={(files, source) => attach?.add(files, source)}>
          <LazyCodeEditor
            bind:this={editor}
            path={vault.notePath ?? 'note.md'}
            content={vault.draft}
            root=""
            language="markdown"
            readOnly={false}
            minimal
            wrap
            completionSource={vaultCompletions}
            onchange={(c: string) => vault.onDraftChange(c)}
          />
        </div>
      {/if}
      {#if vault.viewMode === 'read' || vault.viewMode === 'split'}
        <!-- Rendered markdown is sanitized in lib/render/markdown (allowlist); delegated wikilink/tag handlers attach via attachReadSurface. -->
        <div class="read md-body" bind:this={readEl} {@attach attachReadSurface}>
          {#if structured && structuredOn && vault.note}
            <StructuredNote model={structured} note={vault.note} />
          {/if}
          {#if renderTimedOut !== null && renderTimedOut === renderKey}
            <div class="render-timeout" use:announceShown={'Rendering this note timed out; showing plain text.'}>
              <span>Rendering this note timed out · showing plain text.</span>
              <button type="button" class="btn small" onclick={retryRender}>Render again</button>
            </div>
          {/if}
          {@html rendered}
        </div>
      {/if}
    </div>

    <LinkPreview />

  </div>
{/if}

<style>
  .note-view { display: flex; flex-direction: column; min-height: 0; height: 100%; }
  header { display: flex; align-items: center; justify-content: space-between; padding: 8px 14px; border-bottom: 1px solid var(--border); gap: 8px; }
  .nav-group { display: inline-flex; align-items: center; gap: 2px; flex-shrink: 0; }
  .crumbs { display: flex; align-items: center; gap: 4px; min-width: 0; flex: 1; font-size: var(--fs-s); overflow: hidden; white-space: nowrap; }
  .c { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .c.dim { flex-shrink: 100; min-width: 1.5em; }
  .crumb-btn { background: none; border: none; padding: 0; color: inherit; font: inherit; cursor: pointer; text-align: start; }
  .crumb-btn:hover { color: var(--accent-text); text-decoration: underline; }
  .sep, .actions { flex-shrink: 0; }
  .c.dim, .sep { color: var(--text-dim); }
  .actions { display: flex; align-items: center; gap: 8px; }
  .save-state { font-size: var(--fs-xs); color: var(--text-dim); }
  .mode-btn {
    background: none; border: 1px solid transparent; border-radius: var(--radius-s); color: var(--text-dim);
    height: 28px; min-width: 28px; padding: 0 6px; cursor: pointer;
    display: inline-flex; align-items: center; justify-content: center; gap: 4px; font: inherit; font-size: var(--fs-s);
  }
  .mode-btn:disabled { opacity: var(--disabled-opacity); cursor: default; }
  @media (pointer: coarse), (max-width: 640px) {
    .mode-btn { min-height: var(--hit-min); min-width: var(--hit-min); }
  }
  .mode-btn:hover:not(:disabled) { background: var(--hover); color: var(--text); }
  .mode-btn.refine-on { border-color: var(--accent); color: var(--accent-text); background: var(--accent-soft); }
  .view-seg { flex-shrink: 0; }
  .conflict {
    display: flex; flex-wrap: wrap; gap: 10px; align-items: center; margin: 8px 14px 0; padding: 8px 12px;
    border: 1px solid color-mix(in srgb, var(--warning) 55%, transparent); background: var(--warning-soft);
    border-radius: var(--radius-m); font-size: var(--fs-s);
  }
  .note-body { flex: 1; min-height: 0; display: flex; }
  .note-body.split > .editor-wrap { flex: 1 1 50%; border-inline-end: 1px solid var(--border); }
  .note-body.split > .read { flex: 1 1 50%; max-width: none; margin: 0; }
  .editor-wrap { flex: 1; min-height: 0; min-width: 0; display: flex; }
  .editor-wrap > :global(*) { flex: 1; min-width: 0; }
  .read {
    flex: 1; min-height: 0; min-width: 0; overflow-y: auto; padding: 18px 24px 60px;
    max-width: min(1240px, 96%); width: 100%; margin: 0 auto; line-height: 1.6;
  }
  .read :global(mark.vault-search-hit) { background: var(--warning-soft); color: var(--text); border-radius: var(--radius-s); padding-inline: 2px; }
  .render-timeout {
    display: flex; align-items: center; gap: 8px; margin-block-end: 8px; padding: 6px 10px;
    border-radius: var(--radius-s); background: var(--warning-soft); color: var(--text); font-size: var(--fs-s);
  }
  .read :global(pre.note-plain) { white-space: pre-wrap; overflow-wrap: anywhere; font-family: var(--font-mono); font-size: var(--fs-s); color: var(--text-dim); background: none; margin: 0; }
  .read :global(a.internal-link) { color: var(--accent-text); cursor: pointer; text-decoration: none; border-bottom: 1px solid transparent; }
  .read :global(a.internal-link:hover) { border-bottom-color: currentColor; }
  .read :global(a.internal-link.unresolved) { border-bottom: 1px dashed currentColor; }
  .read :global(span.tag) { background: var(--accent-soft); color: var(--accent-text); border-radius: 999px; padding: 1px 8px; font-size: var(--fs-xs); cursor: pointer; }
  .read :global(div.note-embed) { border: 1px solid var(--border); border-inline-start: 3px solid var(--accent); border-radius: var(--radius-m); padding: 8px 12px; margin: 8px 0; }
  .read :global(div.note-embed .embed-title) { font-weight: 600; font-size: var(--fs-s); color: var(--text-dim); text-decoration: none; }
  .read :global(div.note-embed .embed-title:hover) { text-decoration: underline; }
  .read :global(div.note-embed.embed-error) { opacity: 0.5; }
  .read :global(blockquote.callout) { border-inline-start: 3px solid var(--accent); background: var(--accent-soft); border-radius: var(--radius-s); padding: 8px 12px; margin: 8px 0; }
  .read :global(blockquote.callout .callout-title) { font-weight: 600; font-size: var(--fs-s); text-transform: capitalize; margin-bottom: 4px; }
  .read :global(blockquote.callout-warning), .read :global(blockquote.callout-caution) { border-inline-start-color: var(--warning); background: var(--warning-soft); }
  .read :global(blockquote.callout-danger), .read :global(blockquote.callout-bug) { border-inline-start-color: var(--danger); background: var(--danger-soft); }
  .read :global(img) { max-width: 100%; border-radius: var(--radius-m); }
  .read :global(pre) { overflow-x: auto; }
  .read :global(div.diagram-block) { border: 1px solid var(--border); border-radius: var(--radius-m); padding: 14px; margin: 10px 0; background: var(--surface-2); overflow-x: auto; }
  .read :global(div.diagram-block.diagram-ok) { display: flex; justify-content: center; }
  .read :global(div.diagram-block svg) { max-width: 100%; height: auto; }
  .read :global(div.diagram-error) { color: var(--danger); font-size: var(--fs-s); margin-bottom: 8px; }
  .read :global(pre.diagram-src) { margin: 0; font-size: var(--fs-s); }
  .read :global(table) { border-collapse: collapse; display: block; overflow-x: auto; max-width: 100%; }
  .read :global(th), .read :global(td) { border: 1px solid var(--border); padding: 4px 10px; }
</style>
