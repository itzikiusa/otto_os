<script module lang="ts">
  import type { BrowserCredential, BrowserTab, SimDevice } from '../../lib/api/types';
  import type { LiveNav } from './liveWebviews';
  import type { LiveViewState } from './live/protocol';
  import type { NativePage } from './native/pageState.svelte';

  export interface BrowserUrlBarLive {
    activeLive: BrowserTab | null;
    activeRemote: BrowserTab | null;
    remoteState: LiveViewState | null;
    remoteDown: boolean;
    liveCapable: boolean;
    pickMode: boolean;
    /** What the native page reports. */
    page?: NativePage;
    /** The next address opens in a private tab. */
    privateDraft?: boolean;
    canAutofill: boolean;
    matchedCredential: BrowserCredential | null;
    matchedCredentialsCount?: number;
    filling: boolean;
  }

  export interface BrowserUrlBarTools {
    vaultSaving: boolean;
    emulationEnabled: boolean;
    inspectorOpen: boolean;
    mirroredSim: SimDevice | null;
    canShowMarksRail?: boolean;
    showMarksRail?: boolean;
    showAgent?: boolean;
    readerCanBack?: boolean;
    readerCanForward?: boolean;
    readerMark?: boolean;
  }

  export interface BrowserUrlBarActions {
    onUrlInput: (v: string) => void;
    onUrlFocus: (focused: boolean) => void;
    /** Open `address`, or what the field holds. */
    go: (address?: string) => void;
    /** Address suggestions lie over the page. */
    onSuggesting: (open: boolean) => void;
    find: () => void;
    downloads: () => void;
    /** Offered here only where no page header hosts them (the docked panel). */
    history?: () => void;
    privateTab?: () => void;
    browse: () => void;
    openFile: (file: File) => void;
    liveNav: (nav: LiveNav) => void;
    readerNav?: (nav: 'back' | 'forward' | 'reload') => void;
    toggleMode: (mode: 'reader' | 'live') => void;
    chooseRenderer: (anchor: HTMLElement) => void;
    setGuard?: (on: boolean) => boolean;
    togglePick: () => void;
    autofill: (anchor: HTMLElement) => void;
    toggleDevice: () => void;
    toggleInspector: () => void;
    screenshot: () => void;
    /** Offered here only where no page header hosts it (the docked panel). */
    simulators?: () => void;
    summarize: () => void;
    vaultSave: (anchor: HTMLElement) => void;
    toggleMarksRail?: () => void;
    toggleReaderMark: () => void;
    openExternal?: () => void;
    /** The page's agent (the Detail pane's Agent view). */
    toggleAgent?: () => void;
  }
</script>

<script lang="ts">
  // Address bar & page tools for BrowserView. One calm row: navigation, the
  // address, mode and the per-page panes stay inline; everything else
  // (device preview, inspector, screenshot, bookmarks, summarize, vault) lives
  // in the `⋯` menu. On phone / narrow panes the inline extras fold in too.
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { nativeBrowser, nativeBrowserAvailable } from '../../lib/nativeBrowser';
  import { browser } from '../../lib/stores/browser.svelte';
  import { browserLive } from '../../lib/stores/browserLive.svelte';
  import { browserBookmarks } from './bookmarks.svelte';
  import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';
  import { browserView } from './browserView';
  import { openExternal, safeHttpUrl } from '../../lib/external';
  import { copyWithToast } from '../../lib/clipboard';
  import AddressBox from './AddressBox.svelte';
  import { addressOf, securityOf } from './native/pageWords';
  import { nextZoom } from './native/siteMemory';
  import { pageState } from './native/pageState.svelte';
  import { withoutLogin } from '../../lib/webAddress';
  import SpaGuardToggle from './live/SpaGuardToggle.svelte';

  interface Props {
    urlInput: string;
    customizable?: boolean;
    live: BrowserUrlBarLive;
    tools: BrowserUrlBarTools;
    actions: BrowserUrlBarActions;
  }

  let { urlInput, customizable = false, live, tools, actions }: Props = $props();
  const pinned = $derived(customizable ? pagePrefs.pinnedActions(browserView.pageId, browserView.defaultActions) : browserView.defaultActions);
  const liveReady = $derived(!!live.activeLive || (!!live.activeRemote && browserLive.ready));
  const isPrivate = $derived(!!browser.activeTab?.private);
  const page = $derived(live.page);
  const at = $derived(live.activeLive ? addressOf(page, live.activeLive.url) : { address: withoutLogin(browser.activeTab?.url ?? ''), pending: '', from: '' });
  const running = $derived(pageState.downloads.filter((d) => d.state === 'active').length);
  const liveMark = $derived(liveReady && !isPrivate && (customizable || !!live.activeLive));
  const canMark = $derived(liveMark || tools.readerMark !== undefined);
  const marking = $derived(liveMark ? live.pickMode : !!tools.readerMark);
  const markLabel = $derived(liveMark ? (marking ? 'Stop picking elements' : 'Pick an element to mark') : 'Mark passage');
  const remote = $derived(live.activeRemote ? live.remoteState?.session : undefined);
  const canBack = $derived(live.activeLive ? !!page?.back || (!!page?.problem && !!page.url) : !live.remoteDown && !!remote?.can_go_back);
  const canForward = $derived(live.activeLive ? !!page?.forward : !live.remoteDown && !!remote?.can_go_forward);
  const hasNotes = $derived(!!browser.activeTab && tools.canShowMarksRail && !!actions.toggleMarksRail);
  let moreEl = $state<HTMLButtonElement | null>(null);
  function toggleMark(): void { if (liveMark) actions.togglePick(); else actions.toggleReaderMark(); }

  let address = $state<ReturnType<typeof AddressBox> | null>(null);
  let barEl = $state<HTMLDivElement | null>(null);
  let marksBtnEl = $state<HTMLButtonElement | null>(null);
  let readerMarkButton = $state<HTMLButtonElement | null>(null);
  const isBookmarked = $derived(browserBookmarks.has(browser.activeTab?.url));

  export function focusUrl(): void {
    address?.focus();
  }

  export function focusMarksToggle(): void {
    (marksBtnEl?.offsetWidth ? marksBtnEl : moreEl)?.focus();
  }

  export function focusReaderMark(): void {
    (readerMarkButton?.offsetWidth ? readerMarkButton : moreEl)?.focus();
  }

  let picker: HTMLInputElement;
  export function chooseFile(): void { picker.click(); }

  async function openOutside(): Promise<void> { await openExternal(safeHttpUrl(browser.activeTab?.url)); }
  const outside = $derived(!!safeHttpUrl(browser.activeTab?.url) && !(browser.activeTab?.local && !live.activeLive));
  function siteMenu(anchor: HTMLElement): void {
    const tab = browser.activeTab;
    if (!tab || !page) return;
    const site = securityOf(page.security, page.url);
    ctxMenu.showAt(anchor, [
      { label: site.words, icon: site.icon, disabled: true },
      { separator: true },
      { label: 'Copy address', icon: 'copy', action: () => void copyWithToast(at.address, 'the address') },
      { label: 'Open in default browser', icon: 'external', disabled: !outside, action: () => void openOutside() },
    ], { wide: true });
  }
  /** What a page on this Mac can do beyond the row. */
  function pageItems(id: string): MenuItem[] {
    const down = !page || !!page.problem;
    const zoom = page?.zoom ?? 1;
    return [
      { separator: true },
      { label: 'Find in page…', icon: 'search', hint: '⌘F', disabled: down, action: actions.find },
      { label: 'Zoom', icon: 'maximize', hint: `${Math.round(zoom * 100)}%`, disabled: down, children: [
        { label: 'Zoom in', hint: '⌘+', action: () => void pageState.driver?.zoom(id, nextZoom(zoom, 1)) },
        { label: 'Zoom out', hint: '⌘−', action: () => void pageState.driver?.zoom(id, nextZoom(zoom, -1)) },
        { label: 'Actual size', hint: '⌘0', disabled: zoom === 1, action: () => void pageState.driver?.zoom(id, 1) },
      ] },
      { label: 'Print…', icon: 'file', hint: '⌘P', disabled: down, action: () => void pageState.driver?.act(id, 'print') },
      { label: 'Save as PDF…', icon: 'download', disabled: down, action: () => void pageState.driver?.act(id, 'pdf', null, 'Couldn’t save the PDF') },
      { label: 'Developer tools', icon: 'bug', action: () => void nativeBrowser.devtools(id) },
    ];
  }

  const isReaderMode = $derived(
    !!browser.activeTab && !((live.activeRemote && browserLive.ready) || live.activeLive),
  );

  function openBookmarksMenu(anchor: HTMLElement | null): void {
    const tab = browser.activeTab;
    const items: MenuItem[] = [];
    if (tab?.url && !tab.private) {
      items.push({
        label: isBookmarked ? 'Remove bookmark for this page' : 'Bookmark this page',
        icon: 'star',
        action: () => {
          const added = browserBookmarks.toggle(tab.url, tab.title);
          toasts.info(added ? 'Bookmarked' : 'Removed bookmark', tab.title || tab.url);
        },
      });
    }
    for (const bm of browserBookmarks.items) {
      items.push({
        label: bm.title,
        icon: 'globe',
        action: () => actions.go(bm.url),
      });
    }
    if (items.length === 0) {
      toasts.info('No bookmarks yet', 'Open a page and click the star to save quick dev URLs.');
      return;
    }
    ctxMenu.showAt(anchor, items, { filter: items.length > 8, filterPlaceholder: 'Filter bookmarks…' });
  }

  function openCompactTools(e: MouseEvent): void {
    const tab = browser.activeTab;
    const items: MenuItem[] = [{ label: 'Open local file…', icon: 'file', action: () => picker.click() }];
    items.push({ label: nativeBrowserAvailable ? 'Browse this Mac…' : 'Browse connected Mac…', icon: 'folder', action: actions.browse });
    const anchor = e.currentTarget as HTMLElement;
    // Compact = the CSS below hid the inline extras (phone, short or narrow bar).
    const probe = barEl?.querySelector<HTMLElement>('.desktop-tool');
    const compact = !!probe && getComputedStyle(probe).display === 'none';
    if (compact) addCompactNav(items);
    if (canMark && (!pinned.includes('mark') || compact || (!customizable && !!live.activeLive))) {
      items.push({ label: markLabel, icon: 'target', checked: marking, action: toggleMark });
    }
    if (hasNotes && (!pinned.includes('notes') || compact)) {
      items.push({ label: tools.showMarksRail ? 'Hide marks' : `Show marks (${browser.annotations.length})`, icon: 'note', action: actions.toggleMarksRail });
    }
    if (!pinned.includes('reload') && (liveReady || (isReaderMode && actions.readerNav && tab))) {
      items.push({
        label: 'Reload page', icon: 'refresh',
        disabled: liveReady ? live.remoteDown : !tab?.url || browser.loadingPage,
        action: () => liveReady ? actions.liveNav('reload') : actions.readerNav?.('reload'),
      });
    }
    if (live.canAutofill) {
      const count = live.matchedCredentialsCount ?? 1;
      items.push({
        label: live.filling ? 'Autofilling…' : count > 1 ? `Autofill saved credentials (${count} accounts)…` : 'Autofill saved credentials',
        icon: 'key',
        disabled: live.filling,
        title: count === 1 && live.matchedCredential ? `${live.matchedCredential.username} for ${live.matchedCredential.domain}` : undefined,
        action: () => actions.autofill(anchor),
      });
    }
    if (nativeBrowserAvailable && tab?.mode === 'live' && !tab.local) {
      items.push({
        label: 'Live engine',
        icon: 'globe',
        hint: browserLive.renderer === 'native' ? 'This Mac’s web view' : 'Otto’s Chromium',
        action: () => actions.chooseRenderer(anchor),
      });
    }
    if (actions.openExternal) items.push({ label: 'Open in new browser tab', icon: 'globe', action: actions.openExternal });
    else if (nativeBrowserAvailable && outside) items.push({ label: 'Open in default browser', icon: 'external', action: () => void openOutside() });
    if (live.activeLive) items.push(...pageItems(live.activeLive.id), { separator: true });
    if (live.activeRemote && browserLive.ready) {
      items.push(
        {
          label: tools.emulationEnabled ? 'Exit device preview' : 'Device preview (iPhone / Android / iPad)',
          icon: 'layout',
          action: actions.toggleDevice,
        },
        {
          label: tools.inspectorOpen ? 'Hide inspector' : 'Page inspector (Console / Network / Element)',
          icon: 'bug',
          action: actions.toggleInspector,
        },
        {
          label: 'Capture screenshot (PNG)',
          icon: 'image',
          action: actions.screenshot,
        },
      );
    }
    if (actions.simulators) {
      items.push({
        label: tools.mirroredSim ? `Simulators (${tools.mirroredSim.name})` : 'iOS Simulators & Android Emulators…',
        icon: 'phone',
        action: actions.simulators,
      });
    }
    if (tab?.url && !tab.private) {
      items.push(
        {
          label: browser.summarizing ? 'Summarizing…' : 'Summarize this page',
          icon: 'sparkle',
          disabled: browser.summarizing,
          action: actions.summarize,
        },
        {
          label: tools.vaultSaving ? 'Saving to vault…' : 'Save to vault',
          icon: 'book',
          disabled: tools.vaultSaving,
          action: () => actions.vaultSave(anchor),
        },
      );
    }
    if (tab?.url || browserBookmarks.items.length > 0) {
      items.push({ separator: true }, { label: isBookmarked ? 'Bookmarks (page saved)…' : 'Bookmarks…', icon: 'star', action: () => openBookmarksMenu(anchor) });
    }
    if (actions.privateTab || actions.history) {
      items.push({ separator: true });
      if (actions.privateTab) items.push({ label: 'New private tab', icon: 'eyeOff', action: actions.privateTab });
      if (actions.history) items.push({ label: 'History…', icon: 'clock', action: actions.history });
      if (nativeBrowserAvailable) items.push({ label: 'Downloads…', icon: 'download', action: actions.downloads });
    }
    ctxMenu.showAt(anchor, items, { align: 'end' });
  }

  /** What the inline row shows on a wide bar: the menu repeats it only when compact. */
  function addCompactNav(items: MenuItem[]): void {
    if (actions.toggleAgent) items.push({ label: tools.showAgent ? 'Hide agent' : 'Show agent', icon: 'assistant', action: actions.toggleAgent });
    if ((live.activeRemote && browserLive.ready) || live.activeLive) {
      items.push(
        {
          label: 'Back',
          icon: 'chevronLeft',
          disabled: !canBack,
          action: () => actions.liveNav('back'),
        },
        {
          label: 'Forward',
          icon: 'chevronRight',
          disabled: !canForward,
          action: () => actions.liveNav('forward'),
        },
      );
      if (live.activeLive && page?.loading) {
        items.push({
          label: 'Stop loading',
          icon: 'stop',
          action: () => actions.liveNav('stop'),
        });
      }
    } else if (isReaderMode && actions.readerNav) {
      items.push(
        {
          label: 'Back',
          icon: 'chevronLeft',
          disabled: !tools.readerCanBack,
          action: () => actions.readerNav?.('back'),
        },
        {
          label: 'Forward',
          icon: 'chevronRight',
          disabled: !tools.readerCanForward,
          action: () => actions.readerNav?.('forward'),
        },
      );
    }
    if (items.length) items.push({ separator: true });
  }
</script>

<input type="file" hidden aria-label="Choose local file" bind:this={picker} onchange={() => {
  const file = picker.files?.[0];
  picker.value = '';
  if (file) actions.openFile(file);
}} />
<div class="urlbar" bind:this={barEl}>
  {#if (live.activeRemote && browserLive.ready) || live.activeLive}
    <button class="icon-btn desktop-tool" onclick={() => actions.liveNav('back')} disabled={!canBack} aria-label="Back" title="Back">
      <Icon name="chevronLeft" size={14} />
    </button>
    <button class="icon-btn desktop-tool" onclick={() => actions.liveNav('forward')} disabled={!canForward} aria-label="Forward" title="Forward">
      <Icon name="chevronRight" size={14} />
    </button>
    {#if page?.loading && !page.problem}
      <button class="icon-btn" onclick={() => actions.liveNav('stop')} aria-label="Stop loading" title="Stop loading">
        <Icon name="x" size={14} />
      </button>
    {:else if pinned.includes('reload')}
      <button class="icon-btn" onclick={() => actions.liveNav('reload')} disabled={live.remoteDown} aria-label="Reload page" title="Reload page (⌘R)">
        <Icon name="refresh" size={14} />
      </button>
    {/if}
  {:else if isReaderMode && actions.readerNav}
    <button class="icon-btn desktop-tool" onclick={() => actions.readerNav?.('back')} disabled={!tools.readerCanBack} aria-label="Back" title="Back">
      <Icon name="chevronLeft" size={14} />
    </button>
    <button class="icon-btn desktop-tool" onclick={() => actions.readerNav?.('forward')} disabled={!tools.readerCanForward} aria-label="Forward" title="Forward">
      <Icon name="chevronRight" size={14} />
    </button>
    {#if pinned.includes('reload')}
      <button class="icon-btn" onclick={() => actions.readerNav?.('reload')} disabled={!browser.activeTab?.url || browser.loadingPage} aria-label="Reload page" title="Reload page">
        <Icon name="refresh" size={14} />
      </button>
    {/if}
  {/if}
  <AddressBox bind:this={address} value={urlInput} {page} pending={at.pending} from={at.from} shown={at.address} isPrivate={isPrivate || live.privateDraft} oninput={actions.onUrlInput} onfocuschange={actions.onUrlFocus}
    go={actions.go} onlist={actions.onSuggesting} onsite={siteMenu} />
  {#if live.activeLive && page && page.zoom !== 1}
    <button type="button" class="btn small desktop-tool zoom num" title="Reset zoom to 100% (⌘0)" aria-label="Zoom {Math.round(page.zoom * 100)}%. Reset to 100%"
      onclick={() => live.activeLive && void pageState.driver?.zoom(live.activeLive.id, 1)}>{Math.round(page.zoom * 100)}%</button>
  {/if}
  {#if pageState.downloads.length}
    <button type="button" class="icon-btn downloads" class:has-count={running > 0} aria-label={running ? `Downloads, ${running} running` : 'Downloads'} title="Downloads" onclick={actions.downloads}>
      <Icon name="download" size={14} />{#if running}<span class="marks-count num">{running}</span>{/if}
    </button>
  {/if}
  {#if browser.activeTab && !browser.activeTab.local}
    <div class="segmented mode-picker" role="group" aria-label="Tab mode">
      <button
        class:active={browser.activeTab.mode === 'reader'}
        onclick={() => actions.toggleMode('reader')}
        aria-label="Reader mode"
        aria-pressed={browser.activeTab.mode === 'reader'}
        title="Reader mode — fetched and rendered as clean markdown"
      >
        <Icon name="file" size={13} /><span class="mode-label">Reader</span>
      </button>
      <button
        class:active={live.liveCapable && browser.activeTab.mode === 'live'}
        onclick={() => actions.toggleMode('live')}
        aria-label={live.liveCapable ? 'Live mode' : 'Open in a new browser tab'}
        aria-pressed={live.liveCapable && browser.activeTab.mode === 'live'}
        title={live.liveCapable
          ? 'Live mode — a real browser'
          : 'Open this page in a new browser tab. This Otto daemon has no live browser.'}
      >
        <Icon name="globe" size={13} /><span class="mode-label">Live</span>
      </button>
    </div>
  {/if}
  {#if live.activeRemote && browserLive.ready && actions.setGuard}
    <SpaGuardToggle tabId={live.activeRemote.id} session={live.remoteState?.session} disabled={live.remoteDown} onsetguard={actions.setGuard} />
  {/if}
  {#if actions.toggleAgent}
    <button class="icon-btn desktop-tool agent-toggle" onclick={actions.toggleAgent} aria-pressed={!!tools.showAgent}
      aria-label={tools.showAgent ? 'Hide agent' : 'Show agent'} title={tools.showAgent ? 'Hide agent (⌥⌘B)' : 'Show agent (⌥⌘B)'}><Icon name="assistant" size={14} /></button>
  {/if}
  {#if browser.activeTab}
    {#if hasNotes && pinned.includes('notes')}
      <button
        class="icon-btn desktop-tool marks-toggle"
        class:has-count={browser.annotations.length > 0}
        bind:this={marksBtnEl}
        onclick={actions.toggleMarksRail}
        aria-label={tools.showMarksRail ? 'Hide marks' : 'Show marks'}
        aria-pressed={!!tools.showMarksRail}
        title={tools.showMarksRail ? 'Hide marks' : `Show marks (${browser.annotations.length})`}
      >
        <Icon name="note" size={14} />
        {#if browser.annotations.length > 0}<span class="marks-count num">{browser.annotations.length}</span>{/if}
      </button>
    {/if}
  {/if}
  <button
    class="icon-btn compact-more"
    bind:this={moreEl}
    onclick={openCompactTools}
    aria-label="More browser tools"
    aria-haspopup="menu"
    title="More browser tools"
  >
    <Icon name="more" size={14} />
  </button>
  {#if canMark && pinned.includes('mark') && (customizable || !liveMark)}
    <button type="button" class="icon-btn desktop-tool reader-mark" bind:this={readerMarkButton} onclick={toggleMark}
      aria-label={markLabel} aria-pressed={marking} title={markLabel}>
      <Icon name="target" size={14} />
    </button>
  {/if}
</div>

<style>
  .urlbar {
    /* Its own query container: the page's Detail pane sheet (position: fixed)
       must not sit inside a container (containment makes it the sheet's box). */
    container-type: inline-size;
    display: flex;
    align-items: center;
    gap: 6px;
    min-block-size: var(--chrome-row-h);
    padding-inline: 12px;
    border-block-end: 1px solid var(--separator);
    background: var(--surface);
    min-width: 0;
  }
  .mode-picker { flex: none; }
  .mode-picker > button { display: inline-flex; align-items: center; gap: 4px; }
  .reader-mark[aria-pressed='true'], .marks-toggle[aria-pressed='true'], .agent-toggle[aria-pressed='true'] {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .zoom { flex: none; }
  .marks-toggle.has-count, .downloads.has-count {
    width: auto;
    padding-inline: 8px;
    gap: 4px;
  }
  .marks-count {
    font-size: var(--fs-xs);
  }
  @media (max-width: 640px), (max-height: 500px) {
    .urlbar {
      padding-inline: 8px;
      gap: 4px;
    }
    .desktop-tool {
      display: none;
    }
    .mode-label { display: none; }
  }
  @container (max-width: 560px) {
    .desktop-tool { display: none; }
  }
  @media (pointer: coarse), (max-width: 640px) {
    .mode-picker > button, .urlbar > :global(button.icon-btn) { min-inline-size: var(--hit-min); min-block-size: var(--hit-min); }
  }
</style>
