<script lang="ts">
  // Hand the current agent's working context to another agent in the same
  // workspace — a freshly spawned CLI or an existing running one. Otto gathers
  // the source agent's recent work (+ git state), summarizes it, and types a
  // handover brief into the target. Optionally review/edit the brief first.
  import { onDestroy } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import ProviderIcon from '../../lib/components/ProviderIcon.svelte';
  import { toastError } from '../../lib/toastError';
  import Icon from '../../lib/components/Icon.svelte';
  import StatusDot from '../../lib/components/StatusDot.svelte';
  import { events } from '../../lib/events.svelte';
  import { sessionState } from '../../lib/status';
  import { ws, isForeground } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { api } from '../../lib/api/client';
  import type {
    Session,
    HandoverReq,
    HandoverTarget,
    HandoverBriefResp,
  } from '../../lib/api/types';
  import { agentProviders, defaultAgentProvider, providerReadiness, providerSubtitle } from '../../lib/providers';
  import { takeoverAccountability } from '../../lib/stores/takeoverAccountability.svelte';
  import TakeoverAccountabilityStrip from './TakeoverAccountabilityStrip.svelte';

  interface Props {
    sessionId: string;
    onclose: () => void;
  }
  let { sessionId, onclose }: Props = $props();

  const source = $derived(ws.getSession(sessionId) ?? null);
  // A handover target must be able to reason — shell is not a valid target, so
  // the list is registry-sourced AGENT providers only (never plain shell).
  const providers = $derived(agentProviders());
  // Other agent sessions in the SOURCE's workspace, eligible as existing
  // targets (the daemon rejects cross-workspace handovers). Drawn from
  // `ws.sessions`, which holds the current workspace's AND the scratch
  // workspace's sessions — so a workspace-less source lists only scratch peers.
  const otherAgents = $derived(
    ws.sessions.filter(
      (s) =>
        s.id !== sessionId &&
        !s.archived &&
        s.kind === 'agent' &&
        s.provider !== 'shell' &&
        isForeground(s) &&
        s.workspace_id === source?.workspace_id,
    ),
  );

  type Mode = 'new' | 'existing';
  let mode = $state<Mode>('new');
  let provider = $state('');
  let existingId = $state('');
  let focus = $state('');

  // Options.
  let includeGit = $state(true);
  let fast = $state(false);
  let reviewBrief = $state(false);
  let archiveSource = $state(false);

  // Review flow.
  let phase = $state<'compose' | 'review'>('compose');
  let brief = $state('');
  let briefNote = $state('');
  let briefLoading = $state(false);
  let busy = $state(false);
  let destroyed = false;
  onDestroy(() => { destroyed = true; });

  async function requestClose(): Promise<void> {
    if (busy || briefLoading) return;
    if (focus.trim() !== '' || brief.trim() !== '') {
      const ok = await confirmer.ask('Discard your handover note and close?', {
        title: 'Discard handover?',
        confirmLabel: 'Discard',
        danger: true,
      });
      if (!ok || destroyed || busy || briefLoading) return;
    }
    onclose();
  }

  function toolFound(p: string): boolean {
    return providerReadiness(p).available;
  }

  // Default to the configured default agent; only if it equals the source (or
  // isn't available) fall back to an available provider that differs from it.
  $effect(() => {
    if (provider === '' && providers.length > 0) {
      const avail = providers.filter(toolFound);
      const def = defaultAgentProvider();
      provider =
        def !== source?.provider && avail.includes(def)
          ? def
          : (avail.find((p) => p !== source?.provider) ?? avail[0] ?? providers[0]);
    }
  });

  const canSubmit = $derived(
    mode === 'new' ? provider !== '' && toolFound(provider) : existingId !== '',
  );

  function buildTarget(): HandoverTarget {
    return mode === 'new'
      ? { kind: 'new_agent', provider }
      : { kind: 'existing_session', session_id: existingId };
  }

  async function generateBrief(): Promise<void> {
    const isDestroyed = () => typeof destroyed === 'boolean' && destroyed;
    const isBusy = () => typeof busy === 'boolean' && busy;
    if (briefLoading || isBusy() || !canSubmit) return;
    const targetSession = sessionId;
    briefLoading = true;
    briefNote = '';
    try {
      const options = { focus: focus.trim() || null, include_git: includeGit, fast };
      const resp = await api.post<HandoverBriefResp>(`/sessions/${encodeURIComponent(targetSession)}/handover/brief`, options);
      if (isDestroyed() || sessionId !== targetSession) return;
      if (options.focus !== (focus.trim() || null) || options.include_git !== includeGit || options.fast !== fast) {
        toasts.info('Handover settings changed', 'Generate a new brief to review your latest changes.');
        return;
      }
      brief = resp.brief;
      briefNote = !resp.had_context
        ? 'No prior context was found — the agent will receive only your focus note.'
        : resp.fallback
          ? 'Automatic summary was unavailable; showing raw recent context. Edit as needed.'
          : '';
      phase = 'review';
    } catch (e) {
      if (!isDestroyed()) toastError('Couldn’t generate brief', e);
    } finally {
      if (!isDestroyed()) briefLoading = false;
    }
  }

  async function send(briefText: string | null): Promise<void> {
    const isDestroyed = () => typeof destroyed === 'boolean' && destroyed;
    if (busy || !canSubmit) return;
    // Null tells the daemon to generate fresh context. A cleared review
    // must deliver only the focus note, or wait for the user to add text.
    const focusOnly = briefText !== null && !briefText.trim();
    if (focusOnly && !focus.trim()) return;
    const targetSession = sessionId;
    busy = true;
    try {
      const req: HandoverReq = {
        target: buildTarget(),
        focus: focusOnly ? null : focus.trim() || null,
        brief: focusOnly ? focus.trim() : briefText?.trim() ?? null,
        include_git: includeGit,
        fast,
        archive_source: archiveSource,
      };
      const session = await api.post<Session>(`/sessions/${encodeURIComponent(targetSession)}/handover`, req);
      takeoverAccountability.capture(targetSession, 'handover');
      ws.addSession(session); // adds (if new) + navigates to the target session
      if (!isDestroyed()) onclose();
      const where = mode === 'new' ? `new ${provider} agent` : (session.title ?? 'the agent');
      toasts.success(
        'Handover started',
        req.brief
          ? `Delivering your brief to ${where}.`
          : `Preparing the brief for ${where} — it’ll arrive shortly.`,
      );
    } catch (e) {
      if (!isDestroyed()) toastError('Couldn’t hand over the session', e);
    } finally {
      if (!isDestroyed()) busy = false;
    }
  }

  async function primary(): Promise<void> {
    const isDestroyed = () => typeof destroyed === 'boolean' && destroyed;
    const isBriefLoading = () => typeof briefLoading === 'boolean' && briefLoading;
    if (busy || isBriefLoading() || !canSubmit) return;
    const targetSession = sessionId;
    const sending = phase === 'review' || !reviewBrief;
    if (sending && archiveSource) {
      const title = source?.title ?? 'this session';
      const ok = await confirmer.ask(
        `Hand over and archive “${title}”? The source session closes when you confirm receipt.`,
        { title: 'Hand over and archive', confirmLabel: 'Hand over and archive', danger: true },
      );
      if (!ok || isDestroyed() || busy || isBriefLoading() || sessionId !== targetSession) return;
    }
    if (phase === 'review') {
      void send(brief);
    } else if (reviewBrief) {
      void generateBrief();
    } else {
      void send(null);
    }
  }
</script>

<Modal title="Hand over to another agent" width={600} onclose={() => void requestClose()}>
  {#if phase === 'compose'}
    <p class="lead">
      Pass <strong>{source?.title ?? 'this agent'}</strong>’s context to another agent. Otto
      summarizes what <Badge tone="accent" label={source?.provider ?? 'the agent'} /> has been doing
      (plus the repo’s git state) and hands the brief over.
    </p>

    <TakeoverAccountabilityStrip {sessionId} mode="pre-handoff" />

    <!-- Target: new vs existing -->
    <div class="seg" role="group" aria-label="Hand over to">
      <button class="seg-btn" class:active={mode === 'new'} aria-pressed={mode === 'new'} onclick={() => (mode = 'new')}>
        New agent
      </button>
      <button
        class="seg-btn"
        class:active={mode === 'existing'}
        aria-pressed={mode === 'existing'}
        disabled={otherAgents.length === 0}
        title={otherAgents.length === 0 ? 'No other agents in this workspace' : ''}
        onclick={() => (mode = 'existing')}
      >
        Existing agent {otherAgents.length > 0 ? `(${otherAgents.length})` : ''}
      </button>
    </div>

    {#if mode === 'new'}
      <div class="field">
        <div class="provider-grid">
          {#each providers as p (p)}
            {@const avail = toolFound(p)}
            <button
              class="provider-card"
              class:selected={provider === p}
              class:unavailable={!avail}
              aria-pressed={provider === p}
              disabled={!avail}
              title={providerReadiness(p).message}
              onclick={() => (provider = p)}
            >
              <span class="provider-name">
                <ProviderIcon provider={p} size={14} />
                {p}
                {#if p === source?.provider}<Badge label="Same" />{/if}
                {#if !avail}<Badge label="Not found" />{/if}
              </span>
              <span class="provider-desc">{providerSubtitle(p)}</span>
            </button>
          {/each}
        </div>
      </div>
    {:else}
      <div class="field">
        <ul class="agent-list">
          {#each otherAgents as a (a.id)}
            <li>
              <button
                class="agent-row"
                class:selected={existingId === a.id}
                aria-pressed={existingId === a.id}
                onclick={() => (existingId = a.id)}
              >
                <StatusDot state={sessionState(a, ws.statusMap[a.id], ws.needsYou[a.id] === true, { stale: events.state !== 'connected' })} />
                <ProviderIcon provider={a.provider} size={14} />
                <span class="agent-title">{a.title}</span>
                <Badge tone="accent" label={a.provider} />
              </button>
            </li>
          {/each}
        </ul>
      </div>
    {/if}

    <div class="field">
      <label for="ho-focus">What should the agent focus on? <span class="dim">(optional)</span></label>
      <textarea dir="auto"
        id="ho-focus"
        class="input handover-text"
        bind:value={focus}
        rows="3"
        placeholder="e.g. The auth refactor is done — focus on wiring the new endpoint into the UI; don’t touch the DB layer."
      ></textarea>
    </div>

    <div class="opts">
      <label class="toggle-row">
        <input type="checkbox" bind:checked={includeGit} />
        <span class="toggle-text">
          <span class="toggle-title">Include git state</span>
          <span class="hint">Add the branch, changed files, and recent commits to the brief.</span>
        </span>
      </label>
      <label class="toggle-row">
        <input type="checkbox" bind:checked={reviewBrief} />
        <span class="toggle-text">
          <span class="toggle-title">Review brief before sending</span>
          <span class="hint">Generate the summary and let you edit it before it’s delivered.</span>
        </span>
      </label>
      <label class="toggle-row">
        <input type="checkbox" bind:checked={fast} />
        <span class="toggle-text">
          <span class="toggle-title">Fast summary</span>
          <span class="hint">Use a quicker, lighter model (less thorough).</span>
        </span>
      </label>
      <label class="toggle-row">
        <input type="checkbox" bind:checked={archiveSource} />
        <span class="toggle-text">
          <span class="toggle-title">Archive {source?.provider ?? 'source'} after confirming receipt</span>
          <span class="hint">Close the source agent when you confirm receipt.</span>
        </span>
      </label>
    </div>
  {:else}
    <!-- Review phase -->
    <p class="lead">Review the brief below — edit anything, then send it to the agent.</p>
    {#if briefNote}<p class="note">{briefNote}</p>{/if}
    <div class="field">
      <label for="ho-brief">Handover brief</label>
      <textarea dir="auto"
        id="ho-brief"
        class="input mono handover-text brief"
        bind:value={brief}
        rows="14"
        placeholder="The brief is empty — type what the agent should know, or just rely on your focus note."
      ></textarea>
    </div>
  {/if}

  {#snippet footer()}
    {#if phase === 'review'}
      <button class="btn" onclick={() => (phase = 'compose')} disabled={busy}><Icon name="chevronLeft" size={12} /> Back</button>
      <button class="btn primary" disabled={busy || !canSubmit || (!brief.trim() && !focus.trim())} onclick={primary}>
        {busy ? 'Sending…' : archiveSource ? 'Send handover and archive' : 'Send handover'}
      </button>
    {:else}
      <button class="btn" onclick={() => void requestClose()}>Cancel</button>
      <button class="btn primary" disabled={busy || briefLoading || !canSubmit} onclick={primary}>
        {#if briefLoading}
          Generating…
        {:else if busy}
          Starting…
        {:else if reviewBrief}
          Generate brief →
        {:else if archiveSource}
          Hand over and archive
        {:else}
          Hand over
        {/if}
      </button>
    {/if}
  {/snippet}
</Modal>

<style>
  .lead {
    margin: 0 0 14px;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
  }
  .lead strong {
    color: var(--text);
    font-weight: 600;
  }
  .note {
    margin: -6px 0 12px;
    font-size: var(--fs-xs);
    line-height: 1.45;
    color: var(--text-dim);
    background: var(--accent-faint);
    border-radius: var(--radius-s);
    padding: 6px 8px;
  }

  /* Segmented control: new vs existing target */
  .seg {
    display: flex;
    gap: 4px;
    padding: 2px;
    margin-bottom: 12px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
  }
  .seg-btn {
    flex: 1;
    padding: 6px 10px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-s);
    font-weight: 600;
    cursor: pointer;
  }
  .seg-btn:focus-visible,
  .provider-card:focus-visible,
  .agent-row:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .seg-btn.active {
    background: var(--surface);
    color: var(--text);
    box-shadow: var(--glass-shadow);
  }
  .seg-btn:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }

  .provider-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(120px, 1fr));
    gap: 8px;
  }
  .provider-card {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    cursor: pointer;
    text-align: start;
    transition:
      border-color var(--dur-fast) ease-out,
      background var(--dur-fast) ease-out;
  }
  .provider-card:hover:not(:disabled) {
    background: color-mix(in srgb, var(--surface-2) 70%, var(--surface));
  }
  .provider-card.selected {
    border-color: var(--accent);
    background: var(--accent-soft);
  }
  .provider-card.unavailable {
    opacity: 0.5;
    cursor: not-allowed;
  }
  .provider-name {
    font-size: var(--fs-m);
    font-weight: 600;
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .provider-desc {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  /* Existing-agent list */
  .agent-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
    max-height: 180px;
    overflow-y: auto;
  }
  .agent-row {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    cursor: pointer;
    text-align: start;
  }
  .agent-row:hover {
    background: color-mix(in srgb, var(--surface-2) 70%, var(--surface));
  }
  .agent-row.selected {
    border-color: var(--accent);
    background: var(--accent-soft);
  }
  .agent-title {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-s);
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .handover-text {
    inline-size: 100%;
    font: inherit;
    line-height: 1.45;
  }
  textarea.brief {
    line-height: 1.5;
  }

  .opts {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-top: 4px;
  }
  .toggle-row {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 2px 0;
    cursor: pointer;
  }
  .toggle-row input {
    margin-top: 2px;
  }
  .toggle-text {
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  .toggle-title {
    font-size: var(--fs-s);
    font-weight: 600;
  }
</style>
