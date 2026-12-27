<script lang="ts">
  // Personal Agents: the agents and what each is doing, the open agent's one
  // conversation, and a panel about it (Routines · Runs · Memory · Setup).
  //   `#/personal-agents`                — the main agent (a phone: the list)
  //   `#/personal-agents/<agentId>`      — that agent
  //   `#/personal-agents/<agentId>/<tab>` — with the panel open on a tab
  //                                        (routines/activity/memory/about)
  //   `#/personal-agents/rooms`          — agent channels
  // The conversation stays mounted while the panel opens, closes or changes tab.
  import { untrack } from 'svelte';
  import { customizeViewItems } from '../../lib/components/CustomizeViewButton.svelte';
  import { pagePrefs, type ViewCustomization } from '../../lib/stores/pagePrefs.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { AUTOMATE_TASKS_TABS, type AutomateTasksTab } from '../../lib/automateTasksTabs';
  import { personalAgents } from '../../lib/stores/personalAgents.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { router } from '../../lib/router.svelte';
  import { useOwnRouteParts, usePageActive } from '../../lib/pageActive.svelte';
  import { registry } from '../../lib/commands.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import AutomateGuide from '../../lib/components/LazyAutomateGuide.svelte';
  import AutomateGuideButton from '../../lib/components/AutomateGuideButton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import { pageNav } from '../../lib/components/side/pageNav.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { routineLabel } from '../../lib/personalAgentBadges';
  import { agentMenuItems, canEditAgent, toggleAgent } from './agentMenu';
  import { agentDoing } from './agentDoing.svelte';
  import { agentStatusLine, focusAgent, panelTab, railOrder } from './agentHome';
  import { AgentPanelOpen } from './agentPanelOpen.svelte';
  import AgentPanel from './AgentPanel.svelte';
  import AgentRow from './AgentRow.svelte';
  import { MASCOT } from './characters';
  import type { PersonalAgent, RuntimeEvent } from '../../lib/api/types';
  import { onLive } from '../../lib/live';
  import { paListPort } from '../../lib/uiCommands/personalAgentsPort';

  const AgentEditSheetLazy = lazyComponent(() => import('./AgentEditSheet.svelte'));
  // The conversation's intro and composer load separately from the header.
  const ConversationLazy = lazyComponent(() => import('./AgentConversation.svelte'));
  const RoomsLazy = lazyComponent(() => import('./RoomsView.svelte'));
  const QuickCreateLazy = lazyComponent(() => import('./AgentQuickCreate.svelte'));

  const agentsRoute = 'personal-agents/agents';
  /** Narrower than the shared default: the conversation is the page. */
  const PANEL = { default: 320, min: 300, max: Infinity };

  const automateView = {
    pageId: 'personal-agents',
    actions: [
      { id: 'new', label: 'New' },
      { id: 'routines', label: 'Routines' },
      { id: 'history', label: 'History' },
    ],
    defaultActions: ['new'],
    views: AUTOMATE_TASKS_TABS,
    fallbackView: 'agents',
  } satisfies ViewCustomization;

  const pageActive = usePageActive();
  const paParts = useOwnRouteParts('personal-agents', () => router.parts, pageActive);
  const sub = $derived(paParts()[1] ?? '');
  const deepTab = $derived(paParts()[2] ?? '');
  const pinned = $derived(pagePrefs.pinnedActions(automateView.pageId, automateView.defaultActions));
  const landing = $derived.by(() => {
    if (!pageActive() || router.module !== 'personal-agents' || sub) return null;
    return untrack(() => pagePrefs.defaultView(automateView.pageId, automateView.fallbackView, automateView.views));
  });
  const goToTasks = $derived(landing === 'tasks');
  const rooms = $derived(sub === 'rooms' || landing === 'rooms');
  $effect(() => { if (pageActive() && goToTasks) router.replace('scheduled-tasks'); });

  // First-message drafts survive switching agents within this page.
  async function selectTab(id: AutomateTasksTab): Promise<void> {
    const tab = AUTOMATE_TASKS_TABS.find((item) => item.id === id);
    if (!tab) return;
    const path = id === 'agents' ? agentsRoute : tab.route;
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

  let introDrafts = $state<Record<string, string>>({});
  let creating = $state(false);
  let fullCreate = $state(false);
  // Agent UI control (lib/uiCommands/personalAgents.ts) opens the full New-agent sheet.
  $effect(() => paListPort.bind({ openCreate: () => { if (deepTab || rooms) router.go(agentsRoute); fullCreate = true; } }));

  $effect(() => {
    const id = ws.currentId;
    if (!id || goToTasks) return;
    void personalAgents.loadAgents(id);
    void personalAgents.loadThreads(id);
  });
  // Live run / thread events refresh while this page is mounted; agent
  // threads' status (rail presence, Activity) follows the runtime events.
  $effect(() => personalAgents.watch());
  $effect(() => onLive(['agent_runtime_event'], (ev) => {
    personalAgents.applyThreadEvent(ev.event as RuntimeEvent);
    agentDoing.fold(ev.event as RuntimeEvent, (id) => personalAgents.threads.some((t) => t.id === id));
  }));

  // "Main agent" is per (workspace, owner): another member's never leads here.
  const isMain = (id: string) => personalAgents.isMain(id, auth.me?.id);
  const agents = $derived(railOrder(personalAgents.agents, isMain));
  const autonomyLoaded = $derived(agents.length > 0 && agents.every((a) => a.id in personalAgents.autonomyById));
  const primary = $derived(personalAgents.primaryOf(auth.me?.id));
  const hasMain = $derived(!!primary);
  const selected = $derived.by<PersonalAgent | null>(() => {
    return focusAgent(agents, rooms || sub === 'agents' ? '' : sub, primary?.id ?? null);
  });
  const loadError = $derived(personalAgents.agentsError);
  const headerAgent = $derived(ws.currentId && !rooms ? selected : null);

  /** What an agent works on now: its routine or the work handed to it, by
   *  name, else the step its chat is at. */
  function doing(id: string): string | null {
    const run = personalAgents.runsByAgent[id]?.find((r) => r.status === 'running');
    const s = run?.schedule_id ? personalAgents.schedulesByAgent[id]?.find((x) => x.id === run.schedule_id) : undefined;
    if (s) return routineLabel(s.directive);
    const work = personalAgents.delegationsByAgent[id]?.find((d) => d.member_agent_id === id && d.status === 'running');
    if (work) return routineLabel(work.task);
    const chat = personalAgents.threadsOf(id, false).find((t) => t.status === 'working');
    return chat ? agentDoing.of(chat.id) : null;
  }
  const statusOf = (a: PersonalAgent): string =>
    agentStatusLine({ main: isMain(a.id), enabled: a.enabled, presence: personalAgents.presence(a.id), doing: doing(a.id) });
  // A working agent says what it works on: its runs are read when it starts.
  const workingUnread = $derived(agents.filter((a) => personalAgents.runningByAgent[a.id] && !personalAgents.runsByAgent[a.id]).map((a) => a.id).join());
  $effect(() => {
    const ids = workingUnread;
    if (ids) untrack(() => { for (const id of ids.split(',')) void personalAgents.loadRuns(id); });
  });

  // The panel beside the chat: its tab is the route's last part. Opening it
  // or changing tab never replaces the conversation.
  const tab = $derived(panelTab(deepTab));
  const routed = $derived(!rooms && !!deepTab && !!selected);
  const panel = new AgentPanelOpen('otto.pa.side', () => routed, () => (selected ? router.goChecked(`personal-agents/${selected.id}`) : Promise.resolve(false)));
  $effect(() => {
    const id = personalAgents.routineFormFor;
    if (router.module === 'personal-agents' && !goToTasks && id && (tab !== 'routines' || !panel.open || id !== selected?.id)) router.go(`personal-agents/${id}/routines`);
  });

  function select(id: string): void {
    router.go(`personal-agents/${id}`);
  }
  /** On a phone the list is the page until an agent is picked. */
  const phoneOpen = $derived(!rooms && !!sub && sub !== 'agents');

  function openTab(agent: PersonalAgent, slug: string): void {
    router.go(`personal-agents/${agent.id}/${slug}`);
  }

  function agentMenu(): MenuItem[] {
    const agent = headerAgent;
    const items: MenuItem[] = [];
    // The phone's list page carries New agent as its one button.
    if (ws.currentId && !rooms && (!pinned.includes('new') || (viewport.navDrawer && phoneOpen))) items.push({ label: 'New agent…', icon: 'plus', action: () => { creating = true; } });
    if (agent && (!viewport.navDrawer || phoneOpen)) {
      items.push({ label: 'Agent panel', icon: 'panel', hint: '⌥⌘B', checked: panel.open, action: () => panel.toggle() });
      if (!pinned.includes('routines')) items.push({ label: 'Routines', icon: 'calendar', action: () => openTab(agent, 'routines') });
      if (!pinned.includes('history')) items.push({ label: 'History', icon: 'clock', action: () => openTab(agent, 'history') });
      items.push({ label: 'Settings', icon: 'gear', action: () => openTab(agent, 'about') }, { separator: true }, ...agentMenuItems(agent));
    }
    if (items.length) items.push({ separator: true });
    // The list has no header of its own, so the page's ⋯ hides it; "Show Agents" is in the header then.
    if (agent && !viewport.navDrawer && pageNav.toggle && !pageNav.show) items.push({ label: 'Hide Agents', icon: 'sidebar', hint: '⌘B', action: () => pageNav.toggle?.() });
    items.push({ label: 'Customize view', icon: 'sliders', children: customizeViewItems(automateView) });
    return items;
  }

  // ⌘K verbs while the module is open — keyed on the agent list itself (order
  // doesn't matter here), not the rail order that re-sorts per autonomy load.
  $effect(() => {
    if (!pageActive()) return;
    return registry.register('personal-agents', [
      { id: 'personal-agents.new', title: 'New personal agent…', group: 'Personal Agents', keywords: 'create agent assistant schedule', run: () => { creating = true; } },
      { id: 'personal-agents.rooms', title: 'Open agent channels', group: 'Personal Agents', keywords: 'channel agent rooms talk', run: () => router.go('personal-agents/rooms') },
      ...personalAgents.agents.flatMap((a) => [
        { id: `personal-agents.chat.${a.id}`, title: `Chat with ${a.name}`, group: 'Personal Agents', keywords: 'agent message talk', run: () => router.go(`personal-agents/${a.id}`) },
        { id: `personal-agents.open.${a.id}`, title: `${a.name}: settings`, group: 'Personal Agents', detail: 'Personal agent', keywords: 'agent page settings runs routines', run: () => router.go(`personal-agents/${a.id}/about`) },
      ]),
    ]);
  });
</script>

<div class="pa-page">
  <PageHeader title="Personal Agents" more={agentMenu}>
    {#snippet tabs()}
      <Tabs label="Personal agents view" tabs={AUTOMATE_TASKS_TABS} value={rooms ? 'rooms' : 'agents'} onchange={(id) => void selectTab(id)} />
    {/snippet}
    {#snippet actions()}
      {#if headerAgent}
        {@const agent = headerAgent}
        {#if pinned.includes('routines')}
          <button type="button" class="btn small ghost" data-icon="calendar" data-label="Routines" onclick={() => openTab(agent, 'routines')}>Routines</button>
        {/if}
        {#if pinned.includes('history')}
          <button type="button" class="btn small ghost" data-icon="clock" data-label="History" onclick={() => openTab(agent, 'history')}>History</button>
        {/if}
      {:else}
        <AutomateGuideButton current="personal-agents" />
      {/if}
      {#if ws.currentId && !rooms && agents.length > 0 && pinned.includes('new')}
        <button type="button" class="btn small" data-icon="plus" onclick={() => (creating = true)}><Icon name="plus" size={12} /> New agent</button>
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody fill padded={false}>
    {#if !ws.currentId}
      <EmptyState variant="page" icon="user" title="Add a workspace to get started"
        body="Personal agents and their channels belong to a workspace. Add your project folder to create them."
        actionLabel="Add workspace" actionIcon="plus" onaction={() => (ui.newWorkspaceOpen = true)} />
    {:else if rooms}
      {#if RoomsLazy.component}
        {#key ws.currentId}<RoomsLazy.component />{/key}
      {:else}
        <LoadState what="agent channels" variant="page" error={RoomsLazy.error} loading={!RoomsLazy.error} empty onretry={() => RoomsLazy.retry()} />
      {/if}
    {:else}
      <LoadState
        what="personal agents"
        loading={personalAgents.loadingAgents && agents.length === 0}
        error={agents.length === 0 ? loadError : null}
        empty={agents.length === 0}
        variant="page"
        rows={3}
        onretry={() => ws.currentId && void personalAgents.loadAgents(ws.currentId)}
      >
        {#snippet emptyView()}
          <img class="pa-mascot" src={MASCOT.wave} alt="" width="160" height="160" loading="lazy" decoding="async" />
          <EmptyState
            icon="user"
            title="Meet your main agent"
            body="Your main agent is your one point of contact: task it with anything, and it routes the work to the right agent and comes back with what they found."
            actionLabel="Set up your main agent"
            actionIcon="plus"
            variant="page"
            onaction={() => (creating = true)}
          >
            <AutomateGuide current="personal-agents" open />
          </EmptyState>
        {/snippet}
        <ListDetail module="personal-agents" pane="agents" name="Agents" defaultWidth={248} open={phoneOpen} onback={() => router.go(agentsRoute)} title={selected?.name} testid="pa-home">
          {#snippet list()}
            <ListPane count={agents.length} head={false} testid="pa-agents"
              primary={viewport.navDrawer ? { icon: 'plus', label: 'New agent', onclick: () => (creating = true) } : undefined}>
              {#each agents as agent (agent.id)}
                <AgentRow {agent} status={statusOf(agent)} needsYou={personalAgents.presence(agent.id) === 'needs_you'}
                  selected={selected?.id === agent.id} menu={() => agentMenuItems(agent)} onclick={() => select(agent.id)} />
              {/each}
            </ListPane>
          {/snippet}
          <div class="pa-center">
            {#if selected}
              {@const agent = selected}
              {#if ConversationLazy.component}
                {#key agent.id}
                  {@const draftOwner = agent.id}
                  <ConversationLazy.component bind:draft={() => introDrafts[draftOwner] ?? '', (value) => introDrafts[draftOwner] = value} {agent} editable={canEditAgent(agent)} onsetmain={autonomyLoaded && !hasMain ? () => (creating = true) : undefined} onresume={canEditAgent(agent) ? () => void toggleAgent(agent) : undefined} />
                {/key}
              {:else}
                <LoadState what="the conversation" error={ConversationLazy.error} loading={!ConversationLazy.error} empty onretry={() => ConversationLazy.retry()} />
              {/if}
            {:else}
              <EmptyState icon="user" title="Agent not found" body="It may have been deleted, or it belongs to another workspace." actionLabel="Back to your agents" onaction={() => router.go(agentsRoute)} />
            {/if}
          </div>
          {#snippet detail()}
            {#if selected}
              {@const agent = selected}
              <DetailPane control={panel} module="personal-agents" pane="routines" range={PANEL} title={agent.name} menu={() => agentMenuItems(agent)} testid="pa-routines-pane">
                {#key agent.id}<AgentPanel {agent} {tab} />{/key}
              </DetailPane>
            {/if}
          {/snippet}
        </ListDetail>
      </LoadState>
    {/if}

    {#if creating}
      {#if QuickCreateLazy.component}
        <QuickCreateLazy.component
          needsMain={!hasMain}
          oncreated={(a: PersonalAgent) => { creating = false; select(a.id); }}
          onclose={() => (creating = false)}
        />
      {:else}
        <LoadState what="new-agent form" error={QuickCreateLazy.error} loading={!QuickCreateLazy.error} empty onretry={() => QuickCreateLazy.retry()} />
      {/if}
    {/if}
    {#if fullCreate}
      {#if AgentEditSheetLazy.component}
        <AgentEditSheetLazy.component agent={null} onclose={() => (fullCreate = false)} />
      {:else}
        <LoadState what="new-agent form" error={AgentEditSheetLazy.error} loading={!AgentEditSheetLazy.error} empty onretry={() => AgentEditSheetLazy.retry()} />
      {/if}
    {/if}
  </PageBody>
</div>

<style>
  .pa-page { display: flex; flex-direction: column; block-size: 100%; min-block-size: 0; font-variant-numeric: tabular-nums; }
  .pa-page :global(.page-header-bar) { --ph-h: 46px; background: var(--surface); }
  .pa-mascot { display: block; margin: 24px auto 0; }
  /* The list has no header row: its first agent keeps the pane's own margin. */
  .pa-page :global([data-testid='pa-agents']) { padding-block-start: 8px; }
  .pa-center { flex: 1; min-inline-size: 0; display: flex; flex-direction: column; min-block-size: 0; }
</style>
