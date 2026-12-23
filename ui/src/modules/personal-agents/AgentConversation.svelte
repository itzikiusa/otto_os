<!--
  The center of the Personal Agents home: the selected agent's ONE continuous
  conversation. One notice shows its pause and routine activity. Results and
  work handed between agents are cards in the conversation; before the first
  message, starter prompts prefill the composer.
-->
<script lang="ts">
  import { onDestroy, onMount, untrack } from 'svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { api } from '../../lib/api/client';
  import { personalAgentsApi } from '../../lib/api/personalAgents';
  import { copyText } from '../../lib/clipboard';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { personalAgents } from '../../lib/stores/personalAgents.svelte';
  import { openAgentSession } from '../../lib/openAgentSession';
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
  const HandoffsLazy = lazyComponent(() => import('./AgentHandoffs.svelte'));
  import { introLine, nextRunWords, resultCard, starterPrompts } from './agentHome';

  interface Props {
    agent: PersonalAgent;
    draft?: string;
    /** May run, stop and change this agent. */
    editable?: boolean;
    onresume?: () => void;
    onsetmain?: () => void;
  }
  let { agent, draft = $bindable(''), editable = false, onresume, onsetmain }: Props = $props();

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
  /** Open work this agent handed over or was handed, plus what ended in the last
   *  day (running, then not yet reported back, first — never buried by the cap). */
  const handoffs = $derived(
    (personalAgents.delegationsByAgent[agent.id] ?? [])
      .filter((d) => d.lead_agent_id === agent.id || d.member_agent_id === agent.id)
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
  const result = $derived(latestResult ? resultCard(latestResult.summary) : null);
  /** The routine a run served, by name. */
  const resultName = $derived.by(() => {
    const s = latestResult?.schedule_id ? (personalAgents.schedulesByAgent[agent.id] ?? []).find((x) => x.id === latestResult.schedule_id) : undefined;
    return s ? routineLabel(s.directive) : 'Run';
  });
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

  const prompts = $derived(starterPrompts(main, hasRoutine, !agent.enabled));
  function prefill(text: string): void {
    draft = text;
    composer?.focus();
  }
  function suggest(e: MouseEvent): void {
    ctxMenu.showAt(e.currentTarget as HTMLElement, prompts.map((p) => ({ label: p, action: () => prefill(p) })), { align: 'end' });
  }

  const runNotice = $derived(started && agent.enabled && (routineRunning || startingRoutine)
    ? (routineRunning ? (runningName ? `Running “${runningName}”` : 'Running now') : `Starting “${startingRoutine}”`)
    : null);
  const noticeTitle = $derived(!agent.enabled ? 'Paused —' : runNotice ?? '');
</script>

{#snippet handedOver()}
  {#if handoffs.length}
    {#if HandoffsLazy.component}
      <HandoffsLazy.component {agent} items={handoffs} {editable} />
    {:else if HandoffsLazy.error}
      <LoadState what="handed-over work" variant="compact" error={HandoffsLazy.error} empty onretry={() => HandoffsLazy.retry()} />
    {/if}
  {/if}
{/snippet}

<section class="conv" aria-label="Conversation with {agent.name}" data-testid="pa-conversation">
  {#if !agent.enabled || runNotice}
    <Notice
      tone={agent.enabled ? 'info' : 'warn'}
      icon={!agent.enabled ? 'pause' : 'clock'}
      title={noticeTitle}
      testid={!agent.enabled ? 'pa-paused-banner' : 'pa-run-strip'}
      action={!agent.enabled && onresume ? { label: 'Resume', onclick: onresume } : undefined}
    >
      {#if !agent.enabled}
        its routines won’t run. Chat still works.
      {:else}
        Its result lands here when it’s done.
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
      <!-- The chat itself carries the results; work between agents runs in
           threads of its own, so it stays above, scrolling when it is long. -->
      {#if handoffs.length}<div class="above-chat">{@render handedOver()}</div>{/if}
      {#if ChatLazy.component}
        <ChatLazy.component agentId={agent.id} agentName={agent.name} workspaceId={agent.workspace_id} />
      {:else}
        <LoadState what="the chat" error={ChatLazy.error} loading={!ChatLazy.error} empty onretry={() => ChatLazy.retry()} />
      {/if}
    {:else}
      {@const quiet = !result && !handoffs.length}
      {@const waiting = agent.enabled && (routineRunning || !!startingRoutine)}
      <div class="intro" class:timeline={!quiet} data-testid="pa-intro">
        {#if quiet}<AgentAvatar avatar={agent.avatar} name={agent.name} size={56} />{/if}
        {#if result && latestResult}
          <div class="entry">
            <p class="when">{resultName}, {nextRunWords(latestResult.finished_at ?? latestResult.started_at)}</p>
            <article class="latest-result" data-testid="pa-latest-result">
              <h2 class="result-title" dir="auto">{result.title}</h2>
              {#if result.body}<p class="result-body" dir="auto">{result.body}</p>{/if}
              <div class="result-acts">
                <button type="button" class="btn" onclick={() => (reportRun = latestResult)}>Open report</button>
                {#if latestResult.session_id}<button type="button" class="btn ghost" onclick={() => void openAgentSession(latestResult.session_id ?? '')}>Open run</button>{/if}
              </div>
            </article>
          </div>
        {/if}
        {@render handedOver()}
        {#if waiting}
          <!-- No chat yet: the run's result opens it here — no intro chips meanwhile. -->
          <p class="intro-line run-wait" data-testid="pa-run-wait">
            <span class="spinner" aria-hidden="true"></span>
            {routineRunning ? (runningName ? `Running “${runningName}”…` : 'Running…') : `Starting “${startingRoutine}”…`}
          </p>
          <p class="intro-sub">Its result lands here when it’s done.</p>
        {:else if quiet}
          <h2 class="intro-title" dir="auto">What can I help with?</h2>
          <p class="intro-line" dir="auto">{introLine(agent.name, main)}</p>
          <div class="intro-chips" role="group" aria-label="Try asking">
            {#each prompts as p (p)}
              <button type="button" class="chip prompt-chip" disabled={sending} onclick={() => prefill(p)}>{p}</button>
            {/each}
          </div>
        {/if}
      </div>
      <!-- As wide as the cards above it. With cards there, the starter prompts
           wait behind one quiet button. -->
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
            {#if !quiet && !waiting}
              <button type="button" class="icon-btn" disabled={sending} aria-label="Suggestions" title="Suggestions" aria-haspopup="menu" onclick={suggest}><Icon name="sparkle" size={14} /></button>
            {/if}
            <button type="submit" class="btn" disabled={sending || !draft.trim()} title="Send (Enter)" data-testid="pa-start-chat">Send</button>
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
  .dock { inline-size: 100%; max-inline-size: 552px; margin-inline: auto; padding-inline: var(--sp-6); padding-block: 0 20px; box-sizing: border-box; }
  .composer {
    display: flex; align-items: flex-end; gap: 8px; padding: 12px;
    border: 1px solid var(--control-border); border-radius: var(--radius-l); background: var(--surface);
  }
  .composer:focus-within { border-color: var(--border-strong); outline: 2px solid var(--accent-text); outline-offset: 1px; }
  .composer-input {
    flex: 1; min-inline-size: 0; min-block-size: 44px; max-block-size: 220px; resize: none; border: 0; padding: 0;
    background: transparent; color: var(--text); font: inherit; font-size: var(--fs-m); line-height: 1.55; outline: none; field-sizing: content;
  }
  .composer-foot { flex: none; display: flex; align-items: center; gap: 4px; }
  @media (pointer: coarse) { .composer-foot > button { min-inline-size: var(--hit-min); min-block-size: var(--hit-min); } }
  /* As wide as the chat's own column (threads/runtime/RuntimeThread.svelte .rt-dock). */
  .above-chat { flex: none; max-block-size: 38%; overflow-y: auto; inline-size: 100%; max-inline-size: 760px; margin-inline: auto; padding: var(--sp-5) 16px; box-sizing: border-box; }
  .conv-body { flex: 1; min-block-size: 0; display: flex; flex-direction: column; padding: 0; }
  .echo { margin-block-start: auto; padding: 16px; display: flex; flex-direction: column; align-items: flex-end; gap: 6px; max-inline-size: 760px; inline-size: 100%; margin-inline: auto; box-sizing: border-box; }
  .echo-bubble { margin: 0; padding: 8px 12px; border-radius: var(--radius-l); background: var(--accent-soft); color: var(--text); font-size: var(--fs-m); white-space: pre-wrap; max-inline-size: 80%; }
  .echo-state { margin: 0; display: flex; align-items: center; gap: 6px; color: var(--text-dim); font-size: var(--fs-s); }
  .intro { margin: auto auto; max-inline-size: 520px; display: flex; flex-direction: column; align-items: center; gap: 14px; text-align: center; padding: 24px 8px; }
  /* What happened first, in one column, read from the top. */
  .intro.timeline { flex: 1; min-block-size: 0; overflow-y: auto; margin-block: 0; inline-size: 100%; max-inline-size: 552px; box-sizing: border-box; gap: 24px; padding-inline: var(--sp-6); }
  .intro.timeline > :global(*) { flex: none; }
  .entry { inline-size: 100%; }
  .when { margin: 0 0 14px; font-size: var(--fs-xs); color: var(--text-dim); }
  .latest-result { box-sizing: border-box; text-align: start; padding: 14px; border: 1px solid var(--separator); border-radius: var(--radius-l); background: var(--surface); }
  .result-title { margin: 0; font-size: var(--fs-m); font-weight: 600; overflow-wrap: anywhere; }
  .result-body { margin: 4px 0 0; font-size: var(--fs-m); line-height: 1.5; color: var(--text-dim); overflow-wrap: anywhere; }
  .result-acts { display: flex; flex-wrap: wrap; gap: 4px; margin-block-start: 10px; }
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
