<script lang="ts" module>
  import { getCollator } from '../../lib/intlCache';
  const GROUP_COLLATOR = getCollator();
</script>

<script lang="ts">
  // The sidebar's "Group by project" view (filter menu): IDE projects, then a
  // folder per project with its threads in inbox order (pinned projects
  // first), each foldable, with "New thread here" and the project's menu.
  import type { Snippet } from 'svelte';
  import { untrack } from 'svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import type { Session } from '../../lib/api/types';
  import { inboxOrder, type FamilyRow } from './threadFamilies';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { canonicalIdePath, groupThreadsByIdeProject } from './ideProjectModel';
  import { labelProjectFolders } from '../../shell/remoteWorkspaceLabels';
  import { ideProjects } from './ideProjects.svelte';
  import { threadParentId } from './threadOrigins';
  import { worktreeProjects } from './worktreeProjects.svelte';
  import type { OrderedIdeProjectGroup } from './ThreadIdeProjectsSection.svelte';
  import ThreadGroupNote from './ThreadGroupNote.svelte';
  import { IdeProjectsSectionView } from './threadLazy.svelte';
  import { threadsChrome } from './threadsChrome.svelte';
  import { threads } from './threadsStore.svelte';

  interface Group {
    key: string;
    label: string;
    cwd: string;
    items: Session[];
    ordered: FamilyRow[];
  }
  interface Props {
    live: Session[];
    mainPool: Session[];
    projectCwd: (s: Session) => Session['cwd'];
    folderLabel: (cwd: string, fallback?: string) => string;
    score: (s: Session) => number;
    cameBack: (s: Session) => string;
    empty: Snippet;
    isFolded: (id: string) => boolean;
    rows: Snippet<[FamilyRow[]]>;
    ontogglefamily: (id: string) => void;
    onnewthread: (cwd: string) => void;
    onprojectmenu: (e: MouseEvent, grp: Group) => void;
    onrowclick: (e: MouseEvent, s: Session) => void;
    onreopen: (s: Session, beside: boolean) => void;
    onmenu: (e: MouseEvent, s: Session) => void;
    onselect?: () => void;
  }
  let {
    live, mainPool, projectCwd, folderLabel, score, cameBack, empty, isFolded, rows,
    ontogglefamily, onnewthread, onprojectmenu, onrowclick, onreopen, onmenu, onselect,
  }: Props = $props();
  const search = $derived(threads.sidebarSearch);

  const ideDiscoveredProjects = $derived(ideProjects.projectsFor(live));
  const ideGrouping = $derived.by(() => {
    const byId = new Map(mainPool.map((s) => [s.id, s]));
    const result = groupThreadsByIdeProject(ideDiscoveredProjects, mainPool.map((s) => {
      const cwd = projectCwd(s);
      return cwd === s.cwd ? s : { ...s, cwd };
    }));
    return { ...result, groups: result.groups.map((g) => ({ ...g, items: g.items.map((s) => byId.get(s.id) ?? s) })) };
  });

  const ideGroups = $derived.by((): OrderedIdeProjectGroup[] => {
    const q = search.trim().toLowerCase();
    return ideGrouping.groups
      .filter((grp) => {
        if (
          threads.projectFilters.length > 0 &&
          grp.items.length === 0 &&
          !grp.project.folders.some((f) => threads.inProjectFilter(f))
        ) {
          return false;
        }
        if (q && grp.items.length === 0) {
          return (
            grp.project.name.toLowerCase().includes(q) ||
            grp.project.primaryRoot.toLowerCase().includes(q)
          );
        }
        return true;
      })
      .map((grp) => ({
        ...grp,
        ordered: inboxOrder(grp.items, score, threadParentId, isFolded, cameBack),
      }));
  });

  // Projects → their unsettled threads (excluding threads already grouped under IDE Projects).
  const groups = $derived.by(() => {
    const groups = new Map<string, { key: string; label: string; cwd: string; items: Session[] }>();
    const claimedIdeFolders = new Set(
      ideDiscoveredProjects.flatMap((p) => p.folders.map((f) => canonicalIdePath(f))),
    );
    const ensure = (cwd: string) => {
      let g = groups.get(cwd);
      if (!g) {
        g = { key: cwd, label: folderLabel(cwd, ws.current?.name ?? 'Workspace'), cwd, items: [] };
        groups.set(cwd, g);
      }
      return g;
    };
    for (const s of mainPool) {
      if (ideGrouping.matchedSessionIds.has(s.id)) continue;
      ensure(worktreeProjects.root(projectCwd(s) ?? ws.current?.root_path ?? '~') || '~').items.push(s);
    }
    if (!search.trim()) {
      // First open with no threads: the open workspace's project, ready for one.
      const root = ws.current?.root_path?.replace(/\/+$/, '');
      if (root && groups.size === 0 && ideGrouping.groups.length === 0 && threads.inProjectFilter(root)) ensure(root);
      for (const p of threads.extraProjects) {
        if (claimedIdeFolders.has(canonicalIdePath(p))) continue;
        if (threads.inProjectFilter(p)) ensure(p);
      }
    }
    // Pinned projects first (in pin order), then deterministic alphabetical order so
    // adding or deleting a thread never shuffles project groups around.
    const pinRank = (k: string): number => {
      const i = threads.pinnedProjects.indexOf(k);
      return i < 0 ? Number.MAX_SAFE_INTEGER : i;
    };
    return labelProjectFolders([...groups.values()])
      .sort((a, b) => pinRank(a.key) - pinRank(b.key) || GROUP_COLLATOR.compare(a.label, b.label) || GROUP_COLLATOR.compare(a.key, b.key))
      .map((g) => ({ ...g, ordered: inboxOrder(g.items, score, threadParentId, isFolded, cameBack) }));
  });

  const closedFolders = $derived(threadsChrome.closedFolders);
  let lastReveal: typeof threadsChrome.threadReveal = null;
  $effect(() => {
    const reveal = threadsChrome.threadReveal;
    if (!reveal || reveal === lastReveal) return;
    const group = groups.find((g) => g.items.some((s) => s.id === reveal.id));
    if (!group) return;
    lastReveal = reveal;
    untrack(() => { if (closedFolders[group.key]) threadsChrome.toggleFolder(group.key); });
  });
</script>

{#if ideGroups.length || groups.length}
  <div data-testid="threads-active-list">
    {#if ideGroups.length > 0}
      <LazyMount
        lazy={IdeProjectsSectionView}
        what="IDE projects"
        variant="compact"
        props={{
          groups: ideGroups,
          isFolded,
          ontogglefamily,
          onnewthread,
          onrowclick,
          onreopen,
          onmenu,
          onselect,
        }}
      />
    {/if}
    {#each groups as grp (grp.key)}
      {@const open = !closedFolders[grp.key]}
      <section class="th-group" aria-label="Project {grp.label}">
        <div class="side-section-head reveal-host">
          <button
            type="button"
            class="ssh-btn th-proj-toggle"
            aria-expanded={open}
            title={grp.cwd}
            oncontextmenu={(e) => onprojectmenu(e, grp)}
            use:rowMenu
            onclick={() => threadsChrome.toggleFolder(grp.key)}
          >
            <span class="th-proj-disclosure"><Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} /></span>
            <span class="ssh-title" dir="auto">{grp.label}</span>
            {#if threads.isProjectPinned(grp.key)}
              <span class="th-pinned-mark" aria-label="Pinned" title="Pinned project"><Icon name="star" size={12} /></span>
            {/if}
            {#if grp.items.length}<span class="ssh-count">{grp.items.length}</span>{/if}
            {#if !open}<ThreadGroupNote items={grp.items} testid="threads-project-note-{grp.key}" />{/if}
          </button>
          <button
            type="button"
            class="icon-btn reveal-on-hover"
            aria-label="New thread in {grp.label}"
            title="New thread in {grp.label}"
            onclick={() => onnewthread(grp.cwd)}
          >
            <Icon name="plus" size={12} />
          </button>
        </div>
        {#if open}
          <div class="th-list">
            {@render rows(grp.ordered)}
            {#if grp.ordered.length === 0}
              <EmptyState variant="panel" title="No threads yet">
                <button type="button" class="btn small ghost" data-testid="threads-empty-new" onclick={() => onnewthread(grp.cwd)}>New thread</button>
              </EmptyState>
            {/if}
          </div>
        {/if}
      </section>
    {/each}
  </div>
{:else}
  {@render empty()}
{/if}

<style>
  .th-group {
    display: flex;
    flex-direction: column;
  }
  .th-list {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
  }
  .th-proj-toggle { text-align: start; }
  .th-proj-disclosure { flex: none; }
  .th-pinned-mark {
    display: inline-flex;
    color: var(--text-dim);
  }
</style>
