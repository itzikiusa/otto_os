<script lang="ts">
  // The Threads sidebar's folded groups for threads the person did not start
  // here (threadOrigins.ts): "Agent runs" (a personal agent's routine runs)
  // and the helpers other modules embed ("Pull requests", "Connections", …).
  // Folded by default with a count; open, the newest 20, then "Show more".
  // A member that needs you opens its group (once: a person who folds it
  // again keeps it folded) and a folded group says so beside its count.
  import { untrack } from 'svelte';
  import { threadsChrome } from './threadsChrome.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import type { Session } from '../../lib/api/types';
  import ThreadGroupNote from './ThreadGroupNote.svelte';
  import ThreadSidebarRow from './ThreadSidebarRow.svelte';
  import { threadNeedsYou } from './threadNav.svelte';
  import type { OriginGroup } from './threadOrigins';

  interface Props {
    groups: OriginGroup[];
    onrowclick: (e: MouseEvent, s: Session) => void;
    onreopen: (s: Session, beside: boolean) => void;
    onmenu: (e: MouseEvent, s: Session) => void;
    onselect?: () => void;
  }
  let { groups, onrowclick, onreopen, onmenu, onselect }: Props = $props();

  const PAGE = 20;
  /** The person's own choice per group; unset = folded unless a member needs you. */
  let open = $state<Record<string, boolean>>({});
  const isOpen = (g: OriginGroup): boolean => open[g.key] ?? g.items.some((s) => !s.archived && threadNeedsYou(s.id));
  let limit = $state<Record<string, number>>({});
  let lastReveal: typeof threadsChrome.threadReveal = null;
  $effect(() => {
    const reveal = threadsChrome.threadReveal;
    if (!reveal || reveal === lastReveal) return;
    for (const group of groups) {
      const index = group.items.findIndex((s) => s.id === reveal.id);
      if (index < 0) continue;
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
  <section class="og" aria-label={g.label} data-testid="threads-group-{g.key}">
    <div class="side-section-head">
      <button type="button" class="ssh-btn og-toggle" aria-expanded={expanded} onclick={() => (open = { ...open, [g.key]: !expanded })}>
        <span class="og-disclosure"><Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} /></span>
        <span class="ssh-title">{g.label}</span>
        {#if !expanded}<ThreadGroupNote items={g.items} testid="threads-group-note-{g.key}" />{/if}
        <span class="ssh-count og-count" aria-label="{g.items.length} threads">{g.items.length}</span>
      </button>
    </div>
    {#if expanded}
      <div class="og-list">
        {#each g.items.slice(0, max) as s (s.id)}
          <ThreadSidebarRow session={s} variant={s.archived ? 'history' : 'active'} {onrowclick} {onreopen} {onmenu} {onselect} />
        {/each}
        {#if g.items.length > max}
          <button type="button" class="btn small ghost og-more" onclick={() => (limit = { ...limit, [g.key]: max + PAGE })}>
            Show more ({g.items.length - max})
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
