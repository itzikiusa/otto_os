<!--
  The center of the Personal Agents home: the selected agent's ONE continuous
  conversation. One notice shows its pause, routine and hand-off activity.
  Before the first message, starter prompts prefill the composer.
-->
<script lang="ts">
  import { onDestroy, onMount, untrack } from 'svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import { leadLine } from '../../lib/plainText';
  import Badge from '../../lib/components/Badge.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { api } from '../../lib/api/client';
  import { personalAgentsApi } from '../../lib/api/personalAgents';
  import { copyText } from '../../lib/clipboard';
  import { personalAgents } from '../../lib/stores/personalAgents.svelte';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import type { PersonalAgent, PersonalAgentRun } from '../../lib/api/types';
  import AgentAvatar from './AgentAvatar.svelte';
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
    onresume?: () => void;
    onsetmain?: () => void;
  }
  let { agent, draft = $bindable(''), onresume, onsetmain }: Props = $props();

  onMount(() => toasts.setPhoneLift(104));

  const main = $derived(!!personalAgents.autonomyById[agent.id]?.primary);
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
  // An agent never chatted with opens on its intro; a chat that exists opens.
  let started = $state(false);
  let sending = $state(false);
  let destroyed = false;
  let composer = $state<HTMLTextAreaElement | undefined>();
  /** Shown at once while a first message is on its way (the chat view takes over). */
  let echo = $state('');
  onDestroy(() => {
    destroyed = true;
  });
  $effect(() => {
    void agent.id;
    started = !!agent.chat_session_id;
    echo = '';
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
    const targetId = agent.id;
    const targetName = agent.name;
    sending = true;
    echo = text ?? '';
    try {
      const chat = await personalAgentsApi.chatSession(targetId);
      if (text && !chat.runtime) {
        // Open the terminal anyway; the draft stays (and is copied) to paste there.
        if (!destroyed && agent.id === targetId) started = true;
        const copied = await copyText(text);
        toasts.info(`${targetName}’s chat is a terminal`, copied ? 'Your message is copied — paste it there.' : 'Type your message there.');
        return;
      }
      if (text) await api.post(`/runtime-sessions/${encodeURIComponent(chat.session_id)}/prompt`, { text });
      if (!destroyed && agent.id === targetId) {
        draft = '';
        started = true;
      }
    } catch (e) {
      toasts.error(`Couldn’t send it to ${targetName}`, loadErrorText(e));
      if (!destroyed && agent.id === targetId) started = !!agent.chat_session_id;
    } finally {
      sending = false;
      if (!destroyed && agent.id === targetId) echo = '';
    }
  }

  const runNotice = $derived(started && agent.enabled && (routineRunning || startingRoutine)
    ? (routineRunning ? (runningName ? `Running “${runningName}”` : 'Running now') : `Starting “${startingRoutine}”`)
    : null);
  const noticeTitle = $derived(!agent.enabled ? 'Paused —' : runNotice ?? 'Hand-offs');
  const HANDOFF: Record<string, string> = { running: 'working…', done: 'done', failed: 'failed', stopped: 'stopped', interrupted: 'interrupted' };
</script>

<section class="conv" aria-label="Conversation with {agent.name}" data-testid="pa-conversation">
  {#if !agent.enabled || runNotice || handoffs.length}
    <Notice
      tone={agent.enabled ? 'info' : 'warn'}
      icon={!agent.enabled ? 'pause' : runNotice ? 'clock' : 'threads'}
      title={noticeTitle}
      testid={!agent.enabled ? 'pa-paused-banner' : runNotice ? 'pa-run-strip' : undefined}
      action={!agent.enabled && onresume ? { label: 'Resume', onclick: onresume } : undefined}
    >
      {#if !agent.enabled}
        its routines won’t run. Chat still works.
      {:else if runNotice}
        Its result lands here when it’s done.
      {/if}
      {#if handoffs.length}
        <span class="handoffs" role="group" aria-label="Work {agent.name} handed off" data-testid="pa-handoffs">
          {#each handoffs as d (d.id)}
            {@const member = personalAgents.agent(d.member_agent_id)}
            <button type="button" class="btn small ghost handoff" title="{d.member_name}: {d.task}" onclick={() => router.go(`threads/${d.id}`)}>
              <AgentAvatar avatar={member?.avatar} name={d.member_name} size={18} round />
              <span class="ellipsis" dir="auto">{d.member_name}</span>
              <Badge
                tone={d.status === 'done' ? 'ok' : d.status === 'stopped' ? 'warn' : d.status === 'failed' || d.status === 'interrupted' ? 'bad' : 'info'}
                live={d.status === 'running'}
                label={`${HANDOFF[d.status] ?? d.status}${d.status !== 'running' && !d.delivered_at ? ' · reporting back…' : ''}`}
              />
            </button>
          {/each}
        </span>
      {/if}
    </Notice>
  {:else if onsetmain}
    <Notice icon="star" title="No main agent yet" action={{ label: 'Set one up', onclick: onsetmain }}>
      A main agent can hand work to your other agents.
    </Notice>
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
              <button type="button" class="chip prompt-chip" disabled={sending} onclick={() => { draft = p; composer?.focus(); }}>{p}</button>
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
  .conv { flex: 1; min-inline-size: 0; min-block-size: 0; display: flex; flex-direction: column; }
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
  .handoffs { display: inline-flex; flex-wrap: wrap; gap: var(--sp-2); vertical-align: middle; max-inline-size: 100%; }
  .handoff { min-inline-size: 0; max-inline-size: 100%; }
  .conv-body { flex: 1; min-block-size: 0; display: flex; flex-direction: column; padding: 0; }
  .echo { margin-block-start: auto; padding: 16px; display: flex; flex-direction: column; align-items: flex-end; gap: 6px; max-inline-size: 760px; inline-size: 100%; margin-inline: auto; box-sizing: border-box; }
  .echo-bubble { margin: 0; padding: 8px 12px; border-radius: var(--radius-l); background: var(--accent-soft); color: var(--text); font-size: var(--fs-m); white-space: pre-wrap; max-inline-size: 80%; }
  .echo-state { margin: 0; display: flex; align-items: center; gap: 6px; color: var(--text-dim); font-size: var(--fs-s); }
  .intro { margin: auto auto; max-inline-size: 520px; display: flex; flex-direction: column; align-items: center; gap: 14px; text-align: center; padding: 24px 8px; }
  .latest-result { inline-size: 100%; box-sizing: border-box; text-align: start; padding: 20px; border: 1px solid var(--separator); border-radius: var(--radius-s); background: var(--surface); box-shadow: none; }
  .result-meta { color: var(--text-dim); font-size: var(--fs-s); }
  .latest-result p { margin-block: 10px 16px; font-size: var(--fs-l); line-height: 1.5; overflow-wrap: anywhere; }
  .intro-title { margin: 0; font-size: var(--fs-2xl); font-weight: 500; letter-spacing: -0.01em; }
  .intro-line { margin: 0; font-size: var(--fs-l); line-height: 1.5; color: var(--text); }
  .run-wait { display: inline-flex; align-items: center; gap: 8px; }
  .intro-sub { margin: 0; color: var(--text-dim); font-size: var(--fs-s); }
  .intro-chips { display: flex; flex-wrap: wrap; justify-content: center; gap: 8px; }
  .prompt-chip { block-size: auto; min-block-size: 28px; max-inline-size: 100%; white-space: normal; text-align: start; }
  @media (max-width: 640px) {
    .conv-body { padding: var(--sp-4); }
  }
</style>
