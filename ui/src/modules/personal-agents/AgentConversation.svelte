<!--
  The center of the Personal Agents home: the selected agent's ONE continuous
  conversation. Header: avatar, name, status (a paused agent gets a calm
  banner with Resume — its routines don't run), the side-panel toggle and ⋯.
  Hand-offs it led show as live chips above the chat. Before the first
  message the intro shows a ready composer; the "Try asking" chips prefill it
  (no tokens are spent until you send).
-->
<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import { leadLine } from '../../lib/plainText';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import AutomateTasksTabs from '../../lib/components/AutomateTasksTabs.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { api } from '../../lib/api/client';
  import { personalAgentsApi } from '../../lib/api/personalAgents';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { confirmRunAndDeliver } from '../../lib/confirmOutward';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { copyText } from '../../lib/clipboard';
  import { personalAgents } from '../../lib/stores/personalAgents.svelte';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import type { PersonalAgent, PersonalAgentRun, PersonalAgentSchedule } from '../../lib/api/types';
  import { confirmResume, confirmRoutineRun } from './routineDelivery';
  import AgentAvatar from './AgentAvatar.svelte';
  import AgentCapabilityStrip from './AgentCapabilityStrip.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { now } from '../../lib/stores/now.svelte';
  import { routineLabel } from '../../lib/personalAgentBadges';

  const ReportLazy = lazyComponent(() => import('../../lib/components/RunReport.svelte'));
  const ChatLazy = lazyComponent(() => import('./AgentChat.svelte'));
  import { introLine, starterPrompts } from './agentHome';

  interface Props {
    agent: PersonalAgent;
    draft?: string;
    onchooseagent: (event: MouseEvent) => void;
    ondelete: (a: PersonalAgent) => void;
  }
  let { agent, draft = $bindable(''), onchooseagent, ondelete }: Props = $props();

  onMount(() => toasts.setPhoneLift(104));

  const main = $derived(!!personalAgents.autonomyById[agent.id]?.primary);
  const presence = $derived(personalAgents.presence(agent.id));
  /** A routine (or Run now) in progress — its result card lands in this chat. */
  const routineRunning = $derived(
    !!personalAgents.runningByAgent[agent.id] || !!personalAgents.runsByAgent[agent.id]?.some((r) => r.status === 'running'),
  );
  /** The routine a running run serves, by name (null for a run with none). */
  const runningName = $derived.by(() => {
    const r = personalAgents.runsByAgent[agent.id]?.find((x) => x.status === 'running');
    const s = r?.schedule_id ? (personalAgents.schedulesByAgent[agent.id] ?? []).find((x) => x.id === r.schedule_id) : undefined;
    return s ? routineLabel(s.directive) : null;
  });
  /** A routine whose time has come but the scheduler's minute tick hasn't
   *  started yet (up to ~1 min) — say so, so 09:00 never looks idle. Bounded
   *  to 3 min past due so a stale next-run can't pin it. */
  const startingRoutine = $derived.by(() => {
    if (!agent.enabled) return null;
    const s = personalAgents.startingRoutine(agent.id, now());
    return s ? routineLabel(s.directive) : null;
  });
  /** Open hand-offs this agent led, plus the ones that ended in the last day
   *  (running, then not yet reported back, first — never buried by the cap). */
  const handoffs = $derived(
    (personalAgents.delegationsByAgent[agent.id] ?? [])
      .filter((d) => d.lead_agent_id === agent.id)
      .filter((d) => d.status === 'running' || Date.now() - Date.parse(d.finished_at ?? d.created_at) < 86_400_000)
      .sort((a, b) => Number(a.status !== 'running') - Number(b.status !== 'running') || Number(!!a.delivered_at) - Number(!!b.delivered_at))
      .slice(0, 8),
  );
  /** Workspace Editors only: viewers see the chat, not Run / Pause / Delete. */
  const canEdit = $derived(auth.can('scheduled_tasks', 'edit') &&
    (auth.isRoot || ['editor', 'admin'].includes(ws.workspaces.find((w) => w.id === agent.workspace_id)?.my_role ?? 'viewer')));
  // An agent never chatted with opens on its intro; a chat that exists opens.
  let started = $state(false);
  let sending = $state(false);
  let composer = $state<HTMLTextAreaElement | undefined>();
  /** Shown at once while a first message is on its way (the chat view takes over). */
  let echo = $state('');
  $effect(() => {
    void agent.id;
    started = !!agent.chat_session_id;
  });
  let reportRun = $state<PersonalAgentRun | null>(null);
  const latestResult = $derived(personalAgents.runsByAgent[agent.id]?.find((run) => run.status === 'ok' && !!run.summary));
  const hasRoutine = $derived((personalAgents.schedulesByAgent[agent.id] ?? []).length > 0);
  $effect(() => {
    const id = agent.id;
    untrack(() => {
      void personalAgents.loadDelegations(id);
      void personalAgents.loadRuns(id);
    });
  });

  async function startWith(text: string | null): Promise<void> {
    if (sending) return;
    sending = true;
    echo = text ?? '';
    try {
      const chat = await personalAgentsApi.chatSession(agent.id);
      if (text && !chat.runtime) {
        // Open the terminal anyway; the draft stays (and is copied) to paste there.
        started = true;
        const copied = await copyText(text);
        toasts.info(`${agent.name}’s chat is a terminal`, copied ? 'Your message is copied — paste it there.' : 'Type your message there.');
        return;
      }
      if (text) await api.post(`/runtime-sessions/${chat.session_id}/prompt`, { text });
      draft = '';
      started = true;
    } catch (e) {
      toasts.error(`Couldn’t send it to ${agent.name}`, loadErrorText(e));
      started = !!agent.chat_session_id;
    } finally {
      sending = false;
      echo = '';
    }
  }

  async function runNow(): Promise<void> {
    if (!(await confirmRunAndDeliver(agent.name, agent.delivery))) return;
    try {
      await personalAgents.runNow(agent.id);
      toasts.success(`${agent.name} is running`, 'Its result is posted into this chat when it finishes.');
    } catch (e) {
      toasts.error(`Couldn’t run ${agent.name}`, loadErrorText(e));
    }
  }

  async function toggle(): Promise<void> {
    if (!agent.enabled) {
      // Resuming restarts its routines' outward posts: confirm where they go.
      const list: PersonalAgentSchedule[] | null = personalAgents.schedulesByAgent[agent.id] ?? (await personalAgentsApi.schedules(agent.id).catch(() => null));
      if (!list) return void toasts.error(`Couldn’t resume ${agent.name}`, 'Its routines couldn’t be read, so where they post is unknown. Try again.');
      if (!(await confirmResume(agent.name, list, agent.delivery))) return;
    }
    try {
      await personalAgents.setEnabled(agent.id, !agent.enabled);
    } catch (e) {
      toasts.error(agent.enabled ? `Couldn’t pause ${agent.name}` : `Couldn’t resume ${agent.name}`, loadErrorText(e));
    }
  }

  async function runRoutine(s: PersonalAgentSchedule, name: string): Promise<void> {
    if (!(await confirmRoutineRun(`${agent.name} · ${name}`, s, agent.delivery))) return;
    try {
      await personalAgents.runNow(agent.id, s.id);
      toasts.success(`${name} is running`, 'Its result is posted into this chat when it finishes.');
    } catch (e) {
      toasts.error(`Couldn’t run ${name}`, loadErrorText(e));
    }
  }

  /** ⋯ Run: one routine → "Run <name> now"; several → pick one; none → a plain run. */
  function runItem(e: MouseEvent): { label: string; icon: 'play'; action: () => void } {
    const list = personalAgents.schedulesByAgent[agent.id] ?? [];
    if (list.length === 0) return { label: 'Run now', icon: 'play', action: () => void runNow() };
    if (list.length === 1) {
      const name = routineLabel(list[0].directive);
      return { label: `Run “${name}” now`, icon: 'play', action: () => void runRoutine(list[0], name) };
    }
    return {
      label: 'Run a routine now…',
      icon: 'play',
      action: () =>
        ctxMenu.show(e, list.map((r) => {
          const name = routineLabel(r.directive);
          return { label: name, icon: 'play' as const, action: () => void runRoutine(r, name) };
        })),
    };
  }

  function more(e: MouseEvent): void {
    ctxMenu.show(e, [
      ...(canEdit
        ? [runItem(e), agent.enabled
          ? ({ label: 'Pause', icon: 'pause', action: () => void toggle() } as const)
          : ({ label: 'Resume', icon: 'refresh', action: () => void toggle() } as const)]
        : []),
      { label: 'Settings', icon: 'gear', action: () => router.go(`personal-agents/${agent.id}/about`) },
      ...(agent.chat_session_id ? [{ label: 'Open chat in Threads', icon: 'threads' as const, action: () => router.go(`threads/${agent.chat_session_id}`) }] : []),
      { separator: true },
      { label: 'Scheduled tasks', icon: 'calendar', action: () => router.go('scheduled-tasks') },
      { label: 'Agent channels', icon: 'threads', action: () => router.go('personal-agents/rooms') },
      ...(canEdit ? [{ separator: true }, { label: 'Delete…', icon: 'trash' as const, danger: true, action: () => ondelete(agent) }] : []),
    ]);
  }

  const STATUS: Record<string, string> = { needs_you: 'Needs you', working: 'Working…', idle: 'Active' };
  const HANDOFF: Record<string, string> = { running: 'working…', done: 'done', failed: 'failed', stopped: 'stopped', interrupted: 'interrupted' };
</script>

<section class="conv" aria-label="Conversation with {agent.name}" data-testid="pa-conversation">
  <PageHeader title={agent.name} subtitle={!agent.enabled ? 'Paused' : startingRoutine && presence === 'idle' ? `Starting “${startingRoutine}”…` : `${main ? 'Main agent · ' : ''}${STATUS[presence]}`}>
    {#snippet titleContent()}
      <button type="button" class="btn small ghost agent-switcher" aria-label="Switch agent, current {agent.name}" title="Switch agent" aria-haspopup="menu" onclick={onchooseagent} data-testid="pa-agent-switcher">
        <AgentAvatar avatar={agent.avatar} name={agent.name} size={24} state={agent.enabled ? presence : null} />
        <span class="ellipsis" dir="auto">{agent.name}</span><Icon name="chevronDown" size={12} />
      </button>
    {/snippet}
    {#snippet tabs()}
      <AutomateTasksTabs active="agents" />
    {/snippet}
    {#snippet actions()}
      <button type="button" class="btn small ghost" data-keep data-testid="pa-panel-toggle" aria-pressed={router.parts[2] === 'routines'} title="Routines (⌥⌘B)" onclick={() => router.go(router.parts[2] === 'routines' ? `personal-agents/${agent.id}` : `personal-agents/${agent.id}/routines`)}>Routines</button>
      <button type="button" class="btn small ghost" data-keep onclick={() => router.go(`personal-agents/${agent.id}/history`)}>History</button>
      <button type="button" class="icon-btn focus-settings" data-keep aria-label="Settings for {agent.name}" title="Settings" data-icon="gear" onclick={() => router.go(`personal-agents/${agent.id}/about`)}><Icon name="gear" size={14} /></button>
      <button type="button" class="icon-btn" data-keep aria-label="More for {agent.name}" title="More" onclick={more}><Icon name="more" size={14} /></button>
    {/snippet}
  </PageHeader>

  <AgentCapabilityStrip {agent} autonomy={personalAgents.autonomyById[agent.id]} schedules={personalAgents.schedulesByAgent[agent.id] ?? []} />

  {#if !agent.enabled}
    <p class="pa-paused" role="note" data-testid="pa-paused-banner">
      <Icon name="pause" size={12} />
      <span>Paused — its routines won’t run. Chat still works.</span>
      {#if canEdit}<button type="button" class="btn small" onclick={() => void toggle()}>Resume</button>{/if}
    </p>
  {/if}

  {#if started && agent.enabled && (routineRunning || startingRoutine)}
    {@const live = routineRunning ? (runningName ? `Running “${runningName}”` : 'Running now') : `Starting “${startingRoutine}”`}
    <p class="pa-running" data-testid="pa-run-strip" use:announceShown={live}>
      <span class="spinner" aria-hidden="true"></span>
      <span>{live} — its result lands here when it’s done.</span>
    </p>
  {/if}

  {#if handoffs.length > 0}
    <ul class="handoffs" aria-label="Work {agent.name} handed off" data-testid="pa-handoffs">
      {#each handoffs as d (d.id)}
        {@const m = personalAgents.agent(d.member_agent_id)}
        <li>
          <button type="button" class="handoff {d.status}" title="{d.member_name}: {d.task}" onclick={() => router.go(`threads/${d.id}`)}>
            <AgentAvatar avatar={m?.avatar} name={d.member_name} size={18} round />
            <span class="ellipsis" dir="auto">{d.member_name}</span>
            {#if d.status === 'running'}<span class="spinner" aria-hidden="true"></span>{/if}
            <span class="handoff-state">{HANDOFF[d.status] ?? d.status}{d.status !== 'running' && !d.delivered_at ? ' · reporting back…' : ''}</span>
          </button>
        </li>
      {/each}
    </ul>
  {/if}

  <div class="conv-body">
    {#if echo && !started}
      <div class="echo" data-testid="pa-echo"><p class="echo-bubble" dir="auto">{echo}</p><p class="echo-state"><span class="spinner" aria-hidden="true"></span> Sending to {agent.name}…</p></div>
    {:else if started}
      {#if ChatLazy.component}
        <ChatLazy.component agentId={agent.id} agentName={agent.name} workspaceId={agent.workspace_id} />
      {:else}
        <LoadState what="the chat" error={ChatLazy.error} loading={!ChatLazy.error} empty onretry={() => ChatLazy.retry()} />
      {/if}
    {:else}
      <div class="intro" data-testid="pa-intro">
        <AgentAvatar avatar={agent.avatar} name={agent.name} size={56} />
        {#if agent.enabled && (routineRunning || startingRoutine)}
          <!-- No chat yet: the run's result opens it here — no intro chips meanwhile. -->
          <p class="intro-line run-wait" data-testid="pa-run-wait">
            <span class="spinner" aria-hidden="true"></span>
            {routineRunning ? (runningName ? `Running “${runningName}”…` : 'Running…') : `Starting “${startingRoutine}”…`}
          </p>
          <p class="intro-sub">Its result lands here when it’s done.</p>
        {:else}
          <h2 class="intro-title" dir="auto">What can I help with?</h2>
          <p class="intro-line" dir="auto">{introLine(agent.name, main)}</p>
          {#if latestResult}
            <article class="latest-result" data-testid="pa-latest-result">
              <span class="result-meta">{agent.name} · <RelTime iso={latestResult.finished_at ?? latestResult.started_at} /></span>
              <p dir="auto">{leadLine(latestResult.summary)}</p>
              <button type="button" class="btn small" onclick={() => (reportRun = latestResult)}>View result</button>
            </article>
          {/if}
          <div class="intro-chips" role="group" aria-label="Try asking">
            {#each starterPrompts(main, hasRoutine, !agent.enabled) as p (p)}
              <button type="button" class="chip-btn" disabled={sending} onclick={() => { draft = p; composer?.focus(); }}>{p}</button>
            {/each}
          </div>
        {/if}
      </div>
      <!-- The same box, size and send button as the chat's own composer, so
           nothing jumps when the first message opens the chat. -->
      <div class="dock">
        <form class="composer" onsubmit={(e) => { e.preventDefault(); if (draft.trim()) void startWith(draft.trim()); }}>
          <textarea
            bind:this={composer}
            class="composer-input"
            rows="2"
            dir="auto"
            aria-label="Message {agent.name}"
            placeholder="Message {agent.name}…"
            data-testid="pa-composer"
            bind:value={draft}
            onkeydown={(e) => { if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); if (draft.trim()) void startWith(draft.trim()); } }}
          ></textarea>
          <div class="composer-foot">
            <button type="submit" class="send" disabled={sending || !draft.trim()} aria-label="Send" title="Send (Enter)" data-testid="pa-start-chat"><Icon name="arrowUp" size={14} /></button>
          </div>
        </form>
      </div>
    {/if}
  </div>
</section>

{#if reportRun}
  {#if ReportLazy.component}
    <ReportLazy.component run={reportRun} name="Run result" onclose={() => (reportRun = null)} />
  {:else}
    <LoadState what="run result" error={ReportLazy.error} loading={!ReportLazy.error} empty onretry={() => ReportLazy.retry()} />
  {/if}
{/if}

<style>
  .agent-switcher { min-inline-size: 0; max-inline-size: 260px; }
  .conv { flex: 1; min-inline-size: 0; min-block-size: 0; display: flex; flex-direction: column; }
  .pa-paused {
    display: flex; align-items: center; gap: 8px; margin: 0; padding: 6px 12px; flex: none;
    /* A neutral surface with an amber edge: 14% amber over the dark theme read as muddy khaki. */
    background: var(--surface-2); color: var(--text); font-size: var(--fs-s); border-block-end: 1px solid var(--border);
    border-inline-start: 3px solid var(--warning);
  }
  .pa-paused > :global(svg) { color: var(--warning); flex: none; }
  .pa-paused > span { flex: 1; min-inline-size: 0; }
  /* Mirrors the chat composer (threads/runtime/RuntimeThread.svelte .rt-dock / .rt-composer / .rt-send). */
  .dock { inline-size: 100%; max-inline-size: 760px; margin-inline: auto; padding-inline: 16px; padding-block: 0 12px; box-sizing: border-box; }
  .composer {
    display: flex; flex-direction: column; gap: 6px; padding: 10px 12px 8px;
    border: 1px solid var(--border); border-radius: var(--radius-l); background: var(--surface);
  }
  .composer:focus-within { border-color: var(--border-strong); outline: 2px solid var(--accent-text); outline-offset: 1px; }
  .composer-input {
    inline-size: 100%; min-block-size: 44px; max-block-size: 220px; resize: none; border: 0; padding: 0;
    background: transparent; color: var(--text); font: inherit; font-size: var(--fs-m); line-height: 1.55; outline: none; field-sizing: content;
  }
  .composer-foot { display: flex; justify-content: flex-end; }
  .send {
    display: grid; place-items: center; flex-shrink: 0; inline-size: 30px; block-size: 30px; border: 0; border-radius: 50%;
    background: var(--accent-solid); color: var(--accent-contrast); cursor: pointer;
  }
  .send:disabled { background: var(--surface-3); color: var(--text-dim); cursor: default; }
  .send:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
  @media (pointer: coarse) { .send { inline-size: var(--hit-min); block-size: var(--hit-min); } }
  .handoffs { list-style: none; margin: 0; padding: 6px 12px; display: flex; gap: 6px; flex-wrap: wrap; border-block-end: 1px solid var(--border); flex: none; }
  .handoff {
    display: inline-flex; align-items: center; gap: 6px; max-inline-size: 260px; padding-block: 2px; padding-inline: 4px 10px; border-radius: 999px;
    border: 1px solid var(--border); background: var(--surface); color: var(--text); font: inherit; font-size: var(--fs-s); cursor: pointer;
  }
  .handoff:hover { border-color: var(--border-strong); }
  .handoff-state { color: var(--text-dim); white-space: nowrap; }
  .handoff.done .handoff-state { color: var(--success); }
  .handoff.failed .handoff-state, .handoff.interrupted .handoff-state { color: var(--danger); }
  .handoff.stopped .handoff-state { color: var(--warning); }
  .conv-body { flex: 1; min-block-size: 0; display: flex; flex-direction: column; padding: 0; }
  .echo { margin-block-start: auto; padding: 16px; display: flex; flex-direction: column; align-items: flex-end; gap: 6px; max-inline-size: 760px; inline-size: 100%; margin-inline: auto; box-sizing: border-box; }
  .echo-bubble { margin: 0; padding: 8px 12px; border-radius: var(--radius-l); background: var(--accent-soft); color: var(--text); font-size: var(--fs-m); white-space: pre-wrap; max-inline-size: 80%; }
  .echo-state { margin: 0; display: flex; align-items: center; gap: 6px; color: var(--text-dim); font-size: var(--fs-s); }
  .intro { margin-inline: auto; }
  .intro { margin: auto auto; max-inline-size: 520px; display: flex; flex-direction: column; align-items: center; gap: 14px; text-align: center; padding: 24px 8px; }
  .latest-result { inline-size: 100%; box-sizing: border-box; text-align: start; padding: 20px; border: 1px solid var(--border); border-radius: var(--radius-l); background: var(--surface); }
  .result-meta { color: var(--text-dim); font-size: var(--fs-s); }
  .latest-result p { margin-block: 10px 16px; font-size: var(--fs-l); line-height: 1.5; overflow-wrap: anywhere; }
  .intro-title { margin: 0; font-size: var(--fs-2xl); font-weight: 500; letter-spacing: -0.01em; }
  .intro-line { margin: 0; font-size: var(--fs-l); line-height: 1.5; color: var(--text); }
  .run-wait { display: inline-flex; align-items: center; gap: 8px; }
  .intro-sub { margin: 0; color: var(--text-dim); font-size: var(--fs-s); }
  .intro-chips { display: flex; flex-wrap: wrap; justify-content: center; gap: 8px; }
  .chip-btn {
    border: 1px solid var(--border); border-radius: 999px; background: var(--surface); color: var(--text);
    padding: 6px 12px; font: inherit; font-size: var(--fs-s); cursor: pointer; text-align: start;
  }
  /* Hover only outlines (a filled chip read as pre-selected under a resting pointer). */
  @media (hover: hover) { .chip-btn:hover { border-color: var(--accent-line); } }
  .chip-btn:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 1px; }
  @media (max-width: 640px) {
    .conv-body { padding: 8px; }
    .focus-settings { display: none; }
    .agent-switcher { max-inline-size: 100%; gap: 4px; padding-inline: 2px; }
  }
  .pa-running {
    display: flex; align-items: center; gap: 8px; margin: 0; padding: 6px 12px; flex: none;
    background: var(--info-soft); color: var(--text); font-size: var(--fs-s); border-block-end: 1px solid var(--border);
  }
</style>
