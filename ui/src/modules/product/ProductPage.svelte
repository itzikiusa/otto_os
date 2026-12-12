<script lang="ts">
  import { rowMenu } from '../../lib/rowMenu';
  // Product Story Analysis page — left sidebar (Stories | Learnings toggle +
  // story list + import) and a per-story workspace: ONE header band buckets the
  // 13 sub-views into 4 workflow GROUPS (Story · Discover · Deliver · Log) —
  // group tabs inline-start, the active group's sub-views as pills inline-end —
  // with the selected sub-view's content below.
  import Icon from '../../lib/components/Icon.svelte';
  import { toastError } from '../../lib/toastError';
  import { tabKeys } from '../../lib/tabKeys';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import { storyStage } from '../../lib/status';
  import { tick, untrack } from 'svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { recallSelection, rememberSelection } from '../../lib/lastSelection';
  import { router } from '../../lib/router.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { product, buildTree, type TreeNode } from '../../lib/stores/product.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { canonicalProductTab } from './chatActions';
  import { nextStoryAfterDelete } from './storySelection';
  import { productRouteFor, shouldResetProductTab, syncProductWorkspace } from './productPageState';
  import {
    TABS_HIDDEN_FOR_DOC as tabsHiddenForDoc,
    buildMoveToEpicMenuItems,
    buildStoryMenuItems,
    buildStoryTagsMap,
    collectAllTags,
    computeRecentStories,
    computeStageCounts,
    filterStories,
    flattenTreeOrder,
    sourceIcon,
    visibleGroupsFor,
    type ProductGroup as Group,
  } from './productPageHelpers';
  import ProductModeTabs, { type ProductMode } from '../../lib/components/ProductModeTabs.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import type { ProductStory, TreeKind } from './types';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';

  // Split-out tabs and the import dialog: one promise each, with a designed
  // loading / failed-chunk state (LazyMount) instead of a bare `{#await}`.
  const LearningsLazy = lazyComponent(() => import('./LearningsView.svelte'));
  const EmptyStateLazy = lazyComponent(() => import('../../lib/components/EmptyState.svelte'));
  const HistoryLazy = lazyComponent(() => import('./HistoryTab.svelte'));
  const InjectLazy = lazyComponent(() => import('./InjectTab.svelte'));
  const ImportLazy = lazyComponent(() => import('./ImportDialog.svelte'));
  const OverviewTabLazy = lazyComponent(() => import('./OverviewTab.svelte'));
  const AnalysisTabLazy = lazyComponent(() => import('./AnalysisTab.svelte'));
  const QuestionsTabLazy = lazyComponent(() => import('./QuestionsTab.svelte'));
  const NotesTabLazy = lazyComponent(() => import('./NotesTab.svelte'));
  const RewriteTabLazy = lazyComponent(() => import('./RewriteTab.svelte'));
  const TestCasesTabLazy = lazyComponent(() => import('./TestCasesTab.svelte'));
  const PlanTabLazy = lazyComponent(() => import('./PlanTab.svelte'));
  const MockupsTabLazy = lazyComponent(() => import('./MockupsTab.svelte'));
  const ChatTabLazy = lazyComponent(() => import('./ChatTab.svelte'));

  let importOpen = $state(false);
  let draftCreating = $state(false);
  /** A failed story-list load (the store's `error`) — shown inline with Retry,
   *  never as "No stories yet". */
  const storiesError = $derived(product.error);
  /** A failed open of the selected story (the store's `detailError`) — inline
   *  in the content pane with Retry. */
  const detailError = $derived(product.detailError);

  async function loadStories(): Promise<void> {
    try {
      await product.loadStories();
    } catch {
      /* in product.error — rendered inline */
    }
  }
  /** Open a story; a failed detail load is shown inline (Retry), not swallowed. */
  async function openStory(id: string): Promise<void> {
    try {
      await product.select(id);
    } catch {
      /* in product.detailError — rendered inline */
    }
  }

  // ── Epic tree state (design §3.2) ─────────────────────────────────────────
  // Collapsed epics / folders (keys: epic id, `${epicId}/${folder}`). The tree
  // itself is derived from the (tag-filtered) flat list via the store's buildTree.
  let collapsedEpics = $state<Record<string, boolean>>({});
  let collapsedFolders = $state<Record<string, boolean>>({});

  async function createEpic(): Promise<void> {
    if (!(await product.mayLeaveDraft())) return;
    draftCreating = true;
    try {
      await product.createEpic();
      product.tab = 'overview';
      mobileSection = 'content';
    } catch (e) {
      toastError('Couldn’t create the epic', e);
    } finally {
      draftCreating = false;
    }
  }

  /** Toolbar **New ▾** → Draft · Epic. */
  function newMenu(e: MouseEvent | Element | null): void {
    const items = [
      { label: 'Draft', icon: 'file' as const, action: () => void createDraft() },
      { label: 'Epic', icon: 'folder' as const, action: () => void createEpic() },
    ];
    if (e instanceof MouseEvent) ctxMenu.show(e, items);
    else ctxMenu.showAt(e, items);
  }

  /** Inside an epic: **Add child ▾** → Story · Doc (a folder is asked for). */
  function addChildMenu(e: MouseEvent, epic: ProductStory): void {
    ctxMenu.show(e, [
      { label: 'Story (full tab strip)', icon: 'file', action: () => void addChild(epic, 'story') },
      { label: 'Doc (lightweight note / spec section)', icon: 'note', action: () => void addChild(epic, 'doc') },
    ]);
  }
  async function addChild(epic: ProductStory, kind: TreeKind): Promise<void> {
    if (!(await product.mayLeaveDraft())) return;
    const title = await confirmer.promptText(`Title of the new ${kind} under “${epic.title}”:`, {
      title: kind === 'doc' ? 'Add doc' : 'Add story', confirmLabel: 'Create', placeholder: 'e.g. Tier ladder screens',
    });
    if (!title) return;
    const existing = [...new Set(product.childrenOf(epic.id).map((c) => c.folder).filter(Boolean))];
    const folder = await confirmer.promptText(
      existing.length ? `Folder (existing: ${existing.join(', ')}) — leave empty for none:` : 'Folder (e.g. Design, PO) — leave empty for none:',
      { title: 'Folder', confirmLabel: 'Create', placeholder: 'Design', allowEmpty: true },
    );
    if (folder === null) return;
    try {
      await product.createChild(epic.id, { title, tree_kind: kind, folder });
      collapsedEpics = { ...collapsedEpics, [epic.id]: false };
      product.tab = 'overview';
      mobileSection = 'content';
    } catch (e) {
      toastError('Couldn’t add the child', e);
    }
  }

  /** Right-click / ⋯ on a story row: Move to epic… · Set folder… · Mark as epic ·
   *  Detach from epic · Delete. */
  function storyMenu(e: MouseEvent | KeyboardEvent, s: ProductStory, node?: TreeNode): void {
    // Nested menus: ContextMenu runs `action()` THEN closes, so defer sub-menus.
    ctxMenu.show(e, buildStoryMenuItems({
      story: s, node,
      onAddChild: () => setTimeout(() => addChildMenu(e as MouseEvent, s), 0),
      onMoveToEpic: () => setTimeout(() => moveToEpicMenu(e, s), 0),
      onSetFolder: () => void setFolder(s),
      onDetach: () => void detach(s),
      onMark: (kind) => void mark(s, kind),
      onDelete: () => void deleteStory(s),
    }));
  }
  /** Picker: every top-level row can become the parent (epics first). */
  function moveToEpicMenu(e: MouseEvent | KeyboardEvent, s: ProductStory): void {
    ctxMenu.show(e, buildMoveToEpicMenuItems(product.tree, s, (epic) => void moveTo(s, epic)), {
      filter: true, filterPlaceholder: 'Find an epic…', maxVisible: 12,
    });
  }
  async function moveTo(s: ProductStory, epic: ProductStory): Promise<void> {
    try {
      await product.moveStory(s.id, epic.id, s.folder || '');
      collapsedEpics = { ...collapsedEpics, [epic.id]: false };
    } catch (e) {
      toastError('Couldn’t move the story', e);
    }
  }
  async function setFolder(s: ProductStory): Promise<void> {
    const existing = s.parent_id ? [...new Set(product.childrenOf(s.parent_id).map((c) => c.folder).filter(Boolean))] : [];
    const folder = await confirmer.promptText(
      existing.length ? `Folder (existing: ${existing.join(', ')}). Empty = unfiled:` : 'Folder name (e.g. Design, PO). Empty = unfiled:',
      { title: 'Set folder', confirmLabel: 'Save', initial: s.folder, placeholder: 'Design', allowEmpty: true },
    );
    if (folder === null || folder === s.folder) return;
    try {
      await product.patchStory(s.id, { folder });
    } catch (e) {
      toastError('Couldn’t set the folder', e);
    }
  }
  async function detach(s: ProductStory): Promise<void> {
    try {
      await product.moveStory(s.id, null, '');
    } catch (e) {
      toastError('Couldn’t detach', e);
    }
  }
  async function mark(s: ProductStory, kind: TreeKind): Promise<void> {
    try {
      await product.setTreeKind(s.id, kind);
    } catch (e) {
      toastError('Couldn’t change the tree role', e);
    }
  }
  function toggleEpic(id: string): void {
    collapsedEpics = { ...collapsedEpics, [id]: !collapsedEpics[id] };
  }
  function toggleFolder(epicId: string, folder: string): void {
    const k = `${epicId}/${folder}`;
    collapsedFolders = { ...collapsedFolders, [k]: !collapsedFolders[k] };
  }
  const canProduct = $derived(auth.can('product', 'view'));
  const canDesign = $derived(auth.can('design', 'view'));

  async function handleModeSelect(mode: ProductMode): Promise<void> {
    if (mode === 'design' || mode === 'voice' || mode === 'create') {
      if (!(await product.mayLeaveDraft())) return;
      router.go(mode === 'voice' ? 'design/tts' : mode === 'create' ? 'design/create' : 'design');
      return;
    }
    await product.changeView(mode);
    if (product.view !== mode) return;
    const want = productRouteFor(mode, product.selectedId);
    if (router.parts.join('/') !== want) router.replace(want);
  }

  // ── Mobile (≤640px) push navigation ───────────────────────────────────────
  // One panel gets the available height. Keep both mounted so Back preserves
  // the draft; selection opens content and the header returns to the list.
  let mobileSection = $state<'list' | 'content'>(product.selectedId ? 'content' : 'list');

  async function createDraft(): Promise<void> {
    if (!(await product.mayLeaveDraft())) return;
    draftCreating = true;
    try {
      await product.createDraft();
      product.tab = 'overview';
      // On mobile, reveal the new draft's content panel right away.
      mobileSection = 'content';
    } catch (e) {
      toastError('Couldn’t create the draft', e);
    } finally {
      draftCreating = false;
    }
  }

  // Learnings is one full-width view (its own filter control): ListDetail's
  // empty rule gives it the page, so the Stories list keeps its phone state.

  // Story search + tag filter state
  let storyQuery = $state('');
  let activeTagFilter = $state<string | null>(null);

  const storyTagsMap = $derived(buildStoryTagsMap(product.stories));
  const allTags = $derived(collectAllTags(storyTagsMap));
  const filteredStories = $derived(filterStories(product.stories, storyTagsMap, storyQuery, activeTagFilter));
  const tree = $derived(buildTree(filteredStories));

  /** Stories view with nothing at all to list: the empty list pane is hidden
   *  (≥641px) and the page EmptyState owns the ONE import CTA. */
  const noStories = $derived(product.view === 'stories' && !product.loadingStories && !storiesError && product.stories.length === 0);

  // Design-only RBAC: #/product redirects straight to #/design so the shared
  // sidebar entry lands on the view the user is allowed to see.
  $effect(() => {
    if (!canProduct && canDesign && router.module === 'product') {
      untrack(() => router.replace('design'));
    }
  });

  // Reload stories on workspace change; only teardown when switching workspaces.
  $effect(() => {
    const wid = ws.currentId;
    if (wid && canProduct) {
      untrack(() => {
        if (syncProductWorkspace(wid)) product.teardown();
        void loadStories();
      });
    }
  });

  // List/detail never opens onto an empty "pick one" pane: once a workspace's
  // stories are in, restore the last story opened here (or the first in the
  // tree). Once per workspace, so closing a story is respected. Not on phone —
  // there the accordion's list panel is the landing view.
  let autoPickedFor: string | null = null;
  $effect(() => {
    const w = ws.currentId;
    if (!canProduct || !w || autoPickedFor === w || product.loadingStories || product.view !== 'stories') return;
    if (product.stories.length === 0) return;
    untrack(() => {
      autoPickedFor = w;
      if (product.selectedId || viewport.navDrawer) return;
      // A routed story (`#/product/<id>`) opens from the route instead.
      if (router.parts[0] === 'product' && router.parts[1]) return;
      const last = recallSelection('product');
      const pick = product.stories.find((x) => x.id === last) ?? tree[0]?.story ?? product.stories[0];
      if (pick) void openStory(pick.id);
    });
  });
  // ── URL-addressable selection: `#/product/<story id>` ─────────────────────
  // The route drives the selection (a deep link / reload / back lands on that
  // story) and the selection writes the route back with `router.replace`, so
  // the URL always names the open story. Opening still goes through
  // `openStory` (the store's draft guard decides); `routePending` holds the
  // write-back while a routed open is in flight so it can't clobber the link.
  let routePending = $state<string | null>(
    untrack(() => (router.parts[0] === 'product' && router.parts[1] && router.parts[1] !== 'design' ? router.parts[1] : null)),
  );
  function switchRouteView(next: 'stories' | 'learnings'): void {
    if (product.view === next) { routePending = null; return; }
    routePending = next;
    void product.changeView(next).finally(() => { if (routePending === next) routePending = null; });
  }
  $effect(() => {
    const [mod, storyId] = router.parts;
    if (mod === 'product' && storyId === 'design') { untrack(() => { routePending = null; router.replace('design'); }); return; }
    if (mod === 'product' && storyId === 'learnings') { untrack(() => switchRouteView('learnings')); return; }
    const workspaceId = ws.currentId;
    if (!canProduct || !workspaceId || mod !== 'product') return;
    if (!storyId) { untrack(() => switchRouteView('stories')); return; }
    untrack(() => {
      if (storyId === product.selectedId && product.view === 'stories') { routePending = null; return; }
      const prevSelectedId = product.selectedId;
      routePending = storyId;
      void (async () => {
        try {
          if (product.view !== 'stories') await product.changeView('stories');
          if (product.view !== 'stories') return;
          await openStory(storyId);
          if (product.selectedId !== storyId) return;
          rememberSelection('product', storyId);
          if (shouldResetProductTab(prevSelectedId, storyId)) product.tab = 'overview';
          mobileSection = 'content';
        } finally { if (routePending === storyId) routePending = null; }
      })();
    });
  });
  $effect(() => {
    const want = productRouteFor(product.view, product.selectedId);
    if (!canProduct || !ws.currentId || routePending || router.module !== 'product' || router.parts[1] === 'design') return;
    untrack(() => { if (router.parts.join('/') !== want) router.replace(want); });
  });

  // ⌘K: the page's verbs.
  $effect(() => {
    if (!canProduct) return registry.register('product', []);
    return registry.register('product', [
      { id: 'product.new-draft', title: 'New draft story', group: 'Product', keywords: 'create story blank', run: () => void createDraft() },
      { id: 'product.new-epic', title: 'New epic', group: 'Product', keywords: 'create group folder stories', run: () => void createEpic() },
      { id: 'product.import', title: 'Import story…', group: 'Product', keywords: 'jira confluence issue page', run: () => (importOpen = true) },
    ]);
  });

  /** The selected story's parent epic (breadcrumb) and epic-ness (Add child ▾). */
  const selectedStory = $derived(product.detail?.story ?? null);
  const selectedParent = $derived(product.parentOf(selectedStory));
  const selectedIsEpic = $derived(
    !!selectedStory && (selectedStory.tree_kind === 'epic' || product.childrenOf(selectedStory.id).length > 0),
  );

  // ── Workflow groups ───────────────────────────────────────────────────────
  const visibleGroups = $derived(visibleGroupsFor(selectedStory?.tree_kind));
  // A doc landing on a hidden tab (deep link / kind change) falls back to overview.
  $effect(() => {
    // Merged tabs (discovery, refine → chat): old deep links land on the merged one.
    if (canonicalProductTab(product.tab) !== product.tab) product.tab = canonicalProductTab(product.tab);
    else if (selectedStory?.tree_kind === 'doc' && tabsHiddenForDoc.has(product.tab)) product.tab = 'overview';
  });

  /** The group that owns the currently-active sub (`product.tab`). Falls back to
   *  the first group if the tab is somehow unknown (keeps the top bar coherent). */
  const activeGroup = $derived(
    visibleGroups.find((g) => g.subs.some((s) => s.id === product.tab)) ?? visibleGroups[0],
  );

  /** Click a group: if the current sub isn't already inside it, land on the
   *  group's first sub (otherwise keep the current sub so re-clicking is a no-op). */
  async function selectGroup(g: Group): Promise<void> {
    if (!g.subs.some((s) => s.id === product.tab)) {
      await product.changeTab(g.subs[0].id);
    }
  }

  let tabTransition = 0;
  async function activateProductTab(event: MouseEvent, activate: () => Promise<void>): Promise<void> {
    const list = (event.currentTarget as HTMLElement).closest<HTMLElement>('[role="tablist"]');
    const seq = ++tabTransition;
    await activate();
    // Dialog teardown queues its own focus restoration. Let that and the new
    // aria-selected state settle before focusing the actual accepted tab.
    await tick();
    await Promise.resolve();
    if (seq !== tabTransition || !list?.isConnected || list.closest('[inert]')) return;
    list.querySelector<HTMLButtonElement>('[role="tab"][aria-selected="true"]')?.focus();
  }

  // ←/→/Home/End only CLICK the target tab: the click handler owns async
  // activation and final focus. Moving focus first would make the discard
  // dialog restore an unaccepted destination.
  const onTabKey = tabKeys({ activate: 'click' });

  async function selectStory(s: ProductStory): Promise<void> {
    const prevSelectedId = product.selectedId;
    await openStory(s.id);
    if (product.selectedId !== s.id) return;
    rememberSelection('product', s.id);
    if (shouldResetProductTab(prevSelectedId, s.id)) product.tab = 'overview';
    mobileSection = 'content';
  }

  /** The list in the order the tree shows it (epics followed by their
   *  children), so "the next story" after a delete is the row below it. */
  const visibleOrder = () => flattenTreeOrder(tree);

  async function deleteStory(s: ProductStory): Promise<void> {
    // Name what else goes (patterns.md §7): the story's Otto-side work is
    // deleted with it; children are re-parented to the top level, not deleted.
    const kids = product.childrenOf(s.id).length;
    const ok = await confirmer.ask(
      `Delete “${s.title}”? This removes it from Otto (the Jira/Confluence item is untouched).\n\n` +
        'Its versions, questions, notes, analyses, test cases, transcripts and attachments are deleted too.' +
        (kids > 0 ? ` Its ${kids} child stor${kids === 1 ? 'y moves' : 'ies move'} to the top level.` : ''),
      { title: 'Delete story', confirmLabel: 'Delete', danger: true },
    );
    if (!ok) return;
    // Deleting the open story lands on its neighbour (the row below, else the
    // one above) — never on an empty "pick one" pane. Children move to top level
    // rather than being deleted, so only `s.id` is excluded.
    const wasOpen = product.selectedId === s.id;
    const next = nextStoryAfterDelete(visibleOrder(), s.id);
    try {
      await product.deleteStory(s.id);
    } catch (e) {
      toastError(`Couldn’t delete “${s.title}”`, e);
      return;
    }
    if (wasOpen && next && product.stories.some((x) => x.id === next.id)) {
      product.tab = 'overview';
      rememberSelection('product', next.id);
      void openStory(next.id);
    }
  }

  const stageCounts = $derived(computeStageCounts(product.stories));
  const recentStories = $derived(computeRecentStories(product.stories));

  /** Header title: the open story (Stories view), else the module. The parent
   *  epic is the one crumb, so a child reads `Epic / Child`. */
  const headerTitle = $derived(
    product.view === 'stories' && selectedStory ? selectedStory.title : 'Product',
  );
  const headerCrumbs = $derived(
    product.view === 'stories' && selectedParent
      ? [{ label: selectedParent.title, onclick: () => void openStory(selectedParent.id) }]
      : [],
  );

  // The empty rule: no stories (or the list failed with nothing to show, or
  // the Learnings view) → no list pane; the content owns the page.
  const listEmpty = $derived(product.view === 'learnings' || noStories || (!!storiesError && product.stories.length === 0));
</script>

{#snippet storyRow(s: ProductStory, node?: TreeNode, depth: number = 0)}
  {@const tags = storyTagsMap.get(s.id) ?? []}
  <!-- One tree row: an epic (▾/▸ + 🗂 + count), a top-level story (unchanged
       look) or an indented child (depth 1 = unfiled, 2 = inside a folder). -->
  <div use:rowMenu
    class="story-row-wrap side-row"
    class:selected={product.selectedId === s.id}
    class:active={product.selectedId === s.id}
    class:child={depth > 0}
    class:epic={node?.isEpic}
    style:--side-depth={depth}
    role="presentation"
    oncontextmenu={(e) => storyMenu(e, s, node)}
  >
    {#if node?.isEpic}
      <button class="tree-toggle side-twisty" tabindex="-1" data-side-toggle onclick={() => toggleEpic(s.id)} aria-label={collapsedEpics[s.id] ? 'Expand epic' : 'Collapse epic'} title={collapsedEpics[s.id] ? 'Expand epic' : 'Collapse epic'} aria-expanded={!collapsedEpics[s.id]}>
        <Icon name={collapsedEpics[s.id] ? 'chevronRight' : 'chevronDown'} size={12} />
      </button>
    {/if}
    <button
      class="story-row side-row-main"
      class:active={product.selectedId === s.id}
      data-side-row
      aria-current={product.selectedId === s.id ? 'true' : undefined}
      aria-expanded={node?.isEpic ? !collapsedEpics[s.id] : undefined}
      onclick={() => selectStory(s)}
      title={s.source_kind === 'draft' ? s.title : `${s.source_key} · ${s.title}`}
    >
      <span class="story-icon"><Icon name={node?.isEpic ? 'folder' : s.tree_kind === 'doc' ? 'note' : sourceIcon(s.source_kind)} size={13} /></span>
      <span class="story-info">
        <span class="story-title">{s.title}</span>
        <span class="story-meta">
          {#if node?.isEpic}
            <span class="epic-badge">epic · {node.childCount}</span>
          {:else}
            <StatusBadge status={storyStage(s.stage)} variant="text" />
          {/if}
          {#if s.tree_kind === 'doc'}
            <span class="draft-badge doc">Doc</span>
          {:else if s.source_kind === 'draft'}
            <!-- A draft story's stage badge already says "draft". -->
            {#if s.stage !== 'draft'}<span class="draft-badge">Draft</span>{/if}
          {:else}
            <span class="story-key mono">{s.source_key}</span>
          {/if}
        </span>
        {#if tags.length > 0}
          <span class="story-tags">
            {#each tags as tag (tag)}
              <span class="story-tag-chip">{tag}</span>
            {/each}
          </span>
        {/if}
      </span>
    </button>
    <!-- ONE row action: the ⋯ menu (move, folder, epic role, Delete) — the
         same menu a right-click opens. -->
    <button
      class="icon-btn side-row-more row-menu-btn"
      tabindex="-1"
      onclick={(e) => storyMenu(e, s, node)}
      aria-label="More actions for {s.title}"
      title="More actions"
      aria-haspopup="menu"
    >
      <Icon name="more" size={12} />
    </button>
  </div>
{/snippet}

{#if !canProduct}
<div class="product-shell">
  <PageHeader title="Product" />
  <LazyMount lazy={EmptyStateLazy} what="empty state" quiet props={{
    variant: 'page', icon: 'note', title: 'You don’t have access to Product',
    body: 'Ask a workspace admin to grant the Product or Design Hall feature (Settings → Users).',
  }} />
</div>
{:else}
<div class="product-shell">
<PageHeader tabsPlacement="start"
  title={headerTitle}
  crumbs={headerCrumbs}
  subtitle={product.view === 'learnings' ? 'Review suggestions and manage team rules' : selectedStory ? undefined : 'Plan, review and publish stories'}
>
  {#snippet badge()}
    {#if product.view === 'stories' && selectedStory}
      <!-- Open story: its stage (or tree role), folder and source key sit beside
           the title — the old breadcrumb row is folded into the header. -->
      {#if selectedIsEpic}
        <span class="chip pp-epic-chip"><Icon name="folder" size={12} /> Epic · {product.childrenOf(selectedStory.id).length} children</span>
      {:else if selectedStory.tree_kind === 'doc'}
        <span class="chip"><Icon name="note" size={12} /> Doc</span>
      {:else}
        <StatusBadge status={storyStage(selectedStory.stage)} />
      {/if}
      {#if selectedStory.folder}
        <span class="chip pp-folder-chip" title="Folder inside the epic"><Icon name="folder" size={12} /> {selectedStory.folder}</span>
      {/if}
      {#if selectedStory.source_kind !== 'draft'}
        <span class="pp-key mono">{selectedStory.source_key}</span>
      {/if}
    {/if}
  {/snippet}
  {#snippet tabs()}
    <ProductModeTabs active={product.view === 'learnings' ? 'learnings' : 'stories'} onselect={handleModeSelect} />
  {/snippet}
  {#snippet actions()}
    {#if product.view === 'stories'}
      {#if selectedStory && selectedIsEpic}
        <button class="btn small add-child-btn" onclick={(e) => addChildMenu(e, selectedStory)} title="Add a story or doc under this epic" data-label="Add child…">
          <Icon name="plus" size={12} /> Add child <Icon name="chevronDown" size={12} />
        </button>
      {/if}
      <!-- New and Import live in the Stories list pane (its ＋ and ⋯); with no
           stories there is no pane, so New stays here beside the empty
           state's Import. -->
      {#if listEmpty && product.view === 'stories'}
        <button
          class="btn small"
          onclick={newMenu}
          title="New: a blank draft or an epic that groups stories/docs in folders"
          disabled={draftCreating}
          data-label="New draft or epic…"
        >
          <Icon name="plus" size={12} /> {draftCreating ? 'Creating…' : 'New'} <Icon name="chevronDown" size={12} />
        </button>
      {/if}
    {/if}
  {/snippet}
</PageHeader>
<PageBody fill padded={false}>
<!-- .product-page and its m-*-open markers are kept for the specs that read them. -->
<div class="product-page" class:m-list-open={mobileSection === 'list'} class:m-content-open={mobileSection === 'content'}>
<ListDetail
  module="product"
  name="Stories"
  open={mobileSection === 'content'}
  onback={() => (mobileSection = 'list')}
  empty={listEmpty}
  legacy={{ w: 'product.sideW' }}
>
  {#snippet list()}
    <ListPane
      count={product.stories.length}
      primary={{ icon: 'plus', label: draftCreating ? 'Creating…' : 'New draft or epic', onclick: () => newMenu(document.querySelector('[data-testid="product-new"]')), testid: 'product-new' }}
      menu={() => [
        { label: 'Import story…', icon: 'download', action: () => (importOpen = true) },
        { label: 'Refresh', icon: 'refresh', action: () => void loadStories() },
      ]}
      loading={product.loadingStories && product.stories.length === 0}
      testid="product-stories"
    >
      {#snippet filterRow()}
        {#if product.stories.length > 0}
          <div class="story-filter-wrap">
            <label class="story-search">
              <Icon name="search" size={12} />
              <input
                dir="auto"
                type="search"
                bind:value={storyQuery}
                placeholder="Filter stories…"
                aria-label="Filter stories"
                data-testid="product-story-search"
              />
              {#if storyQuery}
                <button
                  type="button"
                  class="story-search-clear"
                  onclick={() => (storyQuery = '')}
                  aria-label="Clear story filter"
                  title="Clear filter"
                >
                  <Icon name="x" size={12} />
                </button>
              {/if}
            </label>
            {#if allTags.length > 0}
              <div class="tag-filter-row" role="group" aria-label="Filter by tag">
                <button
                  class="tag-filter-btn"
                  class:active={activeTagFilter === null}
                  aria-pressed={activeTagFilter === null}
                  onclick={() => (activeTagFilter = null)}
                >All</button>
                {#each allTags as tag (tag)}
                  <button
                    class="tag-filter-btn"
                    class:active={activeTagFilter === tag}
                    aria-pressed={activeTagFilter === tag}
                    onclick={() => (activeTagFilter = activeTagFilter === tag ? null : tag)}
                  >{tag}</button>
                {/each}
              </div>
            {/if}
          </div>
        {/if}
      {/snippet}
      <div class="story-list">
        {#if storiesError}
          <!-- A refresh failed: keep the last good list, say so, offer Retry. -->
          <LoadState what="stories" variant="compact" loading={product.loadingStories} error={storiesError} onretry={() => void loadStories()} />
        {/if}
        {#if filteredStories.length === 0}
          <LazyMount lazy={EmptyStateLazy} what="empty state" quiet props={{
            icon: 'filter',
            title: storyQuery.trim()
              ? `No stories match “${storyQuery.trim()}”`
              : `No stories tagged “${activeTagFilter}”`,
            actionLabel: 'Clear filter',
            actionKind: 'secondary',
            onaction: () => { activeTagFilter = null; storyQuery = ''; },
          }} />
        {:else}
          {#each tree as node (node.story.id)}
            {@render storyRow(node.story, node)}
            {#if node.isEpic && !collapsedEpics[node.story.id]}
              {#each node.folders as f (f.name)}
                {#if f.name}
                  <button
                    class="folder-head" data-epic-id={node.story.id}
                    data-side-row
                    onclick={() => toggleFolder(node.story.id, f.name)}
                    aria-expanded={!collapsedFolders[`${node.story.id}/${f.name}`]}
                  >
                    <Icon name={collapsedFolders[`${node.story.id}/${f.name}`] ? 'chevronRight' : 'chevronDown'} size={12} />
                    <Icon name="folder" size={12} />
                    <span class="folder-name">{f.name}/</span>
                    <span class="folder-count">{f.children.length}</span>
                  </button>
                {/if}
                {#if !f.name || !collapsedFolders[`${node.story.id}/${f.name}`]}
                  {#each f.children as c (c.id)}
                    {@render storyRow(c, undefined, f.name ? 2 : 1)}
                  {/each}
                {/if}
              {/each}
            {/if}
          {/each}
        {/if}
      </div>
    </ListPane>
  {/snippet}

  <!-- ── Main area ──────────────────────────────────────────────────────── -->
  <div class="product-main">
    <!-- Header band: per-story navigation, shown only when a story is selected
         in Stories view. ONE row — the 4 workflow-group tabs (icon + label,
         segmented) inline-start, the active group's sub-views as smaller pills
         inline-end (wrapping on a narrow window); a single-sub group (Log)
         shows no pills, since the group click already navigates there. -->
    {#if product.view === 'stories' && product.selectedId}
      <div class="product-header-row2">
        <div class="tab-strip" role="tablist" aria-label="Story tabs" tabindex="-1" onkeydown={onTabKey}><!-- ui-guards: allow — keyboard-complete via onTabKey; async leave-guard + E2E .tab-strip .st -->
          {#each visibleGroups as g (g.id)}
            <button
              class="st"
              class:active={activeGroup.id === g.id}
              role="tab"
              aria-selected={activeGroup.id === g.id}
              tabindex={activeGroup.id === g.id ? 0 : -1}
              onclick={(event) => void activateProductTab(event, () => selectGroup(g))}
            >
              <Icon name={g.icon} size={13} />
              {g.label}
            </button>
          {/each}
        </div>
        {#if activeGroup.subs.length > 1}
          <!-- Keeps the `tab-strip` class too (on top of `sub-tab-strip`): the
               product-mockups E2E locates a sub-view button via the generic
               `.tab-strip .st` selector, matching whichever strip has it. -->
          <div class="tab-strip sub-tab-strip" role="tablist" aria-label="{activeGroup.label} sub-tabs" tabindex="-1" onkeydown={onTabKey}><!-- ui-guards: allow — keyboard-complete via onTabKey; E2E .tab-strip .st -->
            {#each activeGroup.subs as s (s.id)}
              <button
                class="st"
                class:active={product.tab === s.id}
                role="tab"
                aria-selected={product.tab === s.id}
                tabindex={product.tab === s.id ? 0 : -1}
                onclick={(event) => void activateProductTab(event, () => product.changeTab(s.id))}
              >{s.label}</button>
            {/each}
          </div>
        {/if}
      </div>
    {/if}

    <!-- Content -->
    <div class="product-body">
      {#if product.view === 'learnings'}
        <LazyMount lazy={LearningsLazy} what="the learnings" variant="panel" />
      {:else if storiesError && product.stories.length === 0}
        <LoadState what="stories" variant="page" loading={product.loadingStories} error={storiesError} empty onretry={() => void loadStories()} />
      {:else if noStories}
        <LazyMount lazy={EmptyStateLazy} what="empty state" quiet props={{
          variant: 'page', icon: 'file', title: 'No stories yet',
          body: 'Import a Jira / Confluence issue, then ask questions, draft a plan and test cases, and publish back. Or start a blank draft from New.',
          actionLabel: 'Import story', actionIcon: 'plus', onaction: () => (importOpen = true),
        }} />
      {:else if product.selectedId && detailError && product.detail?.story.id !== product.selectedId}
        <LoadState what="this story" variant="page" loading={product.loadingDetail} error={detailError} empty onretry={() => void openStory(product.selectedId!)} />
      {:else if !product.selectedId}
        <!-- No story open (a phone, or the list is still loading): a summary
             of the collection with every recent story one click away. -->
        <section class="pp-summary" aria-label="Stories summary">
          <h2 class="pp-summary-title">
            {product.stories.length} {product.stories.length === 1 ? 'story' : 'stories'}
          </h2>
          {#if stageCounts.length}
            <div class="pp-summary-stages">
              {#each stageCounts as [st, n] (st)}
                <StatusBadge status={storyStage(st)} label="{n} {storyStage(st).label.toLowerCase()}" />
              {/each}
            </div>
          {/if}
          <div class="section-title">Recently updated</div>
          <ul class="pp-recent">
            {#each recentStories as r (r.id)}
              <li>
                <button class="pp-recent-row" onclick={() => selectStory(r)}>
                  <Icon name={r.tree_kind === 'doc' ? 'note' : r.tree_kind === 'epic' ? 'folder' : sourceIcon(r.source_kind)} size={13} />
                  <span class="pp-recent-title">{r.title}</span>
                  <StatusBadge status={storyStage(r.stage)} variant="text" />
                  <RelTime iso={r.updated_at} class="pp-recent-time" />
                </button>
              </li>
            {/each}
          </ul>
        </section>
      {:else if product.tab === 'overview'}
        <!-- Keyed by story: inline editors, Jira loaders and their in-flight
             state are per story, so A's editor/transitions can never write to B. -->
        {#key product.selectedId}
          <LazyMount lazy={OverviewTabLazy} what="the overview" variant="panel" />
        {/key}
      {:else if product.tab === 'chat'}
        <LazyMount lazy={ChatTabLazy} what="the chat" variant="panel" />
      {:else if product.tab === 'analysis'}
        <LazyMount lazy={AnalysisTabLazy} what="the analysis" variant="panel" />
      {:else if product.tab === 'questions'}
        <LazyMount lazy={QuestionsTabLazy} what="the questions" variant="panel" />
      {:else if product.tab === 'notes'}
        <LazyMount lazy={NotesTabLazy} what="the notes" variant="panel" />
      {:else if product.tab === 'rewrite'}
        {#key product.selectedId}<LazyMount lazy={RewriteTabLazy} what="the rewrite" variant="panel" />{/key}
      {:else if product.tab === 'testcases'}
        <LazyMount lazy={TestCasesTabLazy} what="the test cases" variant="panel" />
      {:else if product.tab === 'plan'}
        {#key product.selectedId}<LazyMount lazy={PlanTabLazy} what="the plan" variant="panel" />{/key}
      {:else if product.tab === 'history'}
        <LazyMount lazy={HistoryLazy} what="the story history" variant="panel" />
      {:else if product.tab === 'inject'}
        <LazyMount lazy={InjectLazy} what="the inject tab" variant="panel" />
      {:else if product.tab === 'mockups'}
        <LazyMount lazy={MockupsTabLazy} what="the mockups" variant="panel" />
      {/if}
    </div>
  </div>
</ListDetail>
</div>
</PageBody>
</div>
{/if}

{#if importOpen}
  <LazyMount
    lazy={ImportLazy}
    what="the import dialog"
    quiet
    onerror={() => (importOpen = false)}
    props={{ onclose: () => (importOpen = false), onimported: () => (mobileSection = 'content') }}
  />
{/if}

<style>
  .product-shell {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .product-page {
    flex: 1;
    display: flex;
    min-height: 0;
  }
  /* ── Stories list pane (ListPane): rows on the shared .side-row look ── */
  /* Tree-role / draft markers are metadata, not selection: neutral. */
  .draft-badge {
    font-size: var(--fs-xs);
    font-weight: 600;
    padding: 0 6px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .story-list {
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  /* Three lines (title, status, tags): taller than the shared two-line row. */
  .story-row {
    align-items: flex-start;
    padding-block: 6px;
  }
  .story-row-wrap.active .story-title {
    font-weight: 600;
  }
  /* ── Epic tree rows ─────────────────────────────────────────── */
  /* Children indent by depth (--side-depth: 1 = unfiled under the epic, 2 =
     inside a folder); the shared row pads them. */
  .story-row-wrap.child .story-row {
    padding-block: 4px;
  }
  .story-row-wrap.child .story-title {
    font-size: var(--fs-s);
  }
  .folder-head {
    display: flex;
    align-items: center;
    gap: 4px;
    width: 100%;
    padding-block: 4px 2px;
    padding-inline: 20px 6px;
    border-radius: var(--radius-s);
    border: none;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: .06em;
    cursor: pointer;
    text-align: start;
  }
  .folder-head:hover {
    color: var(--text);
  }
  .folder-name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .folder-count {
    font-weight: 600;
    opacity: 0.8;
  }
  .epic-badge {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .story-icon {
    flex-shrink: 0;
    color: var(--text-dim);
    margin-top: 2px;
  }
  .story-row-wrap.active .story-icon {
    color: var(--text);
  }
  .story-info {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .story-title {
    font-size: var(--fs-m);
    font-weight: 500;
    line-height: 1.3;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    -webkit-box-orient: vertical;
    line-clamp: 2;
    overflow: hidden;
  }
  .story-meta {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .story-key {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  /* ── Tag filter row ─────────────────────────────────────────── */
  .tag-filter-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px;
  }
  .tag-filter-btn {
    padding: 1px 6px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
    transition: background var(--dur-fast), color var(--dur-fast), border-color var(--dur-fast);
    white-space: nowrap;
  }
  .tag-filter-btn:hover {
    border-color: var(--accent);
    color: var(--accent-text);
  }
  .tag-filter-btn.active {
    background: var(--accent-soft);
    border-color: var(--accent);
    color: var(--accent-text);
    font-weight: 600;
  }

  /* ── Story tag chips (inline in list row) ───────────────────── */
  .story-tags {
    display: flex;
    flex-wrap: wrap;
    gap: 2px;
    margin-top: 1px;
  }
  /* Tags are metadata, not selection: neutral chips. */
  .story-tag-chip {
    font-size: var(--fs-xs);
    padding: 0 6px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
  }

  /* ── Main area ───────────────────────────────────────────────── */
  .product-main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  /* The ONE header band: the 4 workflow-group tabs (a segmented pill strip,
     `.tab-strip`) inline-start, the active group's sub-view pills
     (`.sub-tab-strip`) inline-end — wrapping onto their own line on a narrow
     window rather than clipping. `.tab-strip`/`.sub-tab-strip`/`.st` keep
     their old class names: several E2E specs (product-discovery,
     product-mockups, product-sweep) locate tabs by them directly. */
  .product-header-row2 {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 10px;
    border-bottom: 1px solid var(--border);
    flex-shrink: 0;
    padding: 6px 14px;
  }
  .tab-strip {
    display: flex;
    align-items: center;
    gap: 2px;
    padding: 2px;
    background: color-mix(in srgb, var(--text-dim) 7%, transparent);
    border-radius: var(--radius-m);
    overflow-x: auto;
    white-space: nowrap;
    scrollbar-width: none;
    flex-shrink: 0;
  }
  .tab-strip::-webkit-scrollbar {
    display: none;
  }
  .st {
    height: 26px;
    padding: 0 10px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-s);
    font-weight: 500;
    cursor: pointer;
    white-space: nowrap;
    flex-shrink: 0;
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .st:hover {
    color: var(--text);
  }
  /* Selection is the surface lift (components.md §3), not the accent. */
  .tab-strip .st.active {
    background: var(--surface);
    color: var(--text);
    box-shadow: var(--shadow-xs);
  }
  /* Secondary sub-nav: smaller, dimmer pills, no shared background — a
     sub-level reading subordinate to the segmented group strip beside it.
     Also carries the `.tab-strip` class (see the template comment), so this
     resets everything `.tab-strip` set that doesn't apply here: no container
     background/padding/radius, and pills WRAP instead of horizontal-scrolling. */
  .sub-tab-strip {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 2px 4px;
    margin-inline-start: auto;
    padding-block: 0; padding-inline: 10px 0;
    background: none;
    border-radius: 0;
    overflow: visible;
    white-space: normal;
  }
  .sub-tab-strip .st {
    height: 24px;
    padding: 0 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    border: 1px solid transparent;
  }
  .sub-tab-strip .st:hover {
    color: var(--text);
    border-color: var(--border);
  }
  .sub-tab-strip .st.active {
    color: var(--text);
    background: var(--surface-2);
    border-color: var(--border);
    font-weight: 600;
  }
  .product-body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 16px;
    display: flex;
    flex-direction: column;
  }
  .mono {
    font-family: var(--font-mono);
  }

  /* ── Collection summary (no story open) ──────────────────────────── */
  .pp-summary {
    display: flex;
    flex-direction: column;
    gap: 10px;
    max-width: 720px;
    width: 100%;
  }
  .pp-summary-title {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .pp-summary-stages {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .pp-recent {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  .pp-recent li + li {
    border-top: 1px solid var(--border);
  }
  .pp-recent-row {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-height: 32px;
    padding: 4px 10px;
    border: none;
    background: var(--surface);
    color: var(--text);
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  .pp-recent-row:hover {
    background: var(--hover);
  }
  .pp-recent-title {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pp-recent-row :global(.pp-recent-time) {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .pp-key {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .story-filter-wrap {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .story-search {
    display: flex;
    align-items: center;
    gap: 6px;
    height: 26px;
    padding: 0 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .story-search:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 2px var(--accent-soft-strong);
  }
  .story-search input {
    flex: 1;
    min-width: 0;
    border: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    outline: none;
  }
  .story-search-clear {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 18px;
    height: 18px;
    padding: 0;
    border: 0;
    border-radius: 50%;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    flex-shrink: 0;
  }
  .story-search-clear:hover {
    background: var(--hover);
    color: var(--text);
  }

  /* Phone (ListDetail pushes the story): bigger text and touch sizes. */
  @media (max-width: 640px) {
    /* ── Bigger, more legible text on phones ───────────────────────────── */
    .story-title { font-size: var(--fs-l); }
    .story-key, .story-meta, .tag-filter-btn, .story-tag-chip { font-size: var(--fs-s); }
    .tag-filter-btn { min-height: var(--hit-min); padding: 0 10px; }
    .st { height: 38px; font-size: var(--fs-m); padding: 0 12px; }
    /* Keep the sub-nav touch-friendly while staying visually subordinate. */
    .sub-tab-strip .st { min-height: var(--hit-min); font-size: var(--fs-m); padding: 0 10px; }
    .product-body { padding: 14px; }
    .story-row { padding-block: 10px; }
  }
</style>
