<script lang="ts">
  // The Threads sidebar's folded groups for threads the person did not start
  // here (threadOrigins.ts): "Factory runs" (a run's lead thread with its
  // agents under it), "Agent runs" (a personal agent's routine runs) and the
  // helpers other modules embed ("Pull requests", "Connections", …).
  // Folded by default with a count; open, the newest 20 (and any older one
  // that needs you, at the end), then "Show more". Rows never move.
  // A member that needs you opens its group (once: a person who folds it
  // again keeps it folded) and a folded group says so beside its count.
  import { getContext, untrack } from 'svelte';
  import { threadsChrome } from './threadsChrome.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { plural } from '../../lib/plural';
  import type { Session } from '../../lib/api/types';
  import ThreadGroupNote from './ThreadGroupNote.svelte';
  import ThreadSidebarRow from './ThreadSidebarRow.svelte';
  import { placedRows, type FamilyRow } from './threadFamilies';
  import { threadNeedsYou } from './threadNav.svelte';
  import { threadParentId, type OriginGroup } from './threadOrigins';
  import { THREAD_FOLDS, type ThreadFolds } from './threadReveal';

  interface Props {
    groups: OriginGroup[];
    /** A filter is on: a group with a match starts open. */
    filtering?: boolean;
    onrowclick: (e: MouseEvent, s: Session) => void;
    onreopen: (s: Session, beside: boolean) => void;
    onmenu: (e: MouseEvent, s: Session) => void;
    onselect?: () => void;
  }
  let { groups, filtering = false, onrowclick, onreopen, onmenu, onselect }: Props = $props();

  const PAGE = 20;
  const folds = getContext<ThreadFolds>(THREAD_FOLDS);
  /** Lead threads only: what the group counts and pages by. */
  const top = (g: OriginGroup): number => {
    if (!g.nested) return g.items.length;
    const ids = new Set(g.items.map((s) => s.id));
    return g.items.filter((s) => !ids.has(threadParentId(s) ?? '')).length;
  };
  /** What a folded group's note rolls up: one thread per run (the one that needs
   *  you, else its lead), so it counts runs; an agent's own failure is its run's to handle. */
  const noteItems = (g: OriginGroup): Session[] => {
    if (!g.nested) return g.items;
    const byRun = new Map<string, Session>();
    const ids = new Set(g.items.map((s) => s.id));
    for (const s of g.items) {
      const parent = threadParentId(s);
      const run = parent && ids.has(parent) ? parent : s.id;
      if (!byRun.has(run) || threadNeedsYou(s.id) || (run === s.id && !threadNeedsYou(byRun.get(run)!.id))) byRun.set(run, s);
    }
    return [...byRun.values()];
  };
  /** Newest started first; a run's agents fold under it. */
  const rowsOf = (g: OriginGroup): FamilyRow[] => g.nested
    ? placedRows(g.items, threadParentId, folds.isFolded)
    : g.items.map((session) => ({ session, child: false, kids: [], detached: false }));
  /** The first page, then any later run (whole) with a thread that needs you. */
  const shownRows = (rows: readonly FamilyRow[], max: number): FamilyRow[] => {
    const out = rows.slice(0, max);
    let run: FamilyRow[] = [];
    const flush = (): void => {
      if (run.some((r) => (!r.session.archived && threadNeedsYou(r.session.id)) || r.kids.some(threadNeedsYou))) out.push(...run);
      run = [];
    };
    for (const r of rows.slice(max)) {
      if (!r.child) flush();
      run.push(r);
    }
    flush();
    return out;
  };
  /** The person's own choice per group; unset = folded unless a member needs you. */
  let open = $state<Record<string, boolean>>({});
  const isOpen = (g: OriginGroup): boolean => open[g.key] ?? (filtering || g.items.some((s) => !s.archived && threadNeedsYou(s.id)));
  let limit = $state<Record<string, number>>({});
  let lastReveal: typeof threadsChrome.threadReveal = null;
  $effect(() => {
    const reveal = threadsChrome.threadReveal;
    if (!reveal || reveal === lastReveal) return;
    for (const group of groups) {
      if (!group.items.some((s) => s.id === reveal.id)) continue;
      const index = rowsOf(group).findIndex((r) => r.session.id === reveal.id);
      lastReveal = reveal;
      untrack(() => {
        open = { ...open, [group.key]: true };
        if (index >= (limit[group.key] ?? PAGE)) limit = { ...limit, [group.key]: Math.ceil((index + 1) / PAGE) * PAGE };
      });
      break;
    }
  });
</script>

{#each groups as g (g.key)}
  {@const expanded = isOpen(g)}
  {@const max = limit[g.key] ?? PAGE}
  {@const count = top(g)}
  <section class="og" aria-label={g.label} data-testid="threads-group-{g.key}">
    <div class="side-section-head">
      <button type="button" class="ssh-btn og-toggle" aria-expanded={expanded} onclick={() => (open = { ...open, [g.key]: !expanded })}>
        <span class="og-disclosure"><Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} /></span>
        <span class="ssh-title">{g.label}</span>
        {#if !expanded}<ThreadGroupNote items={noteItems(g)} testid="threads-group-note-{g.key}" />{/if}
        <span class="ssh-count og-count" aria-label={plural(count, g.nested ? 'run' : 'thread')}>{count}</span>
      </button>
    </div>
    {#if expanded}
      {@const rows = rowsOf(g)}
      {@const shown = shownRows(rows, max)}
      <div class="og-list">
        {#each shown as r (r.session.id)}
          {@const s = r.session}
          <ThreadSidebarRow session={s} variant={s.archived ? 'history' : 'active'} child={r.child} {onrowclick} {onreopen} {onmenu} {onselect}
            family={g.nested ? { kids: r.kids, detached: false, folded: folds.isFolded(s.id), ontoggle: () => folds.toggleFamily(s.id) } : undefined} />
        {/each}
        {#if rows.length > shown.length}
          <button type="button" class="btn small ghost og-more" onclick={() => (limit = { ...limit, [g.key]: max + PAGE })}>
            Show more ({rows.length - shown.length})
          </button>
        {/if}
      </div>
    {/if}
  </section>
{/each}

<style>
  .og {
    display: flex;
    flex-direction: column;
  }
  .og-toggle { text-align: start; }
  .og-disclosure { flex: none; }
  .og-list {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .og-more {
    margin: 6px 8px;
  }
</style>
