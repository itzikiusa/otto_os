<script module lang="ts">
  import type { IconName } from '../../lib/components/Icon.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';

  export type AgentToolbarAction = MenuItem & { id: string; label: string; icon: IconName; action: () => void };
  /** Who waits next: how many wait in all, and the workspace of the first. */
  export interface NextWaiting { count: number; where: string | null }
</script>

<script lang="ts">
  import { customizeViewItems, type ViewCustomization } from '../../lib/components/CustomizeViewButton.svelte';
  import ComputerSelector from '../../lib/components/ComputerSelector.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { pageNav } from '../../lib/components/side/pageNav.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { pagePrefs } from '../../lib/stores/pagePrefs.svelte';
  import { agentsInboxState } from '../../lib/stores/agentsInboxState.svelte';

  /** `layoutItems`: what else One and Tiles can do (free layout, presets). */
  let { view, controls, layoutItems, next, showComputer }: {
    showComputer: boolean;
    view: ViewCustomization;
    controls: AgentToolbarAction[];
    layoutItems: MenuItem[];
    next: NextWaiting;
  } = $props();
  const NEXT = 'next-needs-you';
  const pinned = $derived(pagePrefs.pinnedActions(view.pageId, view.defaultActions ?? []));
  const pinnedSet = $derived(new Set(pinned));
  const nextControl = $derived(pinnedSet.has(NEXT) ? controls.find((c) => c.id === NEXT) : undefined);
  const other = $derived(controls.filter(({ id }) => !pinnedSet.has(id)));

  // The shell's TabBar owns Agents' top row. Host the module's controls there
  // without adding another toolbar: "Next that needs you" after One | Tiles,
  // the rest after New session.
  function mountAfter(selector: string) {
    return (node: HTMLElement): (() => void) => {
      const anchor = node.closest('[data-shell-center]')?.querySelector(`:scope > .tabbar > ${selector}`);
      if (!anchor) return () => {};
      anchor.after(node);
      return () => node.remove();
    };
  }
  const afterViews = mountAfter('.view-toggle');
  const afterNew = mountAfter('.new-tab[aria-keyshortcuts]');

  // The list has no header row, so what it can do is here too.
  function listItems(): MenuItem[] {
    const toggle = pageNav.toggle;
    return [
      ...(agentsInboxState.listMenu?.() ?? []),
      ...(toggle ? [{ label: pageNav.show ? 'Show Sessions' : 'Hide Sessions', icon: 'sidebar', hint: '⌘B', action: toggle }] : []),
    ];
  }
  function openActions(e: MouseEvent): void {
    const list = listItems();
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      ...other,
      ...(other.length && layoutItems.length ? [{ separator: true }] : []),
      ...layoutItems,
      ...(list.length ? [{ separator: true }, ...list] : []),
      { separator: true },
      { label: 'Customize view', icon: 'sliders', children: customizeViewItems(view) },
    ], { align: 'end' });
  }
</script>

<div class="agents-next" {@attach afterViews}>
  {#if nextControl}
    <button type="button" class="btn small" data-testid="agents-next-needs-you" title="Go to the next session that needs you (⌥⌘N)"
      aria-label={next.count ? `Next that needs you, ${next.count} waiting` : 'Next that needs you'} onclick={nextControl.action}>
      {#if next.count}<span class="an-count num">{next.count}</span>{:else}<Icon name="hand" size={14} />{/if}
      <span class="an-label">Next that needs you</span>
    </button>
    {#if next.where}<span class="an-where ellipsis" dir="auto" title="The next one is in {next.where}" data-testid="agents-next-where">in {next.where}</span>{/if}
  {/if}
</div>
<div class="agents-toolbar" {@attach afterNew}>
  {#if showComputer}<ComputerSelector mode="sessions" />{/if}
  {#each controls as control (control.id)}
    {#if control.id !== NEXT && pinnedSet.has(control.id)}
      <button type="button" class="icon-btn" aria-label={control.label} title={control.label}
        aria-pressed={control.checked} disabled={control.disabled} onclick={control.action}>
        <Icon name={control.icon} size={16} />
      </button>
    {/if}
  {/each}
  <button type="button" class="icon-btn" aria-label="Agents actions" title="Agents actions" aria-haspopup="menu" onclick={openActions}>
    <Icon name="more" size={16} />
  </button>
</div>

<style>
  .agents-toolbar, .agents-next { display: flex; align-items: center; gap: var(--sp-2); flex: none; }
  .agents-next { min-inline-size: 0; flex: 0 1 auto; }
  .agents-next > button { flex: none; }
  .an-count {
    min-inline-size: 18px;
    padding-inline: var(--sp-2);
    border-radius: var(--radius-l);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-xs);
    font-weight: 600;
    text-align: center;
  }
  .an-where { min-inline-size: 0; max-inline-size: 180px; color: var(--text-dim); font-size: var(--fs-s); }
  .agents-toolbar :global(.icon-btn) { inline-size: var(--chrome-control-h); block-size: var(--chrome-control-h); }
  .agents-toolbar :global(.icon-btn[aria-pressed='true']) { background: var(--sel-fill); color: var(--text); }
  @container tabbar (max-width: 900px) {
    .an-where { display: none; }
  }
  @container tabbar (max-width: 760px) {
    .an-label { display: none; }
  }
  /* The shell owns the session bar. These styles apply when Agents' toolbar
     is mounted in it. */
  :global(.tabbar):has(> .agents-toolbar) {
    gap: var(--sp-3);
    background: var(--surface);
  }
</style>
