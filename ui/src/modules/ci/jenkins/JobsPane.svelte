<script lang="ts">
  // The CI/CD page's jobs pane (DESIGN §3): the filter (text + Tab finds
  // builds), the Waiting / Pinned / Recent groups and the All jobs tree
  // (JenkinsJobTree), and the queue / agents strip. State: jenkinsPane.svelte.ts.
  import ListPane from '../../../lib/components/side/ListPane.svelte';
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import { openExternal } from '../../../lib/external';
  import { copyWithToast } from '../../../lib/clipboard';
  import { isContainer } from './jenkinsModel';
  import { jenkinsOpen } from '../../../lib/jenkins/jenkinsOpen.svelte';
  import type { JenkinsJobExt } from '../../../lib/api/types';
  import JenkinsJobTree from './JenkinsJobTree.svelte';
  import { leafCount, type JenkinsPane } from './jenkinsPane.svelte';
  import type { JenkinsStatusStore } from './jenkinsStatusStore.svelte';
  import type { JenkinsTreeStore } from './jenkinsTreeStore.svelte';
  import type { GroupEntry } from './jobGroups';
  import { setJenkinsViewState } from './jenkinsViewState';

  interface Props {
    controller: string;
    pane: JenkinsPane;
    tree: JenkinsTreeStore;
    status: JenkinsStatusStore;
    selected: string | null;
    /** The build on screen (a Waiting row of another build of the job is not it). */
    selectedNumber?: number | null;
    isCurrent: () => boolean;
    /** Open a job (and that build, else its newest). */
    onopen: (job: string, number?: number) => void;
    onretrytree: () => void;
    onrefresh: () => void;
    onfind: (query: string) => void;
    onstrip: (anchor: HTMLElement) => void;
    /** Scan a multibranch project (absent without CI Edit). */
    onscan?: (job: string) => void;
    jobUrl: (job: string) => string;
  }
  let { controller, pane, tree, status, selected, selectedNumber = null, isCurrent, onopen, onretrytree, onrefresh, onfind, onstrip, onscan, jobUrl }: Props = $props();

  function rowmenu(j: JenkinsJobExt): MenuItem[] {
    const items: MenuItem[] = [];
    if (!isContainer(j)) {
      const on = pane.pinnedHere.has(j.full_name);
      items.push({ label: on ? 'Unpin' : 'Pin', icon: 'pin', action: () => void pane.togglePin(j.full_name, !on) });
    }
    if (j.kind === 'multibranch' && onscan) items.push({ label: 'Scan repository now…', icon: 'refresh', action: () => onscan(j.full_name) });
    items.push({ label: 'Open in Jenkins', icon: 'external', action: () => void openExternal(jobUrl(j.full_name)) });
    items.push({ label: 'Copy link', icon: 'link', action: () => void copyWithToast(jobUrl(j.full_name), 'Link') });
    return items;
  }

  const groups = $derived(pane.groups(tree.tree));
  const allCount = $derived(leafCount(tree.tree));
  // The filter searches every job, not only the folders opened so far: the
  // first text reads the tree four levels deep (one request per controller).
  $effect(() => {
    if (pane.filter.trim() && !tree.deep) {
      tree.deep = true;
      void tree.load(controller, isCurrent, 4);
    }
  });

  function openEntry(en: GroupEntry): void {
    if (en.controller) jenkinsOpen.open({ controller: en.controller, job: en.job, number: en.number ?? undefined });
    else onopen(en.job, en.number ?? undefined);
  }

  function entryMenu(en: GroupEntry): MenuItem[] {
    if (en.controller) return [{ label: `Open on ${en.where}`, icon: 'external', action: () => openEntry(en) }];
    const on = pane.pinnedHere.has(en.job);
    return [
      { label: on ? 'Unpin' : 'Pin', icon: 'pin', action: () => void pane.togglePin(en.job, !on) },
      { label: 'Open in Jenkins', icon: 'external', action: () => void openExternal(jobUrl(en.job)) },
    ];
  }

  const menu = (): MenuItem[] => [
    { label: 'Find builds…', icon: 'search', action: () => onfind(pane.filter.trim()) },
    { label: 'Refresh', icon: 'refresh', action: onrefresh },
    { separator: true },
    { label: 'Open on the latest failed or running build', checked: pane.landing === 'hot', action: () => pane.toggleLanding() },
  ];

  function keys(e: KeyboardEvent): void {
    // Tab with text in the filter: find builds by that text (DESIGN §3).
    if (e.key === 'Tab' && !e.shiftKey && pane.filter.trim()) {
      e.preventDefault();
      onfind(pane.filter.trim());
    }
  }
</script>

<ListPane {menu} testid="jk-jobs">
  {#snippet searchRow()}<input
      class="input"
      dir="auto"
      aria-label="Filter jobs (Tab: find builds)"
      placeholder="Filter jobs, or search builds…"
      value={pane.filter}
      oninput={(e) => pane.setFilter(e.currentTarget.value)}
      onkeydown={keys}
      data-testid="jk-filter"
    />{/snippet}
  <JenkinsJobTree
    tree={tree.tree}
    open={tree.open}
    filter={pane.filter}
    {selected}
    {selectedNumber}
    treeError={tree.error}
    folderLoading={tree.folderLoading}
    folderErrors={tree.folderErrors}
    rootNextOffset={tree.rootNextOffset}
    rootLoadingMore={tree.rootLoadingMore}
    rootMoreError={tree.rootMoreError}
    onexpand={(j) => {
      void tree.expand(controller, j, isCurrent);
      setJenkinsViewState(controller, { open: [...tree.open] });
    }}
    onselect={(j) => onopen(j.full_name)}
    onretryfolder={(j) => void tree.loadFolder(controller, j, isCurrent)}
    onloadmorefolder={(j) => void tree.loadMoreFolder(controller, j, isCurrent)}
    onloadmoreroot={() => void tree.loadMoreRoot(controller, isCurrent)}
    {onretrytree}
    onclearfilter={() => pane.setFilter('')}
    {rowmenu}
    {groups}
    collapsed={pane.collapsedSet}
    ontogglegroup={(g) => pane.toggleGroup(g)}
    pinned={pane.pinnedHere}
    onpin={(full, on) => void pane.togglePin(full, on)}
    onopenentry={openEntry}
    entrymenu={entryMenu}
    {allCount}
    scroll={pane.listScroll}
    onscroll={(top) => pane.setScroll(top)}
  />
  {#snippet footer()}
    <button
      type="button"
      class="strip"
      aria-haspopup="dialog"
      onclick={(e) => onstrip(e.currentTarget)}
      disabled={!status.status && !status.error}
      data-testid="jk-strip"
    >
      {#if status.status}
        Queue {status.queueCount} · Agents {status.agentsOnline}/{status.agentsTotal} online{#if status.error} · stale{/if}
      {:else}
        Queue and agents unavailable
      {/if}{#if tree.refreshing}<span title="Showing what Otto read before while it asks Jenkins for the latest" data-testid="jk-refreshing">{' · '}refreshing…</span>{/if}
    </button>
  {/snippet}
</ListPane>

<style>
  .strip { width: 100%; border: 0; background: transparent; color: var(--text-dim); font-size: var(--fs-xs); text-align: start; padding: 4px 16px; cursor: pointer; }
  .strip:hover:not(:disabled) { color: var(--text); }
</style>
