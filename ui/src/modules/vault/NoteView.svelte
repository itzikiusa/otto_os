<script lang="ts">
  import { VAULT_INT_FMT } from './graphTruncation'; import { formatNumber } from '../../lib/intlCache';
  // The note pane: breadcrumb + edit⇄split⇄read toggle, CodeMirror markdown
  // editor (autosave + wikilink completion + md-assist bar) and sanitized
  // reading view (wikilink nav, interactive checklists, lightbox zoom, note
  // embeds, diagrams, callouts, heading/code copy).
  import { onDestroy, untrack } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import type { CompletionContext, CompletionResult } from '@codemirror/autocomplete';
  import { buildHistoryMenuItems, cacheNoteHtml, getCachedNoteHtml, hasCachedNoteHtml, runVaultCompletions } from './noteViewHelpers';
  import LazyCodeEditor from '../../lib/components/LazyCodeEditor.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Lightbox from '../../lib/components/Lightbox.svelte';
  import PaneDivider from '../../lib/components/PaneDivider.svelte';
  import { loadPaneWidth } from '../../lib/paneResizer';
  import { vaultNote } from '../../lib/api/vault';
  import { router } from '../../lib/router.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { loadErrorText } from '../../lib/loadError';
  import { passages } from './passages.svelte';
  import { scrollBehavior } from '../../lib/motion';
  import { renderNote, resolverFrom, slugifyHeading, stripFrontmatter } from '../../lib/render/markdown';
  import { plainPreview, rendersOffThread } from './noteRenderPlan';
  import { renderNoteOffThread } from './noteRenderAsync';
  import StructuredNote from './StructuredNote.svelte';
  import LinkPreview from './LinkPreview.svelte';
  import AttachmentBar from './AttachmentBar.svelte';
  const VaultMarkdownBarLazy = lazyComponent(() => import('./VaultMarkdownBar.svelte'));
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const NoteConflictModal = lazyComponent(() => import('./NoteConflictModal.svelte'));
  import { fileTarget } from './attachmentUpload';
  import { linkPreview } from './previewStore.svelte';
  import { structuredModel } from './structuredNote';
  import { vault, type VaultNoteViewMode } from './vault.svelte';
  import {
    bindSplitScrollSync,
    captureNoteScrollRatio,
    enhanceRenderedNoteDom,
    findHeadingLine,
    highlightAndScrollFirstMatch,
    hydrateDiagrams,
    hydrateNoteEmbeds,
    hydrateNoteImages,
    readingStats,
    restoreNoteScrollRatio,
    toggleMarkdownTask,
    trackActiveHeading,
  } from './noteDomHelpers';
  import { findMatchLine } from './vaultNavigation';
  import { shouldIgnoreVaultShortcut } from './vaultShortcuts';
  import { ottoRefMarkedExtension, parseOttoRef, upgradeOttoRefsInDom } from './ottoRefs';
  import { hydrateOttoTransclusions } from './ottoTransclusions';
  import CreateStoryFromNoteButton from './CreateStoryFromNoteButton.svelte';
  import './ottoRefs.css';
  const ottoRefExt = ottoRefMarkedExtension();

  interface Props {
    refineShown: boolean;
    ontogglerefine: () => void;
    onbacklinks: () => void;
  }
  let { refineShown, ontogglerefine, onbacklinks }: Props = $props();

  const noAssetUrl = (): null => null;
  function hydrateImages(root: ParentNode): () => void {
    return vault.current ? hydrateNoteImages(root, vault.wsId, vault.current.id) : () => {};
  }

  // -- brief "Saved" confirmation ----------------------------------------------
  let savedFlash = $state(false);
  let savedFlashTimer: ReturnType<typeof setTimeout> | null = null;
  $effect(() => {
    const ts = vault.lastSavedAt;
    if (!ts) return;
    untrack(() => {
      savedFlash = true;
      if (savedFlashTimer) clearTimeout(savedFlashTimer);
      savedFlashTimer = setTimeout(() => { savedFlash = false; savedFlashTimer = null; }, 2200);
    });
  });

  // -- disk conflict compare modal ---------------------------------------------
  let compareOpen = $state(false);
  let compareLoading = $state(false);
  let compareDiskRaw = $state('');
  let compareError = $state('');
  async function openCompare(): Promise<void> {
    if (!vault.current || !vault.notePath) return;
    compareOpen = true;
    compareLoading = true;
    compareError = '';
    try {
      const disk = await vaultNote(vault.wsId, vault.current.id, vault.notePath);
      compareDiskRaw = disk.raw;
    } catch (e) {
      compareError = loadErrorText(e);
    } finally {
      compareLoading = false;
    }
  }

  // -- image & diagram lightbox ------------------------------------------------
  let lightbox = $state.raw<{ src: string; alt: string; path: string | null; revoke?: boolean } | null>(null);
  let lastZoomTrigger: HTMLElement | null = null;
  function revokeLightbox(): void { if (lightbox?.revoke) URL.revokeObjectURL(lightbox.src); lightbox = null; }
  function openLightbox(next: { src: string; alt: string; path: string | null; revoke?: boolean }): void { if (lightbox?.revoke && lightbox.src !== next.src) URL.revokeObjectURL(lightbox.src); lightbox = next; }
  function closeLightbox(): void { revokeLightbox(); const prev = lastZoomTrigger; lastZoomTrigger = null; if (prev && prev.isConnected) requestAnimationFrame(() => prev.focus()); }

  // -- reading view + monotonic draftRev for split preview ---------------------
  let offThreadDone = $state(0);
  let renderTimedOut = $state<string | null>(null);
  let renderRetry = $state(0);
  function retryRender(): void {
    renderTimedOut = null;
    renderRetry++;
  }
  const offThreadInFlight = new Set<string>();
  let splitDraft = $state('');
  let draftRev = $state(0);
  let splitTimer: ReturnType<typeof setTimeout> | null = null;
  let splitWorkerHtml = $state<string | null>(null);
  let splitWorkerKey = $state('');
  let splitRenderSeq = 0;
  const noteKey = $derived(`${vault.wsId}:${vault.current?.id}:${vault.notePath}`);
  let splitNote = '';

  $effect(() => {
    if (splitTimer) { clearTimeout(splitTimer); splitTimer = null; }
    if (vault.viewMode !== 'split') { splitNote = ''; return; }
    const text = vault.draft;
    if (splitNote !== noteKey) {
      splitNote = noteKey;
      splitDraft = text;
      draftRev += 1;
      return;
    }
    if (untrack(() => splitDraft) === text) return;
    splitTimer = setTimeout(() => {
      splitDraft = text;
      draftRev += 1;
      splitTimer = null;
    }, 150);
  });

  let compAbort: AbortController | null = null;
  let compTimer: ReturnType<typeof setTimeout> | null = null;
  let editorEverMounted = $state(false);
  $effect(() => { if (vault.viewMode === 'edit' || vault.viewMode === 'split') editorEverMounted = true; });
  onDestroy(() => {
    splitRenderSeq++;
    if (splitTimer) clearTimeout(splitTimer);
    if (savedFlashTimer) clearTimeout(savedFlashTimer);
    if (compTimer) clearTimeout(compTimer);
    compAbort?.abort(); revokeLightbox();
  });
  $effect(() => { void noteKey; untrack(() => { if (lightbox) revokeLightbox(); }); });

  const renderSource = $derived(vault.viewMode === 'split' ? splitDraft : (vault.note?.raw ?? ''));
  const renderKey = $derived.by(() => {
    const n = vault.note;
    if (!n || vault.viewMode === 'edit') return '';
    const ver = vault.viewMode === 'split' ? `split:${draftRev}` : n.meta.hash;
    return `${vault.current?.id}:${n.meta.path}:${ver}:${n.outgoing.map((o) => o.dst_path ?? '').join('|')}`;
  });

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
    const hit = getCachedNoteHtml(key);
    if (hit !== undefined) return hit;
    if (rendersOffThread(n.raw)) return plainPreview(stripFrontmatter(n.raw));
    const html = renderNote(stripFrontmatter(n.raw), {
      resolve: resolverFrom(n.outgoing),
      assetUrl: noAssetUrl,
      lazyAssets: true,
      use: [ottoRefExt],
    });
    cacheNoteHtml(key, html);
    return html;
  });

  const isFinalRender = $derived(
    vault.viewMode === 'edit' ||
      !rendersOffThread(renderSource) ||
      renderTimedOut === renderKey ||
      (vault.viewMode === 'split' ? splitWorkerKey === renderKey && splitWorkerHtml !== null : hasCachedNoteHtml(renderKey)),
  );

  // Large note in split mode: render via worker with monotonic draftRev & seq check.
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
      void renderNoteOffThread(src, outgoing, {
        lane: 'split',
        isStale: () => seq !== splitRenderSeq || renderKey !== key,
      }).then(({ html, timedOut, stale }) => {
        if (stale || seq !== splitRenderSeq || renderKey !== key) return;
        if (timedOut) {
          renderTimedOut = key;
          return;
        }
        splitWorkerKey = key;
        splitWorkerHtml = html;
      });
    });
  });

  // Large note in Read mode: off-thread worker.
  $effect(() => {
    if (vault.viewMode === 'split') return;
    const key = renderKey;
    const n = vault.note;
    void renderRetry;
    if (!key || !n || !rendersOffThread(n.raw) || hasCachedNoteHtml(key) || offThreadInFlight.has(key)) return;
    if (untrack(() => renderTimedOut) === key) return;
    const raw = n.raw, outgoing = n.outgoing;
    offThreadInFlight.add(key);
    untrack(() => {
      void renderNoteOffThread(raw, outgoing, {
        lane: 'read',
        isStale: () => renderKey !== key,
      }).then(({ html, timedOut, stale }) => {
        offThreadInFlight.delete(key);
        if (stale) return;
        if (timedOut) {
          if (renderKey === key) renderTimedOut = key;
          return;
        }
        cacheNoteHtml(key, html);
        if (renderKey === key) offThreadDone++;
      });
    });
  });

  $effect(() => {
    void rendered;
    const host = readEl;
    const path = vault.notePath ?? '';
    if (!host) return;
    let disposeCards: (() => void) | undefined;
    let disposeImgs: (() => void) | undefined;
    untrack(() => {
      upgradeOttoRefsInDom(host);
      enhanceRenderedNoteDom(host, path);
      disposeImgs = hydrateImages(host);
      disposeCards = hydrateOttoTransclusions(host);
    });
    return () => {
      disposeImgs?.();
      disposeCards?.();
    };
  });

  let readEl = $state<HTMLElement | undefined>();
  let editorWrapEl = $state<HTMLElement | undefined>();
  let bodyW = $state(0);
  const narrowSplit = $derived(viewport.navDrawer);
  const splitMax = $derived(bodyW > 0 ? Math.max(320, bodyW - 340) : 1100);
  let splitEditorW = $state(loadPaneWidth('otto.vault.splitW', 520, 260, 1100));
  let scrollSync = $state((() => {
    try { return localStorage.getItem('otto.vault.splitSync') !== 'off'; } catch { return true; }
  })());
  function toggleScrollSync(): void {
    scrollSync = !scrollSync;
    try { localStorage.setItem('otto.vault.splitSync', scrollSync ? 'on' : 'off'); } catch { /* private */ }
  }

  $effect(() => {
    if (vault.viewMode !== 'split' || pendingScroll || !scrollSync || !readEl || !editorWrapEl) return;
    return bindSplitScrollSync(editorWrapEl, readEl);
  });

  $effect(() => {
    const host = readEl;
    if (!host) return;
    return trackActiveHeading(host, (id) => {
      if (vault.activeHeadingId !== id) vault.activeHeadingId = id;
    });
  });

  $effect(() => {
    const req = vault.headingScrollRequest;
    if (!req) return;
    untrack(() => {
      if (vault.viewMode === 'read' || vault.viewMode === 'split') scrollToHeading(req.text, req.occ ?? 0);
      if (vault.viewMode === 'edit' || vault.viewMode === 'split') {
        const ln = req.line ?? findHeadingLine(vault.draft, req.text, req.occ ?? 0);
        if (ln) requestAnimationFrame(() => editor?.goToLine?.(ln, 1));
      }
    });
  });

  $effect(() => {
    const match = vault.pendingMatch;
    void rendered;
    const finalReady = isFinalRender;
    const mode = vault.viewMode;
    if (!match || match.path !== vault.notePath) return;
    if (mode !== 'edit' && readEl) {
      const el = readEl;
      requestAnimationFrame(() => {
        highlightAndScrollFirstMatch(el, match.text);
        if (finalReady && vault.pendingMatch?.seq === match.seq) vault.pendingMatch = null;
      });
    } else if (mode === 'edit' && editor) {
      const ln = findMatchLine(vault.draft, match.text);
      if (ln) requestAnimationFrame(() => editor?.goToLine?.(ln, 1));
      vault.pendingMatch = null;
    }
  });

  $effect(() => {
    const passage = passages.pending;
    const host = readEl;
    if (!host || !passage || passage.path !== vault.notePath || !isFinalRender) return;
    const frame = requestAnimationFrame(() => {
      if (passage !== passages.pending || passage.path !== vault.notePath) return;
      const links = host.querySelectorAll<HTMLElement>('[data-path]');
      const link = links[passage.index];
      host.scrollTop = passage.top;
      if (link?.dataset.path === passage.target) {
        host.scrollTop += link.getBoundingClientRect().top - host.getBoundingClientRect().top - passage.offset;
        link.tabIndex = 0;
        link.focus({ preventScroll: true });
      }
      passages.pending = null;
    });
    return () => cancelAnimationFrame(frame);
  });

  function onReadClick(e: MouseEvent): void {
    const targetEl = e.target as HTMLElement;
    // Interactive task checkbox toggle directly in Reading view (skip transclusions).
    if (targetEl instanceof HTMLInputElement && targetEl.type === 'checkbox' && targetEl.dataset.vaultTaskIdx !== undefined) {
      if (targetEl.closest('div.note-embed')) return;
      const previewFresh = vault.viewMode === 'split'
        ? (splitTimer === null && splitDraft === vault.draft && (!rendersOffThread(splitDraft) || splitWorkerKey === renderKey))
        : !vault.dirty;
      if (!previewFresh) {
        targetEl.checked = !targetEl.checked;
        return;
      }
      const idx = Number(targetEl.dataset.vaultTaskIdx);
      const next = toggleMarkdownTask(vault.draft, idx);
      if (next !== null) {
        vault.onDraftChange(next);
        if (vault.viewMode === 'read') void vault.saveNow();
      } else {
        targetEl.checked = !targetEl.checked;
      }
      return;
    }
    // Image Lightbox zoom on embedded images (button or img).
    const zoomBtn = targetEl.closest('button.img-zoom-btn');
    const img = (zoomBtn?.querySelector('img') ?? targetEl.closest('img')) as HTMLImageElement | null;
    if (img instanceof HTMLImageElement && img.src && !img.closest('a')) {
      e.preventDefault();
      lastZoomTrigger = (zoomBtn as HTMLElement | null) ?? img;
      openLightbox({ src: img.src, alt: img.alt || 'Image', path: img.getAttribute('data-asset') });
      return;
    }
    const t = targetEl.closest('a.otto-ref, a.internal-link, a.embed-title, span.tag, div.note-embed');
    if (!t) return;
    if (t.classList.contains('otto-ref')) {
      const ref = parseOttoRef(t.getAttribute('data-raw') ?? '');
      if (ref) {
        e.preventDefault();
        if (ref.kind === 'canvas') {
          void import('../../lib/stores/canvas.svelte').then(({ canvas }) => {
            canvas.pendingOpenId = ref.id;
            router.go(ref.route);
          });
        } else {
          router.go(ref.route);
        }
      }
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
      const newTab = Boolean(e.metaKey || e.ctrlKey);
      if (/\.md$/i.test(path)) {
        const anchor = t.getAttribute('data-anchor');
        if (readEl && vault.notePath && vault.notePath !== path) {
          passages.remember(vault.notePath, readEl, t, path);
        }
        void vault.open(path, { newTab }).then(() => {
          if (vault.notePath === path && anchor && !anchor.startsWith('^')) scrollToHeading(anchor);
        });
      } else {
        void vault.openFile(path, { newTab });
      }
      return;
    }
    const raw = t.getAttribute('data-raw');
    if (raw && t.getAttribute('data-unresolved')) {
      e.preventDefault();
      const p = raw.endsWith('.md') ? raw : `${raw}.md`;
      const targetVault = vault.current?.id, targetWs = vault.wsId;
      void confirmer.ask(`Create “${p}”?`, { title: 'Create note', confirmLabel: 'Create', danger: false }).then((ok) => {
        if (ok && vault.current?.id === targetVault && vault.wsId === targetWs) void vault.createNote(p, `# ${raw}\n\n`);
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

  function onReadOver(e: Event): void {
    const a = (e.target as HTMLElement).closest?.('a.internal-link[data-path]');
    if (a) linkPreview.show(a, a.getAttribute('data-path'));
  }
  function onReadOut(e: Event): void {
    const a = (e.target as HTMLElement).closest?.('a.internal-link[data-path]');
    if (a && !a.contains((e as MouseEvent).relatedTarget as Node | null)) linkPreview.scheduleHide();
  }
  function attachReadSurface(el: HTMLElement): () => void {
    const hide = () => linkPreview.hide();
    const schedHide = () => linkPreview.scheduleHide();
    el.addEventListener('click', onReadClick);
    el.addEventListener('keydown', onReadKeydown);
    el.addEventListener('mouseover', onReadOver);
    el.addEventListener('mouseout', onReadOut);
    el.addEventListener('focusin', onReadOver);
    el.addEventListener('focusout', schedHide);
    el.addEventListener('scroll', hide, { passive: true });
    return () => {
      el.removeEventListener('click', onReadClick);
      el.removeEventListener('keydown', onReadKeydown);
      el.removeEventListener('mouseover', onReadOver);
      el.removeEventListener('mouseout', onReadOut);
      el.removeEventListener('focusin', onReadOver);
      el.removeEventListener('focusout', schedHide);
      el.removeEventListener('scroll', hide);
    };
  }
  $effect(() => {
    void vault.notePath;
    void vault.editing;
    linkPreview.hide();
  });

  function scrollToHeading(anchor: string, occ = 0): void {
    requestAnimationFrame(() => {
      const base = `h-${slugifyHeading(anchor)}`;
      const id = occ > 0 ? `${base}--${occ + 1}` : base;
      const target = readEl?.querySelector(`#${CSS.escape(id)}`) ?? readEl?.querySelector(`#${CSS.escape(base)}`);
      target?.scrollIntoView({ behavior: scrollBehavior(), block: 'start' });
    });
  }

  $effect(() => {
    void rendered;
    const host = readEl;
    if (!host || !vault.current) return;
    const wsId = vault.wsId, vaultId = vault.current.id, currentPath = vault.notePath ?? '';
    return untrack(() => hydrateNoteEmbeds(host, wsId, vaultId, currentPath));
  });

  // -- diagram blocks: lazy-import mermaid / D2 only when diagrams exist --------
  $effect(() => {
    void rendered;
    const dark = ui.resolvedScheme === 'dark';
    const host = readEl;
    if (!host) return;
    untrack(() => {
      hydrateDiagrams(host, dark, (blobUrl, diagramKind) => {
        openLightbox({ src: blobUrl, alt: `${diagramKind.toUpperCase()} diagram`, path: null, revoke: true });
      }, () => import('../canvas/d2'));
    });
  });

  // -- editor: paste / drop files → vault attachment + embed at the cursor ------
  let editor = $state<ReturnType<typeof LazyCodeEditor> | null>(null);
  let attach = $state<ReturnType<typeof AttachmentBar> | null>(null);
  function insertAttachment(text: string, forNote: string | null): boolean {
    if (!vault.editing || !editor || vault.notePath !== forNote) return false;
    editor.insertText(text);
    return true;
  }

  // -- editor: [[wikilink]] + #tag completion -----------------------------------
  function vaultCompletions(cx: CompletionContext): Promise<CompletionResult | null> {
    return runVaultCompletions(cx, {
      querySwitcher: (q, signal) => vault.switcherQuery(q, signal),
      getTags: () => vault.tags,
      setPending: (ac, timer) => { compAbort = ac; compTimer = timer; },
      clearPending: () => { if (compTimer) { clearTimeout(compTimer); compTimer = null; } compAbort?.abort(); },
    });
  }

  let pendingScroll = $state.raw<{ key: string; mode: VaultNoteViewMode; ratio: number } | null>(null);
  function switchMode(next: VaultNoteViewMode): void {
    const prev = vault.viewMode;
    if (prev === next) return;
    const source = prev === 'split' && next === 'read' ? 'read' : prev;
    const ratio = captureNoteScrollRatio(source, readEl, editorWrapEl);
    pendingScroll = ratio === null ? null : { key: noteKey, mode: next, ratio };
    vault.setViewMode(next);
  }
  $effect(() => {
    const p = pendingScroll;
    if (!p) return;
    if (p.key !== noteKey || p.mode !== vault.viewMode) { pendingScroll = null; return; }
    if (isFinalRender) return restoreNoteScrollRatio(p.ratio, p.mode, readEl, editorWrapEl, () => { pendingScroll = null; });
  });

  function onKeydown(e: KeyboardEvent): void {
    if (!e.metaKey && !e.ctrlKey) return;
    const key = e.key.toLowerCase();
    if (key === 's' && !shouldIgnoreVaultShortcut(e, { allowInEditor: true })) {
      e.preventDefault();
      void vault.saveNow();
    } else if (key === 'e' && !shouldIgnoreVaultShortcut(e)) {
      e.preventDefault();
      switchMode(vault.viewMode === 'read' ? vault.lastEditMode : 'read');
    }
  }

  function openHistoryMenu(e: MouseEvent, dir: 'back' | 'forward'): void {
    e.preventDefault();
    const stack = dir === 'back' ? vault.backStack : vault.forwardStack;
    if (stack.length === 0) return;
    const items = buildHistoryMenuItems(stack, (i) => void (dir === 'back' ? vault.navigateBackTo(i) : vault.navigateForwardTo(i)));
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'start' });
  }

  function copyNoteWikilink(): void {
    if (!vault.notePath) return;
    const link = `[[${vault.notePath.replace(/\.md$/i, '')}]]`;
    void copyWithToast(link, 'wikilink');
  }

  function openCrumbMenu(e: MouseEvent): void {
    if (!vault.notePath) return;
    e.preventDefault();
    const path = vault.notePath;
    ctxMenu.show(e, [
      { label: 'Copy wikilink', icon: 'link', action: () => void copyWithToast(`[[${path.replace(/\.md$/i, '')}]]`, 'wikilink') },
      { label: 'Copy path', icon: 'copy', action: () => void copyWithToast(path, 'path') },
      { label: 'Reveal in files', icon: 'folder', action: () => void vault.revealInTree(path) },
    ]);
  }

  const crumb = $derived((vault.notePath ?? '').split('/'));
  const noteText = $derived(vault.editing ? vault.draft : (vault.note?.raw ?? ''));
  const stats = $derived(readingStats(noteText));
  const vaultCounts = $derived(`${VAULT_INT_FMT.format(vault.status?.notes ?? vault.current?.notes ?? 0)} notes · ${VAULT_INT_FMT.format(vault.status?.links ?? vault.current?.links ?? 0)} links`);
  const unresolved = $derived(vault.status?.unresolved ?? 0);
  const statsTitle = $derived(`${VAULT_INT_FMT.format(stats.words)} words · ~${stats.minutes} min read · ${VAULT_INT_FMT.format(noteText.length)} chars · ${vaultCounts}${unresolved ? ` · ${VAULT_INT_FMT.format(unresolved)} unresolved` : ''}`);
  const STRUCTURED_KEY = 'otto.vault.structuredView';
  let structuredOn = $state((() => { try { return localStorage.getItem(STRUCTURED_KEY) !== 'off'; } catch { return true; } })());
  const structured = $derived(vault.note && vault.viewMode === 'read' ? structuredModel(vault.note) : null);
  function toggleStructured(): void {
    structuredOn = !structuredOn;
    try { localStorage.setItem(STRUCTURED_KEY, structuredOn ? 'on' : 'off'); } catch { /* private window */ }
  }
  const plainNoteTags = $derived(
    vault.note && (!structured || !structuredOn) ? vault.note.meta.tags : [],
  );
  function openMoreNoteActions(e: MouseEvent): void {
    const items: MenuItem[] = [
      ...(structured ? [{ label: structuredOn ? 'Hide structured panels' : 'Show structured panels', icon: 'layout' as const, action: toggleStructured }] : []),
      { label: 'Backlinks', icon: 'link', hint: VAULT_INT_FMT.format(vault.backlinksTotal), action: onbacklinks },
      { label: 'Note edit history', icon: 'clock', action: () => void vault.openHistory(vault.notePath ?? '') },
      { label: refineShown ? 'Hide Refine with Otto' : 'Refine with Otto', icon: 'sparkle', action: ontogglerefine },
    ];
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }
</script>

<svelte:window onkeydown={onKeydown} />

{#if vault.note}
  <div class="note-view">
    <header>
      <div class="nav-group">
        <button type="button" class="icon-btn nav-action" aria-label="Back" title="Back (⌘[ · right-click for history)" disabled={!vault.canGoBack} onclick={() => void vault.navigateBack()} oncontextmenu={(e) => openHistoryMenu(e, 'back')} data-testid="vault-nav-back"><Icon name="chevronLeft" size={13} /></button>
        <button type="button" class="icon-btn nav-action" aria-label="Forward" title="Forward (⌘] · right-click for history)" disabled={!vault.canGoForward} onclick={() => void vault.navigateForward()} oncontextmenu={(e) => openHistoryMenu(e, 'forward')} data-testid="vault-nav-forward"><Icon name="chevronRight" size={13} /></button>
      </div>
      <nav class="crumbs" aria-label="Note path" title={vault.notePath ?? ''} oncontextmenu={openCrumbMenu}>
        {#each crumb as part, i (i)}
          {#if i < crumb.length - 1}<button type="button" class="c dim crumb-btn" title="Reveal folder in files" onclick={() => void vault.revealInTree(crumb.slice(0, i + 1).join('/'))}>{part}</button><span class="sep">/</span>{:else}<button type="button" class="c crumb-btn" title="Reveal note in files (right-click to copy wikilink)" onclick={() => vault.notePath && void vault.revealInTree(vault.notePath)}>{part.replace(/\.md$/i, '')}</button>{/if}
        {/each}
        <button type="button" class="icon-btn nav-action" aria-label="Copy wikilink" title={`Copy [[${(vault.notePath ?? '').replace(/\.md$/i, '')}]]`} onclick={copyNoteWikilink}><Icon name="link" size={12} /></button>
      </nav>
      <div class="actions">
        <span class="read-stats num" title={statsTitle}>{stats.label}<span class="char-count">{' · '}{formatNumber(noteText.length)} chars</span></span>
        {#if vault.saving}<span class="save-state" use:announceShown={'Saving…'}>Saving…</span>
        {:else if vault.dirty && !vault.saveError}<button type="button" class="btn small ghost" title="Save now (⌘S)" onclick={() => void vault.saveNow()}>Unsaved</button>
        {:else if savedFlash && !vault.saveError}<span class="save-state ok">Saved</span>{/if}
        {#if vault.current && vault.notePath}<CreateStoryFromNoteButton vaultId={vault.current.id} notePath={vault.notePath} raw={vault.draft} metaTitle={vault.note.meta.title} />{/if}
        <button type="button" class="icon-btn nav-action" title="More note actions" aria-label="More note actions" aria-haspopup="menu" onclick={openMoreNoteActions}><Icon name="more" size={14} /></button>
        <div class="segmented view-seg" role="group" aria-label="Note view mode" data-testid="vault-view-mode">
          <button type="button" class:active={vault.viewMode === 'edit'} aria-pressed={vault.viewMode === 'edit'} title="Edit (⌘E)" onclick={() => switchMode('edit')}>Edit</button>
          <button type="button" class:active={vault.viewMode === 'split'} aria-pressed={vault.viewMode === 'split'} title="Split edit and preview" onclick={() => switchMode('split')}>Split</button>
          <button type="button" class:active={vault.viewMode === 'read'} aria-pressed={vault.viewMode === 'read'} title="Read (⌘E)" onclick={() => switchMode('read')}>Read</button>
        </div>
      </div>
    </header>

    {#if vault.saveError && !vault.conflict && !vault.saving}
      <LoadState what="the note" errorTitle="Couldn’t save the note" variant="compact" error={vault.saveError} empty onretry={() => void vault.saveNow()} />
    {/if}
    {#if vault.conflict}
      <div class="conflict" use:announceShown={{ text: 'This note changed on disk while you were editing. Your edits are kept until you choose.', assertive: true }}>
        <span>This note changed on disk while you were editing. Your edits are kept until you choose.</span>
        <button type="button" class="btn small" onclick={() => void openCompare()}>Compare</button>
        <button type="button" class="btn small" onclick={() => void vault.conflictOverwrite()} title="Save your version; the disk version stays in History">Keep my edits</button>
        <button type="button" class="btn small danger" onclick={() => void vault.conflictReload()}>Discard my edits…</button>
      </div>
    {/if}

    {#if vault.viewMode === 'edit' || vault.viewMode === 'split'}
      <LazyMount lazy={VaultMarkdownBarLazy} what="formatting bar" variant="compact" props={{ editorHost: editorWrapEl, splitMode: vault.viewMode === 'split', scrollSync, ontogglesync: toggleScrollSync }} />
    {/if}
    <AttachmentBar bind:this={attach} note={vault.notePath} insert={insertAttachment} />
    <div class="note-body" aria-busy={!!pendingScroll} class:split={vault.viewMode === 'split'} class:narrow={narrowSplit} bind:clientWidth={bodyW}>
      {#if editorEverMounted || vault.viewMode === 'edit' || vault.viewMode === 'split'}
        <div class="editor-wrap is-md-assist" class:hidden-pane={vault.viewMode === 'read'} style:width={vault.viewMode === 'split' && !narrowSplit ? `${Math.min(splitEditorW, splitMax)}px` : undefined} bind:this={editorWrapEl} use:fileTarget={(files, source) => attach?.add(files, source)}>
          <LazyCodeEditor bind:this={editor} path={vault.notePath ?? 'note.md'} content={vault.draft} root="" language="markdown" readOnly={false} minimal wrap completionSource={vaultCompletions} onchange={(c: string) => vault.onDraftChange(c)} />
        </div>
      {/if}
      {#if vault.viewMode === 'split' && !narrowSplit}
        <PaneDivider bind:width={splitEditorW} storageKey="otto.vault.splitW" label="Resize editor and preview" min={260} max={splitMax} defaultWidth={520} />
      {/if}
      {#if vault.viewMode === 'read' || vault.viewMode === 'split'}
        <div class="read md-body" bind:this={readEl} {@attach attachReadSurface}>
          {#if structured && structuredOn && vault.note}<StructuredNote model={structured} note={vault.note} />{/if}
          {#if plainNoteTags.length > 0}
            <div class="fm-tags" aria-label="Note tags">{#each plainNoteTags as t (t)}<button type="button" class="tag-action" onclick={() => vault.searchTag(t)}><Badge tone="accent" label={`#${t}`} /></button>{/each}</div>
          {/if}
          {#if renderTimedOut !== null && renderTimedOut === renderKey}
            <div class="render-timeout" use:announceShown={'Rendering this note timed out; showing plain text.'}><span>Rendering this note timed out · showing plain text.</span><button type="button" class="btn small" onclick={retryRender}>Render again</button></div>
          {/if}
          {@html rendered}
        </div>
      {/if}
    </div>
    <LinkPreview />
  </div>
{/if}
{#if lightbox}<Lightbox src={lightbox.src} alt={lightbox.alt} path={lightbox.path} onclose={closeLightbox} />{/if}
{#if compareOpen}<LazyMount lazy={NoteConflictModal} what="conflict comparison" variant="compact" props={{ loading: compareLoading, error: compareError, diskRaw: compareDiskRaw, draft: vault.draft, onretry: () => void openCompare(), onkeep: () => { compareOpen = false; void vault.conflictOverwrite(); }, ondiscard: () => { compareOpen = false; void vault.conflictReload(); }, onclose: () => (compareOpen = false) }} />{/if}

<style>
  .note-view { display: flex; flex-direction: column; min-height: 0; height: 100%; }
  header { display: flex; align-items: center; justify-content: space-between; padding: 8px 14px; border-block-end: 1px solid var(--separator); background: var(--surface); gap: 8px; flex-wrap: wrap; container-type: inline-size; }
  .nav-group { display: inline-flex; align-items: center; gap: 2px; flex-shrink: 0; }
  .crumbs { display: flex; align-items: center; gap: 4px; min-width: 110px; flex: 1; font-size: var(--fs-s); overflow: hidden; white-space: nowrap; }
  .c { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .c.dim { flex-shrink: 100; min-width: 1.5em; }
  .crumb-btn { background: none; border: none; padding: 0; color: inherit; font: inherit; cursor: pointer; text-align: start; }
  .crumb-btn:not(.dim) { font-size: var(--fs-xl); font-weight: 600; }
  .crumb-btn:hover { color: var(--accent-text); text-decoration: underline; }
  .sep, .actions { flex-shrink: 0; }
  .c.dim, .sep { color: var(--text-dim); }
  .actions { display: flex; align-items: center; gap: 8px; }
  .read-stats { font-size: var(--fs-xs); color: var(--text-dim); white-space: nowrap; }
  .save-state { font-size: var(--fs-xs); color: var(--text-dim); }
  .save-state.ok { color: var(--success); }
  @container (max-width: 640px) { .char-count { display: none; } }
  @container (max-width: 400px) { .read-stats { display: none; } }
  @media (pointer: coarse), (max-width: 640px) {
    .nav-action { min-block-size: var(--hit-min); min-inline-size: var(--hit-min); }
  }
  .view-seg { flex-shrink: 0; }
  .view-seg > button[aria-pressed='true'] { background: var(--accent-soft); color: var(--accent-text); }
  .read :global(h1) { font-size: var(--fs-xl); font-weight: 600; }
  .conflict {
    display: flex; flex-wrap: wrap; gap: 8px; align-items: center; margin: 8px 14px 0; padding: 8px 12px;
    border: 1px solid color-mix(in srgb, var(--warning) 55%, transparent); background: var(--warning-soft);
    border-radius: var(--radius-m); font-size: var(--fs-s);
  }
  .note-body { flex: 1; min-height: 0; display: flex; container-type: inline-size; }
  .note-body.split > .editor-wrap { flex: 0 0 auto; max-width: 75%; }
  .note-body.split > .read { flex: 1 1 0; max-width: none; margin: 0; }
  .note-body.split.narrow { flex-direction: column; }
  .note-body.split.narrow > .editor-wrap { width: 100%; max-width: 100%; flex: 1 1 50%; border-block-end: 1px solid var(--border); }
  .note-body.split.narrow > .read { flex: 1 1 50%; padding: 12px 14px 36px; }
  @container (max-width: 600px) {
    .note-body.split { flex-direction: column; }
    .note-body.split > .editor-wrap { width: 100% !important; max-width: 100%; flex: 1 1 50%; border-block-end: 1px solid var(--border); }
    .note-body.split > .read { flex: 1 1 50%; padding: 12px 14px 36px; }
    .note-body.split > :global(.pane-divider) { display: none; }
  }
  .editor-wrap { flex: 1; min-height: 0; min-width: 0; display: flex; }
  .editor-wrap.hidden-pane { display: none; }
  .editor-wrap > :global(*) { flex: 1; min-width: 0; }
  .read {
    flex: 1; min-height: 0; min-width: 0; overflow-y: auto; padding: 18px 24px 60px;
    --read-col: 72ch; max-inline-size: calc(var(--read-col) + 48px); inline-size: 100%; margin-inline: auto; line-height: 1.6;
  }
  .fm-tags { display: flex; flex-wrap: wrap; gap: 6px; margin-bottom: 12px; }
  .tag-action { min-inline-size: 0; padding: 0; border: 0; background: none; cursor: pointer; }
  .tag-action:hover { filter: brightness(1.08); }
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
  .read :global(input[type='checkbox'][data-vault-task-idx]) { cursor: pointer; accent-color: var(--accent-solid); }
  .read :global(.h-copy-btn) {
    margin-inline-start: 6px; border: none; border-radius: var(--radius-s); background: none;
    color: var(--text-dim); font: inherit; font-size: var(--fs-xs); padding: 1px 4px; cursor: pointer;
  }
  .read :global(.h-copy-btn:hover) { background: var(--hover); color: var(--accent-text); }
  .read :global(pre.has-code-copy) { position: relative; }
  .read :global(.code-copy-btn) {
    position: absolute; inset-block-start: 6px; inset-inline-end: 6px;
    border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2);
    color: var(--text-dim); font: inherit; font-size: var(--fs-xs); padding: 2px 6px; cursor: pointer;
  }
  .read :global(.code-copy-btn:hover) { color: var(--text); border-color: var(--accent-line); }
  .read :global(div.note-embed) { border: 1px solid var(--border); border-inline-start: 3px solid var(--accent); border-radius: var(--radius-m); padding: 8px 12px; margin: 8px 0; }
  .read :global(div.note-embed .embed-title) { font-weight: 600; font-size: var(--fs-s); color: var(--text); text-decoration: none; }
  .read :global(div.note-embed .embed-title:hover) { text-decoration: underline; }
  .read :global(div.note-embed.embed-error) { border-inline-start-color: var(--danger); }
  .read :global(.embed-error-row) { display: flex; align-items: center; gap: 8px; margin-top: 4px; font-size: var(--fs-xs); color: var(--danger); }
  .read :global(.embed-retry) { border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); font: inherit; font-size: var(--fs-xs); padding: 1px 8px; cursor: pointer; }
  .read :global(button.img-zoom-btn) { display: inline-block; border: none; padding: 0; background: none; max-width: 100%; cursor: zoom-in; border-radius: var(--radius-m); }
  .read :global(button.img-zoom-btn:focus-visible) { outline: 2px solid var(--accent-text); outline-offset: 2px; }
  .read :global(blockquote.callout) { border-inline-start: 3px solid var(--accent); background: var(--accent-soft); border-radius: var(--radius-s); padding: 8px 12px; margin: 8px 0; }
  .read :global(blockquote.callout .callout-title) { font-weight: 600; font-size: var(--fs-s); text-transform: capitalize; margin-bottom: 4px; }
  .read :global(blockquote.callout-tip), .read :global(blockquote.callout-success) { border-inline-start-color: var(--success); background: var(--success-soft); }
  .read :global(blockquote.callout-info), .read :global(blockquote.callout-note) { border-inline-start-color: var(--info); background: var(--info-soft); }
  .read :global(blockquote.callout-warning), .read :global(blockquote.callout-caution) { border-inline-start-color: var(--warning); background: var(--warning-soft); }
  .read :global(blockquote.callout-danger), .read :global(blockquote.callout-bug) { border-inline-start-color: var(--danger); background: var(--danger-soft); }
  .read :global(img) { max-width: 100%; border-radius: var(--radius-m); cursor: zoom-in; }
  .read :global(pre) { overflow-x: auto; }
  .read :global(div.diagram-block) { position: relative; border: 1px solid var(--border); border-radius: var(--radius-m); padding: 14px; margin: 10px 0; background: var(--surface-2); overflow-x: auto; }
  .read :global(div.diagram-block .diagram-stage) { display: flex; justify-content: center; }
  .read :global(div.diagram-block .diagram-src-hidden) { display: none; }
  .read :global(div.diagram-block .diagram-bar) {
    position: absolute; inset-block-start: 6px; inset-inline-end: 6px; display: flex; gap: 4px; z-index: 2;
  }
  .read :global(div.diagram-block .diag-btn) {
    border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface);
    color: var(--text-dim); font-size: var(--fs-xs); padding: 2px 6px; cursor: pointer;
  }
  .read :global(div.diagram-block .diag-btn:hover) { color: var(--text); border-color: var(--accent-line); }
  .read :global(div.diagram-block svg) { max-width: 100%; height: auto; }
  .read :global(div.diagram-error) { color: var(--danger); font-size: var(--fs-s); margin-bottom: 8px; }
  .read :global(pre.diagram-src) { margin: 0; font-size: var(--fs-s); }
  .read :global(table) { border-collapse: collapse; display: block; overflow-x: auto; max-width: 100%; }
  .read :global(th), .read :global(td) { border: 1px solid var(--border); padding: 4px 10px; }
</style>
