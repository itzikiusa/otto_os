<script lang="ts">
  import { loadErrorText } from '../../lib/loadError';
  import { announce, announceShown } from '../../lib/announce.svelte';
  // Vault v3 — the docs home. The page is Notes | Graph | Docs agent (header
  // tabs) with one find field; the list pane holds Files | Tags (and the find
  // results when they are kept as a list), the content its open documents, and
  // Note details is the page's Detail pane. Files on disk are the truth; the
  // daemon keeps a derived index.
  import { onMount, untrack } from 'svelte';
  import { focusOnMount } from '../../lib/focusOnMount';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { customizeViewItems } from '../../lib/components/CustomizeViewButton.svelte';
  import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';
  import { vaultView } from './vaultView';
  import { openDailyNote } from './dailyNote';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { keyContext } from '../../lib/keys';
  import { lsGet } from '../../lib/storage';
  import PageBody from '../../lib/components/PageBody.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import { pageNav } from '../../lib/components/side/pageNav.svelte';
  import { DetailOpen } from '../../lib/components/side/detailOpen.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { router } from '../../lib/router.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import FileTree from './FileTree.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { DocsAgentsLazy, FileViewerLazy, GraphLazy, NewNoteDialogLazy, RecoveryLazy, SearchPanelLazy, SwitcherLazy, TagsPanelLazy } from './lazyViews';
  import NoteBar from './NoteBar.svelte';
  import NoteView from './NoteView.svelte';
  import SearchIndexChip, { rebuildSearchIndex } from './SearchIndexChip.svelte';
  import { clearVaultAssetCache } from './noteDomHelpers';
  import { searchIndexChip, searchIndexNotice } from './searchIndex';
  import { vault } from './vault.svelte';
  import { handleVaultChord, openVaultSwitcherMenu } from './vaultTabMenu';
  import { consumeVaultDeepLink, parseVaultDeepLink } from './ottoRefs';
  import { registerVaultPort } from '../../lib/uiCommands/vaultPort';
  import PathField from '../../lib/components/PathField.svelte';
  import Modal from '../../lib/components/Modal.svelte';

  // -- Note details: the page's Detail pane ---------------------------------------
  // The reading view already shows who links here, the outline and the facts, so
  // the pane starts closed. Beside the note (inline) it follows the person's
  // last choice, kept under otto_vault_right_open. Where it would be a sheet over the
  // note (a phone, a narrow window) it opens only when asked, and that choice
  // isn't remembered — a sheet never covers a note by itself.
  let splitFilesOpen = $state(false);
  const splitting = $derived(vault.centerMode === 'note' && vault.viewMode === 'split');
  const details = new DetailOpen('otto_vault_right_open', false);
  const detailsShown = $derived(vault.centerMode === 'note' && !!vault.note && details.open);
  // The pane's two views: the note's details, or "Refine with Otto" (a live
  // agent on this note; the note's ⋯, its margin and the tree's Review + fix
  // open it). Another note starts on Details again.
  let detailView = $state<'details' | 'refine'>('details');
  const DETAIL_VIEWS = [
    { id: 'details', label: 'Details' },
    { id: 'refine', label: 'Refine with Otto' },
  ] as const;
  const RefineLazy = lazyComponent(() => import('./RefineDrawer.svelte'));
  const RightPanelLazy = lazyComponent(() => import('./RightPanel.svelte'));
  function toggleRefine(): void {
    if (detailsShown && detailView === 'refine') return setDetails(false);
    detailView = 'refine';
    setDetails(true);
  }
  $effect(() => {
    void vault.notePath;
    untrack(() => (detailView = 'details'));
  });
  // "Review + fix" queues a pending refine: open the Refine view on that
  // note; RefineDrawer consumes it (the person presses Send).
  $effect(() => {
    const pending = vault.pendingRefine;
    if (pending && vault.notePath === pending.path) untrack(() => {
      detailView = 'refine';
      setDetails(true);
    });
  });
  const setDetails = (show: boolean): void => details.set(show);
  // a11y-6-01: a backlinks refresh failure is announced at its edge while a note is open.
  const backlinksError = $derived(vault.note ? (vault.backlinksError ?? '') : '');
  $effect(() => { if (backlinksError) announce(`Couldn’t refresh the backlinks. ${backlinksError}`); });
  $effect(() => registerVaultPort(vault)); // otto.ui_vault_* drive the store while the page is up (lib/uiCommands/vaultPort.ts)

  let createOpen = $state(false);
  let cName = $state('');
  let cPath = $state('');
  let cOkf = $state(true);
  let creating = $state(false);
  let createError = $state('');

  async function submitCreate(): Promise<void> {
    if (!cName.trim() || creating) return;
    creating = true;
    createError = '';
    try {
      await vault.create(cName.trim(), cPath.trim() || undefined, cOkf);
      createOpen = false;
      cName = '';
      cPath = '';
    } catch (e) {
      // Surface the daemon's reason inline — a silently-failing dialog is the
      // worst kind of "did nothing".
      createError = loadErrorText(e);
    } finally {
      creating = false;
    }
  }

  // -- new-note dialog -------------------------------------------------------------
  let newNoteOpen = $state(false);
  let newNoteDir = $state('');

  function openNewNote(dir: string): void {
    newNoteDir = dir;
    newNoteOpen = true;
  }

  function vaultMenu(e: MouseEvent): void {
    openVaultSwitcherMenu(e, {
      vaults: vault.vaults,
      current: vault.current,
      onSelect: (id) => void vault.select(id),
      onAdd: () => (createOpen = true),
      onToggleOkf: () => void vault.toggleOkf(),
      onRescan: () => void vault.rescan(),
      onUnregister: (id) => void vault.unregister(id),
    });
  }

  function onKeydown(e: KeyboardEvent): void {
    if (!e.defaultPrevented) handleVaultChord(e, vault, () => openNewNote(''));
  }
  $effect(() => {
    const claim = (e: KeyboardEvent) => handleVaultChord(e, vault, () => openNewNote(''));
    keyContext.pageChords = claim;
    return () => { if (keyContext.pageChords === claim) keyContext.pageChords = null; };
  });

  const isPageActive = usePageActive();

  // ⌘K: the page's verbs (the same ones the toolbar and ⌘O / ⌘N offer).
  $effect(() => {
    if (!isPageActive()) return;
    const hasVault = !!vault.current;
    return registry.register('vault', hasVault
      ? [
          { id: 'vault.new-note', title: 'New note…', group: 'Vault', keywords: 'create markdown doc page', shortcut: '⌘N', run: () => openNewNote('') },
          { id: 'vault.open-note', title: 'Open note…', group: 'Vault', keywords: 'quick switcher jump find file search text', shortcut: '⌘O', run: () => (vault.switcherOpen = true) },
        ]
      : []);
  });

  const pinned = $derived(pagePrefs.pinnedActions(vaultView.pageId, vaultView.defaultActions));
  const tools = $derived([
    { id: 'new-note', label: 'New note', icon: 'plus', action: () => openNewNote('') },
    { id: 'daily-note', label: 'Daily note', icon: 'calendar', action: () => void openDailyNote() },
    ...(vault.centerMode === 'note' && vault.note ? [{
      id: 'right-panel', label: 'Note details', icon: 'info', hint: '⌥⌘B', checked: detailsShown,
      action: () => setDetails(!detailsShown),
    } as const] : []),
  ] as const);
  const pinnedSet = $derived(new Set(pinned));
  function moreItems(): MenuItem[] {
    if (!vault.current) return [];
    const verbs: MenuItem[] = [
      ...tools.filter(({ id }) => (onPhoneList && id !== 'new-note') || !pinnedSet.has(id)),
      ...(onPhoneList ? [{ label: FIND, icon: 'search', hint: '⌘O', action: () => (vault.switcherOpen = true) }] : []),
    ];
    return [
      ...verbs,
      ...(verbs.length ? [{ separator: true }] : []),
      { label: 'Customize view', icon: 'sliders', children: customizeViewItems(vaultView) },
      { label: 'Edit history', icon: 'clock', action: () => void vault.openHistory() },
      { label: 'Trash and restore', icon: 'trash', action: () => void vault.openTrash() },
      { label: 'Rebuild search index', icon: 'refresh', hint: searchIndex ? searchIndexChip(searchIndex) : undefined, title: searchIndex ? searchIndexNotice(searchIndex) : undefined, action: () => void rebuildSearchIndex() },
      ...(scanError ? [{ label: 'Rescan vault', icon: 'refresh', action: () => void vault.rescan() }] : []),
      ...(trackedRecovery.length ? [{ label: 'Note history is in git', icon: 'warning', action: explainTrackedRecovery }] : []),
      ...(vault.current.okf ? [{
        label: okfStatus, icon: 'info', disabled: vault.centerMode !== 'note',
        action: () => openDetailSection('okf'),
      }] : []),
    ];
  }

  // The list pane's views (its header): Files | Tags, and Search while there
  // are results kept as a list (⌘⇧F, a tag, "Search in folder", the find field).
  const MODES = [
    { id: 'files', label: 'Files' },
    { id: 'tags', label: 'Tags' },
    { id: 'search', label: 'Search' },
  ] as const;
  const listModes = $derived(MODES.filter((m) => m.id !== 'search' || vault.leftMode === 'search' || !!vault.searchQuery.trim()));
  const modeLabel = $derived(MODES.find((m) => m.id === vault.leftMode)?.label ?? 'Files');
  function setMode(id: 'files' | 'search' | 'tags'): void {
    vault.leftMode = id;
    if (id === 'tags') void vault.loadTags();
  }

  function returnToTab(): void {
    const active = vault.tabs[vault.activeTab];
    if (active && (active.kind === 'file' ? vault.filePath : vault.notePath) !== active.path) {
      void vault.activateTab(vault.activeTab);
      return;
    }
    vault.centerMode = active?.kind ?? 'empty';
    if (active) vault.openIntentSeq += 1;
    vault.persistView();
  }
  function toggleGraph(): void {
    if (vault.centerMode === 'graph') return returnToTab();
    vault.centerMode = 'graph';
    vault.openIntentSeq += 1;
    vault.persistView();
  }
  function toggleDocsAgents(): void {
    if (vault.centerMode === 'docs-agents') returnToTab();
    else vault.openDocsAgents('');
  }

  // The page's own views, in the header.
  const FIND = 'Find a note or search text';
  const PAGES = [
    { id: 'notes', label: 'Notes', title: 'The open notes and files' },
    { id: 'graph', label: 'Graph', title: 'How the notes link to each other' },
    { id: 'docs-agents', label: 'Docs agent', title: 'Have agents write documentation into this vault' },
  ] as const;
  type PageView = (typeof PAGES)[number]['id'];
  function showPage(id: PageView): void {
    if (id === vault.centerMode) vault.openIntentSeq += 1; // open behind a phone's list
    else if (id === 'graph') toggleGraph();
    else if (id === 'docs-agents') toggleDocsAgents();
    else returnToTab();
  }
  let noteView = $state<ReturnType<typeof NoteView> | null>(null);

  const INDEX_NAMES = ['index.md', 'readme.md', '_index.md'];
  const rootNotes = $derived(vault.roots.filter(({ entry }) => entry.kind === 'note'));
  const indexNote = $derived(
    INDEX_NAMES.map((name) => rootNotes.find(({ entry }) => entry.name.toLowerCase() === name)?.entry.path).find(Boolean),
  );
  // Phone push (ListDetail): whatever the content shows is the page; Back
  // returns to the list with the open note still marked. Only explicit open
  // intents (openIntentSeq) push again so background autosave never undoes Back.
  let phoneBack = $state(false);
  const phoneOpen = $derived(vault.centerMode !== 'empty' && !phoneBack);
  $effect(() => {
    const seq = vault.openIntentSeq;
    if (seq > 0) untrack(() => (phoneBack = false));
  });
  $effect(() => {
    const seq = vault.listRevealSeq;
    if (seq > 0) untrack(() => { phoneBack = true; pageNav.show?.onclick(); });
  });
  // The empty rule: a vault with nothing in it has no list pane; the
  // content's "This vault is empty" owns the page.
  const vaultEmpty = $derived(
    !!vault.current && vault.roots.length === 0 && !vault.treeLoading && !vault.treeError && (vault.status?.notes ?? vault.current.notes) === 0,
  );

  const onPhoneList = $derived(viewport.navDrawer && !phoneOpen && !vaultEmpty);
  // A phone's list page is the notes list, whatever is open behind it.
  const pageView = $derived<PageView>(!onPhoneList && (vault.centerMode === 'graph' || vault.centerMode === 'docs-agents') ? vault.centerMode : 'notes');
  // An open note has a phone's whole screen; Back leads to the list and its tabs.
  const pageTabs = $derived(!!vault.current && !(viewport.navDrawer && phoneOpen && !vaultEmpty));
  const listPrimary = $derived(onPhoneList && pinned.includes('new-note') ? { icon: 'plus' as const, label: 'New note (⌘N)', onclick: () => openNewNote('') } : undefined);

  let landingFor: number | undefined;
  let landing = $state.raw<{ id: number; workspace: string } | null>(null);
  const openingNote = $derived(landing !== null && landing.id === vault.current?.id && landing.workspace === vault.wsId);
  let landingError = $state('');
  let deepLinksPending = $state(0);

  async function openLandingNote(id: number, preferNote = false): Promise<void> {
    const workspace = vault.wsId;
    let version = vault.noteNavigationVersion;
    const request = { id, workspace };
    const canOpen = () => landing === request && vault.current?.id === id && vault.wsId === workspace
      && (preferNote ? vault.centerMode !== 'note' : vault.centerMode === 'empty' && !vault.tabs.length)
      && !deepLinksPending && vault.noteNavigationVersion === version;
    landing = request;
    landingError = '';
    const tryPath = async (path: string): Promise<void> => {
      if (!canOpen()) return;
      if (!preferNote) phoneBack = true;
      const opening = vault.open(path, { reveal: preferNote });
      version = vault.noteNavigationVersion;
      await opening;
    };
    try {
      const recent = vault.recentPaths[0];
      const fallback = indexNote !== recent ? indexNote : undefined;
      const firstRootNote = rootNotes.find(({ entry }) => entry.path !== recent)?.entry.path;
      if (recent) await tryPath(recent);
      if (!canOpen()) return;
      const path = fallback ?? firstRootNote ?? (await vault.switcherQuery('')).find((hit) => hit.path !== recent)?.path;
      if (path) await tryPath(path);
    } catch (e) {
      if (canOpen()) landingError = loadErrorText(e);
    } finally {
      if (landing === request) landing = null;
    }
  }

  $effect(() => {
    const id = vault.current?.id;
    const deepLink = parseVaultDeepLink(router.parts);
    if (id === undefined || vault.loading || vault.treeLoading || vault.treeError || deepLinksPending
      || (deepLink && vault.vaults.some((v) => v.id === deepLink.vaultId))) return;
    if (landingFor === id) return;
    const arrival = untrack(() => pagePrefs.defaultView(vaultView.pageId, ''));
    if (arrival === 'graph' || arrival === 'search' || arrival === 'note') {
      landingFor = id;
      untrack(() => {
        if (arrival === 'graph') {
          if (vault.centerMode !== 'graph') toggleGraph();
        } else if (arrival === 'search') {
          setMode('search');
          vault.listRevealSeq += 1;
          vault.searchFocusSeq += 1;
        } else {
          setMode('files');
          const active = vault.tabs[vault.activeTab];
          const noteIndex = active?.kind === 'note' ? vault.activeTab : vault.tabs.findIndex((tab) => tab.kind === 'note');
          if (vault.centerMode !== 'note' && noteIndex >= 0) void vault.activateTab(noteIndex);
          else if (vault.centerMode !== 'note') void openLandingNote(id, true);
        }
      });
      return;
    }
    landingError = '';
    if (!rootNotes.length && !vault.recentPaths.length && !(vault.status?.notes ?? vault.current?.notes)) return;
    landingFor = id;
    if (vault.centerMode === 'empty' && !vault.tabs.length && !vault.noteOpenError) untrack(() => void openLandingNote(id));
  });

  const scanning = $derived(vault.status?.scan_state === 'scanning');
  const scanError = $derived(vault.status?.scan_state.startsWith('error') ?? false);
  const trackedRecovery = $derived(vault.status?.tracked_recovery ?? []);
  const searchIndex = $derived(vault.status?.search_index ?? null);
  const runCount = $derived(vault.activeDocsRuns.length);
  const okfStatus = $derived(vault.okfReport
    ? vault.okfReport.conformant ? 'OKF valid' : `OKF issues (${vault.okfReport.errors.length})`
    : 'OKF enabled');
  function explainTrackedRecovery(): void {
    const cmd = `git rm --cached -r ${trackedRecovery.join(' ')}`;
    toasts.info(
      'Note history is tracked by git',
      `Otto now ignores ${trackedRecovery.join(' and ')}, but files committed earlier are still in the repository. ` +
        `In the vault folder run:\n${cmd}\nthen commit. Earlier commits keep their copies until the history is rewritten.`,
    );
  }

  // Pause vault polling while the kept-alive page is off-screen (IU-3).
  $effect(() => {
    if (!isPageActive()) { vault.stopPolling(); return; }
    vault.startPolling();
    return () => vault.stopPolling();
  });

  onMount(() => () => {
    landing = null;
    vault.stopPolling();
    clearVaultAssetCache();
  });

  function openDetailSection(section: 'backlinks' | 'okf' | 'outgoing'): void {
    detailView = 'details';
    setDetails(true);
    vault.openDetailSection(section);
  }

  // Leaving the Vault lands a pending autosave first (never asks: the vault
  // auto-saves and keeps a local draft). Moves inside the Vault are the
  // store's own business (it saves before switching notes).
  $effect(() => router.guard((to) => (to === 'vault' || to.startsWith('vault/') ? true : vault.flushBeforeLeave())));

  // Reload when the workspace changes.
  let lastWs = $state('');
  $effect(() => {
    const id = ws.current?.id ?? '';
    if (id && id !== lastWs) { lastWs = id; void vault.load(); }
  });
  // A vault added, renamed or removed on another client: re-read the list
  // (`load(true)` keeps the open view; a removed open vault moves to another
  // and says so — the note's local draft is the store's to keep).
  let goneVault = $state('');
  useResourceSync({
    kinds: ['vault'],
    workspaceId: () => ws.current?.id,
    refetch: () => (lastWs ? vault.load(true) : undefined),
    openId: () => (vault.current ? String(vault.current.id) : null),
    onOpenDeleted: () => { goneVault = vault.current?.name ?? ''; },
  });
  // A docs or refine run started, stopped or cleared elsewhere (another window,
  // MCP): the header chip and the runs list. The store polls an active run itself.
  useResourceSync({
    kinds: ['vault_docs_run'],
    workspaceId: () => ws.current?.id,
    refetch: () => vault.refreshDocsRuns(),
  });
  $effect(() => {
    const parts = router.parts;
    if (vault.vaults.length && parseVaultDeepLink(parts)) untrack(() => {
      deepLinksPending += 1;
      void consumeVaultDeepLink(parts, vault, router).finally(() => { deepLinksPending -= 1; });
    });
  });
</script>

<svelte:window onkeydown={(e) => { if (isPageActive()) onKeydown(e); }} />

<div class="vault-page">
  <!-- Unified header: vault switcher as the title, status chips as badges, the
       page's views, then the find field and New note (they collapse into ⋯ when
       the pane is narrow). -->
  <PageHeader title={vault.current?.name ?? 'Vault'} class="vault-header" more={vault.current ? moreItems : undefined} tabs={pageTabs ? pageViews : undefined}>
    {#snippet titleContent()}
      <button
        type="button"
        class="vault-pick"
        onclick={(e) => vaultMenu(e)}
        title={vault.current ? `${vault.current.name} — switch vault` : 'Switch vault'}
        aria-haspopup="menu"
      >
        <span class="vp-name">{vault.current?.name ?? 'No vault'}</span>
        <span class="tri"><Icon name="chevronDown" size={12} /></span>
      </button>
    {/snippet}
    {#snippet badge()}
      {#if scanning || scanError}
        <Badge tone={scanError ? 'bad' : 'info'} label={scanError ? 'Indexing failed' : 'Indexing vault…'} title={vault.status?.scan_state} />
      {/if}
      <SearchIndexChip visible={!scanning && !scanError} />
      {#if runCount > 0}
        <Badge tone="accent" live label={runCount === 1 ? '1 agent run active' : `${runCount} agent runs active`}
          title={vault.activeDocsRuns.map((r) => r.kind === 'refine' ? `refine: ${r.note_path}` : r.prompt).join('\n')} />
      {/if}
    {/snippet}
    {#snippet actions()}
      {#if vault.current}
        <button type="button" class="find-field" title="{FIND} (⌘O / ⌘P)" aria-label={FIND} data-icon="search" onclick={() => (vault.switcherOpen = true)}>
          <Icon name="search" size={13} /><span class="find-label">{FIND}</span><span class="find-key" aria-hidden="true">⌘O</span>
        </button>
        {#each tools.filter(({ id }) => pinnedSet.has(id)) as tool (tool.id)}
          {#if tool.id === 'new-note'}
            <button type="button" class="btn small" title="New note (⌘N)" aria-label="New note (⌘N)" data-label="New note" data-icon="plus" onclick={tool.action}><Icon name="plus" size={12} /> Note</button>
          {:else}
            <button type="button" class="icon-btn vh-tool" aria-pressed={'checked' in tool ? tool.checked : undefined}
              data-testid={tool.id === 'right-panel' ? 'vault-details-toggle' : undefined}
              title={tool.label} aria-label={tool.label} data-icon={tool.icon} onclick={tool.action}><Icon name={tool.icon} size={14} /></button>
          {/if}
        {/each}
      {/if}
    {/snippet}
  </PageHeader>

  {#if goneVault}
    <Notice title={`“${goneVault}” was removed`} testid="vault-removed" ondismiss={() => (goneVault = '')} dismissLabel="Dismiss the removed-vault notice">It was removed from Otto on another device. Its files on disk are unchanged.</Notice>
  {/if}
  {#if !vault.current && vault.loadError}
    <LoadState what="vaults" variant="page" loading={vault.loading} error={vault.loadError} empty onretry={() => void vault.load()} />
  {:else if !vault.current && vault.loading}
    <LoadState what="vaults" variant="page" loading empty />
  {:else if !vault.current && !vault.loading}
    <PageBody fill padded={false}><EmptyState
      variant="page"
      icon="note"
      title="The docs home"
      body="A vault is a folder of markdown files on disk — point Otto at an existing Obsidian vault or create a fresh one. Files stay yours; Otto indexes links, tags and full text, and agents read/write it over MCP in OKF."
      actionLabel="Add a vault"
      actionIcon="plus"
      onaction={() => (createOpen = true)}
    /></PageBody>
  {:else if vault.current}
    <PageBody fill padded={false}>
    {#if vault.noteOpenError}
      {@const failed = vault.noteOpenError}
      <Notice tone="danger" title={`Couldn’t open ${failed.path}`} announce={`Couldn’t open ${failed.path}. ${failed.message}`}
        testid="note-open-error" ondismiss={() => (vault.noteOpenError = null)}
        action={{ label: 'Retry', onclick: () => void vault.open(failed.path, failed.opts) }}>{failed.message}</Notice>
    {/if}
    <ListDetail
      module="vault"
      name={modeLabel}
      open={phoneOpen}
      drawerBelow={splitting ? 1050 : 0}
      bind:drawerOpen={splitFilesOpen}
      onback={() => (phoneBack = true)}
      empty={vaultEmpty}
      legacy={{ w: 'otto_vault_left_w', hidden: () => { const o = lsGet('otto_vault_left_open'); return o === null ? null : o === '0'; } }}
      testid="vault-panes"
    >
      {#snippet list()}
        {#if vault.leftMode === 'files'}
          <FileTree onNewNote={openNewNote} onpick={() => { phoneBack = false; splitFilesOpen = false; }} {views} primary={listPrimary} />
        {:else if vault.leftMode === 'search'}
          <LazyMount lazy={SearchPanelLazy} what="search" variant="panel" props={{ views, primary: listPrimary, onpick: () => (phoneBack = false) }} />
        {:else}
          <LazyMount lazy={TagsPanelLazy} what="tags" variant="panel" props={{ views, primary: listPrimary }} />
        {/if}
      {/snippet}
      <main class="center">
        {#if vault.tabs.length > 0 || (vault.centerMode === 'note' && vault.note)}
          <NoteBar onmode={(mode) => noteView?.switchMode(mode)} {detailsShown} refineShown={detailsShown && detailView === 'refine'}
            ondetails={() => setDetails(!detailsShown)} onbacklinks={() => openDetailSection('backlinks')} onrefine={toggleRefine} />
        {/if}
        {#if vault.centerMode === 'graph'}
          <LazyMount lazy={GraphLazy} what="the graph" variant="panel" props={{ onNewNote: () => openNewNote('') }} />
        {:else if vault.centerMode === 'trash' || vault.centerMode === 'history'}
          {#key vault.centerMode}<LazyMount lazy={RecoveryLazy} what="recovery" variant="panel" props={{ mode: vault.centerMode }} />{/key}
        {:else if vault.centerMode === 'docs-agents'}
          <LazyMount lazy={DocsAgentsLazy} what="the docs agent" variant="panel" />
        {:else if vault.centerMode === 'file' && vault.filePath}
          <LazyMount lazy={FileViewerLazy} what="the file" variant="panel" />
        {:else if vault.centerMode === 'note' && vault.note}
          <NoteView bind:this={noteView} refineShown={detailsShown && detailView === 'refine'} ontogglerefine={toggleRefine} onalllinks={() => openDetailSection('outgoing')} />
        {:else if vault.treeLoading || openingNote || landingError || vault.treeError}
          <LoadState what="the first note" variant="page" loading={vault.treeLoading || openingNote} error={landingError || vault.treeError} empty
            onretry={() => vault.treeError ? void vault.loadRoot() : vault.current && void openLandingNote(vault.current.id)} />
        {:else if (vault.status?.notes ?? vault.current.notes) === 0 && !rootNotes.length}
          <div class="center-empty">
            <EmptyState icon="note" title="This vault is empty" body="Start a markdown note or run the Docs agent to populate this vault."
              actionLabel="New note" actionIcon="plus" onaction={() => openNewNote('')} />
          </div>
        {:else}
          <div class="center-empty find-note">
            <button type="button" class="btn" onclick={() => (vault.switcherOpen = true)}><Icon name="search" size={14} /> Open a note…</button>
          </div>
        {/if}
      </main>
      {#snippet detail()}
        {#if vault.centerMode === 'note' && vault.note}
          <DetailPane
            module="vault"
            pane="details"
            title={detailView === 'refine' ? 'Refine with Otto' : 'Note details'}
            open={vault.centerMode === 'note' && !!vault.note}
            control={details}
            minContent={splitting ? 760 : undefined}
            testid="vault-details"
          >
            {#snippet views()}
              <Tabs size="s" label="Note details views" idBase="vault-detail" tabs={DETAIL_VIEWS} value={detailView} onchange={(id) => (detailView = id)} />
            {/snippet}
            <div class="detail-view" role="tabpanel" id="vault-detail-panel-{detailView}" aria-labelledby="vault-detail-tab-{detailView}">
              {#if detailView === 'refine' && vault.notePath}
                <!-- Keyed by note: the same note reloaded after the agent's
                     edit keeps the terminal; another note gets its own session. -->
                {#key `${vault.wsId}:${vault.current?.id}:${vault.notePath}`}
                  <LazyMount lazy={RefineLazy} what="refine" variant="panel" props={{ path: vault.notePath }} />
                {/key}
              {:else}
                <LazyMount lazy={RightPanelLazy} what="note details" variant="panel" />
              {/if}
            </div>
          </DetailPane>
        {/if}
      {/snippet}
    </ListDetail>

    </PageBody>
  {/if}
</div>

{#snippet pageViews()}
  <Tabs size="s" label="Vault pages" tabs={PAGES} value={pageView} onchange={showPage} testid="vault-pages" />
{/snippet}

{#snippet views()}
  <Tabs size="s" label="Vault views" idBase="vault-left" tabs={listModes} value={vault.leftMode} onchange={setMode} testid="vault-left-modes" />
{/snippet}

{#if createOpen}
  <Modal title="Add a vault" onclose={() => (createOpen = false)}>
    <form class="av-body" onsubmit={(e) => { e.preventDefault(); void submitCreate(); }}>
      <div class="field">
        <label for="av-name">Name</label>
        <input dir="auto" id="av-name" class="input" bind:value={cName} placeholder="Team Docs" use:focusOnMount />
      </div>
      <div class="field">
        <label for="av-path">Folder</label>
        <PathField bind:value={cPath} start={cPath || '~'}>
          <input dir="ltr" id="av-path" class="input" bind:value={cPath} placeholder="~/Documents/Obsidian/MyVault" spellcheck="false" />
        </PathField>
        <span class="hint">An existing folder (an Obsidian vault works as is) or a new path to create. Leave it blank to create one under ~/.otto/vault.</span>
      </div>
      <label class="checkbox-row">
        <input type="checkbox" bind:checked={cOkf} />
        OKF vault (Open Knowledge Format validation and templates)
      </label>
      {#if createError}
        <div class="field-error" use:announceShown={{ text: `Couldn’t add the vault. ${createError}`, assertive: true }}>Couldn’t add the vault. {createError}</div>
      {/if}
    </form>
    {#snippet footer()}
      <button class="btn" onclick={() => (createOpen = false)}>Cancel</button>
      <button class="btn primary" disabled={!cName.trim() || creating} onclick={() => void submitCreate()}>
        {creating ? 'Adding…' : 'Add vault'}
      </button>
    {/snippet}
  </Modal>
{/if}

{#if newNoteOpen}
  {#if NewNoteDialogLazy.component}<NewNoteDialogLazy.component bind:open={newNoteOpen} bind:dir={newNoteDir} />
  {:else}<Modal title="New note" onclose={() => (newNoteOpen = false)}><LoadState what="new note dialog" variant="compact" loading={!NewNoteDialogLazy.error} error={NewNoteDialogLazy.error} empty onretry={() => NewNoteDialogLazy.retry()} /></Modal>{/if}
{/if}
{#if vault.switcherOpen}
  {#if SwitcherLazy.component}<SwitcherLazy.component />
  {:else}<Modal title={FIND} onclose={() => (vault.switcherOpen = false)}><LoadState what="the find field" variant="compact" loading={!SwitcherLazy.error} error={SwitcherLazy.error} empty onretry={() => SwitcherLazy.retry()} /></Modal>{/if}
{/if}

<style>
  .vault-page {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    font-variant-numeric: tabular-nums;
  }
  .vault-pick {
    display: inline-flex; align-items: center; gap: 6px; min-inline-size: 0; max-inline-size: 260px;
    padding: 0; border: none; background: none; color: var(--text); font: inherit; cursor: pointer;
  }
  .vp-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tri {
    display: inline-flex;
    flex-shrink: 0;
    color: var(--text-dim);
  }
  .vh-tool[aria-pressed="true"] { background: var(--sel-fill); box-shadow: var(--sel-edge); color: var(--text); }
  /* Looks like the field it opens. */
  .find-field {
    display: inline-flex; align-items: center; gap: 6px; inline-size: 250px; block-size: var(--chrome-control-h); padding-inline: 8px;
    border: 0; border-radius: var(--radius-m); background: var(--field-fill); color: var(--text-dim); font: inherit; font-size: var(--fs-s); text-align: start; cursor: text;
  }
  .find-field:hover { background: var(--hover); }
  .find-label { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .find-key { flex: none; font-size: var(--fs-xs); }
  .center {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .center > :global(*) {
    flex: 1;
    min-height: 0;
  }
  /* The note row is chrome, not content — never let it stretch. */
  .center > :global(.note-bar) { flex: 0 0 auto; }
  .detail-view { flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .center-empty { overflow-y: auto; }
  .find-note { display: grid; place-items: center; }
  .av-body { display: flex; flex-direction: column; }
  .av-body .checkbox-row { margin-block-end: 4px; }
  .field-error { margin-block-start: 8px; color: var(--danger); font-size: var(--fs-s); overflow-wrap: anywhere; }
  @media (pointer: coarse), (max-width: 640px) {
    .vault-pick, .find-field { min-block-size: var(--hit-min); }
  }
</style>
