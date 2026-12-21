<script lang="ts">
  // Personal Agents module — conversation-first Focus home. Routes:
  //   `#/personal-agents`                — the home on the main agent
  //   `#/personal-agents/<agentId>`      — the home on that agent
  //   `#/personal-agents/<agentId>/<tab>` — a contextual sheet
  //                                        (general/routines/history/…)
  //   `#/personal-agents/rooms`          — agent channels
  // The home keeps one conversation mounted while route-backed sheets show
  // routines, history or settings. The roster lives in the labelled switcher.
  import { untrack } from 'svelte';
  import CustomizeViewButton from '../../lib/components/CustomizeViewButton.svelte';
  import { pagePrefs, type ViewCustomization } from '../../lib/stores/pagePrefs.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import { AUTOMATE_TASKS_TABS, type AutomateTasksTab } from '../../lib/automateTasksTabs';
  import { personalAgents } from '../../lib/stores/personalAgents.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { router } from '../../lib/router.svelte';
  import { registry } from '../../lib/commands.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import AutomateGuide from '../../lib/components/LazyAutomateGuide.svelte';
  import AutomateGuideButton from '../../lib/components/AutomateGuideButton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { confirmRunAndDeliver } from '../../lib/confirmOutward';
  import { personalAgentsApi } from '../../lib/api/personalAgents';
  import { routineLabel } from '../../lib/personalAgentBadges';
  import { focusAgent, railOrder } from './agentHome';
  import { confirmDeleteAgent } from './confirmDelete';
  import { confirmResume, confirmRoutineRun } from './routineDelivery';
  import AgentAvatar from './AgentAvatar.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  const AgentCapabilityStripLazy = lazyComponent(() => import('./AgentCapabilityStrip.svelte'));
  import { MASCOT } from './characters';
  import type { PersonalAgent, PersonalAgentSchedule, RuntimeEvent } from '../../lib/api/types';
  import { onLive } from '../../lib/live';
  import { paListPort } from '../../lib/uiCommands/personalAgentsPort';

  const AgentEditSheetLazy = lazyComponent(() => import('./AgentEditSheet.svelte'));
  const AgentPageLazy = lazyComponent(() => import('./AgentPage.svelte'));
  // The Routines pane and the quick create carry the personality / template
  // catalogs: loaded when first shown, never with the page.
  const SidePanelLazy = lazyComponent(() => import('./AgentSidePanel.svelte'));
  // The conversation's intro and composer load separately from the header.
  const ConversationLazy = lazyComponent(() => import('./AgentConversation.svelte'));
  const ChannelHistoryLazy = lazyComponent(() => import('./ChannelHistory.svelte'));
  let showChannels = $state(false);
  const RoomsLazy = lazyComponent(() => import('./RoomsView.svelte'));
  const QuickCreateLazy = lazyComponent(() => import('./AgentQuickCreate.svelte'));

  const agentsRoute = 'personal-agents/agents';

  const automateView = {
    pageId: 'personal-agents',
    actions: [
      { id: 'new', label: 'New' },
      { id: 'routines', label: 'Routines' },
      { id: 'history', label: 'History' },
    ],
    defaultActions: ['new', 'routines', 'history'],
    views: AUTOMATE_TASKS_TABS,
    fallbackView: 'agents',
  } satisfies ViewCustomization;

  const sub = $derived(router.parts[1] ?? '');
  const deepTab = $derived(router.parts[2] ?? '');
  const pinned = $derived(pagePrefs.pinnedActions(automateView.pageId, automateView.defaultActions));
  const landing = $derived.by(() => {
    if (router.module !== 'personal-agents' || sub) return null;
    return untrack(() => pagePrefs.defaultView(automateView.pageId, automateView.fallbackView, automateView.views));
  });
  const goToTasks = $derived(landing === 'tasks');
  const rooms = $derived(sub === 'rooms' || landing === 'rooms');
  $effect(() => { if (goToTasks) router.replace('scheduled-tasks'); });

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
  $effect(() => onLive(['agent_runtime_event'], (ev) => personalAgents.applyThreadEvent(ev.event as RuntimeEvent)));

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
  const presence = $derived(headerAgent ? personalAgents.presence(headerAgent.id) : null);
  const STATUS = { needs_you: 'Needs you', working: 'Working…', idle: 'Active' };

  function canEdit(agent: PersonalAgent): boolean {
    const role = ws.workspaceById.get(agent.workspace_id)?.my_role ?? 'viewer';
    return auth.can('scheduled_tasks', 'edit') && (auth.isRoot || ['editor', 'admin'].includes(role));
  }

  // Routines (the Detail pane) and the History / Settings sheet are
  // route-backed. Opening one never replaces the conversation.
  const routinesOpen = $derived(!rooms && ['routines', 'schedules'].includes(deepTab));
  const historyOpen = $derived(!rooms && ['history', 'activity', 'runs'].includes(deepTab));
  $effect(() => {
    const id = personalAgents.routineFormFor;
    if (router.module === 'personal-agents' && !goToTasks && id && (!routinesOpen || id !== selected?.id)) router.go(`personal-agents/${id}/routines`);
  });
  function closeSheet(): void {
    if (selected) router.go(`personal-agents/${selected.id}`);
  }
  function chooseAgent(event: MouseEvent): void {
    ctxMenu.showAt(event.currentTarget as HTMLElement, [
      ...agents.map((a) => ({
        label: `${a.name}${isMain(a.id) ? ' · Main agent' : ''}${!a.enabled ? ' · Paused' : personalAgents.presence(a.id) === 'needs_you' ? ' · Needs you' : personalAgents.presence(a.id) === 'working' ? ' · Working' : ''}`,
        icon: a.id === selected?.id ? 'check' as const : 'user' as const,
        action: () => select(a.id),
      })),
    ]);
  }

  function select(id: string): void {
    router.go(`personal-agents/${id}`);
  }

  function toggleRoutines(agent: PersonalAgent): void {
    router.go(routinesOpen ? `personal-agents/${agent.id}` : `personal-agents/${agent.id}/routines`);
  }

  async function toggleAgent(agent: PersonalAgent): Promise<void> {
    const enable = !agent.enabled;
    if (enable) {
      const schedules = personalAgents.schedulesByAgent[agent.id] ?? await personalAgentsApi.schedules(agent.id).catch(() => null);
      if (!schedules) {
        toasts.error(`Couldn’t resume ${agent.name}`, 'Its routines couldn’t be read, so where they post is unknown. Try again.');
        return;
      }
      if (!(await confirmResume(agent.name, schedules, agent.delivery))) return;
    }
    try {
      await personalAgents.setEnabled(agent.id, enable);
    } catch (e) {
      toasts.error(enable ? `Couldn’t resume ${agent.name}` : `Couldn’t pause ${agent.name}`, loadErrorText(e));
    }
  }

  async function runNow(agent: PersonalAgent, routine?: PersonalAgentSchedule): Promise<void> {
    const name = routine ? routineLabel(routine.directive) : agent.name;
    const confirmed = routine
      ? await confirmRoutineRun(`${agent.name} · ${name}`, routine, agent.delivery)
      : await confirmRunAndDeliver(name, agent.delivery);
    if (!confirmed) return;
    try {
      await personalAgents.runNow(agent.id, routine?.id);
      toasts.success(`${name} is running`, 'Its result is posted into this chat when it finishes.');
    } catch (e) {
      toasts.error(`Couldn’t run ${name}`, loadErrorText(e));
    }
  }

  function agentMenu(): MenuItem[] {
    const agent = headerAgent;
    const items: MenuItem[] = [];
    if (ws.currentId && !pinned.includes('new')) items.push({ label: 'New agent…', icon: 'plus', action: () => { creating = true; } });
    if (!agent) return items;
    if (!pinned.includes('routines')) items.push({ label: 'Routines', icon: 'calendar', action: () => toggleRoutines(agent) });
    if (!pinned.includes('history')) items.push({ label: 'History', icon: 'clock', action: () => router.go(`personal-agents/${agent.id}/history`) });
    const editable = canEdit(agent);
    if (editable) {
      const routines = (personalAgents.schedulesByAgent[agent.id] ?? []).map((routine) => ({
        label: `Run “${routineLabel(routine.directive)}” now`,
        icon: 'play',
        action: () => void runNow(agent, routine),
      }));
      items.push(
        routines.length > 1 ? { label: 'Run a routine now…', icon: 'play', children: routines }
          : routines[0] ?? { label: 'Run now', icon: 'play', action: () => void runNow(agent) },
        { label: agent.enabled ? 'Pause' : 'Resume', icon: agent.enabled ? 'pause' : 'refresh', action: () => void toggleAgent(agent) },
      );
    }
    if (!viewport.isDesktop) items.push({ label: 'Settings', icon: 'gear', action: () => router.go(`personal-agents/${agent.id}/about`) });
    if (agent.chat_session_id) {
      items.push({ label: 'Open chat in Threads', icon: 'threads', action: () => router.go(`threads/${agent.chat_session_id}`) });
    }
    if (items.length) items.push({ separator: true });
    items.push(
      { label: 'Scheduled tasks', icon: 'calendar', action: () => router.go('scheduled-tasks') },
      { label: 'Agent channels', icon: 'threads', action: () => router.go('personal-agents/rooms') },
    );
    if (editable) items.push({ separator: true }, { label: 'Delete…', icon: 'trash', danger: true, action: () => void remove(agent) });
    return items;
  }

  // ⌘K verbs while the module is open — keyed on the agent list itself (order
  // doesn't matter here), not the rail order that re-sorts per autonomy load.
  $effect(() =>
    registry.register('personal-agents', [
      { id: 'personal-agents.new', title: 'New personal agent…', group: 'Personal Agents', keywords: 'create agent assistant schedule', run: () => { creating = true; } },
      { id: 'personal-agents.rooms', title: 'Open agent channels', group: 'Personal Agents', keywords: 'channel agent rooms talk', run: () => router.go('personal-agents/rooms') },
      ...personalAgents.agents.flatMap((a) => [
        { id: `personal-agents.chat.${a.id}`, title: `Chat with ${a.name}`, group: 'Personal Agents', keywords: 'agent message talk', run: () => router.go(`personal-agents/${a.id}`) },
        { id: `personal-agents.open.${a.id}`, title: `${a.name}: settings`, group: 'Personal Agents', detail: 'Personal agent', keywords: 'agent page settings runs routines', run: () => router.go(`personal-agents/${a.id}/about`) },
      ]),
    ]),
  );

  async function remove(a: PersonalAgent): Promise<void> {
    if (!(await confirmDeleteAgent(a, !!personalAgents.autonomyById[a.id]?.primary))) return;
    try {
      await personalAgents.remove(a.id);
      toasts.success(`Deleted ${a.name}`);
      router.go(agentsRoute);
    } catch (e) {
      toasts.error(`Couldn’t delete ${a.name}`, loadErrorText(e));
    }
  }
</script>

{#snippet agentTitle()}
  {#if headerAgent}
    <button type="button" class="btn small ghost agent-switcher" aria-label="Switch agent, current {headerAgent.name}" title="Switch agent" aria-haspopup="menu" onclick={chooseAgent} data-testid="pa-agent-switcher">
      <AgentAvatar avatar={headerAgent.avatar} name={headerAgent.name} size={24} state={headerAgent.enabled ? presence : null} />
      <span class="ellipsis" dir="auto">{headerAgent.name}</span><Icon name="chevronDown" size={12} />
    </button>
  {/if}
{/snippet}

<div class="pa-page">
  <PageHeader
    title={headerAgent?.name ?? (rooms ? 'Agent Channels' : 'Personal Agents')}
    subtitle={headerAgent && presence ? (headerAgent.enabled ? `${isMain(headerAgent.id) ? 'Main agent · ' : ''}${STATUS[presence]}` : 'Paused') : undefined}
    titleContent={headerAgent ? agentTitle : undefined}
    more={headerAgent || (!rooms && ws.currentId && !pinned.includes('new')) ? agentMenu : undefined}
  >
    {#snippet tabs()}
      <Tabs label="Personal agents view" tabs={AUTOMATE_TASKS_TABS} value={rooms ? 'rooms' : 'agents'} onchange={(id) => void selectTab(id)} />
    {/snippet}
    {#snippet actions()}
      <CustomizeViewButton {...automateView} />
      {#if headerAgent}
        {@const agent = headerAgent}
        {#if pinned.includes('routines')}
        <button type="button" class={viewport.isPhone ? 'icon-btn' : 'btn small ghost'} data-icon="calendar" data-label="Routines" data-overflow="1" data-testid="pa-panel-toggle" aria-pressed={routinesOpen} aria-label="Routines" title="Routines (⌥⌘B)" onclick={() => toggleRoutines(agent)}>
          {#if viewport.isPhone}<Icon name="calendar" size={14} />{:else}Routines{/if}
        </button>
        {/if}
        {#if pinned.includes('history')}
        <button type="button" class={viewport.isPhone ? 'icon-btn' : 'btn small ghost'} data-icon="clock" aria-pressed={historyOpen} data-label="History" aria-label="History" title="History" onclick={() => router.go(`personal-agents/${agent.id}/history`)}>
          {#if viewport.isPhone}<Icon name="clock" size={14} />{:else}History{/if}
        </button>
        {/if}
        {#if viewport.isDesktop}
          <button type="button" class="icon-btn" aria-label="Settings for {agent.name}" title="Settings" data-icon="gear" data-label="Settings" data-overflow="-1" onclick={() => router.go(`personal-agents/${agent.id}/about`)}><Icon name="gear" size={14} /></button>
        {/if}
      {:else}
        {#if rooms && ws.currentId && auth.can('agents', 'view')}
          <button type="button" class="btn small ghost" data-icon="clock" data-label="Relay history" onclick={() => showChannels = true}>Relay history</button>
        {/if}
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
        <div class="pa-home">
          {#if agents.length > 1}
            <nav class="agent-index" aria-label="Personal agents">
              <h2>Agents</h2>
              {#each agents as agent (agent.id)}
                <button type="button" class="agent-row" aria-current={selected?.id === agent.id ? 'page' : undefined} onclick={() => select(agent.id)}>
                  <AgentAvatar avatar={agent.avatar} name={agent.name} size={22} state={agent.enabled ? personalAgents.presence(agent.id) : null} />
                  <span class="ellipsis" dir="auto">{agent.name}</span>
                </button>
              {/each}
            </nav>
          {/if}
          <div class="pa-center">
            {#if selected}
              {@const agent = selected}
              {#if ConversationLazy.component}
                {#key agent.id}
                  {@const draftOwner = agent.id}
                  <ConversationLazy.component bind:draft={() => introDrafts[draftOwner] ?? '', (value) => introDrafts[draftOwner] = value} {agent} onsetmain={autonomyLoaded && !hasMain ? () => (creating = true) : undefined} onresume={canEdit(agent) ? () => void toggleAgent(agent) : undefined} />
                {/key}
              {:else}
                <LoadState what="the conversation" error={ConversationLazy.error} loading={!ConversationLazy.error} empty onretry={() => ConversationLazy.retry()} />
              {/if}
            {:else}
              <EmptyState icon="user" title="Agent not found" body="It may have been deleted, or it belongs to another workspace." actionLabel="Back to your agents" onaction={() => router.go(agentsRoute)} />
            {/if}
          </div>
          {#if selected}
            {@const agent = selected}
            <DetailPane
              module="personal-agents"
              pane="routines"
              title="Routines"
              open={routinesOpen}
              onclose={closeSheet}
              ontoggle={() => toggleRoutines(agent)}
              testid="pa-routines-pane"
            >
              <LazyMount lazy={AgentCapabilityStripLazy} what="agent capabilities" variant="compact" props={{ agent, autonomy: personalAgents.autonomyById[agent.id], schedules: personalAgents.schedulesByAgent[agent.id] ?? [] }} />
              {#if SidePanelLazy.component}
                {#key agent.id}<SidePanelLazy.component {agent} />{/key}
              {:else}
                <LoadState what="routines" error={SidePanelLazy.error} loading={!SidePanelLazy.error} empty onretry={() => SidePanelLazy.retry()} />
              {/if}
            </DetailPane>
          {/if}
        </div>
      </LoadState>
    {/if}

    {#if rooms && ws.currentId && showChannels && auth.can('agents', 'view')}
      <Modal title="Slack and Telegram relay history" width={680} onclose={() => showChannels = false}>
        {#key ws.currentId}<LazyMount lazy={ChannelHistoryLazy} what="relay history" variant="compact" props={{ workspace: ws.currentId }} />{/key}
      </Modal>
    {/if}
    {#if !rooms && deepTab && selected && !routinesOpen}
      <Modal title={`${historyOpen ? 'History' : 'Settings'} · ${selected.name}`} width={820} onclose={closeSheet}>
        {#if AgentPageLazy.component}
          {#key selected.id}<AgentPageLazy.component agentId={selected.id} embedded />{/key}
        {:else}
          <LoadState what="agent settings" error={AgentPageLazy.error} loading={!AgentPageLazy.error} empty onretry={() => AgentPageLazy.retry()} />
        {/if}
      </Modal>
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
  @media (max-width: 640px) {
    .pa-page :global(.page-header-bar .otab) { min-block-size: 44px; }
  }
  .pa-page :global(.page-header-bar) { --ph-h: 46px; background: var(--surface); }
  .pa-page :global(.otab.on) { background: var(--accent-soft); color: var(--accent-text); border-block-end-color: transparent; border-radius: var(--radius-s); }
  .pa-page :global(.ph-title), .agent-switcher { font-size: var(--fs-xl); font-weight: 600; }
  .agent-switcher { min-inline-size: 0; max-inline-size: 260px; }
  .agent-index {
    flex: 0 0 clamp(152px, 17%, 208px);
    overflow-y: auto;
    border-inline-end: 1px solid var(--separator);
    background: var(--surface);
  }
  .agent-index h2 {
    margin: 0;
    padding: var(--sp-5) var(--sp-4);
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-xs);
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--text-dim);
  }
  .agent-row {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    inline-size: 100%;
    min-block-size: 40px;
    padding: var(--sp-3) var(--sp-4);
    border: 0;
    border-block-end: 1px solid var(--separator);
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .agent-row:hover { background: var(--hover); }
  .agent-row[aria-current] { background: var(--accent-soft); color: var(--accent-text); font-weight: 600; }
  .agent-row:focus-visible { outline-offset: -2px; }
  @media (max-width: 1024px) { .agent-index { display: none; } }
  @media (max-width: 640px) {
    .agent-switcher { max-inline-size: 100%; gap: 4px; padding-inline: 2px; }
  }
  .pa-mascot { display: block; margin: 24px auto 0; }
  .pa-home {
    position: relative; display: flex; flex: 1; min-block-size: 0; block-size: 100%;
    background: var(--bg);
  }
  .pa-center { flex: 1; min-inline-size: 0; display: flex; flex-direction: column; min-block-size: 0; }
</style>
