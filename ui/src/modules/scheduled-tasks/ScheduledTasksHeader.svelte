<script lang="ts">
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { router } from '../../lib/router.svelte';
  import { pagePrefs, type ViewCustomization } from '../../lib/stores/pagePrefs.svelte';
  import { customizeViewItems } from '../../lib/components/CustomizeViewButton.svelte';
  import AutomateGuideButton from '../../lib/components/AutomateGuideButton.svelte';
  import AutomateGuideSheet from '../../lib/automate/AutomateGuideSheet.svelte';
  import type { ScheduledTask } from '../../lib/api/types';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { AUTOMATE_TASKS_TABS, type AutomateTasksTab } from '../../lib/automateTasksTabs';

  let { title, formOpen, formBusy, canEdit, tasks, showNew, onclose, oncreate, onrefresh, automateView }: {
    title: string;
    formOpen: boolean;
    formBusy: boolean;
    canEdit: boolean;
    tasks: ScheduledTask[];
    /** The empty state has its own New task button; anything else shows this one. */
    showNew: boolean;
    onclose: () => void;
    oncreate: () => void;
    onrefresh: () => void;
    automateView: ViewCustomization;
  } = $props();
  let guideOpen = $state(false);

  async function selectTab(id: AutomateTasksTab): Promise<void> {
    const tab = AUTOMATE_TASKS_TABS.find((item) => item.id === id);
    if (!tab) return;
    const path = id === 'agents' ? 'personal-agents/agents' : tab.route;
    if (!(await router.goChecked(path))) return;
    // Wait for the routed header if the other tab lives in a lazy page.
    for (let frame = 0; frame < 60 && location.hash === '#/' + path; frame++) {
      await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
      const focus = document.activeElement;
      if (focus !== document.body && !focus?.closest('[aria-label="Personal agents view"]')) return;
      const selected = Array.from(document.querySelectorAll<HTMLElement>(
        '[aria-label="Personal agents view"] [role="tab"][aria-selected="true"]'
      )).find((el) => el.textContent?.trim() === tab.label && el.offsetParent);
      if (selected) { selected.focus({ preventScroll: true }); return; }
    }
  }

  const pinned = $derived(pagePrefs.pinnedActions(automateView.pageId, automateView.defaultActions));
  const openRoutines = () => router.go('personal-agents/agents/routines');
  const historyItems = (): MenuItem[] => tasks.map((task) => ({
    label: task.name, icon: 'clock', action: () => router.go(`scheduled-tasks/${task.id}`),
  }));

  function more(): MenuItem[] {
    const items: MenuItem[] = [{ label: 'Refresh', icon: 'refresh', action: onrefresh }];
    if (canEdit && !pinned.includes('new')) items.push({ label: 'New task', icon: 'plus', action: oncreate });
    if (!pinned.includes('routines')) items.push({ label: 'Agent routines', icon: 'calendar', action: openRoutines });
    if (tasks.length && !pinned.includes('history')) items.push({ label: 'Task history', icon: 'clock', children: historyItems() });
    items.push(
      { label: 'Customize view', icon: 'sliders', children: customizeViewItems(automateView) },
      { label: 'Which automation should I use?', icon: 'info', action: () => { guideOpen = true; } },
    );
    return items;
  }
</script>

<PageHeader {title} more={!formOpen && ws.currentId ? more : undefined}>
  {#snippet leading()}
    {#if formOpen}
      <button type="button" class="icon-btn" title="Back to scheduled tasks" aria-label="Back to scheduled tasks" disabled={formBusy} onclick={onclose}>
        <Icon name="chevronLeft" size={14} />
      </button>
    {/if}
  {/snippet}
  {#snippet tabs()}
    {#if !formOpen}<Tabs label="Personal agents view" tabs={AUTOMATE_TASKS_TABS} value="tasks" onchange={(id) => void selectTab(id)} />{/if}
  {/snippet}
  {#snippet actions()}
    {#if formOpen}
      <AutomateGuideButton current="scheduled-tasks" />
    {:else}
      {#if ws.currentId}
        {#if pinned.includes('routines')}
          <button type="button" class="icon-btn" aria-label="Agent routines" title="Agent routines" data-icon="calendar" onclick={openRoutines}><Icon name="calendar" size={14} /></button>
        {/if}
        {#if tasks.length && pinned.includes('history')}
          <button type="button" class="icon-btn" aria-label="Task history" title="Task history" data-icon="clock" aria-haspopup="menu" onclick={(event) => ctxMenu.show(event, historyItems())}><Icon name="clock" size={14} /></button>
        {/if}
        {#if canEdit && showNew && pinned.includes('new')}
          <button type="button" class="btn small primary" onclick={oncreate}><Icon name="plus" size={12} /> New task</button>
        {/if}
      {/if}
    {/if}
  {/snippet}
</PageHeader>
{#if guideOpen}<AutomateGuideSheet current="scheduled-tasks" onclose={() => (guideOpen = false)} />{/if}
