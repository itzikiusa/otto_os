<script lang="ts">
  // Plan / Tasks tab — generate (or regenerate) an implementation plan for the
  // story, render it as a task tree with 3-state checkboxes the PO can toggle,
  // and persist toggles in place. Modeled on RewriteTab's load/poll pattern.
  import { product } from '../../lib/stores/product.svelte';
  import { toastError } from '../../lib/toastError';
  import { plural } from '../../lib/plural';
  import type { Poller } from '../../lib/poll';
  import { liveQuery } from '../../lib/live';
  import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { onStoryChange } from './storyReset.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { renderMarkdown } from '../../lib/md';
  import { confirmer } from '../../lib/confirm.svelte';
  import { latestPlan, mergeTicks, saveTicks } from './planTicks';
  import { parsePlan, setItemStatus, statusLabel, taskCount, type Status, type Task } from './plan_parse';
  import type { ProductStoryVersion } from './types';
  import { agentProviders, defaultAgentProvider, harnessLabel } from '../../lib/providers';
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon from '../../lib/components/ProviderIcon.svelte';
  import AgentByline from '../../lib/components/AgentByline.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import PromoteToVaultButton from './PromoteToVaultButton.svelte';
  import { loadErrorText } from '../../lib/loadError';

  // ── Provider selection (Otto's REAL provider list, like NewSession) ──────────
  // Drop the 'shell' pseudo-provider — it can't plan. Fall back to ['claude'] if
  // /meta hasn't loaded yet.
  const availableProviders = $derived(
    agentProviders(),
  );
  // Effective default agent: this workspace's override, else the shared
  // resolution (configured global default → claude → first available).
  const wsDefaultProvider = $derived(
    typeof ws.current?.settings?.default_provider === 'string'
      ? (ws.current.settings.default_provider as string)
      : '',
  );
  const defaultProvider = $derived(wsDefaultProvider || defaultAgentProvider());

  // Multi-select set of planning providers + the consolidating summarizer.
  let selectedProviders = $state.raw<string[]>([]);
  const selectedProviderSet = $derived(new Set(selectedProviders));
  let summarizerProvider = $state<string>('');
  // Autonomy toggle — DEFAULT ON (non-interactive): agents work unattended and
  // do NOT ask questions; the user reviews the finished plan. OFF ⇒ interactive.
  let dontAsk = $state(true);

  // Seed the selection once providers/default are known (and prune stale picks if
  // the provider list changes). Pre-selects the default provider.
  $effect(() => {
    const avail = availableProviders;
    if (avail.length === 0) return;
    const availSet = new Set(avail);
    const pruned = selectedProviders.filter((p) => availSet.has(p));
    if (pruned.length === 0) {
      selectedProviders = [defaultProvider];
    } else if (pruned.length !== selectedProviders.length) {
      selectedProviders = pruned;
    }
    if (!avail.includes(summarizerProvider)) summarizerProvider = defaultProvider;
  });

  const multiAgent = $derived(selectedProviders.length > 1);

  function toggleProvider(p: string): void {
    if (selectedProviders.includes(p)) {
      // Keep at least one provider selected.
      if (selectedProviders.length === 1) return;
      selectedProviders = selectedProviders.filter((x) => x !== p);
    } else {
      selectedProviders = [...selectedProviders, p];
    }
  }

  // ── Local UI state ──────────────────────────────────────────────────────────
  let generating = $state(false);
  let saving = $state(false);
  let showRaw = $state(false);

  // The loaded plan version + its markdown body (the source of truth we edit).
  let planVersion = $state<ProductStoryVersion | null>(null);
  let body = $state<string>('');
  let loading = $state(false);

  // Parsed tasks (re-derived whenever `body` changes).
  const tasks = $derived<Task[]>(parsePlan(body).tasks);

  // Overall rollup across all items.
  const totals = $derived.by(() => {
    let done = 0;
    let inProgress = 0;
    let total = 0;
    for (const t of tasks) {
      for (const it of t.items) {
        total++;
        if (it.status === 'done') done++;
        else if (it.status === 'in_progress') inProgress++;
      }
    }
    return { done, inProgress, total };
  });

  const renderedRaw = $derived(showRaw && body ? renderMarkdown(body) : '');

  // ── Polling for a freshly generated plan ─────────────────────────────────────
  // Shared poll helper (lib/poll.ts): paused while hidden, never stacked,
  // aborted on stop. `pollTimer !== null` still means "polling" to the UI.
  let pollTimer = $state.raw<Poller | null>(null);
  let stopPauseSync: (() => void) | null = null;
  const POLL_INTERVAL_MS = 3000;
  const POLL_MAX_MS = 120_000;
  let pollStartedAt = 0;
  // Consecutive failed reads while waiting: after POLL_FAIL_SHOWN the waiting
  // state says why (with Retry), and a timeout after failed reads blames the
  // read — not the agent, which may well have written the plan.
  const POLL_FAIL_SHOWN = 2;
  let pollFailures = $state(0);
  let lastPollError = $state<string | null>(null);
  let pollLoadingPlan = false;

  function clearPoll(): void {
    stopPauseSync?.();
    stopPauseSync = null;
    if (pollTimer !== null) {
      pollTimer.stop();
      pollTimer = null;
    }
  }

  /** Sequence counter bumped per story switch and load — drops stale reads. */
  let loadSeq = 0;

  /** True only when the body actually loaded. From the poll a failure is
   *  recorded as a poll failure (no toast per tick); the poll keeps going. */
  async function loadPlanBody(v: ProductStoryVersion, fromPoll = false): Promise<boolean> {
    const seq = ++loadSeq;
    const owns = product.captureSelection();
    const current = () => seq === loadSeq && owns();
    loading = true;
    try {
      const full = await product.getVersion(v.id);
      if (!current()) return false;
      planVersion = full;
      body = savedBody = full.body_md ?? '';
      return true;
    } catch (e) {
      if (!current()) return false;
      // Nothing on screen yet → inline error with Retry; a refresh of a shown plan → toast.
      if (fromPoll) { pollFailures++; lastPollError = loadErrorText(e); }
      else if (planVersion) toastError('Couldn’t load plan', e);
      else loadError = loadErrorText(e);
      return false;
    } finally {
      if (current()) loading = false;
    }
  }

  async function pollForPlan(): Promise<void> {
    if (pollLoadingPlan) return;
    // A `product_changed` nudge also lands here with no poll running (after
    // "Stop waiting" the plan still appears): no timeout, no failure count then.
    const polling = pollTimer !== null;
    if (polling && Date.now() - pollStartedAt > POLL_MAX_MS) {
      const cause = pollFailures > 0 ? lastPollError : null;
      clearPoll();
      if (cause) toasts.warn('Couldn’t check for the plan', cause);
      else toasts.warn('Plan timed out', 'No plan appeared within 2 minutes.');
      return;
    }
    try {
      await product.loadVersions();
      const plan = latestPlan();
      if (plan && (!planVersion || plan.version_no > planVersion.version_no)) {
        pollLoadingPlan = true;
        try {
          if (!(await loadPlanBody(plan, true))) return; // keep polling; the failure is shown inline
        } finally {
          pollLoadingPlan = false;
        }
        clearPoll();
        toasts.success('Plan ready', 'Implementation plan generated.');
      }
      pollFailures = 0;
      lastPollError = null;
    } catch (e) {
      if (!polling) return;
      pollFailures++;
      lastPollError = loadErrorText(e);
    }
  }

  /** Stop waiting for the plan (neutral: agents already started keep running,
   *  and their plan still lands on this tab when it's written). */
  function stopWaiting(): void {
    clearPoll();
    toasts.info('Stopped waiting for the plan', 'Planning agents already started keep running — the plan appears here when it’s ready.');
  }

  function startPolling(): void {
    clearPoll();
    pollStartedAt = Date.now();
    pollFailures = 0;
    lastPollError = null;
    // Immediate first poll, then every POLL_INTERVAL_MS after each settles.
    // `product_changed` (onSectionChange, below) settles it; this chain is
    // a 15 s safety net while events flow, POLL_INTERVAL_MS while they cannot.
    pollTimer = liveQuery({ run: () => pollForPlan(), on: [], fallbackMs: POLL_INTERVAL_MS, safetyMs: 15_000, jitter: 0 });
    stopPauseSync = syncPollerWithPageActive(pollTimer, isPageActive);
  }

  // ── Initial load + reset on story change ─────────────────────────────────────
  // Depends on the story id only (storyReset.svelte.ts).
  onStoryChange(() => product.selectedId, (sid) => {
    ++loadSeq;
    planVersion = null;
    body = savedBody = '';
    showRaw = false;
    planSessionIds = [];
    clearPoll();
    if (sid) void initialLoad();
  }, () => { ++loadSeq; clearPoll(); });

  // Subscribe to `product_changed { section: 'plan' }` WS events for faster feedback.
  $effect(() => {
    const off = product.onSectionChange('plan', (_status: string) => {
      void pollForPlan(); // trigger an immediate poll that also clears timer if ready
    });
    return off;
  });

  // Live planning sessions surfaced by the `plan_run` event — tiled side-by-side
  // so the user can watch them (and answer questions in interactive mode).
  let planSessionIds = $state.raw<string[]>([]);
  let planInteractive = $state(false);

  // Subscribe to `plan_run`: tile the live planning sessions the moment they
  // spawn. We open them automatically on the FIRST event so multi-agent planning
  // is visible by default; later events (e.g. the summarizer starting) just keep
  // the id list fresh for the "Watching N agents" affordance.
  $effect(() => {
    const off = product.onPlanRun((sessionIds: string[], interactive: boolean) => {
      const firstBatch = planSessionIds.length === 0;
      planSessionIds = sessionIds;
      planInteractive = interactive;
      if (sessionIds.length > 0 && firstBatch) tilePlanSessions();
    });
    return off;
  });

  /** Tile the live planning sessions in the Agents grid and jump there. */
  function tilePlanSessions(): void {
    if (planSessionIds.length === 0) return;
    ws.tileSessions(planSessionIds);
    router.go('agents');
  }

  const story = $derived(product.detail?.story ?? null);

  /** A newer plan, or boxes ticked in another window. A tick made here that is
   *  not saved yet wins: its save carries the whole plan. */
  async function syncPlan(): Promise<void> {
    if (pollTimer !== null) { await pollForPlan(); return; }
    if (loading) return;
    const seq = loadSeq;
    await product.loadVersions();
    const plan = latestPlan();
    const mine = () => saveDebounceTimer !== null || saving;
    if (!plan || seq !== loadSeq || mine()) return;
    const shown = body;
    const full = await product.getVersion(plan.id);
    if (seq !== loadSeq || mine() || body !== shown) return;
    planVersion = full;
    body = savedBody = full.body_md ?? '';
    loadError = null;
  }
  $effect(() => product.onSync(syncPlan));

  /** A failed first load — shown inline with Retry, never as "No plan yet". */
  let loadError = $state<string | null>(null);

  async function initialLoad(): Promise<void> {
    const seq = ++loadSeq;
    const owns = product.captureSelection();
    const current = () => seq === loadSeq && owns();
    loadError = null;
    loading = true;
    try {
      await product.loadVersions();
      if (!current()) return;
      const plan = latestPlan();
      if (plan) await loadPlanBody(plan);
    } catch (e) {
      if (current()) loadError = loadErrorText(e);
    } finally {
      if (current()) loading = false;
    }
  }

  // ── Actions ──────────────────────────────────────────────────────────────────

  async function generate(): Promise<void> {
    if (generating) return;
    const providers =
      selectedProviders.length > 0 ? selectedProviders : [defaultProvider];
    generating = true;
    try {
      await product.generatePlan({
        // Keep single-provider back-compat: also send `provider` for the 1-agent case.
        provider: providers.length === 1 ? providers[0] : null,
        providers,
        summarizer_provider: summarizerProvider || defaultProvider,
        interactive: !dontAsk,
      });
      const n = providers.length;
      toasts.info(
        n > 1 ? `Planning with ${n} agents` : 'Plan triggered',
        dontAsk
          ? 'Agents run unattended — watch them, then review the plan.'
          : 'Watch the agents and answer any questions they ask.',
      );
      startPolling();
    } catch (e) {
      toastError('Couldn’t start planning', e);
    } finally {
      generating = false;
    }
  }

  async function regenerate(): Promise<void> {
    const current = product.captureSelection();
    const ok = await confirmer.ask(
      'Generate a new plan? This creates a new plan version; your current checkbox progress stays on the existing version but a fresh plan will be shown.',
      { title: 'Regenerate plan', confirmLabel: 'Regenerate', danger: false },
    );
    if (!ok || !current()) return;
    await generate();
  }

  async function refresh(): Promise<void> {
    try {
      await product.loadVersions();
      const plan = latestPlan();
      if (plan) await loadPlanBody(plan);
      toasts.info('Refreshed', 'Loaded the latest plan version.');
    } catch (e) {
      toastError('Couldn’t refresh the plan', e);
    }
  }

  // Cycle a single item's status todo → in_progress → done → todo, optimistic
  // local re-parse, then persist the whole body in place. Debounced ~500ms so
  // rapid clicks don't fire a POST per click.
  const NEXT: Record<Status, Status> = {
    todo: 'in_progress',
    in_progress: 'done',
    done: 'todo',
  };

  // Debounce state for savePlan
  let saveDebounceTimer: ReturnType<typeof setTimeout> | null = null;
  let savedTickTimer: ReturnType<typeof setTimeout> | null = null;
  let savedTick = $state(false); // briefly true after a successful save

  /** The saved text `body` was ticked from. */
  let savedBody = '';

  function scheduleSave(): void {
    if (saveDebounceTimer !== null) clearTimeout(saveDebounceTimer);
    const owns = product.captureSelection();
    saveDebounceTimer = setTimeout(() => {
      saveDebounceTimer = null;
      if (saving && owns()) scheduleSave(); // one save at a time
      else if (owns()) void save(owns);
    }, 500);
  }
  async function save(owns: () => boolean): Promise<void> {
    const mine = body;
    saving = true;
    try {
      const saved = await saveTicks(savedBody, mine, owns);
      if (!saved || !owns()) return;
      planVersion = saved.plan;
      body = mergeTicks(mine, body, saved.body).body; // boxes ticked meanwhile stay
      savedBody = saved.body;
      if (saved.lost) toasts.warn(`Couldn’t keep ${plural(saved.lost, 'tick')}`, 'The plan was rewritten in another window.');
      savedTick = true;
      if (savedTickTimer !== null) clearTimeout(savedTickTimer);
      savedTickTimer = setTimeout(() => { savedTickTimer = null; savedTick = false; }, 1500);
    } catch (e) {
      if (!owns()) return;
      toastError('Couldn’t save progress', e);
      // Best-effort reload to resync with the server.
      const plan = latestPlan();
      if (plan) void loadPlanBody(plan);
    } finally {
      saving = false;
    }
  }

  // Cleanup debounce & saved-indicator timers on unmount.
  $effect(() => {
    return () => {
      if (saveDebounceTimer !== null) clearTimeout(saveDebounceTimer);
      if (savedTickTimer !== null) clearTimeout(savedTickTimer);
    };
  });

  async function cycleItem(lineIndex: number, current: Status): Promise<void> {
    const next = NEXT[current];
    const updated = setItemStatus(body, lineIndex, next);
    if (updated === body) return; // unrecognized line — no-op
    body = updated; // optimistic; `tasks` re-derives automatically
    scheduleSave();
  }
</script>

<!-- One ALWAYS-mounted live region for progress-check failures: a region
     inserted together with its text is silent in VoiceOver/WebKit
     (accessibility-responsive-5-02). The visible notes below are not regions. -->
<span class="sr-only" role="status">{pollTimer !== null && pollFailures >= POLL_FAIL_SHOWN && lastPollError ? `Couldn’t check progress: ${lastPollError}` : ''}</span>

{#if !story}
  <div class="muted">No story selected.</div>
{:else}
  <div class="plan-tab">
    <!-- A failed refresh of a shown plan keeps it with a stale bar (LoadState). -->
    <LoadState what="the plan" {loading} error={loadError} empty={!planVersion} onretry={() => void initialLoad()}>
      {#snippet emptyView()}
        <!-- ── No plan yet: generate panel ─────────────────────────────────────── -->
        <section class="pl-card gen-panel">
          <!-- Provider multi-select (plan by one or many agents at once). -->
          <div class="cfg-row">
            <span class="field-label">
              Planning agents
              <span class="sel-count">{selectedProviders.length} selected</span>
            </span>
            <div class="pl-provider-group">
              {#each availableProviders as p (p)}
                <button
                  class="pill-toggle"
                  class:on={selectedProviderSet.has(p)}
                  aria-pressed={selectedProviderSet.has(p)}
                  disabled={generating || pollTimer !== null}
                  onclick={() => toggleProvider(p)}
                  title={p}
                >
                  <ProviderIcon provider={p} size={12} />
                  {harnessLabel(p)}
                </button>
              {/each}
            </div>
          </div>

          <!-- Summarizer (only meaningful with >1 planning agent). -->
          {#if multiAgent}
            <div class="cfg-row">
              <label class="field-label" for="plan-summarizer-sel">Summarizer</label>
              <select
                id="plan-summarizer-sel"
                class="input pl-sel"
                bind:value={summarizerProvider}
                disabled={generating || pollTimer !== null}
              >
                {#each availableProviders as p (p)}
                  <option value={p}>{harnessLabel(p)}</option>
                {/each}
              </select>
              <span class="cfg-hint">consolidates the agents' plans into one</span>
            </div>
          {/if}

          <!-- Autonomy toggle — DEFAULT ON (non-interactive). -->
          <label class="autonomy-toggle">
            <input type="checkbox" bind:checked={dontAsk} disabled={generating} />
            <span class="autonomy-text">
              Don’t ask me questions — I’m not available; I’ll review the plan at the end
            </span>
          </label>

          <div class="gen-row">
            <button
              class="btn primary"
              onclick={generate}
              disabled={generating || pollTimer !== null || selectedProviders.length === 0}
              title={selectedProviders.length === 0 ? 'Pick at least one provider' : undefined}
            >
              {#if generating}
                Triggering…
              {:else if pollTimer !== null}
                Generating…
              {:else if multiAgent}
                Generate plan · {plural(selectedProviders.length, 'agent')}
              {:else}
                Generate plan
              {/if}
            </button>
            {#if pollTimer !== null}
              <button class="btn" onclick={stopWaiting} title="Stop waiting for the plan (agents already started keep running)">
                <Icon name="x" size={12} /> Stop waiting
              </button>
              <span class="polling-indicator">checking every 3s…</span>
              {#if pollFailures >= POLL_FAIL_SHOWN && lastPollError}
                <span class="poll-error">Couldn’t check progress: {lastPollError}</span>
                <button class="btn small" onclick={() => pollTimer?.now()}>Check again</button>
              {/if}
            {/if}
          </div>
        </section>

        {#if planSessionIds.length > 0}
          <div class="watching">
            <span class="watching-dot"></span>
            <span class="watching-text">
              Watching {plural(planSessionIds.length, 'planning agent')}
              {planInteractive ? ' — answer any questions in their tiles' : ' (running unattended)'}
            </span>
            <button class="btn small" onclick={tilePlanSessions}>Show agents</button>
          </div>
        {/if}
        {#if pollTimer === null && planSessionIds.length === 0}
          <div class="muted">No implementation plan yet. Generate one to break the story into trackable tasks.</div>
        {/if}
      {/snippet}
      {#if planVersion}
        <!-- ── Plan exists: header + task tree ─────────────────────────────────── -->
        <section class="pl-card plan-header">
          <div class="ph-row">
            <div class="ph-info">
              <span class="ph-label">Implementation plan v{planVersion.version_no}</span>
              <!-- Agent-written: attributed (the version row carries no provider,
                   so the byline names Otto) and a draft the PO works through. -->
              <AgentByline at={planVersion.created_at} testid="plan-byline" />
            </div>
            <div class="ph-progress">
              <span class="prog-text">
                {totals.done}/{totals.total} done{totals.inProgress > 0 ? `, ${totals.inProgress} in progress` : ''}
              </span>
              <div class="prog-bar" aria-hidden="true">
                <div
                  class="prog-fill"
                  style="width: {totals.total ? Math.round((totals.done / totals.total) * 100) : 0}%"
                ></div>
              </div>
            </div>
            <div class="ph-actions">
              {#if saving}<span class="saving">Saving…</span>{:else if savedTick}<span class="saved-tick">Saved</span>{/if}
              <button class="btn small" onclick={refresh} disabled={generating}>Refresh</button>
              <button class="btn small" onclick={() => (showRaw = !showRaw)}>
                {showRaw ? 'Hide raw' : 'Raw'}
              </button>
              <PromoteToVaultButton {story} bodyMd={product.detail?.source?.body_md ?? null} planMd={body} />
              <button class="btn small primary" onclick={regenerate} disabled={generating || pollTimer !== null}>
                {pollTimer !== null ? 'Generating…' : 'Regenerate…'}
              </button>
              {#if pollTimer !== null}
                <button class="btn small" onclick={stopWaiting} title="Stop waiting for the plan (agents already started keep running)">
                  <Icon name="x" size={12} /> Stop waiting
                </button>
                {#if pollFailures >= POLL_FAIL_SHOWN && lastPollError}
                  <span class="poll-error">Couldn’t check progress: {lastPollError}</span>
                  <button class="btn small" onclick={() => pollTimer?.now()}>Check again</button>
                {/if}
              {/if}
            </div>
          </div>
        </section>

        {#if tasks.length === 0}
          <div class="muted">The plan has no recognizable tasks. View the raw markdown to inspect it.</div>
        {/if}

        <div class="tasks">
          {#each tasks as task (task.lineIndex)}
            <section class="pl-card task" class:done={task.status === 'done'}>
              <header class="task-head">
                <span class="task-status status-{task.status}">{statusLabel(task.status)}</span>
                <h3 class="task-title">{task.title}</h3>
                <span class="task-count">{taskCount(task)}</span>
              </header>
              <ul class="items">
                {#each task.items as item (item.lineIndex)}
                  <li class="item status-{item.status}">
                    <button
                      class="checkbox status-{item.status}"
                      title="Mark {statusLabel(NEXT[item.status])}"
                      aria-label="Toggle: currently {statusLabel(item.status)}"
                      onclick={() => cycleItem(item.lineIndex, item.status)}
                      disabled={saving}
                    >{#if item.status === 'done'}<Icon name="check" size={12} />{:else if item.status === 'in_progress'}<Icon name="dot" size={12} />{/if}</button>
                    <span class="item-text">{item.text}</span>
                  </li>
                {/each}
              </ul>
            </section>
          {/each}
        </div>

        {#if showRaw}
          <section class="pl-card raw">
            <div class="md-body">{@html renderedRaw}</div>
          </section>
        {/if}
      {/if}
    </LoadState>
  </div>
{/if}

<style>
  .muted {
    padding: 24px 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
    font-style: italic;
  }
  .plan-tab {
    display: flex;
    flex-direction: column;
    gap: 12px;
    max-width: 1000px;
    width: 100%;
  }

  .pl-card {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 12px 14px;
    background: var(--surface);
  }

  /* Generate panel */
  .gen-panel { display: flex; flex-direction: column; gap: 10px; }
  .gen-row {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
  }
  .cfg-row {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .field-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    white-space: nowrap;
  }
  .sel-count {
    font-weight: 400;
    font-size: var(--fs-xs);
    text-transform: none;
    letter-spacing: 0;
    color: var(--text-dim);
    margin-inline-start: 4px;
  }
  .cfg-hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-style: italic;
  }

  /* Provider multi-select: global .pill-toggle + the provider mark. */
  .pl-provider-group { display: flex; flex-wrap: wrap; gap: 4px; }
  .pl-provider-group .pill-toggle:disabled { cursor: not-allowed; opacity: var(--disabled-opacity); }

  /* Autonomy toggle */
  .autonomy-toggle {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    cursor: pointer;
    user-select: none;
    padding: 6px 0;
    border-top: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
  }
  .autonomy-toggle input { accent-color: var(--accent); cursor: pointer; flex-shrink: 0; }
  .autonomy-text { font-size: var(--fs-s); color: var(--text); line-height: 1.4; }

  /* Live "watching N agents" banner */
  .watching {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 12px;
    border: 1px solid color-mix(in srgb, var(--info) 30%, var(--border));
    border-radius: var(--radius-s);
    background: var(--info-soft);
  }
  .watching-dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--info);
    flex-shrink: 0;
    animation: otto-pulse 1.4s ease-in-out infinite;
  }
  
  @media (prefers-reduced-motion: reduce) { .watching-dot { animation: none; } }
  .watching-text { font-size: var(--fs-s); color: var(--text); flex: 1; min-width: 0; }
  .pl-sel { width: auto; font-size: var(--fs-s); }
  .polling-indicator { font-size: var(--fs-xs); color: var(--text-dim); font-style: italic; }
  .poll-error { font-size: var(--fs-xs); color: var(--warning); overflow-wrap: anywhere; }

  /* Plan header */
  .ph-row {
    display: flex;
    align-items: center;
    gap: 14px;
    flex-wrap: wrap;
  }
  .ph-info { display: flex; flex-direction: column; gap: 2px; min-width: 160px; }
  .ph-label { font-size: var(--fs-m); font-weight: 600; color: var(--text); }
  .ph-progress { display: flex; flex-direction: column; gap: 4px; flex: 1; min-width: 160px; }
  .prog-text { font-size: var(--fs-s); color: var(--text-dim); }
  .prog-bar {
    height: 6px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--text-dim) 18%, transparent);
    overflow: hidden;
  }
  .prog-fill {
    height: 100%;
    background: var(--accent);
    /* Data-driven width: no transition (motion is for user actions). */
  }
  .ph-actions { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; margin-inline-start: auto; }
  .saving { font-size: var(--fs-xs); color: var(--text-dim); font-style: italic; }
  .saved-tick { font-size: var(--fs-xs); color: var(--success); font-weight: 600; }

  /* Tasks */
  .tasks { display: flex; flex-direction: column; gap: 10px; }
  .task { padding: 10px 14px; }
  .task.done { opacity: 0.75; }
  .task-head {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 8px;
  }
  .task-title {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
    margin: 0;
    flex: 1;
  }
  .task-count { font-size: var(--fs-s); color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .task-status {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 2px 8px;
    border-radius: 999px;
    white-space: nowrap;
  }
  .status-todo { background: var(--surface-2); color: var(--text-dim); }
  .status-in_progress { background: var(--warning-soft); color: var(--warning); }
  .status-done { background: var(--success-soft); color: var(--success); }

  .items { list-style: none; padding: 0; margin: 0; display: flex; flex-direction: column; gap: 4px; }
  .item { display: flex; align-items: flex-start; gap: 8px; font-size: var(--fs-m); line-height: 1.5; }
  .item.status-done .item-text { text-decoration: line-through; color: var(--text-dim); }
  .item-text { color: var(--text); padding-top: 1px; }
  .checkbox {
    flex-shrink: 0;
    width: 18px;
    height: 18px;
    border-radius: var(--radius-s);
    border: 1.5px solid var(--border);
    background: var(--surface);
    color: var(--surface);
    font-size: var(--fs-s);
    line-height: 1;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
    padding: 0;
    transition: background var(--dur-fast), border-color var(--dur-fast);
  }
  .checkbox:disabled { cursor: not-allowed; opacity: var(--disabled-opacity); }
  .checkbox.status-done { background: var(--success); border-color: var(--success); }
  .checkbox.status-in_progress { background: var(--warning); border-color: var(--warning); font-weight: 600; }
  .checkbox.status-todo:hover:not(:disabled) { border-color: var(--accent); }

  /* Raw markdown */
  .raw { padding: 14px 16px; }
</style>
