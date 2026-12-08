<script lang="ts">
  // "Run on…" saved target groups: pick a saved set of targets in one click,
  // save the current selection under a name, or delete one. Per workspace, in
  // localStorage; a member connection deleted since is dropped, never run on.
  import Icon from '../../lib/components/Icon.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { plural } from '../../lib/plural';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { groupsKey, liveGroup, readGroups, withGroup, type TargetGroup, type TargetSelection } from './multi-run';

  interface Props {
    selection: TargetSelection;
    /** Ids of the connections a group may target (same engine, still there). */
    live: string[];
    onapply: (s: TargetSelection) => void;
  }
  let { selection, live, onapply }: Props = $props();

  const key = $derived(groupsKey(ws.currentId ?? ''));
  let groups = $state.raw<TargetGroup[]>([]);
  $effect(() => {
    groups = readGroups(localStorage.getItem(key));
  });
  function store(next: TargetGroup[]): void {
    groups = next;
    localStorage.setItem(key, JSON.stringify(next));
  }

  async function saveAs(): Promise<void> {
    const name = (await confirmer.promptText('Pick these targets again in one click from Groups.', {
      title: 'Save targets as a group',
      confirmLabel: 'Save',
      placeholder: 'All staging shards',
    }))?.trim();
    if (name) store(withGroup(groups, { name, ...$state.snapshot(selection) }));
  }

  function open(e: MouseEvent): void {
    const ids = new Set(live);
    const items: MenuItem[] = groups.map((g) => {
      const s = liveGroup(g, ids);
      const gone = g.order.length - s.order.length;
      return {
        label: g.name,
        hint: plural(s.order.length, 'connection'),
        disabled: s.order.length === 0,
        title: gone > 0 ? `Skips ${plural(gone, 'member')} deleted or on another engine` : undefined,
        action: () => onapply(s),
      };
    });
    if (items.length === 0) items.push({ label: 'No saved groups yet', disabled: true });
    items.push(
      { separator: true },
      { label: 'Save selection as…', icon: 'plus', disabled: selection.order.length === 0, action: () => void saveAs() },
    );
    if (groups.length > 0) {
      items.push({
        label: 'Delete a group',
        icon: 'trash',
        children: groups.map((g) => ({ label: g.name, danger: true, action: () => store(groups.filter((x) => x !== g)) })),
      });
    }
    ctxMenu.show(e, items);
  }
</script>

<button class="btn small ghost" onclick={open} aria-haspopup="menu" title="Saved target groups">
  Groups <Icon name="more" size={12} />
</button>
