<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // Browser tab: a real inline browser with TABS. Each tab is its own native
  // child webview (Rune), so switching tabs is instant and preserves the page's
  // scroll/form/login state. A `target=_blank` link inside a tab arrives as a
  // page event and opens a tab here; a page's sized pop-up gets its own window.
  //
  // On the plain web build (no native webview) each tab falls back to a single
  // <iframe>; sites that send X-Frame-Options refuse to frame — use "Open
  // externally" for those.
  //
  // "Take over" mode lazily loads BrowserPanelTakeover.svelte so proxy preview,
  // DOM element picker, annotations, and agent send UI stay out of the default
  // native-view bundle closure (A04).
  import { ws } from '../../lib/stores/workspace.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { nextTabIndex } from '../../lib/tabKeys';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { openExternal as openExternalUrl } from '../../lib/external';
  import { nativeBrowser, nativeBrowserAvailable } from '../../lib/nativeBrowser';
  import { pollWhileVisible } from '../../lib/poll';
  import { untrack } from 'svelte';
  import { toasts } from '../../lib/toast.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import type { AttachedIssue } from '../../lib/api/types';
  import type { Annotation } from './BrowserPanelTakeover.svelte';

  let { active = true }: { active?: boolean } = $props();

  const session = $derived(ws.activeSession);
  const attachedIssue = $derived(
    (session?.meta?.issue as AttachedIssue | undefined) ?? null,
  );

  // ── Tabs ────────────────────────────────────────────────────────────────────
  type Tab = { id: string; url: string; title: string };
  let tabSeq = 0;
  let tabs = $state<Tab[]>([{ id: 't0', url: '', title: 'New tab' }]);
  let activeId = $state('t0');
  const openedUrl: Record<string, string> = {};

  const activeTab = $derived(tabs.find((t) => t.id === activeId) ?? null);

  let stripEl = $state<HTMLDivElement | null>(null);
  $effect(() => {
    const id = activeId;
    const el = stripEl?.querySelector<HTMLElement>(`[data-tab-id="${id}"]`);
    el?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  });
  const current = $derived(activeTab?.url ?? '');

  let urlInput = $state('');
  let reloadTick = $state(0);

  // ── Take-over lazy surface ──────────────────────────────────────────────────
  let takeover = $state(false);
  let annotations = $state.raw<Annotation[]>([]);
  type TakeoverComponent = typeof import('./BrowserPanelTakeover.svelte').default;
  let TakeoverLayer = $state<TakeoverComponent | null>(null);
  let takeoverLoad: Promise<void> | null = null;

  function ensureTakeoverLoaded(): void {
    if (TakeoverLayer || takeoverLoad) return;
    takeoverLoad = import('./BrowserPanelTakeover.svelte')
      .then((m) => {
        TakeoverLayer = m.default;
      })
      .finally(() => {
        takeoverLoad = null;
      });
  }

  function tabMarkCount(tab: Tab): number {
    if (!tab.url || annotations.length === 0) return 0;
    let n = 0;
    for (const a of annotations) if (a.tabId === tab.id && a.url === tab.url) n++;
    return n;
  }

  let browserEl = $state<HTMLDivElement | null>(null);
  let takeoverBtnEl = $state<HTMLButtonElement | null>(null);

  // ── Native browser (Rune child webview, one per tab) ───────────────────────
  let hostEl = $state<HTMLDivElement | null>(null);
  let urlFocused = $state(false);
  const useNative = $derived(nativeBrowserAvailable && !takeover);

  function hostRect(): { x: number; y: number; width: number; height: number } | null {
    if (!hostEl) return null;
    const r = hostEl.getBoundingClientRect();
    if (r.width < 1 || r.height < 1) return null;
    const z = ui.zoom || 1;
    return { x: r.left * z, y: r.top * z, width: r.width * z, height: r.height * z };
  }

  // ── Tab helpers ─────────────────────────────────────────────────────────────
  function makeTitle(url: string): string {
    if (!url) return 'New tab';
    try {
      const u = new URL(url);
      const tail = u.pathname.replace(/\/+$/, '').split('/').filter(Boolean).pop();
      return tail || u.hostname;
    } catch {
      return url;
    }
  }

  function addTab(url: string): string {
    const id = `t${++tabSeq}`;
    tabs = [...tabs, { id, url, title: makeTitle(url) }];
    return id;
  }

  function newTab(url = ''): string {
    const id = addTab(url);
    activeId = id;
    urlInput = url;
    takeover = false;
    return id;
  }

  function setActiveTab(id: string): void {
    if (id === activeId) return;
    activeId = id;
    const t = tabs.find((x) => x.id === id);
    urlInput = t?.url ?? '';
    takeover = false;
  }

  function closeTab(id: string): void {
    const idx = tabs.findIndex((t) => t.id === id);
    if (idx < 0) return;
    if (nativeBrowserAvailable) void nativeBrowser.close(id);
    delete openedUrl[id];
    annotations = annotations.filter((a) => a.tabId !== id);
    const remaining = tabs.filter((t) => t.id !== id);
    if (remaining.length === 0) {
      tabs = [];
      newTab('');
      return;
    }
    tabs = remaining;
    if (activeId === id) {
      const next = remaining[Math.min(idx, remaining.length - 1)];
      activeId = next.id;
      urlInput = next.url;
      takeover = false;
    }
  }

  // ── Native webview drivers ──────────────────────────────────────────────────
  $effect(() => {
    if (!nativeBrowserAvailable) return;
    const list = tabs;
    const tab = activeTab;
    const overlay = ui.overlayOpen || ctxMenu.open;
    const showActive = active && useNative && !!tab && !!tab.url && !overlay;
    for (const t of list) {
      if (!showActive || !tab || t.id !== tab.id) void nativeBrowser.hide(t.id);
    }
    if (!showActive || !tab) return;
    const r = hostRect();
    if (!r) return;
    if (openedUrl[tab.id] !== tab.url) {
      openedUrl[tab.id] = tab.url;
      void nativeBrowser.open(tab.id, tab.url, r);
    } else {
      void nativeBrowser.bounds(tab.id, r);
      void nativeBrowser.show(tab.id);
    }
  });

  $effect(() => {
    if (!active || !nativeBrowserAvailable || !useNative || !activeTab?.url || !hostEl) return;
    const id = activeId;
    const _z = ui.zoom;
    let last = '';
    let frameId = 0;
    const apply = (): void => {
      frameId = 0;
      const r = hostRect();
      if (!r) return;
      const key = `${r.x},${r.y},${r.width},${r.height}`;
      if (key === last) return;
      last = key;
      void nativeBrowser.bounds(id, r);
    };
    const sync = (): void => {
      if (!frameId) frameId = requestAnimationFrame(apply);
    };
    const ro = new ResizeObserver(sync);
    ro.observe(hostEl);
    ro.observe(document.body);
    window.addEventListener('resize', sync);
    window.addEventListener('transitionend', sync, true);
    const p = pollWhileVisible(() => {
      apply();
    }, { ms: 2000, immediate: true });
    return () => {
      ro.disconnect();
      window.removeEventListener('resize', sync);
      window.removeEventListener('transitionend', sync, true);
      p.stop();
      if (frameId) cancelAnimationFrame(frameId);
    };
  });

  $effect(() => {
    if (!nativeBrowserAvailable) return;
    let unlisten = (): void => {};
    let disposed = false;
    void nativeBrowser
      .onUrlChange((id, url) => {
        openedUrl[id] = url;
        const t = tabs.find((x) => x.id === id);
        if (t && t.url !== url) {
          tabs = tabs.map((x) => (x.id === id ? { ...x, url, title: makeTitle(url) } : x));
        }
        if (!urlFocused && id === activeId && url !== urlInput) urlInput = url;
      })
      .then((un) => (disposed ? un() : (unlisten = un)));
    return () => {
      disposed = true;
      unlisten();
    };
  });

  $effect(() => {
    if (!nativeBrowserAvailable) return;
    let unlisten = (): void => {};
    let disposed = false;
    void nativeBrowser
      .onPage((id, event) => {
        // Every web view of the window reports here; the Browser page has its own.
        const mine = tabs.find((t) => t.id === id);
        if (!mine) return;
        if (event.kind === 'open') { if (event.background) addTab(event.url); else newTab(event.url); }
        else if (event.kind === 'closed') closeTab(id);
        else if (event.kind === 'error') toasts.warn('This page did not load', event.detail || event.host || undefined);
      })
      .then((un) => {
        if (disposed) un();
        else unlisten = un;
      });
    return () => {
      disposed = true;
      unlisten();
    };
  });

  $effect(() => () => {
    // Only this panel's: the Browser page keeps its web views in this window too.
    if (nativeBrowserAvailable) for (const t of untrack(() => tabs)) void nativeBrowser.close(t.id);
  });

  function normalize(u: string): string {
    const t = u.trim();
    if (!t) return '';
    if (/^[a-z][a-z0-9+.-]*:/i.test(t) && !/^https?:\/\//i.test(t)) return '';
    return /^https?:\/\//i.test(t) ? t : `https://${t}`;
  }

  function load(u: string): void {
    const href = normalize(u);
    if (!href) return;
    if (!activeTab) {
      newTab(href);
      reloadTick++;
      return;
    }
    urlInput = href;
    tabs = tabs.map((t) =>
      t.id === activeId ? { ...t, url: href, title: makeTitle(href) } : t,
    );
    reloadTick++;
  }

  function reload(): void {
    if (!current) return;
    if (useNative) void nativeBrowser.reload(activeId);
    else reloadTick++;
  }

  function home(): void {
    takeover = false;
    annotations = annotations.filter((a) => a.tabId !== activeId);
    if (!activeTab) return;
    delete openedUrl[activeId];
    tabs = tabs.map((t) => (t.id === activeId ? { ...t, url: '', title: 'New tab' } : t));
    urlInput = '';
    if (nativeBrowserAvailable) void nativeBrowser.hide(activeId);
  }

  function openExternal(u: string): void {
    void openExternalUrl(normalize(u));
  }

  function toggleDevtools(): void {
    if (nativeBrowserAvailable && activeTab?.url) void nativeBrowser.devtools(activeId);
  }

  function onEnter(e: KeyboardEvent): void {
    if (e.key === 'Enter' && !isImeComposing(e)) load(urlInput);
  }

  function toggleTakeover(): void {
    if (takeover) {
      takeover = false;
    } else {
      ensureTakeoverLoaded();
      takeover = true;
    }
  }

  function onBrowserTabKey(e: KeyboardEvent): void {
    const el = e.currentTarget as HTMLElement;
    const all = Array.from(el.closest('.tabstrip')?.querySelectorAll<HTMLElement>('.btab-main') ?? []);
    const next = nextTabIndex(e.key, all.indexOf(el), all.length, {
      rtl: getComputedStyle(el).direction === 'rtl',
    });
    if (next >= 0) {
      e.preventDefault();
      all[next]?.focus();
      all[next]?.click();
    }
  }
</script>

<div class="browser" bind:this={browserEl}>
  <div class="tabstrip-row">
    <div class="tabstrip" role="toolbar" aria-label="Browser tabs" bind:this={stripEl}>
      {#each tabs as t (t.id)}
        {@const markCount = tabMarkCount(t)}
        <div
          class="btab"
          class:active={t.id === activeId}
          data-tab-id={t.id}
          onauxclick={(e) => {
            if (e.button === 1) {
              e.preventDefault();
              closeTab(t.id);
            }
          }}
        >
          <button
            class="btab-main"
            aria-pressed={t.id === activeId}
            tabindex={t.id === activeId ? 0 : -1}
            title={t.url || 'New tab'}
            onclick={() => setActiveTab(t.id)}
            onkeydown={onBrowserTabKey}
          >
            <span class="btab-title">{t.title}</span>
            {#if markCount > 0}
              <span class="btab-marks" title={`${markCount} ${markCount === 1 ? 'mark' : 'marks'}`}>{markCount}</span>
            {/if}
          </button>
          <button
            class="btab-close"
            tabindex={t.id === activeId ? 0 : -1}
            title="Close {t.title || 'tab'}"
            aria-label="Close {t.title || 'tab'}"
            onclick={(e) => {
              e.stopPropagation();
              closeTab(t.id);
            }}
          >
            <Icon name="x" size={12} />
          </button>
        </div>
      {/each}
    </div>
    <button class="btab-new" title="New tab" aria-label="New tab" onclick={() => newTab('')}>
      <Icon name="plus" size={12} />
    </button>
  </div>

  <div class="toolbar">
    <button class="icon-btn" title="Reload" aria-label="Reload" disabled={!current} onclick={reload}>
      <Icon name="refresh" size={13} />
    </button>
    <button class="icon-btn" title="Start page" aria-label="Start page" disabled={!current} onclick={home}>
      <Icon name="home" size={13} />
    </button>
    <input
      dir="ltr"
      aria-label="Address"
      class="input url-input"
      bind:value={urlInput}
      placeholder="Search or enter URL…"
      spellcheck="false"
      autocomplete="off"
      onfocus={() => (urlFocused = true)}
      onblur={() => (urlFocused = false)}
      onkeydown={onEnter}
    />
    <button class="icon-btn" title="Go" aria-label="Go" disabled={!urlInput.trim()} onclick={() => load(urlInput)}>
      <Icon name="chevronRight" size={13} />
    </button>

    <button
      class="icon-btn takeover-btn"
      bind:this={takeoverBtnEl}
      class:takeover-active={takeover}
      title={takeover
        ? 'Release (Esc)'
        : 'Take over — click elements to comment & send to the agent'}
      aria-label="Take over"
      aria-pressed={takeover}
      disabled={!current}
      onclick={toggleTakeover}
    >
      <Icon name="cursor" size={13} />
    </button>

    {#if nativeBrowserAvailable}
      <button
        class="icon-btn"
        title="DevTools — console, network, elements"
        aria-label="DevTools"
        disabled={!current}
        onclick={toggleDevtools}
      >
        <Icon name="terminal" size={13} />
      </button>
    {/if}

    <button
      class="icon-btn"
      title="Open in system browser"
      aria-label="Open in system browser"
      disabled={!(current || urlInput.trim())}
      onclick={() => openExternal(current || urlInput)}
    >
      <Icon name="external" size={12} />
    </button>
  </div>

  {#if current}
    {#if useNative}
      <div class="frame native-host" bind:this={hostEl}></div>
    {:else if !takeover}
      {#key current + '#' + reloadTick}
        <iframe
          class="frame"
          src={current}
          title="Browser"
          referrerpolicy="no-referrer"
        ></iframe>
      {/key}
    {/if}

    {#if (takeover || annotations.length > 0) && TakeoverLayer}
      <TakeoverLayer
        {active}
        {activeId}
        {current}
        {takeover}
        {reloadTick}
        {annotations}
        {browserEl}
        {takeoverBtnEl}
        onrelease={() => (takeover = false)}
        onannotations={(next) => (annotations = next)}
      />
    {/if}

    <div class="frame-foot">
      <span class="dim ellipsis" title={current}>{current}</span>
      <button class="link" onclick={() => openExternal(current)}>
        <Icon name="external" size={12} /> Open externally
      </button>
    </div>
  {:else}
    <div class="start">
      <p class="hint">
        {#if nativeBrowserAvailable}
          Enter a URL above to browse any site here — including ones that block
          embedding (Google, Jira, GitHub) and local dev servers. Links that open
          in a new tab open here as a new tab. Use Open in system browser (the
          arrow button in the toolbar) for anything that should leave Otto.
        {:else}
          Enter a URL above to browse it here. Sites that block embedding (Jira,
          Google, GitHub) won’t load here — open them with Open in system
          browser (the arrow button in the toolbar).
        {/if}
      </p>

      {#if attachedIssue}
        <section class="section">
          <div class="section-title">Attached issue</div>
          <button
            class="quick-link"
            disabled={!attachedIssue.url}
            title={attachedIssue.url || 'No link available for this issue'}
            onclick={() => attachedIssue.url && openExternal(attachedIssue.url)}
          >
            <Icon name="ticket" size={13} />
            <div class="ql-text">
              <span class="ql-key">{attachedIssue.key}</span>
              <span class="ql-label">{attachedIssue.summary}</span>
            </div>
            <Icon name="external" size={12} />
          </button>
        </section>
      {/if}

      <section class="section">
        <div class="section-title">Quick links</div>
        <button
          class="quick-link"
          onclick={() => openExternal('https://id.atlassian.com/manage-profile/security/api-tokens')}
        >
          <Icon name="key" size={13} />
          <span class="ql-label">Atlassian API tokens</span>
          <Icon name="external" size={12} />
        </button>
      </section>
    </div>
  {/if}
</div>

<style>
  .browser { display: flex; flex-direction: column; height: 100%; min-height: 0; position: relative; }
  .tabstrip-row { display: flex; align-items: center; gap: 2px; padding: 4px 6px 0 6px; flex-shrink: 0; min-width: 0; }
  .tabstrip { display: flex; align-items: center; gap: 2px; min-width: 0; overflow-x: auto; scrollbar-width: none; }
  .tabstrip::-webkit-scrollbar { display: none; }
  .btab { display: flex; align-items: center; gap: 6px; max-width: 160px; height: 26px; padding-block: 0; padding-inline: 10px 4px; border: 1px solid transparent; border-bottom: none; border-radius: var(--radius-s) var(--radius-s) 0 0; color: var(--text-dim); font-size: var(--fs-s); cursor: pointer; white-space: nowrap; transition: background var(--dur-fast) ease-out, color var(--dur-fast) ease-out; }
  .btab:hover { background: var(--hover); }
  .btab.active { background: var(--surface); border-color: var(--border); color: var(--text); }
  .btab-main { flex: 1 1 auto; display: flex; align-items: center; align-self: stretch; min-width: 0; padding: 0; border: none; background: transparent; color: inherit; font: inherit; cursor: pointer; }
  .btab-title { overflow: hidden; text-overflow: ellipsis; }
  .btab-marks { flex-shrink: 0; margin-inline-start: 4px; padding: 0 4px; border-radius: 999px; background: var(--accent-soft); color: var(--accent-text); font-size: var(--fs-xs); font-weight: 600; line-height: 15px; }
  .btab-close { display: grid; place-items: center; width: 24px; height: 24px; flex-shrink: 0; border: none; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); cursor: pointer; opacity: 0; transition: opacity var(--dur-fast) ease-out, background var(--dur-fast) ease-out; }
  .btab:hover .btab-close, .btab:focus-within .btab-close, .btab.active .btab-close { opacity: 1; }
  @media (hover: none) { .btab-close { opacity: 1; } }
  .btab-close:hover { background: var(--hover); color: var(--text); }
  .btab-new { display: grid; place-items: center; width: 24px; height: 24px; flex-shrink: 0; border: none; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); cursor: pointer; }
  .btab-new:hover { background: var(--hover); color: var(--text); }
  .toolbar { display: flex; align-items: center; gap: 4px; padding: 8px 8px; border-bottom: 1px solid var(--border); border-top: 1px solid var(--border); flex-shrink: 0; }
  .url-input { flex: 1; min-width: 0; height: 28px; font-size: var(--fs-s); }
  .takeover-btn.takeover-active { background: var(--accent-soft); color: var(--accent-text); }
  .frame { flex: 1; min-height: 0; width: 100%; border: none;
    background: #fff; /* ui-guards: allow — a web page’s default canvas, not app chrome */
  }
  .frame-foot { display: flex; align-items: center; gap: 8px; padding: 4px 10px; border-top: 1px solid var(--border); flex-shrink: 0; }
  .frame-foot .dim { flex: 1; min-width: 0; font-size: var(--fs-xs); color: var(--text-dim); }
  .link { flex-shrink: 0; display: inline-flex; align-items: center; gap: 4px; border: none; background: transparent; color: var(--accent-text); font-size: var(--fs-xs); cursor: pointer; }
  .ellipsis { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .start { padding: 12px 10px; display: flex; flex-direction: column; gap: 16px; overflow-y: auto; }
  .hint { margin: 0; font-size: var(--fs-xs); color: var(--text-dim); line-height: 1.5; }
  .section { display: flex; flex-direction: column; gap: 6px; }
  .section-title { font-size: var(--fs-xs); font-weight: 600; text-transform: uppercase; letter-spacing: .06em; color: var(--text-dim); padding-bottom: 4px; border-bottom: 1px solid var(--border); }
  .quick-link { display: flex; align-items: center; gap: 8px; padding: 8px 10px; border: 1px solid var(--border); border-radius: var(--radius-s); background: transparent; cursor: pointer; text-align: start; transition: background var(--dur-fast) ease-out; color: var(--text); width: 100%; }
  .quick-link:hover { background: var(--accent-soft); border-color: var(--accent-line); }
  .ql-text { display: flex; flex-direction: column; flex: 1; min-width: 0; }
  .ql-key { font-family: var(--font-mono); font-size: var(--fs-xs); font-weight: 600; color: var(--accent-text); }
  .ql-label { font-size: var(--fs-s); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; color: var(--text); }
</style>
